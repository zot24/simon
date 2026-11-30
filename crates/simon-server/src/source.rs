//! Where the server's data comes from: an embedded engine (default) or a
//! running `simond`. Either way the server sees the same two things: a
//! keep-latest snapshot channel and a stream of discrete events.

use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use simon_core::act::QuitAppActor;
use simon_core::collect::{CpuCollector, MemCollector, ProcCollector};
use simon_core::engine::{Engine, Event};
use simon_core::enrich::{ClassifyEnricher, GroupEnricher, HumanizeEnricher};
use simon_plugin_api::wire::{EventFilter, Frame, WireEvent};
use simon_plugin_api::{ActionOutcome, ActionRequest, ActionSpec, Pressure, Snapshot};

/// Discrete happenings, unified across both sources (snapshots travel via
/// the watch channel instead).
#[derive(Debug, Clone)]
pub enum Happening {
    PressureChanged(Pressure),
    AppAppeared(String),
    AppGone(String),
}

/// Cloneable: a menu bar tray and the HTTP server can share one hub.
#[derive(Clone)]
pub struct Hub {
    /// Latest snapshot, keep-latest semantics — WS handlers just `changed().await`.
    pub snapshots: tokio::sync::watch::Receiver<Arc<Snapshot>>,
    /// Broadcast of discrete events (dashboard toasts, notifiers).
    pub events: tokio::sync::broadcast::Sender<Happening>,
    backend: Backend,
}

#[derive(Clone)]
enum Backend {
    Embedded(Arc<std::sync::Mutex<Engine>>),
    Daemon { socket: Option<std::path::PathBuf> },
}

fn build_engine() -> Engine {
    Engine::builder()
        .collector(ProcCollector::new())
        .collector(MemCollector::new())
        .collector(CpuCollector::new())
        .collector(simon_plugin_extensions::ExtensionsCollector::new())
        .collector(simon_plugin_ai::AiCollector::new())
        .enricher(GroupEnricher)
        .enricher(ClassifyEnricher)
        .enricher(HumanizeEnricher)
        .actor(QuitAppActor)
        .build()
        .expect("built-in engine construction cannot fail")
}

impl Hub {
    /// Embedded engine: ticks on a background thread at 1 s cadence.
    pub fn embedded() -> Self {
        let mut engine = build_engine();
        let engine_rx = engine.subscribe();
        engine.tick();
        std::thread::sleep(Duration::from_millis(300));
        engine.tick_forced();
        let first = engine.snapshot();

        let engine = Arc::new(std::sync::Mutex::new(engine));
        {
            let engine = engine.clone();
            std::thread::spawn(move || {
                loop {
                    engine.lock().expect("engine lock").tick();
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
        }

        let (snap_tx, snapshots) = tokio::sync::watch::channel(first);
        let (events, _) = tokio::sync::broadcast::channel(64);
        bridge_engine_events(engine_rx, snap_tx, events.clone());

        Self { snapshots, events, backend: Backend::Embedded(engine) }
    }

    /// Attach to a running simond. One connection subscribes for the stream;
    /// actions open short-lived connections on demand.
    pub fn daemon(socket: Option<std::path::PathBuf>) -> Result<Self, simon_client::ClientError> {
        let connect = {
            let socket = socket.clone();
            move || match &socket {
                Some(p) => simon_client::Client::connect(p),
                None => simon_client::Client::connect_default(),
            }
        };
        let mut probe = connect()?;
        let first = Arc::new(probe.snapshot()?);
        drop(probe);

        let (snap_tx, snapshots) = tokio::sync::watch::channel(first);
        let (events, _) = tokio::sync::broadcast::channel(64);
        {
            let events = events.clone();
            std::thread::spawn(move || {
                // Reconnect loop: the daemon may restart under us.
                loop {
                    match connect() {
                        Ok(client) => match client.subscribe(EventFilter::All) {
                            Ok(stream) => {
                                for frame in stream {
                                    match frame {
                                        Ok(Frame::Snapshot(s)) => {
                                            let _ = snap_tx.send(Arc::new(s));
                                        }
                                        Ok(Frame::Event(e)) => {
                                            let _ = events.send(match e {
                                                WireEvent::PressureChanged(p) => {
                                                    Happening::PressureChanged(p)
                                                }
                                                WireEvent::AppAppeared(_, n) => {
                                                    Happening::AppAppeared(n)
                                                }
                                                WireEvent::AppGone(_, n) => Happening::AppGone(n),
                                            });
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Err(e) => eprintln!("simon-server: subscribe failed: {e}"),
                        },
                        Err(e) => eprintln!("simon-server: daemon connect failed: {e}"),
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            });
        }

        Ok(Self { snapshots, events, backend: Backend::Daemon { socket } })
    }

    pub fn latest(&self) -> Arc<Snapshot> {
        self.snapshots.borrow().clone()
    }

    pub fn actions(&self) -> Vec<ActionSpec> {
        match &self.backend {
            Backend::Embedded(engine) => engine.lock().expect("engine lock").actions(),
            Backend::Daemon { socket } => {
                let client = match socket {
                    Some(p) => simon_client::Client::connect(p),
                    None => simon_client::Client::connect_default(),
                };
                client.and_then(|mut c| c.actions()).unwrap_or_default()
            }
        }
    }

    /// May block seconds (osascript) — call via spawn_blocking.
    pub fn execute(&self, req: ActionRequest) -> Result<ActionOutcome, String> {
        match &self.backend {
            Backend::Embedded(engine) => {
                engine.lock().expect("engine lock").execute(&req).map_err(|e| e.to_string())
            }
            Backend::Daemon { socket } => {
                let client = match socket {
                    Some(p) => simon_client::Client::connect(p),
                    None => simon_client::Client::connect_default(),
                };
                client
                    .and_then(|mut c| c.action(req))
                    .map_err(|e| e.to_string())
            }
        }
    }
}

/// Pumps the sync engine's event receiver into the async channels.
fn bridge_engine_events(
    rx: Receiver<Event>,
    snap_tx: tokio::sync::watch::Sender<Arc<Snapshot>>,
    events: tokio::sync::broadcast::Sender<Happening>,
) {
    std::thread::spawn(move || {
        for event in rx {
            match event {
                Event::SnapshotReady(snap) => {
                    let _ = snap_tx.send(snap);
                }
                Event::PressureChanged(p) => {
                    let _ = events.send(Happening::PressureChanged(p));
                }
                Event::AppAppeared(_, name) => {
                    let _ = events.send(Happening::AppAppeared(name));
                }
                Event::AppGone(_, name) => {
                    let _ = events.send(Happening::AppGone(name));
                }
            }
        }
    });
}
