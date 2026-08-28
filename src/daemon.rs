//! Long-running mode: restore on hotplug, place new windows, and learn from
//! windows the user moves by hand.

use anyhow::{Context, Result};
use futures_util::StreamExt;
use indexmap::IndexMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use zbus::Connection;

use crate::cache::Cache;
use crate::config::{Config, WindowRule};
use crate::resolve::{plan, resolve_screens, resolved_ids, screen_name_of, Placement};
use crate::shell::Session;

/// After we move windows ourselves, ignore the resulting churn.
const SELF_MOVE_QUIET: Duration = Duration::from_millis(2500);
/// After a hotplug, the compositor shuffles windows on its own; never learn
/// from that.
const LAYOUT_QUIET: Duration = Duration::from_secs(10);
/// Coalesce bursts of hand-moves before touching the config.
const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(900);

pub struct Report {
    pub lines: Vec<String>,
    pub moved: usize,
}

pub async fn apply_once(
    session: &Session,
    cfg: &Config,
    cache: &mut Cache,
    dry_run: bool,
) -> Result<Report> {
    let screens = session.screens().await?;
    let windows = session.windows().await?;
    let map = resolve_screens(cfg, &screens, cache);
    cache.remember(&screens, &resolved_ids(&screens, &map));

    let mut lines = Vec::new();
    let mut moved = 0;
    let mut missing: Vec<String> = Vec::new();

    for w in windows.iter().filter(|w| w.is_placeable()) {
        match plan(cfg, w, &screens, &map) {
            Placement::Move {
                rule,
                screen,
                monitor,
            } => {
                let from = screen_name_of(w.monitor, &screens, &map)
                    .unwrap_or_else(|| format!("monitor {}", w.monitor));
                if dry_run {
                    lines.push(format!("would move {rule}: {from} -> {screen}"));
                } else if session.move_window(&w.id, monitor).await? {
                    lines.push(format!("moved {rule}: {from} -> {screen}"));
                    moved += 1;
                } else {
                    lines.push(format!("could not move {rule} to {screen}"));
                }
            }
            Placement::ScreenMissing { rule, screen } => {
                let note = format!("{rule} wants \"{screen}\", which is not connected");
                if !missing.contains(&note) {
                    missing.push(note);
                }
            }
            Placement::Ok { .. } | Placement::Unassigned => {}
        }
    }
    lines.extend(missing);
    Ok(Report { lines, moved })
}

enum Event {
    Monitors,
    Window { id: String, reason: String },
}

pub async fn run(
    config_path: &Path,
    cache_path: &Path,
    no_autosave: bool,
    no_place_new: bool,
) -> Result<()> {
    let conn = Connection::session().await?;
    let session = Session::connect(&conn).await?;
    let config_path = config_path.to_path_buf();
    let cache_path = cache_path.to_path_buf();

    Config::load(&config_path).with_context(|| {
        format!(
            "no usable config at {} — run `winhome init` first",
            config_path.display()
        )
    })?;

    let (tx, mut rx) = mpsc::channel::<Event>(64);

    {
        let tx = tx.clone();
        let mut stream = session.display.receive_monitors_changed().await?;
        tokio::spawn(async move {
            while stream.next().await.is_some() {
                let _ = tx.send(Event::Monitors).await;
            }
        });
    }
    {
        let tx = tx.clone();
        let mut stream = session.bridge.receive_window_changed().await?;
        tokio::spawn(async move {
            while let Some(sig) = stream.next().await {
                if let Ok(args) = sig.args() {
                    let _ = tx
                        .send(Event::Window {
                            id: args.id.clone(),
                            reason: args.reason.clone(),
                        })
                        .await;
                }
            }
        });
    }

    println!("winhome daemon: watching screens and windows");
    let mut state = State {
        config_path,
        cache_path,
        no_autosave,
        no_place_new,
        apply_at: None,
        save_at: None,
        pending_saves: IndexMap::new(),
        quiet_until: Instant::now(),
        layout_quiet_until: Instant::now(),
    };

    let mut ticker = tokio::time::interval(Duration::from_millis(200));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("\nwinhome daemon: stopping");
                return Ok(());
            }
            Some(event) = rx.recv() => state.on_event(event),
            _ = ticker.tick() => state.tick(&session).await?,
        }
    }
}

struct State {
    config_path: PathBuf,
    cache_path: PathBuf,
    no_autosave: bool,
    no_place_new: bool,
    apply_at: Option<Instant>,
    save_at: Option<Instant>,
    /// window id -> why it is queued
    pending_saves: IndexMap<String, ()>,
    quiet_until: Instant,
    layout_quiet_until: Instant,
}

impl State {
    fn settle(&self) -> Duration {
        Config::load_or_default(&self.config_path)
            .map(|c| Duration::from_millis(c.options.settle_ms))
            .unwrap_or(Duration::from_millis(1500))
    }

    fn on_event(&mut self, event: Event) {
        let now = Instant::now();
        match event {
            Event::Monitors => {
                self.layout_quiet_until = now + LAYOUT_QUIET;
                self.pending_saves.clear();
                self.save_at = None;
                self.apply_at = Some(now + self.settle());
            }
            Event::Window { id, reason } => match reason.as_str() {
                "new" if !self.no_place_new => {
                    self.apply_at = Some(now + Duration::from_millis(400));
                }
                "user" => {
                    if self.no_autosave || now < self.quiet_until || now < self.layout_quiet_until {
                        return;
                    }
                    self.pending_saves.insert(id, ());
                    self.save_at = Some(now + AUTOSAVE_DEBOUNCE);
                }
                _ => {}
            },
        }
    }

    async fn tick(&mut self, session: &Session) -> Result<()> {
        let now = Instant::now();

        if matches!(self.apply_at, Some(t) if now >= t) {
            self.apply_at = None;
            if let Err(e) = self.do_apply(session).await {
                eprintln!("winhome: apply failed: {e:#}");
            }
        }

        if matches!(self.save_at, Some(t) if now >= t) {
            self.save_at = None;
            let ids: Vec<String> = self.pending_saves.keys().cloned().collect();
            self.pending_saves.clear();
            if let Err(e) = self.do_autosave(session, &ids).await {
                eprintln!("winhome: autosave failed: {e:#}");
            }
        }
        Ok(())
    }

    async fn do_apply(&mut self, session: &Session) -> Result<()> {
        let cfg = Config::load(&self.config_path)?;
        let mut cache = Cache::load_or_default(&self.cache_path);
        let report = apply_once(session, &cfg, &mut cache, false).await?;
        cache.save(&self.cache_path)?;
        if report.moved > 0 {
            self.quiet_until = Instant::now() + SELF_MOVE_QUIET;
        }
        for line in report.lines {
            println!("{line}");
        }
        Ok(())
    }

    async fn do_autosave(&mut self, session: &Session, ids: &[String]) -> Result<()> {
        let screens = session.screens().await?;
        let windows = session.windows().await?;
        let mut cfg = Config::load(&self.config_path)?;
        let cache = Cache::load_or_default(&self.cache_path);
        let map = resolve_screens(&cfg, &screens, &cache);

        let mut dirty = false;
        for id in ids {
            let Some(w) = windows.iter().find(|w| &w.id == id) else {
                continue;
            };
            if !w.is_placeable() || cfg.is_ignored(w) {
                continue;
            }
            let Some(current) = screen_name_of(w.monitor, &screens, &map) else {
                continue;
            };

            match cfg.rule_for(w) {
                Some((i, rule)) => {
                    if rule.screen != current {
                        println!("learned {} -> {current}", rule.window);
                        cfg.windows[i].screen = current;
                        dirty = true;
                    }
                }
                None => {
                    let (name, matcher) = crate::new_rule_identity(&cfg, w);
                    println!("learned {name} -> {current}");
                    cfg.windows.push(WindowRule {
                        window: name,
                        screen: current,
                        matcher,
                        disabled: false,
                        extra: Default::default(),
                    });
                    dirty = true;
                }
            }
        }

        if dirty {
            cfg.save(&self.config_path)?;
        }
        Ok(())
    }
}
