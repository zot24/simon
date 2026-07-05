mod render;

use std::io::Write as _;
use std::time::Duration;

use clap::{Parser, Subcommand};
use simon_core::act::{QuitAppActor, quit::quit_request};
use simon_core::collect::{CpuCollector, MemCollector, ProcCollector};
use simon_core::engine::{Engine, Event};
use simon_core::enrich::{ClassifyEnricher, GroupEnricher, HumanizeEnricher};
use simon_plugin_api::{ActionOutcome, GroupKind, Snapshot};

#[derive(Parser)]
#[command(name = "simon", version, about = "A system monitor for humans")]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,

    /// Show system items too (hidden by default — they're safe to ignore)
    #[arg(long, global = true)]
    all: bool,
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
}

fn build_engine() -> Engine {
    Engine::builder()
        .collector(ProcCollector::new())
        .collector(MemCollector::new())
        .collector(CpuCollector::new())
        .enricher(GroupEnricher)
        .enricher(ClassifyEnricher)
        .enricher(HumanizeEnricher)
        .actor(QuitAppActor)
        .build()
        .expect("engine construction cannot fail with built-in plugins")
}

/// Two forced ticks ≥ the sysinfo CPU interval apart — per-process CPU% is
/// delta-based and reads zero on the first collection.
fn warmed_snapshot(engine: &mut Engine) -> std::sync::Arc<Snapshot> {
    engine.tick();
    std::thread::sleep(Duration::from_millis(500));
    engine.tick_forced();
    engine.snapshot()
}

fn main() {
    let cli = Cli::parse();
    let mut engine = build_engine();

    match cli.command {
        None => {
            let snap = warmed_snapshot(&mut engine);
            print!("{}", render::render(&snap, cli.all, render::use_color()));
        }
        Some(Cmd::Json { pretty }) => {
            let snap = warmed_snapshot(&mut engine);
            let out = if pretty {
                serde_json::to_string_pretty(&*snap)
            } else {
                serde_json::to_string(&*snap)
            }
            .expect("snapshot serializes");
            println!("{out}");
        }
        Some(Cmd::Watch) => watch(engine, cli.all),
        Some(Cmd::Quit { name, force, yes }) => quit(engine, &name, force, yes),
    }
}

fn watch(mut engine: Engine, show_all: bool) -> ! {
    let rx = engine.subscribe();
    std::thread::spawn(move || engine.run());
    let color = render::use_color();
    for event in rx {
        if let Event::SnapshotReady(snap) = event {
            // Clear + home; full-screen erase avoided to reduce flicker.
            print!("\x1b[H\x1b[2J{}", render::render(&snap, show_all, color));
            let _ = std::io::stdout().flush();
        }
    }
    unreachable!("engine thread never stops");
}

fn quit(mut engine: Engine, name: &str, force: bool, yes: bool) {
    let snap = warmed_snapshot(&mut engine);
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

    match engine.execute(&quit_request(target.id, force)) {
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
