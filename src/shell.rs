use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use zbus::{proxy, Connection};
use zvariant::OwnedValue;

use crate::config::FractionRect;

// ---------------------------------------------------------------- D-Bus proxies

type MonitorSpec = (String, String, String, String); // connector, vendor, product, serial
type Mode = (
    String,
    i32,
    i32,
    f64,
    f64,
    Vec<f64>,
    HashMap<String, OwnedValue>,
);
type PhysicalMonitor = (MonitorSpec, Vec<Mode>, HashMap<String, OwnedValue>);
type LogicalMonitor = (
    i32,
    i32,
    f64,
    u32,
    bool,
    Vec<MonitorSpec>,
    HashMap<String, OwnedValue>,
);

#[proxy(
    interface = "org.gnome.Mutter.DisplayConfig",
    default_service = "org.gnome.Mutter.DisplayConfig",
    default_path = "/org/gnome/Mutter/DisplayConfig"
)]
pub trait DisplayConfig {
    fn get_current_state(
        &self,
    ) -> zbus::Result<(
        u32,
        Vec<PhysicalMonitor>,
        Vec<LogicalMonitor>,
        HashMap<String, OwnedValue>,
    )>;

    fn set_backlight(&self, serial: u32, connector: &str, value: i32) -> zbus::Result<()>;

    #[zbus(property)]
    fn backlight(&self) -> zbus::Result<(u32, Vec<HashMap<String, OwnedValue>>)>;

    #[zbus(signal)]
    fn monitors_changed(&self) -> zbus::Result<()>;
}

#[proxy(
    interface = "be.valuya.WinHome",
    default_service = "org.gnome.Shell",
    default_path = "/be/valuya/WinHome"
)]
pub trait WinHomeBridge {
    fn list_windows(&self) -> zbus::Result<String>;
    fn list_monitors(&self) -> zbus::Result<String>;
    fn move_window(&self, id: &str, monitor: i32) -> zbus::Result<bool>;
    fn bridge_version(&self) -> zbus::Result<u32>;
    #[allow(clippy::too_many_arguments)]
    fn place_window(
        &self,
        id: &str,
        monitor: i32,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> zbus::Result<bool>;
    fn activate_window(&self, id: &str) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn window_changed(&self, id: String, monitor: i32, reason: String) -> zbus::Result<()>;
}

// ---------------------------------------------------------------------- models

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellWindow {
    pub id: String,
    pub title: String,
    pub wm_class: String,
    pub wm_class_instance: String,
    pub app_id: String,
    pub app_name: String,
    pub pid: i32,
    pub monitor: i32,
    pub workspace: i32,
    pub on_all_workspaces: bool,
    pub normal: bool,
    pub skip_taskbar: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    pub minimized: bool,
    pub focused: bool,
    pub user_time: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl ShellWindow {
    pub fn app_id_stem(&self) -> String {
        self.app_id
            .strip_suffix(".desktop")
            .unwrap_or(&self.app_id)
            .to_string()
    }

    /// Windows worth placing: real application windows only.
    pub fn is_placeable(&self) -> bool {
        self.normal && !self.skip_taskbar
    }

    /// Best human label for this window, used when autosave invents a rule.
    pub fn friendly_name(&self) -> String {
        for candidate in [&self.app_name, &self.wm_class, &self.wm_class_instance] {
            if !candidate.trim().is_empty() {
                return candidate.trim().to_string();
            }
        }
        let stem = self.app_id_stem();
        if !stem.is_empty() {
            return stem;
        }
        format!("window {}", self.id)
    }

    pub fn frame(&self) -> PixelRect {
        PixelRect {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }

    pub fn short_title(&self) -> String {
        let t = self.title.trim();
        if t.chars().count() <= 40 {
            t.to_string()
        } else {
            let s: String = t.chars().take(39).collect();
            format!("{s}…")
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellMonitor {
    pub index: i32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub primary: bool,
    pub connector: Option<String>,
    pub work_area: Option<PixelRect>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PixelRect {
    /// Where `inner` sits inside this rectangle, as fractions, clamped to it.
    pub fn fraction_of(&self, inner: &PixelRect) -> Option<FractionRect> {
        if self.width <= 0 || self.height <= 0 {
            return None;
        }
        let clamp = |value: f64| value.clamp(0.0, 1.0);
        let x = clamp(f64::from(inner.x - self.x) / f64::from(self.width));
        let y = clamp(f64::from(inner.y - self.y) / f64::from(self.height));
        let width = clamp(f64::from(inner.width) / f64::from(self.width)).min(1.0 - x);
        let height = clamp(f64::from(inner.height) / f64::from(self.height)).min(1.0 - y);
        Some(FractionRect { x, y, width, height })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Screen {
    /// Stable identity, EDID-based when the panel reports a serial.
    pub id: String,
    pub connector: String,
    pub vendor: String,
    pub product: String,
    pub serial: String,
    pub display_name: String,
    pub builtin: bool,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub primary: bool,
    /// Mutter's monitor index, i.e. what `MoveWindow` expects.
    pub monitor_index: Option<i32>,
    /// The usable part of the screen, in global coordinates; known once the
    /// screen is joined to the shell's monitor list.
    pub work_area: Option<PixelRect>,
    pub width: i32,
    pub height: i32,
}

impl Screen {
    /// Everything a config alias is allowed to match against.
    pub fn identity_candidates(&self) -> Vec<String> {
        let mut v = vec![
            self.id.clone(),
            self.connector.clone(),
            self.display_name.clone(),
            self.product.clone(),
            format!("{} {}", self.vendor, self.product),
        ];
        if !self.serial.is_empty() {
            v.push(self.serial.clone());
            v.push(format!("{} {}", self.product, self.serial));
        }
        v.retain(|s| !s.trim().is_empty());
        v
    }

    pub fn label(&self) -> String {
        if self.display_name.trim().is_empty() {
            format!("{} {}", self.vendor, self.product)
        } else {
            self.display_name.clone()
        }
    }
}

// ------------------------------------------------------------------- gathering

pub struct Session {
    pub display: DisplayConfigProxy<'static>,
    pub bridge: WinHomeBridgeProxy<'static>,
}

impl Session {
    pub async fn connect(conn: &Connection) -> Result<Self> {
        // Overridable so the CLI can be pointed at a stub bridge for testing.
        let dest =
            std::env::var("WINHOME_BRIDGE_DEST").unwrap_or_else(|_| "org.gnome.Shell".to_string());
        Ok(Self {
            display: DisplayConfigProxy::new(conn)
                .await
                .context("connecting to org.gnome.Mutter.DisplayConfig")?,
            bridge: WinHomeBridgeProxy::builder(conn)
                .destination(dest)?
                .build()
                .await
                .context("connecting to the winhome shell bridge")?,
        })
    }

    pub async fn windows(&self) -> Result<Vec<ShellWindow>> {
        let json = self.bridge.list_windows().await.map_err(bridge_error)?;
        serde_json::from_str(&json).context("parsing window list")
    }

    pub async fn shell_monitors(&self) -> Result<Vec<ShellMonitor>> {
        let json = self.bridge.list_monitors().await.map_err(bridge_error)?;
        serde_json::from_str(&json).context("parsing monitor list")
    }

    pub async fn move_window(&self, id: &str, monitor: i32) -> Result<bool> {
        self.bridge
            .move_window(id, monitor)
            .await
            .map_err(bridge_error)
    }

    pub async fn bridge_version(&self) -> Result<u32> {
        // A bridge from before versioning answers UnknownMethod: that is v1.
        match self.bridge.bridge_version().await {
            Ok(version) => Ok(version),
            Err(zbus::Error::MethodError(name, _, _)) if name.as_str().ends_with("UnknownMethod") => Ok(1),
            Err(error) => Err(bridge_error(error)),
        }
    }

    pub async fn place_window(&self, id: &str, monitor: i32, rect: &FractionRect) -> Result<bool> {
        self.require_bridge(2).await?;
        self.bridge
            .place_window(id, monitor, rect.x, rect.y, rect.width, rect.height)
            .await
            .map_err(bridge_error)
    }

    pub async fn activate_window(&self, id: &str) -> Result<bool> {
        self.require_bridge(2).await?;
        self.bridge.activate_window(id).await.map_err(bridge_error)
    }

    async fn require_bridge(&self, wanted: u32) -> Result<()> {
        let loaded = self.bridge_version().await?;
        if loaded < wanted {
            return Err(anyhow!(
                "the loaded winhome extension is version {loaded}, this needs {wanted}.\n       \
                 It is installed on disk; log out and back in to load it."
            ));
        }
        Ok(())
    }

    /// Screens with EDID identity from Mutter, joined to the shell's monitor
    /// indices so we know which index to hand to `MoveWindow`.
    pub async fn screens(&self) -> Result<Vec<Screen>> {
        let mut screens = self.screens_without_indices().await?;
        if let Ok(monitors) = self.shell_monitors().await {
            join_monitor_indices(&mut screens, &monitors);
            fill_geometry(&mut screens, &monitors);
        }
        Ok(screens)
    }

    pub async fn screens_without_indices(&self) -> Result<Vec<Screen>> {
        let (_serial, physical, logical, _props) = self
            .display
            .get_current_state()
            .await
            .context("querying Mutter DisplayConfig")?;

        let mut by_spec: HashMap<MonitorSpec, (String, bool)> = HashMap::new();
        for (spec, _modes, props) in &physical {
            let display_name = props
                .get("display-name")
                .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                .unwrap_or_default();
            let builtin = props
                .get("is-builtin")
                .and_then(|v| bool::try_from(v.try_clone().ok()?).ok())
                .unwrap_or(false);
            by_spec.insert(spec.clone(), (display_name, builtin));
        }

        let mut screens = Vec::new();
        for (x, y, scale, _transform, primary, specs, _props) in &logical {
            for spec in specs {
                let (connector, vendor, product, serial) = spec.clone();
                let (display_name, builtin) = by_spec.get(spec).cloned().unwrap_or_default();
                screens.push(Screen {
                    id: stable_id(&connector, &vendor, &product, &serial),
                    connector,
                    vendor,
                    product,
                    serial: normalise_serial(&serial),
                    display_name,
                    builtin,
                    x: *x,
                    y: *y,
                    scale: *scale,
                    primary: *primary,
                    monitor_index: None,
                    work_area: None,
                    width: 0,
                    height: 0,
                });
            }
        }
        screens.sort_by_key(|s| (s.x, s.y));
        Ok(screens)
    }
}

fn bridge_error(e: zbus::Error) -> anyhow::Error {
    let hint = "the winhome GNOME Shell extension is not responding.\n       \
                Install and enable it:  winhome install-extension";
    anyhow!("{hint}\n       (D-Bus said: {e})")
}

/// Some panels report an all-zero serial; it identifies nothing.
fn normalise_serial(serial: &str) -> String {
    let s = serial.trim();
    if s.is_empty() || s.trim_start_matches("0x").chars().all(|c| c == '0') {
        String::new()
    } else {
        s.to_string()
    }
}

fn stable_id(connector: &str, vendor: &str, product: &str, serial: &str) -> String {
    let serial = normalise_serial(serial);
    if serial.is_empty() {
        format!("{vendor}:{product}:{connector}")
    } else {
        format!("{vendor}:{product}:{serial}")
    }
}

/// Mutter's logical-monitor positions are in the same coordinate space as the
/// shell's monitor list, so position is a reliable join key.
pub fn join_monitor_indices(screens: &mut [Screen], monitors: &[ShellMonitor]) {
    for screen in screens.iter_mut() {
        screen.monitor_index = monitors
            .iter()
            .find(|m| m.x == screen.x && m.y == screen.y)
            .map(|m| m.index);
    }

    // Fall back on connector names if the shell exposes them.
    for screen in screens.iter_mut() {
        if screen.monitor_index.is_none() {
            screen.monitor_index = monitors
                .iter()
                .find(|m| m.connector.as_deref() == Some(screen.connector.as_str()))
                .map(|m| m.index);
        }
    }

    // Last resort: a single unmatched screen and a single unclaimed index.
    let claimed: Vec<i32> = screens.iter().filter_map(|s| s.monitor_index).collect();
    let unclaimed: Vec<i32> = monitors
        .iter()
        .map(|m| m.index)
        .filter(|i| !claimed.contains(i))
        .collect();
    let missing = screens.iter().filter(|s| s.monitor_index.is_none()).count();
    if missing == 1 && unclaimed.len() == 1 {
        if let Some(s) = screens.iter_mut().find(|s| s.monitor_index.is_none()) {
            s.monitor_index = Some(unclaimed[0]);
        }
    }
}

/// Copy the shell's view of each joined screen (size, usable area) onto it.
fn fill_geometry(screens: &mut [Screen], monitors: &[ShellMonitor]) {
    for screen in screens.iter_mut() {
        let Some(index) = screen.monitor_index else {
            continue;
        };
        if let Some(monitor) = monitors.iter().find(|monitor| monitor.index == index) {
            screen.width = monitor.width;
            screen.height = monitor.height;
            screen.work_area = monitor.work_area.or(Some(PixelRect {
                x: monitor.x,
                y: monitor.y,
                width: monitor.width,
                height: monitor.height,
            }));
        }
    }
}
