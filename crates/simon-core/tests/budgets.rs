//! Perf budgets as plain tests with 2× headroom so they don't flake.
//! The precise numbers come from `cargo bench`; these are tripwires.

use std::time::{Duration, Instant};

use simon_core::collect::{CpuCollector, MemCollector, ProcCollector};
use simon_core::engine::Engine;
use simon_core::enrich::{ClassifyEnricher, GroupEnricher, HumanizeEnricher};

#[test]
fn live_tick_within_budget() {
    let mut engine = Engine::builder()
        .collector(ProcCollector::new())
        .collector(MemCollector::new())
        .collector(CpuCollector::new())
        .enricher(GroupEnricher)
        .enricher(ClassifyEnricher)
        .enricher(HumanizeEnricher)
        .build()
        .unwrap();
    engine.tick(); // warm-up collection is allowed to be slow
    let start = Instant::now();
    engine.tick_forced();
    let elapsed = start.elapsed();
    // Budget: 50 ms (ADR-006); tripwire at 2×.
    assert!(
        elapsed < Duration::from_millis(100),
        "tick took {elapsed:?}, budget is 50 ms"
    );
}

#[test]
fn encode_within_budget() {
    let mut engine = Engine::builder()
        .collector(ProcCollector::new())
        .collector(MemCollector::new())
        .collector(CpuCollector::new())
        .enricher(GroupEnricher)
        .enricher(ClassifyEnricher)
        .enricher(HumanizeEnricher)
        .build()
        .unwrap();
    engine.tick();
    let snap = engine.snapshot();
    let start = Instant::now();
    let frame = simon_plugin_api::wire::encode_frame(&*snap).unwrap();
    let elapsed = start.elapsed();
    assert!(!frame.is_empty());
    // Budget: 1 ms; tripwire at 2×.
    assert!(elapsed < Duration::from_millis(2), "encode took {elapsed:?}, budget is 1 ms");
}
