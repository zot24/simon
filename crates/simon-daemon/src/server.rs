//! Accept loop, per-connection threads, and the subscribe fan-out with
//! keep-latest snapshot coalescing (a slow reader never backpressures the
//! engine — intermediate snapshots are absolute state and safe to skip).

use std::collections::VecDeque;
use std::io::{BufReader, BufWriter, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use simon_core::act::QuitAppActor;
use simon_core::collect::{CpuCollector, MemCollector, ProcCollector};
use simon_core::engine::{Engine, Event};
use simon_core::enrich::{ClassifyEnricher, GroupEnricher, HumanizeEnricher};
use simon_plugin_api::Snapshot;
use simon_plugin_api::wire::{
    EventFilter, Frame, PROTO_VERSION, Request, WireEvent, read_frame_from, write_frame_to,
};

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Per-subscriber outbox: at most ONE pending snapshot (latest wins) plus a
/// bounded queue of discrete events.
#[derive(Default)]
struct Outbox {
    latest_snapshot: Option<Arc<Snapshot>>,
    events: VecDeque<WireEvent>,
    closed: bool,
}

const MAX_QUEUED_EVENTS: usize = 256;

type SharedOutbox = Arc<(Mutex<Outbox>, Condvar)>;

/// Fans engine events out to subscriber outboxes.
struct FanOut {
    subscribers: Mutex<Vec<(SharedOutbox, EventFilter)>>,
}

impl FanOut {
    fn publish(&self, event: &Event) {
        let mut subs = self.subscribers.lock().expect("fanout lock");
        subs.retain(|(outbox, filter)| {
            let (state, condvar) = &**outbox;
            let mut state = state.lock().expect("outbox lock");
            if state.closed {
                return false;
            }
            match event {
                Event::SnapshotReady(snap) => {
                    if *filter != EventFilter::AlertsOnly {
                        state.latest_snapshot = Some(snap.clone()); // keep-latest
                    }
                }
                other => {
                    if *filter != EventFilter::SnapshotsOnly {
                        let wire = match other {
                            Event::PressureChanged(p) => WireEvent::PressureChanged(*p),
                            Event::AppAppeared(id, name) => {
                                WireEvent::AppAppeared(*id, name.clone())
                            }
                            Event::AppGone(id, name) => WireEvent::AppGone(*id, name.clone()),
                            Event::SnapshotReady(_) => unreachable!(),
                        };
                        if state.events.len() < MAX_QUEUED_EVENTS {
                            state.events.push_back(wire);
                        }
                    }
                }
            }
            condvar.notify_one();
            true
        });
    }
}

fn bind(socket: &Path) -> std::io::Result<UnixListener> {
    if let Some(parent) = socket.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    match UnixListener::bind(socket) {
        Ok(l) => Ok(l),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            // Stale socket? If nothing answers, unlink and rebind.
            match UnixStream::connect(socket) {
                Ok(_) => Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    format!("another simond is already serving {}", socket.display()),
                )),
                Err(_) => {
                    std::fs::remove_file(socket)?;
                    UnixListener::bind(socket)
                }
            }
        }
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn install_signal_handlers() {
    extern "C" fn handle(_sig: libc::c_int) {
        SHUTDOWN.store(true, Ordering::SeqCst);
    }
    // SAFETY: registering an async-signal-safe handler (only touches an
    // AtomicBool) for SIGTERM/SIGINT via the C API.
    unsafe {
        libc::signal(libc::SIGTERM, handle as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle as *const () as libc::sighandler_t);
    }
}

pub fn run(socket: &Path) -> std::io::Result<()> {
    let mut engine = Engine::builder()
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
        .expect("built-in engine construction cannot fail");

    let engine_events = engine.subscribe();
    // The engine is shared read-only (snapshot/execute) across connection
    // threads; ticking happens on a dedicated thread that owns &mut.
    let fanout = Arc::new(FanOut { subscribers: Mutex::new(Vec::new()) });

    // Warm tick so the first client sees real data immediately.
    engine.tick();
    std::thread::sleep(std::time::Duration::from_millis(300));
    engine.tick_forced();

    let engine = Arc::new(EngineHandle::new(engine));
    {
        let engine = engine.clone();
        let fanout = fanout.clone();
        std::thread::spawn(move || {
            loop {
                engine.tick();
                // Adaptive cadence: with subscribers, poll at full
                // resolution; idle, relax — one-shot GetSnapshot clients
                // tolerate a few seconds of staleness, and the idle-CPU
                // budget (<1% of a core) is part of the product.
                let has_subscribers =
                    !fanout.subscribers.lock().expect("fanout lock").is_empty();
                let pause = if has_subscribers {
                    std::time::Duration::from_millis(250)
                } else {
                    std::time::Duration::from_secs(3)
                };
                std::thread::sleep(pause);
            }
        });
    }
    {
        let fanout = fanout.clone();
        std::thread::spawn(move || {
            for event in engine_events {
                fanout.publish(&event);
            }
        });
    }

    install_signal_handlers();
    let listener = bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    eprintln!("simond: serving on {}", socket.display());

    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let engine = engine.clone();
                let fanout = fanout.clone();
                std::thread::spawn(move || {
                    if let Err(e) = serve_connection(stream, &engine, &fanout) {
                        // Disconnections are normal; only log real errors.
                        if e.kind() != std::io::ErrorKind::UnexpectedEof
                            && e.kind() != std::io::ErrorKind::BrokenPipe
                        {
                            eprintln!("simond: connection error: {e}");
                        }
                    }
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    }

    eprintln!("simond: shutting down");
    let _ = std::fs::remove_file(socket);
    Ok(())
}

/// The engine behind a lock: connection threads snapshot/execute, the tick
/// thread mutates. Lock hold times are one tick (~5 ms) worst case.
pub struct EngineHandle {
    inner: Mutex<Engine>,
}

impl EngineHandle {
    fn new(engine: Engine) -> Self {
        Self { inner: Mutex::new(engine) }
    }

    fn tick(&self) {
        self.inner.lock().expect("engine lock").tick();
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.inner.lock().expect("engine lock").snapshot()
    }

    fn actions(&self) -> Vec<simon_plugin_api::ActionSpec> {
        self.inner.lock().expect("engine lock").actions()
    }

    fn execute(
        &self,
        req: &simon_plugin_api::ActionRequest,
    ) -> Result<simon_plugin_api::ActionOutcome, simon_core::engine::EngineError> {
        self.inner.lock().expect("engine lock").execute(req)
    }
}

fn serve_connection(
    stream: UnixStream,
    engine: &EngineHandle,
    fanout: &FanOut,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = BufWriter::new(stream.try_clone()?);

    // Handshake first.
    let hello: Request = read_frame_from(&mut reader)?;
    match hello {
        Request::Hello { proto_version } if proto_version == PROTO_VERSION => {
            write_frame_to(
                &mut writer,
                &Frame::Welcome {
                    proto_version: PROTO_VERSION,
                    server_version: env!("CARGO_PKG_VERSION").to_string(),
                    engine_caps: engine.actions(),
                },
            )?;
            writer.flush()?;
        }
        Request::Hello { .. } => {
            write_frame_to(&mut writer, &Frame::Incompatible {
                min: PROTO_VERSION,
                max: PROTO_VERSION,
            })?;
            writer.flush()?;
            return Ok(());
        }
        _ => {
            write_frame_to(&mut writer, &Frame::Error {
                message: "expected Hello first".into(),
            })?;
            writer.flush()?;
            return Ok(());
        }
    }

    loop {
        let request: Request = read_frame_from(&mut reader)?;
        match request {
            Request::Hello { .. } => {
                write_frame_to(&mut writer, &Frame::Error {
                    message: "already said hello".into(),
                })?;
            }
            Request::GetSnapshot => {
                write_frame_to(&mut writer, &Frame::Snapshot((*engine.snapshot()).clone()))?;
            }
            Request::ListActions => {
                write_frame_to(&mut writer, &Frame::Actions(engine.actions()))?;
            }
            Request::Action(req) => match engine.execute(&req) {
                Ok(outcome) => write_frame_to(&mut writer, &Frame::ActionResult(outcome))?,
                Err(e) => {
                    write_frame_to(&mut writer, &Frame::Error { message: e.to_string() })?
                }
            },
            Request::Unsubscribe => {
                write_frame_to(&mut writer, &Frame::Error {
                    message: "not subscribed".into(),
                })?;
            }
            Request::Subscribe { events } => {
                writer.flush()?;
                // Streaming mode: this connection now only pushes.
                return stream_subscription(stream, writer, engine, fanout, events);
            }
        }
        writer.flush()?;
    }
}

/// Pushes coalesced snapshots/events until the client disconnects.
fn stream_subscription(
    stream: UnixStream,
    mut writer: BufWriter<UnixStream>,
    engine: &EngineHandle,
    fanout: &FanOut,
    filter: EventFilter,
) -> std::io::Result<()> {
    let outbox: SharedOutbox = Arc::new((Mutex::new(Outbox::default()), Condvar::new()));
    fanout
        .subscribers
        .lock()
        .expect("fanout lock")
        .push((outbox.clone(), filter));

    // Immediate first snapshot so subscribers render without waiting a tick.
    if filter != EventFilter::AlertsOnly {
        write_frame_to(&mut writer, &Frame::Snapshot((*engine.snapshot()).clone()))?;
        writer.flush()?;
    }

    // Detect client disconnect: reads on the same socket return EOF/err.
    // A reader thread flags the outbox closed.
    {
        let outbox = outbox.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            loop {
                match read_frame_from::<Request>(&mut reader) {
                    Ok(Request::Unsubscribe) | Err(_) => {
                        let (state, condvar) = &*outbox;
                        state.lock().expect("outbox lock").closed = true;
                        condvar.notify_one();
                        break;
                    }
                    Ok(_) => { /* pushes only in this mode; ignore */ }
                }
            }
        });
    }

    let (state, condvar) = &*outbox;
    loop {
        let (snapshot, events, closed) = {
            let mut guard = state.lock().expect("outbox lock");
            while guard.latest_snapshot.is_none() && guard.events.is_empty() && !guard.closed {
                guard = condvar.wait(guard).expect("outbox wait");
            }
            (
                guard.latest_snapshot.take(),
                guard.events.drain(..).collect::<Vec<_>>(),
                guard.closed,
            )
        };
        if closed {
            return Ok(());
        }
        for event in events {
            write_frame_to(&mut writer, &Frame::Event(event))?;
        }
        if let Some(snap) = snapshot {
            write_frame_to(&mut writer, &Frame::Snapshot((*snap).clone()))?;
        }
        writer.flush()?;
    }
}
