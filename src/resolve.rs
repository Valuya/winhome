//! Turning the human config into concrete decisions: which physical screen is
//! "left" right now, and where each window belongs.

use indexmap::IndexMap;

use crate::cache::Cache;
use crate::config::Config;
use crate::glob;
use crate::shell::{Screen, ShellWindow};

/// screen name -> index into the `screens` slice
pub type ScreenMap = IndexMap<String, usize>;

/// Resolve every configured screen name against the screens that are actually
/// connected. Names are handled in config order and a screen is only claimed
/// once, so two identical monitors listed under the same alias still land on
/// distinct names.
pub fn resolve_screens(cfg: &Config, screens: &[Screen], cache: &Cache) -> ScreenMap {
    let mut map = ScreenMap::new();
    let mut claimed = vec![false; screens.len()];

    for (name, aliases) in &cfg.screens {
        let mut found = None;
        for alias in aliases.as_slice() {
            if let Some(i) = match_alias(alias, screens, &claimed) {
                found = Some(i);
                break;
            }
        }
        if let Some(i) = found {
            claimed[i] = true;
            map.insert(name.clone(), i);
        }
    }

    // Anything the config could not place, the cache may still remember.
    if let Some(remembered) = cache.remembered_layout(screens) {
        for (name, id) in remembered {
            if map.contains_key(name) {
                continue;
            }
            if let Some(i) = screens.iter().position(|s| &s.id == id) {
                if !claimed[i] {
                    claimed[i] = true;
                    map.insert(name.clone(), i);
                }
            }
        }
    }

    map
}

fn match_alias(alias: &str, screens: &[Screen], claimed: &[bool]) -> Option<usize> {
    let alias = alias.trim();

    // Positional / role aliases, for setups whose EDIDs you do not want to pin.
    if let Some(rest) = alias.strip_prefix('@') {
        let rest = rest.to_lowercase();
        let candidates: Vec<usize> = (0..screens.len()).filter(|i| !claimed[*i]).collect();
        return match rest.as_str() {
            "primary" => candidates.into_iter().find(|i| screens[*i].primary),
            "builtin" | "laptop" | "internal" => {
                candidates.into_iter().find(|i| screens[*i].builtin)
            }
            "external" => candidates.into_iter().find(|i| !screens[*i].builtin),
            "leftmost" | "first" => candidates.into_iter().min_by_key(|i| screens[*i].x),
            "rightmost" | "last" => candidates.into_iter().max_by_key(|i| screens[*i].x),
            "any" => candidates.into_iter().next(),
            n => {
                // `@1`, `@2`, … counted left to right across all screens.
                let want: usize = n.parse().ok()?;
                let mut by_x: Vec<usize> = (0..screens.len()).collect();
                by_x.sort_by_key(|i| (screens[*i].x, screens[*i].y));
                by_x.get(want.checked_sub(1)?)
                    .copied()
                    .filter(|i| !claimed[*i])
            }
        };
    }

    (0..screens.len()).filter(|i| !claimed[*i]).find(|i| {
        screens[*i]
            .identity_candidates()
            .iter()
            .any(|c| glob::matches_exact_or_glob(alias, c))
    })
}

pub fn resolved_ids(screens: &[Screen], map: &ScreenMap) -> IndexMap<String, String> {
    map.iter()
        .map(|(name, i)| (name.clone(), screens[*i].id.clone()))
        .collect()
}

#[derive(Debug, Clone)]
pub enum Placement<'a> {
    /// Window has a home and is already there.
    Ok { rule: &'a str, screen: String },
    /// Window has a home elsewhere.
    Move {
        rule: &'a str,
        screen: String,
        monitor: i32,
    },
    /// A rule matched but its screen is not connected (or not resolvable).
    ScreenMissing { rule: &'a str, screen: String },
    /// No rule matched and no default screen configured.
    Unassigned,
}

pub fn plan<'a>(
    cfg: &'a Config,
    window: &ShellWindow,
    screens: &[Screen],
    map: &ScreenMap,
) -> Placement<'a> {
    let (rule_name, screen_name) = match cfg.rule_for(window) {
        Some((_, rule)) => (rule.window.as_str(), rule.screen.clone()),
        None => match &cfg.options.default_screen {
            Some(s) if !cfg.is_ignored(window) => ("(default)", s.clone()),
            _ => return Placement::Unassigned,
        },
    };

    let Some(idx) = map.get(&screen_name) else {
        return Placement::ScreenMissing {
            rule: rule_name,
            screen: screen_name,
        };
    };
    let Some(monitor) = screens[*idx].monitor_index else {
        return Placement::ScreenMissing {
            rule: rule_name,
            screen: screen_name,
        };
    };

    if window.monitor == monitor {
        Placement::Ok {
            rule: rule_name,
            screen: screen_name,
        }
    } else {
        Placement::Move {
            rule: rule_name,
            screen: screen_name,
            monitor,
        }
    }
}

/// Which configured screen name a window currently sits on, if any.
pub fn screen_name_of(monitor: i32, screens: &[Screen], map: &ScreenMap) -> Option<String> {
    map.iter()
        .find(|(_, i)| screens[**i].monitor_index == Some(monitor))
        .map(|(name, _)| name.clone())
}
