//! Reading and setting a screen's brightness and contrast.
//!
//! The laptop panel goes through Mutter's backlight API, which only knows
//! built-in panels and has no contrast. External screens are reached over
//! DDC/CI with `ddcutil`: VCP 0x10 is brightness, 0x12 contrast. Values in
//! the config are percentages of whatever range the screen reports.

use std::process::Command;

use anyhow::{bail, Context, Result};
use zbus::zvariant::OwnedValue;

use crate::config::{Config, ScreenSettings};
use crate::resolve::ScreenMap;
use crate::shell::{Screen, Session};

const VCP_BRIGHTNESS: u8 = 0x10;
const VCP_CONTRAST: u8 = 0x12;

/// How a screen can be controlled right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// Mutter's backlight, by connector.
    Backlight { connector: String },
    /// DDC/CI on this I2C bus number.
    Ddc { bus: u32 },
}

/// One `ddcutil detect` entry with a usable bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdcDisplay {
    pub bus: u32,
    pub connector: String,
}

/// The settings a screen has now, and which of them it supports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurrentSettings {
    pub settings: ScreenSettings,
    pub supports_contrast: bool,
}

pub fn ddcutil_available() -> bool {
    Command::new("ddcutil")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Screens that answer DDC/CI, keyed by connector. Runs `ddcutil detect`,
/// which takes a second or two: call it once per screen change.
pub fn detect_ddc_displays() -> Result<Vec<DdcDisplay>> {
    let output = Command::new("ddcutil")
        .args(["detect", "--terse"])
        .output()
        .context("running ddcutil (is it installed?)")?;
    if !output.status.success() {
        bail!(
            "ddcutil detect failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(parse_detect(&String::from_utf8_lossy(&output.stdout)))
}

/// `ddcutil detect --terse` prints one block per display, separated by blank
/// lines. Blocks headed "Invalid display" do not answer DDC/CI.
pub fn parse_detect(text: &str) -> Vec<DdcDisplay> {
    let mut displays = Vec::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines().map(str::trim).filter(|l| !l.is_empty());
        let Some(header) = lines.next() else { continue };
        if !header.starts_with("Display") {
            continue;
        }
        let mut bus = None;
        let mut connector = None;
        for line in lines {
            if let Some(path) = line.strip_prefix("I2C bus:") {
                bus = path
                    .trim()
                    .strip_prefix("/dev/i2c-")
                    .and_then(|n| n.parse().ok());
            } else if let Some(drm) = line.strip_prefix("DRM connector:") {
                // "card1-DP-1": the connector is what follows the card name.
                connector = drm.trim().split_once('-').map(|(_, c)| c.to_string());
            }
        }
        if let (Some(bus), Some(connector)) = (bus, connector) {
            displays.push(DdcDisplay { bus, connector });
        }
    }
    displays
}

pub fn control_for(screen: &Screen, ddc: &[DdcDisplay]) -> Option<Control> {
    if screen.builtin {
        return Some(Control::Backlight {
            connector: screen.connector.clone(),
        });
    }
    ddc.iter()
        .find(|d| d.connector == screen.connector)
        .map(|d| Control::Ddc { bus: d.bus })
}

pub async fn read(session: &Session, control: &Control) -> Result<CurrentSettings> {
    match control {
        Control::Backlight { connector } => {
            let backlight = Backlight::query(session, connector).await?;
            Ok(CurrentSettings {
                settings: ScreenSettings {
                    brightness: Some(backlight.percent()),
                    contrast: None,
                },
                supports_contrast: false,
            })
        }
        Control::Ddc { bus } => {
            let bus = *bus;
            tokio::task::spawn_blocking(move || {
                let values = ddc_get(bus, &[VCP_BRIGHTNESS, VCP_CONTRAST])?;
                let find = |code| values.iter().find(|v| v.code == code).map(VcpValue::percent);
                Ok(CurrentSettings {
                    settings: ScreenSettings {
                        brightness: find(VCP_BRIGHTNESS),
                        contrast: find(VCP_CONTRAST),
                    },
                    supports_contrast: find(VCP_CONTRAST).is_some(),
                })
            })
            .await?
        }
    }
}

pub async fn write(session: &Session, control: &Control, wanted: &ScreenSettings) -> Result<()> {
    match control {
        Control::Backlight { connector } => {
            if let Some(percent) = wanted.brightness {
                let backlight = Backlight::query(session, connector).await?;
                if backlight.percent() == percent {
                    return Ok(());
                }
                session
                    .display
                    .set_backlight(backlight.serial, connector, backlight.value_for(percent))
                    .await
                    .context("setting the backlight through Mutter")?;
            }
            Ok(())
        }
        Control::Ddc { bus } => {
            let bus = *bus;
            let wanted = *wanted;
            tokio::task::spawn_blocking(move || {
                let codes: Vec<(u8, u8)> = [
                    (VCP_BRIGHTNESS, wanted.brightness),
                    (VCP_CONTRAST, wanted.contrast),
                ]
                .into_iter()
                .filter_map(|(code, percent)| percent.map(|p| (code, p)))
                .collect();
                if codes.is_empty() {
                    return Ok(());
                }
                let current = ddc_get(bus, &codes.iter().map(|(c, _)| *c).collect::<Vec<_>>())?;
                for (code, percent) in codes {
                    let Some(now) = current.iter().find(|v| v.code == code) else {
                        continue;
                    };
                    let value = now.value_for(percent);
                    if value != now.current {
                        ddc_set(bus, code, value)?;
                    }
                }
                Ok(())
            })
            .await?
        }
    }
}

struct Backlight {
    serial: u32,
    min: i32,
    max: i32,
    value: i32,
}

impl Backlight {
    async fn query(session: &Session, connector: &str) -> Result<Self> {
        let (serial, entries) = session
            .display
            .backlight()
            .await
            .context("reading Mutter's backlight state")?;
        for entry in entries {
            let get = |key: &str| -> Option<OwnedValue> { entry.get(key)?.try_clone().ok() };
            let name = get("connector").and_then(|v| String::try_from(v).ok());
            if name.as_deref() != Some(connector) {
                continue;
            }
            let int = |key: &str| get(key).and_then(|v| i32::try_from(v).ok());
            let (Some(min), Some(max), Some(value)) = (int("min"), int("max"), int("value"))
            else {
                bail!("Mutter reports no backlight range for {connector}");
            };
            return Ok(Self { serial, min, max, value });
        }
        bail!("Mutter has no backlight for {connector}")
    }

    fn percent(&self) -> u8 {
        to_percent(self.value - self.min, self.max - self.min)
    }

    fn value_for(&self, percent: u8) -> i32 {
        self.min + from_percent(percent, self.max - self.min)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VcpValue {
    code: u8,
    current: i32,
    max: i32,
}

impl VcpValue {
    fn percent(&self) -> u8 {
        to_percent(self.current, self.max)
    }

    fn value_for(&self, percent: u8) -> i32 {
        from_percent(percent, self.max)
    }
}

fn to_percent(value: i32, range: i32) -> u8 {
    if range <= 0 {
        return 0;
    }
    ((value.clamp(0, range) as f64 * 100.0 / range as f64).round()) as u8
}

fn from_percent(percent: u8, range: i32) -> i32 {
    (f64::from(percent.min(100)) * range.max(0) as f64 / 100.0).round() as i32
}

fn ddc_get(bus: u32, codes: &[u8]) -> Result<Vec<VcpValue>> {
    let mut command = Command::new("ddcutil");
    command.args(["--bus", &bus.to_string(), "getvcp", "--brief"]);
    for code in codes {
        command.arg(format!("{code:02x}"));
    }
    let output = command.output().context("running ddcutil")?;
    if !output.status.success() {
        bail!(
            "ddcutil getvcp on bus {bus} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(parse_getvcp(&String::from_utf8_lossy(&output.stdout)))
}

/// `getvcp --brief` prints "VCP 10 C 40 100" for a continuous feature:
/// code, type, current value, maximum.
fn parse_getvcp(text: &str) -> Vec<VcpValue> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["VCP", code, "C", current, max] => Some(VcpValue {
                    code: u8::from_str_radix(code, 16).ok()?,
                    current: current.parse().ok()?,
                    max: max.parse().ok()?,
                }),
                _ => None,
            }
        })
        .collect()
}

fn ddc_set(bus: u32, code: u8, value: i32) -> Result<()> {
    let output = Command::new("ddcutil")
        .args([
            "--bus",
            &bus.to_string(),
            "setvcp",
            &format!("{code:02x}"),
            &value.to_string(),
        ])
        .output()
        .context("running ddcutil")?;
    if !output.status.success() {
        bail!(
            "ddcutil setvcp {code:02x} on bus {bus} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// `ddcutil detect` takes a second or two; remember its answer until the
/// screens change (see `forget_detected`).
static DETECTED: std::sync::Mutex<Vec<DdcDisplay>> = std::sync::Mutex::new(Vec::new());

/// Drop the remembered detection: a screen that was unplugged and plugged
/// back in can come back on another bus.
pub fn forget_detected() {
    DETECTED.lock().unwrap().clear();
}

/// How to reach one screen, detecting DDC displays only when needed: never
/// for the built-in panel, and again whenever the remembered answer lacks
/// this screen, which may have been still waking up back then.
async fn control_for_screen(screen: &Screen) -> Result<Option<Control>> {
    let remembered = DETECTED.lock().unwrap().clone();
    if let Some(control) = control_for(screen, &remembered) {
        return Ok(Some(control));
    }
    let found = tokio::task::spawn_blocking(detect_ddc_displays).await??;
    let control = control_for(screen, &found);
    *DETECTED.lock().unwrap() = found;
    Ok(control)
}

/// How to reach the connected screen that `name` stands for.
pub async fn control_for_name(
    session: &Session,
    cfg: &Config,
    cache: &crate::cache::Cache,
    name: &str,
) -> Result<Control> {
    let screens = session.screens_without_indices().await?;
    let map = crate::resolve::resolve_screens(cfg, &screens, cache);
    let screen = map
        .get(name)
        .map(|&i| &screens[i])
        .with_context(|| format!("{name} is not connected"))?;
    control_for_screen(screen)
        .await?
        .with_context(|| format!("{name} does not answer DDC/CI (brightness over the cable)"))
}

/// What became of restoring one screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    Done(String),
    /// Not reachable yet (DDC is often slow to wake up after a plug): retry.
    NotReady(String),
    Failed(String),
}

/// Set every connected screen in `screen_ids` that has settings in the
/// config. Screens with nothing configured are skipped silently.
pub async fn restore(
    session: &Session,
    cfg: &Config,
    screens: &[Screen],
    map: &ScreenMap,
    screen_ids: &[String],
) -> Vec<(String, RestoreOutcome)> {
    let wanted: Vec<(&String, &Screen, &ScreenSettings)> = map
        .iter()
        .filter_map(|(name, &index)| {
            let screen = &screens[index];
            let settings = cfg.screen_settings.get(name)?;
            (screen_ids.contains(&screen.id) && !settings.is_empty())
                .then_some((name, screen, settings))
        })
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }

    // A detection failure only concerns external screens: the laptop panel
    // must still get its settings.
    let needs_ddc = wanted.iter().any(|(_, screen, _)| !screen.builtin);
    let (ddc, detection_error) = if needs_ddc {
        match tokio::task::spawn_blocking(detect_ddc_displays).await {
            Ok(Ok(found)) => (found, None),
            Ok(Err(e)) => (Vec::new(), Some(format!("{e:#}"))),
            Err(e) => (Vec::new(), Some(e.to_string())),
        }
    } else {
        (Vec::new(), None)
    };

    let mut outcomes = Vec::new();
    for (name, screen, settings) in wanted {
        let outcome = match control_for(screen, &ddc) {
            None => match &detection_error {
                Some(e) => RestoreOutcome::Failed(format!("{name}: {e}")),
                None => RestoreOutcome::NotReady(format!(
                    "{name}: no DDC/CI answer from {} yet",
                    screen.connector
                )),
            },
            Some(control) => match write(session, &control, settings).await {
                Ok(()) => RestoreOutcome::Done(format!("{name}: {}", describe(settings))),
                Err(e) => RestoreOutcome::Failed(format!("{name}: {e:#}")),
            },
        };
        outcomes.push((screen.id.clone(), outcome));
    }
    outcomes
}

pub fn describe(settings: &ScreenSettings) -> String {
    let mut parts = Vec::new();
    if let Some(b) = settings.brightness {
        parts.push(format!("brightness {b}%"));
    }
    if let Some(c) = settings.contrast {
        parts.push(format!("contrast {c}%"));
    }
    if parts.is_empty() {
        "nothing to set".into()
    } else {
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DETECT: &str = "Invalid display\n   I2C bus:          /dev/i2c-12\n   DRM connector:    card1-eDP-1\n   drm_connector_id: 512\n   Monitor:          SDC::\n\nDisplay 1\n   I2C bus:          /dev/i2c-13\n   DRM connector:    card1-DP-1\n   drm_connector_id: 530\n   Monitor:          BOE:Display:\n";

    #[test]
    fn detect_keeps_only_valid_displays() {
        assert_eq!(
            parse_detect(DETECT),
            vec![DdcDisplay {
                bus: 13,
                connector: "DP-1".into()
            }]
        );
    }

    #[test]
    fn getvcp_brief_is_parsed() {
        let values = parse_getvcp("VCP 10 C 0 100\nVCP 12 C 55 100\nVCP 14 SNC x05\n");
        assert_eq!(values.len(), 2);
        assert_eq!(values[1].code, 0x12);
        assert_eq!(values[1].percent(), 55);
    }

    #[test]
    fn percent_round_trips_over_odd_ranges() {
        let backlight = Backlight {
            serial: 1,
            min: 4,
            max: 400,
            value: 358,
        };
        assert_eq!(backlight.percent(), 89);
        assert_eq!(backlight.value_for(0), 4);
        assert_eq!(backlight.value_for(100), 400);
        for percent in 0..=100 {
            let value = from_percent(percent, 255);
            assert_eq!(to_percent(value, 255), percent);
        }
    }
}
