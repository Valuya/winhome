//! Everything that needs the running session: screens, windows, the bridge,
//! and the live actions (focus, capture, apply). These are async functions
//! meant for `runtime::run`.

use anyhow::{Context, Result};
use futures_util::StreamExt;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::OnceCell;
use zbus::Connection;

use winhome::cache::Cache;
use winhome::capture::Captured;
use winhome::config::Config;
use winhome::daemon::Report;
use winhome::focus::FocusOutcome;
use winhome::shell::{Screen, Session, ShellWindow};

/// How long to wait before listening again when the session bus went away.
const RECONNECT_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub enum BridgeStatus {
    /// Nothing asked yet.
    Unknown,
    Ready { version: u32 },
    /// Loaded, but an older version than this build needs.
    Outdated { loaded_version: u32 },
    NotLoaded { reason: String },
}

impl BridgeStatus {
    /// Focus, capture and apply need the current bridge.
    pub fn is_ready(&self) -> bool {
        matches!(self, BridgeStatus::Ready { .. })
    }

    /// Listing windows works with any loaded bridge.
    pub fn lists_windows(&self) -> bool {
        matches!(
            self,
            BridgeStatus::Ready { .. } | BridgeStatus::Outdated { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub struct LiveSnapshot {
    pub bridge: BridgeStatus,
    pub screens: Vec<Screen>,
    pub windows: Vec<ShellWindow>,
}

impl Default for LiveSnapshot {
    fn default() -> Self {
        Self {
            bridge: BridgeStatus::Unknown,
            screens: Vec::new(),
            windows: Vec::new(),
        }
    }
}

async fn connection() -> Result<Connection> {
    static CONNECTION: OnceCell<Connection> = OnceCell::const_new();
    CONNECTION
        .get_or_try_init(|| async {
            Connection::session()
                .await
                .context("connecting to the session bus")
        })
        .await
        .cloned()
}

async fn session() -> Result<Session> {
    Session::connect(&connection().await?).await
}

pub async fn snapshot() -> LiveSnapshot {
    let session = match session().await {
        Ok(session) => session,
        Err(error) => {
            return LiveSnapshot {
                bridge: BridgeStatus::NotLoaded {
                    reason: format!("{error:#}"),
                },
                ..Default::default()
            }
        }
    };
    let bridge = match session.bridge_version().await {
        Ok(version) if version >= winhome::WANTED_BRIDGE_VERSION => {
            BridgeStatus::Ready { version }
        }
        Ok(loaded_version) => BridgeStatus::Outdated { loaded_version },
        Err(error) => BridgeStatus::NotLoaded {
            reason: format!("{error:#}"),
        },
    };
    let screens = session.screens().await.unwrap_or_default();
    let windows = if bridge.lists_windows() {
        session.windows().await.unwrap_or_default()
    } else {
        Vec::new()
    };
    LiveSnapshot {
        bridge,
        screens,
        windows,
    }
}

pub async fn focus_rule(config: Config, cache_path: PathBuf, rule_name: String) -> Result<FocusOutcome> {
    let session = session().await?;
    let mut cache = Cache::load_or_default(&cache_path);
    let outcome = winhome::focus::focus(&session, &config, &mut cache, &rule_name).await;
    cache.save(&cache_path)?;
    outcome
}

pub async fn capture_rule(
    mut config: Config,
    cache_path: PathBuf,
    rule_name: String,
) -> Result<Captured> {
    let session = session().await?;
    let cache = Cache::load_or_default(&cache_path);
    winhome::capture::capture(&session, &mut config, &cache, &rule_name).await
}

pub async fn apply_now(config: Config, cache_path: PathBuf) -> Result<Report> {
    let session = session().await?;
    let mut cache = Cache::load_or_default(&cache_path);
    let report = winhome::daemon::apply_once(&session, &config, &mut cache, false).await?;
    cache.save(&cache_path)?;
    Ok(report)
}

/// Send a message whenever a screen is plugged, unplugged or rearranged.
pub fn watch_monitors(sender: async_channel::Sender<()>) {
    crate::runtime::spawn(async move {
        loop {
            if let Ok(session) = session().await {
                if let Ok(mut changes) = session.display.receive_monitors_changed().await {
                    while changes.next().await.is_some() {
                        winhome::screen_control::forget_detected();
                        if sender.send(()).await.is_err() {
                            return;
                        }
                    }
                }
            }
            if sender.is_closed() {
                return;
            }
            tokio::time::sleep(RECONNECT_DELAY).await;
        }
    });
}

/// What the connected screen behind `name` is set to now.
pub async fn read_screen_settings(
    config: Config,
    cache_path: PathBuf,
    name: String,
) -> Result<winhome::screen_control::CurrentSettings> {
    let session = session().await?;
    let cache = Cache::load_or_default(&cache_path);
    let control = winhome::screen_control::control_for_name(&session, &config, &cache, &name).await?;
    winhome::screen_control::read(&session, &control).await
}

/// Set the connected screen behind `name` right away.
pub async fn write_screen_settings(
    config: Config,
    cache_path: PathBuf,
    name: String,
    settings: winhome::config::ScreenSettings,
) -> Result<()> {
    let session = session().await?;
    let cache = Cache::load_or_default(&cache_path);
    let control = winhome::screen_control::control_for_name(&session, &config, &cache, &name).await?;
    winhome::screen_control::write(&session, &control, &settings).await
}
