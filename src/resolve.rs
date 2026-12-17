//! Turning the human config into concrete decisions: which physical screen is
//! "left" right now, and where each window belongs.

use indexmap::IndexMap;

use crate::cache::Cache;
use crate::config::{Config, FractionRect};
use crate::glob;
use crate::shell::{PixelRect, Screen, ShellWindow};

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
    /// Window has a home and already sits there (screen and, if set, spot).
    Ok { rule: &'a str, screen: String },
    /// Window belongs elsewhere: another screen, or another spot on its own.
    Move {
        rule: &'a str,
        screen: String,
        monitor: i32,
        place: Option<FractionRect>,
        changes_screen: bool,
    },
    /// A rule matched but its screen is not connected (or not resolvable).
    ScreenMissing { rule: &'a str, screen: String },
    /// No rule matched and no default screen configured.
    Unassigned,
}

/// Label used for rules that keep a window on whatever screen it is on.
pub const CURRENT_SCREEN: &str = "(current screen)";

pub fn plan<'a>(
    cfg: &'a Config,
    window: &ShellWindow,
    screens: &[Screen],
    map: &ScreenMap,
) -> Placement<'a> {
    plan_with_claims(cfg, window, screens, map, &IndexMap::new())
}

pub fn plan_with_claims<'a>(
    cfg: &'a Config,
    window: &ShellWindow,
    screens: &[Screen],
    map: &ScreenMap,
    claims: &IndexMap<String, Vec<String>>,
) -> Placement<'a> {
    let (rule_name, wanted_screen, place) = match cfg.rule_for_with_claims(window, claims) {
        Some((_, rule)) => (rule.window.as_str(), rule.screen.clone(), rule.place.clone()),
        None => match &cfg.options.default_screen {
            Some(screen) if !cfg.is_ignored(window) => ("(default)", Some(screen.clone()), None),
            _ => return Placement::Unassigned,
        },
    };

    let (screen_name, target) = match wanted_screen {
        Some(screen_name) => {
            let target = map
                .get(&screen_name)
                .and_then(|index| screens[*index].monitor_index.map(|monitor| (*index, monitor)));
            match target {
                Some(target) => (screen_name, target),
                None => {
                    return Placement::ScreenMissing {
                        rule: rule_name,
                        screen: screen_name,
                    }
                }
            }
        }
        None => {
            // No home screen: only a spot on the current one, if any.
            if place.is_none() {
                return Placement::Unassigned;
            }
            match screens
                .iter()
                .position(|screen| screen.monitor_index == Some(window.monitor))
            {
                Some(index) => (CURRENT_SCREEN.to_string(), (index, window.monitor)),
                None => return Placement::Unassigned,
            }
        }
    };
    let (screen_index, monitor) = target;

    let changes_screen = window.monitor != monitor;
    let wanted_rect = place.as_ref().map(|place| place.rect());
    let spot_is_wrong = match (&wanted_rect, screens[screen_index].work_area) {
        (Some(wanted), Some(work_area)) if !changes_screen => {
            current_place(window, &work_area).is_none_or(|current| !sits_at(&current, wanted))
        }
        _ => false,
    };

    if changes_screen || spot_is_wrong {
        Placement::Move {
            rule: rule_name,
            screen: screen_name,
            monitor,
            place: wanted_rect,
            changes_screen,
        }
    } else {
        Placement::Ok {
            rule: rule_name,
            screen: screen_name,
        }
    }
}

/// Where a window sits on its screen, as fractions; maximized counts as full.
pub fn current_place(window: &ShellWindow, work_area: &PixelRect) -> Option<FractionRect> {
    if window.maximized {
        return Some(FractionRect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        });
    }
    work_area.fraction_of(&window.frame())
}

/// Which configured screen name a window currently sits on, if any.
pub fn screen_name_of(monitor: i32, screens: &[Screen], map: &ScreenMap) -> Option<String> {
    map.iter()
        .find(|(_, i)| screens[**i].monitor_index == Some(monitor))
        .map(|(name, _)| name.clone())
}

/// Whether a window is where `wanted` puts it. Apps with a minimum size end up
/// bigger than asked; they count as placed when lined up against the same
/// edges as the wanted rectangle, which is what the extension does with them.
pub fn sits_at(current: &FractionRect, wanted: &FractionRect) -> bool {
    const TOLERANCE: f64 = 0.02;
    if current.roughly_equals(wanted) {
        return true;
    }
    let grew_width = current.width > wanted.width + TOLERANCE;
    let grew_height = current.height > wanted.height + TOLERANCE;
    let shrank = current.width < wanted.width - TOLERANCE || current.height < wanted.height - TOLERANCE;
    if shrank || !(grew_width || grew_height) {
        return false;
    }
    let aligned = |start: f64, size: f64, wanted_start: f64, wanted_size: f64| {
        let touches_start = wanted_start <= TOLERANCE;
        let touches_end = wanted_start + wanted_size >= 1.0 - TOLERANCE;
        let expected = if touches_end && !touches_start {
            wanted_start + wanted_size - size
        } else {
            wanted_start
        };
        let expected = expected.clamp(0.0, (1.0 - size).max(0.0));
        (start - expected).abs() < TOLERANCE
    };
    aligned(current.x, current.width, wanted.x, wanted.width)
        && aligned(current.y, current.height, wanted.y, wanted.height)
        && (grew_width || (current.width - wanted.width).abs() < TOLERANCE)
        && (grew_height || (current.height - wanted.height).abs() < TOLERANCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> FractionRect {
        FractionRect { x, y, width, height }
    }

    #[test]
    fn exact_spot_is_placed() {
        assert!(sits_at(&rect(0.5, 0.5, 0.5, 0.5), &rect(0.5, 0.5, 0.5, 0.5)));
    }

    #[test]
    fn too_tall_window_in_the_corner_is_placed() {
        // Calculator: wanted bottom-right quarter, cannot be shorter than 77%.
        assert!(sits_at(&rect(0.5, 0.23, 0.5, 0.77), &rect(0.5, 0.5, 0.5, 0.5)));
    }

    #[test]
    fn too_tall_window_elsewhere_is_not_placed() {
        assert!(!sits_at(&rect(0.36, 0.11, 0.5, 0.77), &rect(0.5, 0.5, 0.5, 0.5)));
    }

    #[test]
    fn smaller_window_is_not_placed() {
        assert!(!sits_at(&rect(0.5, 0.5, 0.3, 0.3), &rect(0.5, 0.5, 0.5, 0.5)));
    }
}
