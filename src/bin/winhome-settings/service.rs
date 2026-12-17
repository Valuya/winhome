//! The `winhome daemon` systemd user service: is it there, is it running,
//! and turning it on or off. All of these block; call them through
//! `runtime::run_blocking`.

use anyhow::{bail, Context, Result};
use std::process::Command;

pub const SERVICE_UNIT: &str = "winhome.service";
pub const INSTALL_COMMAND: &str = "install -Dm644 systemd/winhome.service \
     ~/.config/systemd/user/winhome.service && systemctl --user daemon-reload";
const SYSTEMCTL: &str = "systemctl";
const ACTIVE: &str = "active";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceState {
    /// No unit file: the user has not installed it.
    Missing,
    Active,
    /// Installed, not running: "inactive", "failed", …
    Stopped(String),
    /// systemctl itself could not be asked.
    Unknown(String),
}

fn systemctl(arguments: &[&str]) -> Result<std::process::Output> {
    Command::new(SYSTEMCTL)
        .arg("--user")
        .args(arguments)
        .output()
        .with_context(|| format!("running {SYSTEMCTL} --user {}", arguments.join(" ")))
}

pub fn state() -> ServiceState {
    let unit_files = match systemctl(&["list-unit-files", SERVICE_UNIT, "--no-legend"]) {
        Ok(output) => output,
        Err(error) => return ServiceState::Unknown(error.to_string()),
    };
    if String::from_utf8_lossy(&unit_files.stdout).trim().is_empty() {
        return ServiceState::Missing;
    }
    match systemctl(&["is-active", SERVICE_UNIT]) {
        Ok(output) => {
            let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if state == ACTIVE {
                ServiceState::Active
            } else {
                ServiceState::Stopped(state)
            }
        }
        Err(error) => ServiceState::Unknown(error.to_string()),
    }
}

/// `enable --now` or `disable --now`.
pub fn set_running(running: bool) -> Result<()> {
    let verb = if running { "enable" } else { "disable" };
    let output = systemctl(&[verb, "--now", SERVICE_UNIT])?;
    if !output.status.success() {
        bail!(
            "{SYSTEMCTL} --user {verb} --now {SERVICE_UNIT}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}
