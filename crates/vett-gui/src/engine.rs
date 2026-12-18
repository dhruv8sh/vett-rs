//! Hosts the TUI's own state machine ([`vett_tui::app::App`]) so the window has every TUI
//! feature with the same behaviour: messages go through [`vett_tui::app::step`], effects run
//! on [`vett_tui::runtime::spawn_effect`] in a tokio runtime, and every answer wakes the UI.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use eframe::egui;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use vett_api::flow::ScriptReport;
use vett_client::{Client, TraceTap};
use vett_paths::Paths;
use vett_tui::app::{App, step};
use vett_tui::effect::Effect;
use vett_tui::msg::Msg;
use vett_tui::runtime::{self, Embed, Embedded, Options};
use vett_tui::script::{ScriptRunner, ScriptTick};

/// How often the app gets a tick (it drives refreshes and log polling).
pub const TICK: Duration = Duration::from_millis(250);

#[derive(Clone, Default)]
pub struct LaunchArgs {
    pub open: Option<String>,
    pub script: Option<PathBuf>,
    pub trace_out: Option<PathBuf>,
    pub script_result: Option<Arc<std::sync::Mutex<Option<ScriptReport>>>>,
}

pub struct Engine {
    pub app: App,
    client: Client,
    options: Arc<Options>,
    rt: tokio::runtime::Runtime,
    /// Answers from effects and the event stream (forwarded with a repaint).
    tx: UnboundedSender<Msg>,
    rx: UnboundedReceiver<Msg>,
    last_tick: Instant,
    /// Sessions launched from the app, to open in the window's terminal.
    pub sessions: std::sync::mpsc::Receiver<Embedded>,
    /// The app's state changed in a way that shows: its frame must be drawn again.
    pub dirty: bool,
    /// Active `--script` runner and shared result slot.
    pub script: Option<ScriptRunner>,
    pub script_result: Option<Arc<std::sync::Mutex<Option<ScriptReport>>>>,
    /// Whether cheap GitHub list counts were prefetched once status reported headroom.
    prefetched_forge: bool,
}

impl Engine {
    pub fn start_with(wake: egui::Context, launch: LaunchArgs) -> anyhow::Result<Self> {
        let paths = Paths::resolve().map_err(|e| anyhow::anyhow!("{e}"))?;
        let tap = TraceTap::default();
        if let Some(trace_path) = &launch.trace_out {
            tap.enable_jsonl(trace_path)
                .with_context(|| format!("cannot open trace file {}", trace_path.display()))?;
        }
        let client = crate::client(&paths).with_trace(tap);
        let (session_tx, sessions) = std::sync::mpsc::channel();
        let session_wake = wake.clone();
        let embed = Embed(Arc::new(move |e: Embedded| {
            let _ = session_tx.send(e);
            session_wake.request_repaint();
        }));
        let mut opts = options(&paths, embed);
        opts.tabs_file = Some(paths.tabs_file());
        opts.captures_dir = Some(paths.captures_dir());
        opts.open = launch.open;
        opts.script.clone_from(&launch.script);
        let options = Arc::new(opts);
        let script = match &launch.script {
            Some(path) => Some(ScriptRunner::load(path).map_err(|e| anyhow::anyhow!("{e}"))?),
            None => None,
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vett-gui-io")
            .enable_all()
            .build()
            .context("cannot start the tokio runtime")?;
        // Effects and the event stream send here; this task forwards to the UI and wakes it.
        let (inner_tx, mut inner_rx) = unbounded_channel::<Msg>();
        let (tx, rx) = unbounded_channel::<Msg>();
        let forward = tx.clone();
        rt.spawn(async move {
            while let Some(msg) = inner_rx.recv().await {
                if forward.send(msg).is_err() {
                    return;
                }
                wake.request_repaint();
            }
        });
        rt.spawn(runtime::sse_loop(client.clone(), inner_tx.clone()));
        let mut app = App::new(Instant::now(), jiff::Timestamp::now());
        runtime::configure_app(&mut app, &client, &options)?;
        let mut engine = Self {
            app,
            client,
            options,
            rt,
            tx: inner_tx,
            rx,
            last_tick: Instant::now(),
            sessions,
            dirty: true,
            script,
            script_result: launch.script_result,
            prefetched_forge: false,
        };
        let effects = engine.app.init();
        engine.run(effects);
        // Prefetch local worktree counts immediately; cheap GitHub lists wait until `status`
        // reports API headroom, and heavy GitHub views (`Milestones`, `IssueGraph`) stay lazy.
        let now = Instant::now();
        if engine
            .app
            .refresh
            .request(vett_tui::msg::Resource::Worktrees, now)
        {
            engine.run(vec![Effect::Fetch(vett_tui::msg::Resource::Worktrees)]);
        }
        let _ = tx; // the forwarder holds its own sender
        Ok(engine)
    }

    pub fn select_tab_index(&mut self, idx: usize) {
        self.app.select_tab_index(idx);
        self.dirty = true;
    }

    /// Feeds `msg` to the app and runs what it asks for.
    pub fn send(&mut self, msg: Msg) {
        let (effects, redraw) = step(&mut self.app, msg);
        self.dirty |= redraw;
        self.run(effects);
    }

    /// Presses `c` in the app, as the TUI's keyboard would.
    pub fn press(&mut self, c: char) {
        self.press_code(crossterm::event::KeyCode::Char(c));
    }

    pub fn press_code(&mut self, code: crossterm::event::KeyCode) {
        self.send(Msg::Key(crossterm::event::KeyEvent::new(
            code,
            crossterm::event::KeyModifiers::NONE,
        )));
    }

    /// Runs `effect` as if the app had asked for it.
    pub fn effect(&mut self, effect: Effect) {
        self.run(vec![effect]);
    }

    /// Delivers pending answers and a tick when one is due. Returns when the next tick is.
    pub fn pump(&mut self) -> Duration {
        while let Ok(msg) = self.rx.try_recv() {
            self.send(msg);
        }
        if let Some(mut runner) = self.script.take() {
            let cap_dir = self.app.captures_dir.clone();
            match runner.tick(&mut self.app, "gui-script", cap_dir.as_deref()) {
                ScriptTick::Continue(fx) => {
                    self.run(fx);
                    self.script = Some(runner);
                    self.dirty = true;
                }
                ScriptTick::Wait => {
                    self.script = Some(runner);
                }
                ScriptTick::Finished(report) => {
                    if let Some(slot) = &self.script_result {
                        *slot
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(report);
                    }
                    self.app.quit = true;
                }
            }
        }
        self.maybe_prefetch_forge();
        let since = self.last_tick.elapsed();
        if since >= TICK {
            self.last_tick = Instant::now();
            self.send(Msg::Tick {
                now: Instant::now(),
                wall: jiff::Timestamp::now(),
            });
            TICK
        } else {
            TICK.saturating_sub(since)
        }
    }

    fn maybe_prefetch_forge(&mut self) {
        if self.prefetched_forge {
            return;
        }
        let Some(status) = &self.app.data.status else {
            return;
        };
        self.prefetched_forge = true;
        let headroom = status
            .github
            .as_ref()
            .is_none_or(|g| !g.rest.low && !g.graphql.low);
        if !headroom {
            return;
        }
        let now = Instant::now();
        let prefetch: Vec<Effect> = [
            vett_tui::msg::Resource::MyPrs,
            vett_tui::msg::Resource::ReviewRequests,
        ]
        .into_iter()
        .filter(|&r| self.app.refresh.request(r, now))
        .map(Effect::Fetch)
        .collect();
        self.run(prefetch);
    }

    fn run(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                // The TUI hands the terminal to these; a window has none, so they run
                // detached and answer the same way. A terminal-only editor needs `apps.editor`
                // set to a graphical one (or a terminal wrapping it).
                Effect::Suspend { program, args, tag } => {
                    let tx = self.tx.clone();
                    self.rt.spawn(async move {
                        let result = runtime::run_interactive(&program, &args).await;
                        let _ = tx.send(Msg::Resumed { tag, result });
                    });
                }
                Effect::Edit {
                    initial,
                    suffix,
                    target,
                } => {
                    let (tx, client) = (self.tx.clone(), self.client.clone());
                    self.rt.spawn(async move {
                        let result = runtime::edit(&client, &initial, &suffix).await;
                        let _ = tx.send(Msg::Edited { target, result });
                    });
                }
                other => {
                    let fetch = self.app.prepare_fetch_for(&other);
                    let _guard = self.rt.enter();
                    runtime::spawn_effect(
                        self.client.clone(),
                        self.options.clone(),
                        fetch,
                        self.tx.clone(),
                        other,
                    );
                }
            }
        }
    }
}

/// Sessions open in the window (`embed`), with the launch settings `vett tui` reads from the config file: `[terminal] command` and
/// `[agents] claude` / `codex`. A missing or broken file means the defaults.
fn options(paths: &Paths, embed: Embed) -> Options {
    #[derive(serde::Deserialize, Default)]
    struct Config {
        #[serde(default)]
        terminal: Terminal,
        #[serde(default)]
        agents: Agents,
    }
    #[derive(serde::Deserialize, Default)]
    struct Terminal {
        command: Option<String>,
    }
    #[derive(serde::Deserialize, Default)]
    struct Agents {
        claude: Option<PathBuf>,
        codex: Option<PathBuf>,
    }
    let config: Config = std::fs::read_to_string(paths.config_file())
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default();
    Options {
        terminal: config.terminal.command,
        claude: config.agents.claude,
        codex: config.agents.codex,
        launchers: paths.data_dir.join("launchers"),
        embed: Some(embed),
        tabs_file: None,
        captures_dir: None,
        open: None,
        script: None,
    }
}
