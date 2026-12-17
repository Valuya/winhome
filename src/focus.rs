//! `winhome focus <rule>`: bring the rule's window to the front, or start the
//! app when it has none. Bound to a keyboard shortcut, this is "open Claude
//! from anywhere" without piling up new windows.

use anyhow::{anyhow, bail, Context, Result};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::cache::Cache;
use crate::config::{Config, WindowRule};
use crate::daemon::{apply_scoped, ApplyScope};
use crate::shell::{Session, ShellWindow};

/// How long a freshly started app gets to show its first window.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
const LAUNCH_POLL: Duration = Duration::from_millis(150);

#[derive(Debug)]
pub enum FocusOutcome {
    Focused { title: String },
    Launched { command: String, title: Option<String> },
}

pub async fn focus(
    session: &Session,
    config: &Config,
    cache: &mut Cache,
    rule_name: &str,
) -> Result<FocusOutcome> {
    let (rule_index, rule) = config
        .rule_named(rule_name)
        .ok_or_else(|| anyhow!("no rule named \"{rule_name}\""))?;
    if rule.disabled {
        bail!("rule \"{}\" is disabled", rule.window);
    }

    let windows = session.windows().await?;
    let live_window_ids: Vec<String> = windows.iter().map(|window| window.id.clone()).collect();
    cache.prune_launched(&live_window_ids);

    let mut candidates: Vec<&ShellWindow> = windows
        .iter()
        .filter(|window| window.is_placeable())
        .filter(|window| {
            config
                .rule_for_with_claims(window, &cache.launched)
                .is_some_and(|(index, _)| index == rule_index)
        })
        .collect();

    if let Some(target) = pick_target(&mut candidates) {
        let title = target.title.clone();
        let target_id = target.id.clone();
        if !session.activate_window(&target_id).await? {
            bail!("the window for \"{}\" went away", rule.window);
        }
        return Ok(FocusOutcome::Focused { title });
    }

    let command = launch_command(rule)?;
    spawn_detached(&command)?;

    let launched = wait_for_new_window(session, rule, &live_window_ids).await?;
    let title = match launched {
        Some(window) => {
            cache.claim(&rule.window, &window.id);
            let window_ids = vec![window.id.clone()];
            apply_scoped(session, config, cache, false, ApplyScope::Only(&window_ids)).await?;
            session.activate_window(&window.id).await?;
            Some(window.title)
        }
        None => None,
    };
    Ok(FocusOutcome::Launched { command, title })
}

/// Most recently used window first; pressing the shortcut again while one of
/// the rule's windows has focus cycles to the next one.
fn pick_target<'a>(candidates: &mut [&'a ShellWindow]) -> Option<&'a ShellWindow> {
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|window| window.id.parse::<u64>().unwrap_or(u64::MAX));
    match candidates.iter().position(|window| window.focused) {
        Some(focused) => Some(candidates[(focused + 1) % candidates.len()]),
        None => candidates.iter().copied().max_by_key(|window| window.user_time),
    }
}

/// The rule's own command, or one derived from its desktop-file id.
pub fn launch_command(rule: &WindowRule) -> Result<String> {
    if let Some(command) = rule.launch.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        return Ok(command.to_string());
    }
    let app_id = rule
        .matcher
        .as_ref()
        .and_then(|matcher| matcher.app_id.clone())
        .filter(|app_id| !app_id.contains(['*', '?']));
    match app_id {
        Some(app_id) => Ok(format!("gtk-launch {}", shell_words::quote(&app_id))),
        None => bail!(
            "\"{}\" has no window open and no \"launch\" command to start it",
            rule.window
        ),
    }
}

/// Start the app in its own process group so it outlives us and ignores our
/// signals; output goes nowhere, as for an app started from the dock.
fn spawn_detached(command: &str) -> Result<()> {
    let words = shell_words::split(command).with_context(|| format!("parsing \"{command}\""))?;
    let (program, arguments) = words
        .split_first()
        .ok_or_else(|| anyhow!("empty launch command"))?;
    Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting \"{command}\""))?;
    Ok(())
}

async fn wait_for_new_window(
    session: &Session,
    rule: &WindowRule,
    existing_window_ids: &[String],
) -> Result<Option<ShellWindow>> {
    let deadline = Instant::now() + LAUNCH_TIMEOUT;
    while Instant::now() < deadline {
        tokio::time::sleep(LAUNCH_POLL).await;
        let windows = session.windows().await?;
        let newest = windows
            .into_iter()
            .filter(|window| window.is_placeable() && !existing_window_ids.contains(&window.id))
            .filter(|window| rule.matches(window))
            .max_by_key(|window| window.user_time);
        if newest.is_some() {
            return Ok(newest);
        }
    }
    Ok(None)
}
