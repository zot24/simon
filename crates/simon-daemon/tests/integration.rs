//! End-to-end: spawn `simond` as a child process, run two clients against
//! it (one subscribed, one pulling + acting), then SIGTERM cleanup.

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use simon_client::Client;
use simon_plugin_api::wire::{EventFilter, Frame};

struct DaemonGuard {
    child: Child,
    socket: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn spawn_daemon() -> DaemonGuard {
    // Unique per test: tests share one process, so pid alone collides.
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let socket = std::env::temp_dir().join(format!(
        "simond-test-{}-{n}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&socket);
    // Empty HOME: the AI plugin must not index the developer's real agent
    // logs (seconds of CPU in a debug build) during protocol tests.
    let home = std::env::temp_dir().join(format!("simond-test-home-{}-{n}", std::process::id()));
    let _ = std::fs::create_dir_all(&home);
    let child = Command::new(env!("CARGO_BIN_EXE_simond"))
        .env("HOME", &home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("KIMI_SHARE_DIR")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn simond");
    // Wait for the socket to appear.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(Instant::now() < deadline, "simond never bound its socket");
        std::thread::sleep(Duration::from_millis(50));
    }
    DaemonGuard { child, socket }
}

#[test]
fn full_protocol_round_trip() {
    let daemon = spawn_daemon();

    // Client 1: pull + actions.
    let mut c1 = Client::connect(&daemon.socket).expect("connect");
    assert!(!c1.server_version.is_empty());
    assert!(
        c1.engine_caps.iter().any(|a| a.action == "quit-app"),
        "welcome advertises quit-app"
    );

    let t0 = Instant::now();
    let snap = c1.snapshot().expect("snapshot");
    let round_trip = t0.elapsed();
    assert!(!snap.apps.is_empty(), "live snapshot has groups");
    assert!(snap.memory.total > 1_000_000_000);
    // Perf gate from doc 04: < 5 ms; generous 4x headroom for CI noise.
    assert!(round_trip < Duration::from_millis(20), "round-trip {round_trip:?}");

    let actions = c1.actions().expect("list actions");
    assert!(actions.iter().any(|a| a.action == "quit-app" && a.destructive));

    // Client 2: subscribe and receive a pushed snapshot.
    let c2 = Client::connect(&daemon.socket).expect("connect 2");
    let mut stream = c2.subscribe(EventFilter::SnapshotsOnly).expect("subscribe");
    let mut snapshots = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while snapshots < 2 && Instant::now() < deadline {
        match stream.next() {
            Some(Ok(Frame::Snapshot(_))) => snapshots += 1,
            Some(Ok(_)) => {}
            Some(Err(e)) => panic!("stream error: {e}"),
            None => break,
        }
    }
    assert!(snapshots >= 2, "subscriber got pushed snapshots (got {snapshots})");

    // Action through the daemon: quit a sleep we spawned ourselves.
    let mut sleeper = Command::new("sleep").arg("1000").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1200)); // let a tick observe it
    let snap = c1.snapshot().expect("snapshot with sleeper");
    let group = snap
        .apps
        .iter()
        .find(|g| g.pids.iter().any(|p| p.0 == sleeper.id()))
        .expect("sleeper appears in a group");
    let outcome = c1
        .action(simon_core::act::quit::quit_request(group.id, true))
        .expect("action executes");
    assert!(
        matches!(outcome, simon_plugin_api::ActionOutcome::Done { .. }),
        "{outcome:?}"
    );
    let status = sleeper.wait().unwrap();
    assert!(!status.success(), "sleeper was killed");
}

#[test]
fn sigterm_cleans_up_socket() {
    let daemon = spawn_daemon();
    let socket = daemon.socket.clone();
    assert!(socket.exists());

    // SIGTERM (15), then the socket file must disappear.
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(daemon.child.id().to_string())
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    while socket.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!socket.exists(), "socket unlinked on SIGTERM");
}

#[test]
fn refuses_wrong_protocol_version() {
    use simon_plugin_api::wire::{Request, read_frame_from, write_frame_to};
    use std::io::Write as _;

    let daemon = spawn_daemon();
    let mut stream = std::os::unix::net::UnixStream::connect(&daemon.socket).unwrap();
    write_frame_to(&mut stream, &Request::Hello { proto_version: 9999 }).unwrap();
    stream.flush().unwrap();
    let frame: Frame = read_frame_from(&mut stream).unwrap();
    assert!(matches!(frame, Frame::Incompatible { .. }), "{frame:?}");
}
