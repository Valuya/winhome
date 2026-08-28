mod cache;
mod config;
mod daemon;
mod glob;
mod resolve;
mod shell;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use indexmap::IndexMap;
use std::path::PathBuf;
use zbus::Connection;

use cache::Cache;
use config::{Aliases, Config, Match, WindowRule};
use resolve::{plan, resolve_screens, resolved_ids, screen_name_of, Placement};
use shell::{Screen, Session, ShellWindow};

const EXTENSION_UUID: &str = "winhome@valuya.be";
const EXTENSION_JS: &str = include_str!("../extension/winhome@valuya.be/extension.js");
const EXTENSION_METADATA: &str = include_str!("../extension/winhome@valuya.be/metadata.json");

#[derive(Parser)]
#[command(
    name = "winhome",
    version,
    about = "Send windows back to their favourite screen (GNOME/Wayland)"
)]
struct Cli {
    /// Human-maintained config file
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Machine-written cache file
    #[arg(long, global = true, value_name = "PATH")]
    cache: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write a starter config from the screens and windows you have right now
    Init {
        /// Overwrite an existing config
        #[arg(long)]
        force: bool,
    },
    /// Show connected screens and the names they resolve to
    Screens {
        #[arg(long)]
        json: bool,
    },
    /// Show open windows, the rule that matches them, and where they sit
    Windows {
        #[arg(long)]
        json: bool,
    },
    /// Move windows to their configured screen
    Apply {
        /// Say what would happen, change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Record where windows are right now as their home screen
    Save {
        /// Also add rules for windows that have none yet
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        add_new: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Watch for screen changes and keep windows where they belong
    Daemon {
        /// Do not record windows the user moves by hand
        #[arg(long)]
        no_autosave: bool,
        /// Do not place newly opened windows
        #[arg(long)]
        no_place_new: bool,
    },
    /// Install and enable the GNOME Shell bridge extension
    InstallExtension {
        /// Write the files but do not enable the extension
        #[arg(long)]
        no_enable: bool,
    },
}

struct Paths {
    config: PathBuf,
    cache: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths {
        config: cli
            .config
            .clone()
            .unwrap_or_else(config::default_config_path),
        cache: cli.cache.clone().unwrap_or_else(config::default_cache_path),
    };

    match cli.command {
        Command::InstallExtension { no_enable } => install_extension(no_enable),
        Command::Init { force } => cmd_init(&paths, force).await,
        Command::Screens { json } => cmd_screens(&paths, json).await,
        Command::Windows { json } => cmd_windows(&paths, json).await,
        Command::Apply { dry_run } => cmd_apply(&paths, dry_run).await,
        Command::Save { add_new, dry_run } => cmd_save(&paths, add_new, dry_run).await,
        Command::Daemon {
            no_autosave,
            no_place_new,
        } => daemon::run(&paths.config, &paths.cache, no_autosave, no_place_new).await,
    }
}

// ------------------------------------------------------------------ commands

async fn cmd_init(paths: &Paths, force: bool) -> Result<()> {
    if paths.config.exists() && !force {
        anyhow::bail!(
            "{} already exists (use --force to overwrite)",
            paths.config.display()
        );
    }

    let conn = Connection::session().await?;
    let session = Session::connect(&conn).await?;
    let screens = session.screens().await?;
    let windows = session.windows().await?;

    let mut cfg = Config {
        comment: Some(serde_json::json!([
        "winhome — windows are sent to the screen named here.",
        "Screen names are yours; list one alias per place you work (home, office…).",
        "An alias matches a monitor by EDID id, model, connector, or @primary/@builtin/@1.",
            "A window rule matches on its name (app name or WM class); add a \"match\" block to be picky.",
        ])),
        ..Default::default()
    };

    let names = suggest_screen_names(&screens);
    for (i, screen) in screens.iter().enumerate() {
        let mut aliases = vec![screen.id.clone()];
        if !screen.display_name.trim().is_empty() && screen.display_name != screen.id {
            aliases.push(screen.display_name.clone());
        }
        if screen.builtin {
            aliases.push("@builtin".to_string());
        }
        cfg.screens.insert(names[i].clone(), Aliases::Many(aliases));
    }

    let map = resolve_screens(&cfg, &screens, &Cache::default());
    let mut seen: Vec<String> = Vec::new();
    for w in windows.iter().filter(|w| w.is_placeable()) {
        let name = w.friendly_name();
        if seen.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let Some(screen) = screen_name_of(w.monitor, &screens, &map) else {
            continue;
        };
        seen.push(name.clone());
        cfg.windows.push(WindowRule {
            window: name,
            screen,
            matcher: None,
            disabled: false,
            extra: Default::default(),
        });
    }

    cfg.save(&paths.config)?;
    println!("wrote {}", paths.config.display());
    println!(
        "  {} screen(s), {} window rule(s) — edit it, it is meant to be read",
        cfg.screens.len(),
        cfg.windows.len()
    );
    Ok(())
}

async fn cmd_screens(paths: &Paths, json: bool) -> Result<()> {
    let conn = Connection::session().await?;
    let session = Session::connect(&conn).await?;
    let screens = session.screens().await?;
    let cfg = Config::load_or_default(&paths.config)?;
    let mut cache = Cache::load_or_default(&paths.cache);
    let map = resolve_screens(&cfg, &screens, &cache);

    if json {
        println!("{}", serde_json::to_string_pretty(&screens)?);
        return Ok(());
    }

    let mut rows = vec![[
        "NAME".to_string(),
        "MON".to_string(),
        "CONNECTOR".to_string(),
        "SCREEN".to_string(),
        "ID".to_string(),
        "POSITION".to_string(),
    ]];
    for (i, s) in screens.iter().enumerate() {
        let name = map
            .iter()
            .find(|(_, idx)| **idx == i)
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| "—".into());
        rows.push([
            name,
            s.monitor_index.map(|m| m.to_string()).unwrap_or("?".into()),
            s.connector.clone(),
            s.label(),
            s.id.clone(),
            format!(
                "{},{} @{:.2}{}{}",
                s.x,
                s.y,
                s.scale,
                if s.primary { " primary" } else { "" },
                if s.builtin { " builtin" } else { "" }
            ),
        ]);
    }
    print_table(&rows);

    let unnamed: Vec<&str> = cfg
        .screens
        .keys()
        .filter(|n| !map.contains_key(*n))
        .map(|s| s.as_str())
        .collect();
    if !unnamed.is_empty() {
        println!("\nconfigured but not connected: {}", unnamed.join(", "));
    }

    cache.remember(&screens, &resolved_ids(&screens, &map));
    cache.save(&paths.cache)?;
    Ok(())
}

async fn cmd_windows(paths: &Paths, json: bool) -> Result<()> {
    let conn = Connection::session().await?;
    let session = Session::connect(&conn).await?;
    let screens = session.screens().await?;
    let windows = session.windows().await?;
    let cfg = Config::load_or_default(&paths.config)?;
    let cache = Cache::load_or_default(&paths.cache);
    let map = resolve_screens(&cfg, &screens, &cache);

    if json {
        println!("{}", serde_json::to_string_pretty(&windows)?);
        return Ok(());
    }

    let mut rows = vec![[
        "RULE".to_string(),
        "ON".to_string(),
        "WANTS".to_string(),
        "CLASS".to_string(),
        "TITLE".to_string(),
    ]];
    for w in windows.iter().filter(|w| w.is_placeable()) {
        let on = screen_name_of(w.monitor, &screens, &map)
            .unwrap_or_else(|| format!("monitor {}", w.monitor));
        let (rule, wants) = match plan(&cfg, w, &screens, &map) {
            Placement::Ok { rule, screen } => (rule.to_string(), screen),
            Placement::Move { rule, screen, .. } => (rule.to_string(), format!("{screen} ←")),
            Placement::ScreenMissing { rule, screen } => {
                (rule.to_string(), format!("{screen} (absent)"))
            }
            Placement::Unassigned => ("—".to_string(), "—".to_string()),
        };
        rows.push([rule, on, wants, w.wm_class.clone(), w.short_title()]);
    }
    print_table(&rows);
    Ok(())
}

async fn cmd_apply(paths: &Paths, dry_run: bool) -> Result<()> {
    let conn = Connection::session().await?;
    let session = Session::connect(&conn).await?;
    let cfg = Config::load(&paths.config).with_context(|| {
        format!(
            "no usable config at {} — run `winhome init` first",
            paths.config.display()
        )
    })?;
    let mut cache = Cache::load_or_default(&paths.cache);

    let report = daemon::apply_once(&session, &cfg, &mut cache, dry_run).await?;
    cache.save(&paths.cache)?;

    for line in &report.lines {
        println!("{line}");
    }
    if report.lines.is_empty() {
        println!("everything is already where it belongs");
    }
    Ok(())
}

async fn cmd_save(paths: &Paths, add_new: bool, dry_run: bool) -> Result<()> {
    let conn = Connection::session().await?;
    let session = Session::connect(&conn).await?;
    let screens = session.screens().await?;
    let windows = session.windows().await?;
    let mut cfg = Config::load_or_default(&paths.config)?;
    let mut cache = Cache::load_or_default(&paths.cache);
    let map = resolve_screens(&cfg, &screens, &cache);

    let mut changes: Vec<String> = Vec::new();
    let mut claimed_rules: IndexMap<usize, String> = IndexMap::new();

    for w in windows.iter().filter(|w| w.is_placeable()) {
        if cfg.is_ignored(w) {
            continue;
        }
        let Some(current) = screen_name_of(w.monitor, &screens, &map) else {
            continue; // window sits on a screen this config does not name
        };

        match cfg.rule_for(w) {
            Some((i, rule)) => {
                if let Some(other) = claimed_rules.get(&i) {
                    if other != &current {
                        changes.push(format!(
                            "  ! \"{}\" matches windows on both {other} and {current}; \
                             add a \"match\": {{\"title\": \"…\"}} to split them",
                            rule.window
                        ));
                    }
                    continue;
                }
                claimed_rules.insert(i, current.clone());
                if rule.screen != current {
                    changes.push(format!(
                        "  ~ {} : {} -> {current}",
                        rule.window, rule.screen
                    ));
                    cfg.windows[i].screen = current;
                }
            }
            None if add_new => {
                let (name, matcher) = new_rule_identity(&cfg, w);
                changes.push(format!("  + {name} -> {current}"));
                cfg.windows.push(WindowRule {
                    window: name,
                    screen: current,
                    matcher,
                    disabled: false,
                    extra: Default::default(),
                });
            }
            None => {}
        }
    }

    if changes.is_empty() {
        println!("nothing to save");
        return Ok(());
    }
    for c in &changes {
        println!("{c}");
    }
    if dry_run {
        println!("(dry run, {} left untouched)", paths.config.display());
    } else {
        cfg.save(&paths.config)?;
        cache.remember(&screens, &resolved_ids(&screens, &map));
        cache.save(&paths.cache)?;
        println!("saved to {}", paths.config.display());
    }
    Ok(())
}

/// Pick a human name for a window that has no rule yet, disambiguating with an
/// explicit matcher only when the obvious name is already taken.
pub fn new_rule_identity(cfg: &Config, w: &ShellWindow) -> (String, Option<Match>) {
    let base = w.friendly_name();
    let taken = cfg
        .windows
        .iter()
        .any(|r| r.window.eq_ignore_ascii_case(&base));
    if !taken {
        return (base, None);
    }

    let title = w.short_title();
    let name = if title.is_empty() {
        format!("{base} ({})", w.id)
    } else {
        format!("{base} · {title}")
    };
    let matcher = Match {
        class: (!w.wm_class.is_empty()).then(|| w.wm_class.clone()),
        title: (!w.title.is_empty()).then(|| w.title.clone()),
        ..Default::default()
    };
    (name, Some(matcher))
}

fn suggest_screen_names(screens: &[Screen]) -> Vec<String> {
    let n = screens.len();
    let positional: Vec<String> = match n {
        0 => vec![],
        1 => vec!["main".into()],
        2 => vec!["left".into(), "right".into()],
        3 => vec!["left".into(), "middle".into(), "right".into()],
        _ => (1..=n).map(|i| format!("screen-{i}")).collect(),
    };

    let mut names = positional;
    // Screens sort left to right already; a builtin panel is better called
    // "laptop" than by its position.
    if !names.iter().any(|s| s == "laptop") {
        if let Some(i) = screens.iter().position(|s| s.builtin) {
            if n > 1 {
                names[i] = "laptop".into();
            }
        }
    }
    names
}

// ------------------------------------------------------------------- plumbing

fn install_extension(no_enable: bool) -> Result<()> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let dir = PathBuf::from(home)
        .join(".local/share/gnome-shell/extensions")
        .join(EXTENSION_UUID);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(dir.join("extension.js"), EXTENSION_JS)?;
    std::fs::write(dir.join("metadata.json"), EXTENSION_METADATA)?;
    println!("installed {}", dir.display());

    if no_enable {
        return Ok(());
    }
    let status = std::process::Command::new("gnome-extensions")
        .args(["enable", EXTENSION_UUID])
        .status();
    match status {
        Ok(s) if s.success() => println!("enabled {EXTENSION_UUID}"),
        _ => println!(
            "could not enable automatically; run: gnome-extensions enable {EXTENSION_UUID}"
        ),
    }
    println!(
        "if `winhome screens` still cannot reach the bridge, log out and back in\n\
         (Wayland cannot restart gnome-shell in place)"
    );
    Ok(())
}

fn print_table<const N: usize>(rows: &[[String; N]]) {
    if rows.is_empty() {
        return;
    }
    let mut widths = [0usize; N];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    for row in rows {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i + 1 == N {
                line.push_str(cell);
            } else {
                let pad = widths[i] - cell.chars().count();
                line.push_str(cell);
                line.push_str(&" ".repeat(pad + 2));
            }
        }
        println!("{}", line.trim_end());
    }
}
