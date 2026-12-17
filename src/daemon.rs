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
use crate::resolve::{plan_with_claims, resolve_screens, resolved_ids, screen_name_of, Placement};
use crate::screen_control::{self, RestoreOutcome};
use crate::shell::Session;

/// After we move windows ourselves, ignore the resulting churn.
const SELF_MOVE_QUIET: Duration = Duration::from_millis(2500);
/// After a hotplug, the compositor shuffles windows on its own; never learn
/// from that.
const LAYOUT_QUIET: Duration = Duration::from_secs(10);
/// Coalesce bursts of hand-moves before touching the config.
const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(900);
/// DDC/CI often does not answer for a few seconds after a plug: retry.
const SCREEN_RESTORE_RETRY: Duration = Duration::from_secs(3);
const SCREEN_RESTORE_ATTEMPTS: u32 = 5;

pub struct Report {
    pub lines: Vec<String>,
    pub moved: usize,
}

/// Which windows an apply may touch.
pub enum ApplyScope<'a> {
    /// Every window: after a screen change, or when asked to.
    All,
    /// Only these windows, e.g. ones that just opened. Others keep whatever
    /// spot the user gave them since.
    Only(&'a [String]),
}

pub async fn apply_once(
    session: &Session,
    cfg: &Config,
    cache: &mut Cache,
    dry_run: bool,
) -> Result<Report> {
    apply_scoped(session, cfg, cache, dry_run, ApplyScope::All).await
}

pub async fn apply_scoped(
    session: &Session,
    cfg: &Config,
    cache: &mut Cache,
    dry_run: bool,
    scope: ApplyScope<'_>,
) -> Result<Report> {
    let screens = session.screens().await?;
    let windows = session.windows().await?;
    let map = resolve_screens(cfg, &screens, cache);
    cache.remember(&screens, &resolved_ids(&screens, &map));
    let live_window_ids: Vec<String> = windows.iter().map(|window| window.id.clone()).collect();
    cache.prune_launched(&live_window_ids);

    let mut lines = Vec::new();
    let mut moved = 0;
    let mut missing: Vec<String> = Vec::new();

    let in_scope = |window_id: &String| match scope {
        ApplyScope::All => true,
        ApplyScope::Only(window_ids) => window_ids.contains(window_id),
    };

    for w in windows.iter().filter(|w| w.is_placeable() && in_scope(&w.id)) {
        match plan_with_claims(cfg, w, &screens, &map, &cache.launched) {
            Placement::Move {
                rule,
                screen,
                monitor,
                place,
                changes_screen,
            } => {
                let from = screen_name_of(w.monitor, &screens, &map)
                    .unwrap_or_else(|| format!("monitor {}", w.monitor));
                let what = match (changes_screen, &place) {
                    (true, Some(_)) => format!("{from} -> {screen}, placed"),
                    (true, None) => format!("{from} -> {screen}"),
                    (false, _) => format!("placed on {screen}"),
                };
                if dry_run {
                    lines.push(format!("would move {rule}: {what}"));
                    continue;
                }
                let done = match &place {
                    Some(rect) => session.place_window(&w.id, monitor, rect).await?,
                    None => session.move_window(&w.id, monitor).await?,
                };
                if done {
                    lines.push(format!("moved {rule}: {what}"));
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
        apply_all: false,
        new_window_ids: Vec::new(),
        save_at: None,
        pending_saves: IndexMap::new(),
        quiet_until: Instant::now(),
        layout_quiet_until: Instant::now(),
        known_screen_ids: None,
        screens_to_restore: Vec::new(),
        restore_at: None,
        restore_attempts: 0,
    };

    state.note_screens(&session).await;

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
    /// A screen change asked for a full apply; otherwise only new windows.
    apply_all: bool,
    new_window_ids: Vec<String>,
    save_at: Option<Instant>,
    /// window id -> why it is queued
    pending_saves: IndexMap<String, ()>,
    quiet_until: Instant,
    layout_quiet_until: Instant,
    /// Screens seen at the last full apply; `None` until the first one, so
    /// that starting the daemon (logging in) restores every screen once.
    known_screen_ids: Option<Vec<String>>,
    /// Newly connected screens whose brightness and contrast are still due.
    screens_to_restore: Vec<String>,
    restore_at: Option<Instant>,
    restore_attempts: u32,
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
                self.apply_all = true;
                self.apply_at = Some(now + self.settle());
            }
            Event::Window { id, reason } => match reason.as_str() {
                "new" if !self.no_place_new => {
                    if !self.new_window_ids.contains(&id) {
                        self.new_window_ids.push(id);
                    }
                    if self.apply_at.is_none() {
                        self.apply_at = Some(now + Duration::from_millis(400));
                    }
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

        if matches!(self.restore_at, Some(t) if now >= t) {
            self.restore_at = None;
            if let Err(e) = self.do_restore_screens(session).await {
                eprintln!("winhome: restoring screen settings failed: {e:#}");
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
        let new_window_ids = std::mem::take(&mut self.new_window_ids);
        let full = std::mem::take(&mut self.apply_all);
        if full || self.known_screen_ids.is_none() {
            self.note_screens(session).await;
        }
        let scope = if full {
            ApplyScope::All
        } else {
            ApplyScope::Only(&new_window_ids)
        };
        let report = apply_scoped(session, &cfg, &mut cache, false, scope).await?;
        cache.save(&self.cache_path)?;
        if report.moved > 0 {
            self.quiet_until = Instant::now() + SELF_MOVE_QUIET;
        }
        for line in report.lines {
            println!("{line}");
        }
        Ok(())
    }

    /// Queue brightness and contrast for screens that were not there before.
    async fn note_screens(&mut self, session: &Session) {
        let Ok(screens) = session.screens_without_indices().await else {
            return;
        };
        let ids: Vec<String> = screens.iter().map(|s| s.id.clone()).collect();
        let new: Vec<String> = match &self.known_screen_ids {
            None => ids.clone(),
            Some(known) => ids.iter().filter(|id| !known.contains(id)).cloned().collect(),
        };
        self.screens_to_restore.retain(|id| ids.contains(id));
        for id in new {
            if !self.screens_to_restore.contains(&id) {
                self.screens_to_restore.push(id);
            }
        }
        self.known_screen_ids = Some(ids);
        if !self.screens_to_restore.is_empty() {
            self.restore_attempts = 0;
            self.restore_at = Some(Instant::now());
        }
    }

    async fn do_restore_screens(&mut self, session: &Session) -> Result<()> {
        let cfg = Config::load(&self.config_path)?;
        if cfg.screen_settings.is_empty() {
            self.screens_to_restore.clear();
            return Ok(());
        }
        let cache = Cache::load_or_default(&self.cache_path);
        let screens = session.screens_without_indices().await?;
        let map = resolve_screens(&cfg, &screens, &cache);
        let outcomes =
            screen_control::restore(session, &cfg, &screens, &map, &self.screens_to_restore).await;
        self.restore_attempts += 1;
        let last_try = self.restore_attempts >= SCREEN_RESTORE_ATTEMPTS;
        let mut retry = Vec::new();
        for (id, outcome) in outcomes {
            match outcome {
                RestoreOutcome::Done(line) => println!("screen settings: {line}"),
                RestoreOutcome::NotReady(line) | RestoreOutcome::Failed(line) if last_try => {
                    eprintln!("winhome: gave up on screen settings: {line}")
                }
                RestoreOutcome::NotReady(_) | RestoreOutcome::Failed(_) => retry.push(id),
            }
        }
        self.screens_to_restore = retry;
        if !self.screens_to_restore.is_empty() {
            self.restore_at = Some(Instant::now() + SCREEN_RESTORE_RETRY);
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

            match cfg.rule_for_with_claims(w, &cache.launched) {
                // A rule without a home screen stays that way: dragging the
                // window around is not a request to pin it.
                Some((_, rule)) if rule.screen.is_none() => {}
                Some((i, rule)) => {
                    if rule.screen.as_deref() != Some(current.as_str()) {
                        println!("learned {} -> {current}", rule.window);
                        cfg.windows[i].screen = Some(current);
                        dirty = true;
                    }
                }
                None => {
                    let (name, matcher) = crate::new_rule_identity(&cfg, w);
                    println!("learned {name} -> {current}");
                    cfg.windows.push(WindowRule {
                        window: name,
                        screen: Some(current),
                        matcher,
                        ..Default::default()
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
