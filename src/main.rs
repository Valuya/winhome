use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use indexmap::IndexMap;
use std::path::PathBuf;
use zbus::Connection;

use winhome::cache::Cache;
use winhome::config;
use winhome::config::{Aliases, Config, WindowRule};
use winhome::focus::FocusOutcome;
use winhome::resolve::{plan, resolve_screens, resolved_ids, screen_name_of, Placement};
use winhome::shell::{Screen, Session};
use winhome::{daemon, new_rule_identity, EXTENSION_UUID};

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
    /// Bring a rule's window to the front, or start the app if it has none
    Focus {
        /// Rule name, as in the "window" field
        rule: String,
    },
    /// Record where a rule's window is now (screen and spot) as its home
    Capture {
        rule: String,
    },
    /// Install the keyboard shortcuts from the config into GNOME
    Shortcuts,
    /// Brightness and contrast restored when a screen is plugged in
    #[command(subcommand)]
    ScreenSettings(ScreenSettingsCommand),
    /// Show whether the shell extension and the daemon are running
    Status,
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
        Command::Focus { rule } => cmd_focus(&paths, &rule).await,
        Command::Capture { rule } => cmd_capture(&paths, &rule).await,
        Command::Shortcuts => cmd_shortcuts(&paths),
        Command::ScreenSettings(sub) => cmd_screen_settings(&paths, sub).await,
        Command::Status => cmd_status().await,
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
            screen: Some(screen),
            ..Default::default()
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
                if rule.screen.is_some() && rule.screen.as_deref() != Some(current.as_str()) {
                    changes.push(format!(
                        "  ~ {} : {} -> {current}",
                        rule.window,
                        rule.screen.as_deref().unwrap_or_default()
                    ));
                    cfg.windows[i].screen = Some(current);
                }
            }
            None if add_new => {
                let (name, matcher) = new_rule_identity(&cfg, w);
                changes.push(format!("  + {name} -> {current}"));
                cfg.windows.push(WindowRule {
                    window: name,
                    screen: Some(current),
                    matcher,
                    ..Default::default()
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
    let installed = winhome::install_extension(!no_enable)?;
    println!("installed {}", installed.directory.display());
    match installed.enabled {
        None => return Ok(()),
        Some(true) => println!("enabled {EXTENSION_UUID}"),
        Some(false) => println!(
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

// ------------------------------------------------------------ newer commands

async fn cmd_focus(paths: &Paths, rule_name: &str) -> Result<()> {
    let connection = Connection::session().await?;
    let session = Session::connect(&connection).await?;
    let config = Config::load(&paths.config)?;
    let mut cache = Cache::load_or_default(&paths.cache);
    let outcome = winhome::focus::focus(&session, &config, &mut cache, rule_name).await;
    cache.save(&paths.cache)?;
    match outcome? {
        FocusOutcome::Focused { title } => println!("focused {title}"),
        FocusOutcome::Launched { command, title } => match title {
            Some(title) => println!("started {command}: {title}"),
            None => println!("started {command} (no window seen yet)"),
        },
    }
    Ok(())
}

async fn cmd_capture(paths: &Paths, rule_name: &str) -> Result<()> {
    let connection = Connection::session().await?;
    let session = Session::connect(&connection).await?;
    let mut config = Config::load(&paths.config)?;
    let cache = Cache::load_or_default(&paths.cache);
    let captured = winhome::capture::capture(&session, &mut config, &cache, rule_name).await?;
    config.save(&paths.config)?;
    println!(
        "{rule_name}: {} · {}",
        captured.screen.as_deref().unwrap_or("(unnamed screen)"),
        captured
            .place
            .map(|place| place.label())
            .unwrap_or_else(|| "(spot unknown)".into())
    );
    Ok(())
}

fn cmd_shortcuts(paths: &Paths) -> Result<()> {
    let config = Config::load(&paths.config)?;
    let installed = winhome::shortcuts::sync(&config)?;
    if installed.is_empty() {
        println!("no shortcuts in the config; winhome's GNOME shortcuts cleared");
    }
    for shortcut in installed {
        println!("{}  ->  winhome focus \"{}\"", shortcut.binding, shortcut.rule);
    }
    Ok(())
}

async fn cmd_status() -> Result<()> {
    let connection = Connection::session().await?;
    let session = Session::connect(&connection).await?;
    match session.bridge_version().await {
        Ok(version) if version >= winhome::WANTED_BRIDGE_VERSION => {
            println!("extension: loaded, version {version}")
        }
        Ok(version) => println!(
            "extension: loaded version {version} is older than {}; log out and back in",
            winhome::WANTED_BRIDGE_VERSION
        ),
        Err(_) => println!("extension: not loaded (install it, then log out and back in)"),
    }
    let daemon = std::process::Command::new("systemctl")
        .args(["--user", "is-active", "winhome.service"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".into());
    println!("daemon: {daemon}");
    Ok(())
}

#[derive(Subcommand)]
enum ScreenSettingsCommand {
    /// Show what each connected screen is set to now and what it gets on plug-in
    Show,
    /// Keep the current brightness (and contrast) of these screens for next time
    Save {
        /// Screen names from the config; all connected named screens if none
        screens: Vec<String>,
    },
    /// Choose what a screen is set to when plugged in, and set it now
    Set {
        screen: String,
        /// Percent, 0 to 100
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        brightness: Option<u8>,
        /// Percent, 0 to 100 (external screens only)
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        contrast: Option<u8>,
    },
    /// Set connected screens to their saved settings now
    Apply {
        /// Screen names; all connected screens if none
        screens: Vec<String>,
    },
    /// Stop restoring settings for a screen
    Forget { screen: String },
}

async fn cmd_screen_settings(paths: &Paths, command: ScreenSettingsCommand) -> Result<()> {
    use winhome::screen_control::{self, RestoreOutcome};

    let conn = Connection::session().await?;
    let session = Session::connect(&conn).await?;
    let screens = session.screens_without_indices().await?;
    let mut cfg = Config::load_or_default(&paths.config)?;
    let cache = Cache::load_or_default(&paths.cache);
    let map = resolve_screens(&cfg, &screens, &cache);
    let ddc = if screens.iter().any(|s| !s.builtin) && screen_control::ddcutil_available() {
        // Not fatal: the laptop panel does not need DDC/CI.
        tokio::task::spawn_blocking(screen_control::detect_ddc_displays)
            .await?
            .unwrap_or_else(|e| {
                eprintln!("{e:#}");
                Vec::new()
            })
    } else {
        Vec::new()
    };
    let connected = |name: &str| -> Result<&Screen> {
        let index = map.get(name).with_context(|| {
            let known = cfg.screens.contains_key(name);
            if known {
                format!("screen {name:?} is not connected")
            } else {
                format!("no screen called {name:?} in the config (see `winhome screens`)")
            }
        })?;
        Ok(&screens[*index])
    };
    let names_or_all = |names: Vec<String>| -> Vec<String> {
        if names.is_empty() {
            map.keys().cloned().collect()
        } else {
            names
        }
    };

    match command {
        ScreenSettingsCommand::Show => {
            println!("{:<10} {:<10} {:<22} {:<22}", "NAME", "CONNECTOR", "NOW", "ON PLUG-IN");
            for screen in &screens {
                let name = map
                    .iter()
                    .find(|(_, &i)| screens[i].id == screen.id)
                    .map(|(n, _)| n.clone());
                let now = match screen_control::control_for(screen, &ddc) {
                    None => "no DDC/CI".to_string(),
                    Some(control) => match screen_control::read(&session, &control).await {
                        Ok(current) => screen_control::describe(&current.settings),
                        Err(e) => format!("error: {e:#}"),
                    },
                };
                let saved = name
                    .as_ref()
                    .and_then(|n| cfg.screen_settings.get(n))
                    .map(screen_control::describe)
                    .unwrap_or_else(|| "-".into());
                println!(
                    "{:<10} {:<10} {:<22} {:<22}",
                    name.as_deref().unwrap_or("-"),
                    screen.connector,
                    now,
                    saved
                );
            }
        }
        ScreenSettingsCommand::Save { screens: names } => {
            for name in names_or_all(names) {
                let screen = connected(&name)?;
                let control = screen_control::control_for(screen, &ddc)
                    .with_context(|| format!("{name} does not answer DDC/CI"))?;
                let current = screen_control::read(&session, &control).await?;
                println!("{name}: {}", screen_control::describe(&current.settings));
                cfg.screen_settings.insert(name, current.settings);
            }
            cfg.save(&paths.config)?;
        }
        ScreenSettingsCommand::Set {
            screen: name,
            brightness,
            contrast,
        } => {
            if brightness.is_none() && contrast.is_none() {
                anyhow::bail!("give --brightness and/or --contrast");
            }
            if !cfg.screens.contains_key(&name) {
                anyhow::bail!("no screen called {name:?} in the config (see `winhome screens`)");
            }
            let entry = cfg.screen_settings.entry(name.clone()).or_default();
            if brightness.is_some() {
                entry.brightness = brightness;
            }
            if contrast.is_some() {
                entry.contrast = contrast;
            }
            let wanted = *entry;
            cfg.save(&paths.config)?;
            println!("{name}: {} on plug-in", screen_control::describe(&wanted));
            if let Ok(screen) = connected(&name) {
                if let Some(control) = screen_control::control_for(screen, &ddc) {
                    screen_control::write(&session, &control, &wanted).await?;
                    println!("{name}: set now");
                }
            }
        }
        ScreenSettingsCommand::Apply { screens: names } => {
            let ids: Vec<String> = names_or_all(names)
                .iter()
                .map(|n| connected(n).map(|s| s.id.clone()))
                .collect::<Result<_>>()?;
            let outcomes = screen_control::restore(&session, &cfg, &screens, &map, &ids).await;
            if outcomes.is_empty() {
                println!("no saved screen settings for the connected screens");
            }
            for (_, outcome) in outcomes {
                match outcome {
                    RestoreOutcome::Done(line) => println!("{line}"),
                    RestoreOutcome::NotReady(line) | RestoreOutcome::Failed(line) => {
                        eprintln!("{line}")
                    }
                }
            }
        }
        ScreenSettingsCommand::Forget { screen: name } => {
            if cfg.screen_settings.shift_remove(&name).is_some() {
                cfg.save(&paths.config)?;
                println!("{name}: no longer restored");
            } else {
                println!("{name}: had no saved settings");
            }
        }
    }
    Ok(())
}
