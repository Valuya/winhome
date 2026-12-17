//! Record where a rule's window sits right now (its screen and its spot on
//! it) as the rule's home. "Arrange it by hand, then capture" is the easiest
//! way to describe a layout.

use anyhow::{anyhow, Result};

use crate::cache::Cache;
use crate::config::{Config, Place};
use crate::resolve::{current_place, resolve_screens, screen_name_of};
use crate::shell::Session;

#[derive(Debug, Clone)]
pub struct Captured {
    pub screen: Option<String>,
    pub place: Option<Place>,
}

/// Update rule `rule_name` from its most recently used open window. The
/// config is changed in memory; the caller saves it.
pub async fn capture(
    session: &Session,
    config: &mut Config,
    cache: &Cache,
    rule_name: &str,
) -> Result<Captured> {
    let (rule_index, _) = config
        .rule_named(rule_name)
        .ok_or_else(|| anyhow!("no rule named \"{rule_name}\""))?;
    let screens = session.screens().await?;
    let windows = session.windows().await?;
    let map = resolve_screens(config, &screens, cache);

    let window = windows
        .iter()
        .filter(|window| window.is_placeable())
        .filter(|window| {
            config
                .rule_for_with_claims(window, &cache.launched)
                .is_some_and(|(index, _)| index == rule_index)
        })
        .max_by_key(|window| window.user_time)
        .ok_or_else(|| anyhow!("no open window matches \"{rule_name}\""))?;

    let screen = screen_name_of(window.monitor, &screens, &map);
    let place = screens
        .iter()
        .find(|candidate| candidate.monitor_index == Some(window.monitor))
        .and_then(|candidate| candidate.work_area)
        .and_then(|work_area| current_place(window, &work_area))
        .map(Place::from_rect);

    let rule = &mut config.windows[rule_index];
    if screen.is_some() {
        rule.screen = screen.clone();
    }
    if place.is_some() {
        rule.place = place.clone();
    }
    Ok(Captured { screen, place })
}
