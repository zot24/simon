mod ai;
mod render;

use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use simon_client::Client;
use simon_core::act::{QuitAppActor, quit::quit_request};
use simon_core::collect::{CpuCollector, MemCollector, ProcCollector};
use simon_core::engine::{Engine, Event};
use simon_core::enrich::{ClassifyEnricher, GroupEnricher, HumanizeEnricher};
use simon_plugin_api::wire::{EventFilter, Frame};
use simon_plugin_api::{ActionOutcome, ActionRequest, GroupKind, Snapshot};

#[derive(Parser)]
#[command(name = "simon", version, about = "A system monitor for humans")]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,

    /// Show system items too (hidden by default — they're safe to ignore)
    #[arg(long, global = true)]
    all: bool,

    /// Use a running simond instead of collecting in-process
    #[arg(long, global = true)]
    daemon: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Live view, updating every second
    Watch,
    /// Quit an app by name (graceful; --force to insist)
    Quit {
        /// App name (case-insensitive, partial match ok)
        name: String,
        #[arg(long)]
        force: bool,
        /// Skip the confirmation prompt
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Print the latest snapshot as JSON (for scripts)
    Json {
        #[arg(long)]
        pretty: bool,
    },
    /// Which extensions are eating your RAM, inside browsers and editors
    Ext,
    /// AI coding agents: what is running now, and tokens/cost per project and model
    Ai {
        #[command(subcommand)]
        command: Option<AiCmd>,
    },
    /// Serve the web dashboard + JSON/WebSocket API
    Serve {
        /// Address to bind (non-loopback requires --token)
        #[arg(long, default_value = "127.0.0.1:9090")]
        bind: std::net::SocketAddr,
        /// Bearer token protecting the API when exposed beyond localhost
        #[arg(long)]
        token: Option<String>,
    },
}

#[derive(Subcommand)]
enum AiCmd {
    /// Live view of running agents, updating every 2 seconds
    Watch,
    /// Tokens and ≈ cost over a period, grouped by project, model, subscription or tool
    Totals {
        /// today | 7d | 30d | all
        #[arg(long, default_value = "7d", value_parser = parse_period)]
        period: simon_plugin_ai::Period,
        /// project | model | subscription | tool
        #[arg(long, default_value = "project", value_parser = parse_group)]
        by: simon_plugin_ai::GroupBy,
    },
    /// The full report as JSON (live agents + every period and grouping)
    Json {
        #[arg(long)]
        pretty: bool,
    },
}

fn parse_period(s: &str) -> Result<simon_plugin_ai::Period, String> {
    simon_plugin_ai::Period::parse(s).ok_or_else(|| "expected today, 7d, 30d or all".to_string())
}

fn parse_group(s: &str) -> Result<simon_plugin_ai::GroupBy, String> {
    simon_plugin_ai::GroupBy::parse(s)
        .ok_or_else(|| "expected project, model, subscription or tool".to_string())
}

/// Where snapshots and actions come from: an embedded engine (default,
/// zero-config) or a running simond (--daemon). ADR-002's two boundaries.
enum Backend {
    Embedded(Engine),
    Daemon(Client),
}

impl Backend {
    fn connect(daemon: bool) -> Self {
        if daemon {
            match Client::connect_default() {
                Ok(client) => Backend::Daemon(client),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        } else {
            Backend::Embedded(build_engine())
        }
    }

    /// A snapshot with meaningful CPU numbers.
    fn snapshot(&mut self) -> Arc<Snapshot> {
        match self {
            // The daemon ticks continuously — its latest snapshot is warm.
            Backend::Daemon(client) => match client.snapshot() {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            },
            // Embedded: two forced ticks ≥ the sysinfo CPU interval apart —
            // per-process CPU% is delta-based and reads zero on the first.
            Backend::Embedded(engine) => {
                engine.tick();
                std::thread::sleep(Duration::from_millis(500));
                engine.tick_forced();
                engine.snapshot()
            }
        }
    }

    fn execute(&mut self, req: ActionRequest) -> Result<ActionOutcome, String> {
        match self {
            Backend::Daemon(client) => client.action(req).map_err(|e| e.to_string()),
            Backend::Embedded(engine) => engine.execute(&req).map_err(|e| e.to_string()),
        }
    }
}

fn build_engine() -> Engine {
    Engine::builder()
        .collector(ProcCollector::new())
        .collector(MemCollector::new())
        .collector(CpuCollector::new())
        .collector(simon_plugin_extensions::ExtensionsCollector::new())
        .enricher(GroupEnricher)
        .enricher(ClassifyEnricher)
        .enricher(HumanizeEnricher)
        .actor(QuitAppActor)
        .build()
        .expect("engine construction cannot fail with built-in plugins")
}

fn main() {
    // Die quietly when a pipe closes (`simon json | head`), like other CLIs.
    #[cfg(unix)]
    // SAFETY: resetting SIGPIPE to the default disposition; no handler code runs.
    #[allow(unsafe_code)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    let cli = Cli::parse();

    // Serve manages its own engine/daemon hookup; handle it before Backend.
    if let Some(Cmd::Serve { bind, token }) = &cli.command {
        let options = simon_server::ServeOptions {
            bind: *bind,
            token: token.clone(),
            daemon: cli.daemon,
            daemon_socket: None,
        };
        if let Err(e) = simon_server::serve(options) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }

    // AI usage reads agent logs, not the process engine: its own source.
    if let Some(Cmd::Ai { command }) = &cli.command {
        let color = render::use_color();
        let mut source = ai::Source::open(cli.daemon);
        match command {
            None => print!("{}", ai::render_live(&source.report(), color)),
            Some(AiCmd::Watch) => ai::watch(source, color),
            Some(AiCmd::Totals { period, by }) => {
                print!("{}", ai::render_totals(&source.report(), *period, *by, color));
            }
            Some(AiCmd::Json { pretty }) => {
                let r = source.report();
                let out = if *pretty {
                    serde_json::to_string_pretty(&r)
                } else {
                    serde_json::to_string(&r)
                }
                .expect("report serializes");
                println!("{out}");
            }
        }
        return;
    }

    let mut backend = Backend::connect(cli.daemon);

    match cli.command {
        None => {
            let snap = backend.snapshot();
            print!("{}", render::render(&snap, cli.all, render::use_color()));
        }
        Some(Cmd::Json { pretty }) => {
            let snap = backend.snapshot();
            let out = if pretty {
                serde_json::to_string_pretty(&*snap)
            } else {
                serde_json::to_string(&*snap)
            }
            .expect("snapshot serializes");
            println!("{out}");
        }
        Some(Cmd::Watch) => match backend {
            Backend::Embedded(engine) => watch_embedded(engine, cli.all),
            Backend::Daemon(client) => watch_daemon(client, cli.all),
        },
        Some(Cmd::Quit { name, force, yes }) => quit(&mut backend, &name, force, yes),
        Some(Cmd::Ext) => {
            let snap = backend.snapshot();
            print!("{}", render::render_extensions(&snap));
        }
        Some(Cmd::Serve { .. } | Cmd::Ai { .. }) => unreachable!("handled above"),
    }
}

fn watch_embedded(mut engine: Engine, show_all: bool) -> ! {
    let rx = engine.subscribe();
    std::thread::spawn(move || engine.run());
    let color = render::use_color();
    for event in rx {
        if let Event::SnapshotReady(snap) = event {
            draw(&snap, show_all, color);
        }
    }
    unreachable!("engine thread never stops");
}

fn watch_daemon(client: Client, show_all: bool) {
    let color = render::use_color();
    let stream = match client.subscribe(EventFilter::SnapshotsOnly) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    for frame in stream {
        match frame {
            Ok(Frame::Snapshot(snap)) => draw(&snap, show_all, color),
            Ok(_) => {}
            Err(e) => {
                eprintln!("\nlost the daemon: {e}");
                std::process::exit(1);
            }
        }
    }
    eprintln!("\ndaemon closed the connection");
}

fn draw(snap: &Snapshot, show_all: bool, color: bool) {
    // Home cursor, overdraw, then clear BELOW the new content (\x1b[J).
    // Clearing the whole screen first (\x1b[2J) blanks every frame and
    // flickers; overdraw-then-trim never shows an empty screen.
    print!(
        "\x1b[H{}\n(live — updates every second · ctrl-c to quit)\x1b[J",
        render::render(snap, show_all, color)
    );
    let _ = std::io::stdout().flush();
}

fn quit(backend: &mut Backend, name: &str, force: bool, yes: bool) {
    let snap = backend.snapshot();
    let needle = name.to_lowercase();
    let matches: Vec<_> = snap
        .apps
        .iter()
        .filter(|g| g.display_name.to_lowercase().contains(&needle))
        .collect();

    let target = match matches.as_slice() {
        [] => {
            eprintln!("No app called \"{name}\" is running right now.");
            std::process::exit(1);
        }
        [one] => *one,
        several => {
            // Exact match wins before we call it ambiguous.
            if let Some(exact) =
                several.iter().find(|g| g.display_name.to_lowercase() == needle)
            {
                *exact
            } else {
                eprintln!("\"{name}\" matches several apps — which one?");
                for g in several {
                    eprintln!("  {} ({})", g.display_name, g.human.mem);
                }
                std::process::exit(1);
            }
        }
    };

    // The actor refuses System groups anyway; this just makes the CLI kinder.
    if target.kind == GroupKind::System {
        eprintln!(
            "\"{}\" is part of macOS — simon won't quit it.",
            target.display_name
        );
        std::process::exit(1);
    }

    if !yes {
        let verb = if force { "Force-quit" } else { "Quit" };
        eprint!(
            "{verb} {}? It's using {}. [y/N] ",
            target.display_name, target.human.mem
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).ok();
        if !answer.trim().eq_ignore_ascii_case("y") {
            eprintln!("Left it alone.");
            return;
        }
    }

    match backend.execute(quit_request(target.id, force)) {
        Ok(ActionOutcome::Done { message }) => println!("{message}"),
        Ok(ActionOutcome::Pending { hint }) => println!("{hint}"),
        Ok(ActionOutcome::Refused { reason }) => {
            eprintln!("{reason}");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("Couldn't quit {}: {e}", target.display_name);
            std::process::exit(1);
        }
    }
}
