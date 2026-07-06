//! Perf-budget benches (ADR-006): full tick < 50 ms @ ~400 procs,
//! postcard encode < 1 ms. Run: `cargo bench -p simon-core`.

use criterion::{Criterion, criterion_group, criterion_main};
use simon_core::act::QuitAppActor;
use simon_core::collect::{CpuCollector, MemCollector, ProcCollector};
use simon_core::engine::Engine;
use simon_core::enrich::{ClassifyEnricher, GroupEnricher, HumanizeEnricher};
use simon_plugin_api::{Enricher, Pid, ProcRecord, Snapshot};

fn live_engine() -> Engine {
    Engine::builder()
        .collector(ProcCollector::new())
        .collector(MemCollector::new())
        .collector(CpuCollector::new())
        .enricher(GroupEnricher)
        .enricher(ClassifyEnricher)
        .enricher(HumanizeEnricher)
        .actor(QuitAppActor)
        .build()
        .unwrap()
}

/// Deterministic synthetic load: 20 bundles × 30 helpers + 400 bare procs.
fn synthetic_procs() -> Vec<ProcRecord> {
    let mut procs = Vec::with_capacity(1000);
    let mut pid = 100u32;
    for app in 0..20 {
        let root = pid;
        procs.push(ProcRecord {
            pid: Pid(root),
            parent: Some(Pid(1)),
            name: format!("App{app}"),
            exe: Some(format!("/Applications/App{app}.app/Contents/MacOS/App{app}").into()),
            cpu_pct: 1.0,
            rss_bytes: 100_000_000,
        });
        pid += 1;
        for helper in 0..30 {
            procs.push(ProcRecord {
                pid: Pid(pid),
                parent: Some(Pid(root)),
                name: format!("App{app} Helper {helper}"),
                exe: Some(
                    format!(
                        "/Applications/App{app}.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper"
                    )
                    .into(),
                ),
                cpu_pct: 0.5,
                rss_bytes: 50_000_000,
            });
            pid += 1;
        }
    }
    for i in 0..400 {
        procs.push(ProcRecord {
            pid: Pid(pid),
            parent: Some(Pid(1)),
            name: format!("daemon{}", i % 40),
            exe: if i % 3 == 0 { None } else { Some(format!("/usr/local/bin/daemon{}", i % 40).into()) },
            cpu_pct: 0.1,
            rss_bytes: 10_000_000,
        });
        pid += 1;
    }
    procs
}

fn grouped_snapshot() -> Snapshot {
    let mut snap = Snapshot::default();
    snap.extra.insert(
        "proc.list".into(),
        serde_json::to_value(synthetic_procs()).unwrap().into(),
    );
    GroupEnricher.enrich(&mut snap).unwrap();
    ClassifyEnricher.enrich(&mut snap).unwrap();
    HumanizeEnricher.enrich(&mut snap).unwrap();
    snap
}

fn bench_live_tick(c: &mut Criterion) {
    let mut engine = live_engine();
    engine.tick(); // warm sysinfo state
    c.bench_function("full_live_tick", |b| b.iter(|| engine.tick_forced()));
}

fn bench_group_synthetic(c: &mut Criterion) {
    let raw = serde_json::to_value(synthetic_procs()).unwrap();
    c.bench_function("group_enrich_1000_procs", |b| {
        b.iter(|| {
            let mut snap = Snapshot::default();
            snap.extra.insert("proc.list".into(), raw.clone().into());
            GroupEnricher.enrich(&mut snap).unwrap();
            snap
        })
    });
}

fn bench_encode(c: &mut Criterion) {
    let snap = grouped_snapshot();
    c.bench_function("postcard_encode_snapshot", |b| {
        b.iter(|| simon_plugin_api::wire::encode_frame(&snap).unwrap())
    });
}

criterion_group!(benches, bench_live_tick, bench_group_synthetic, bench_encode);
criterion_main!(benches);
