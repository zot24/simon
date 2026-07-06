//! The engine: tick loop, enrichment pipeline, snapshot publication, events.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use arc_swap::ArcSwap;
use simon_plugin_api::{
    ActionOutcome, ActionRequest, ActionSpec, Actor, CollectCtx, Collector, CpuInfo, Enricher,
    GroupId, MemoryInfo, Metric, MetricValue, PluginError, Pressure, Snapshot,
};

/// Push events for subscribers (menu bar badges, notifiers, watch mode).
#[derive(Debug, Clone)]
pub enum Event {
    SnapshotReady(Arc<Snapshot>),
    PressureChanged(Pressure),
    AppAppeared(GroupId, String),
    AppGone(GroupId, String),
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no collectors registered")]
    NoCollectors,
    #[error("unknown action: {0}")]
    UnknownAction(String),
    #[error(transparent)]
    Plugin(#[from] PluginError),
}

struct CollectorSlot {
    collector: Box<dyn Collector>,
    last_run: Option<Instant>,
    cached: Vec<Metric>,
}

pub struct EngineBuilder {
    collectors: Vec<Box<dyn Collector>>,
    enrichers: Vec<Box<dyn Enricher>>,
    actors: Vec<Box<dyn Actor>>,
}

impl EngineBuilder {
    pub fn collector(mut self, c: impl Collector + 'static) -> Self {
        self.collectors.push(Box::new(c));
        self
    }

    pub fn enricher(mut self, e: impl Enricher + 'static) -> Self {
        self.enrichers.push(Box::new(e));
        self
    }

    pub fn actor(mut self, a: impl Actor + 'static) -> Self {
        self.actors.push(Box::new(a));
        self
    }

    pub fn build(self) -> Result<Engine, EngineError> {
        if self.collectors.is_empty() {
            return Err(EngineError::NoCollectors);
        }
        let mut enrichers = self.enrichers;
        // Stages run Group → Classify → Humanize; sort is stable within a stage.
        enrichers.sort_by_key(|e| e.stage());
        Ok(Engine {
            collectors: self
                .collectors
                .into_iter()
                .map(|collector| CollectorSlot { collector, last_run: None, cached: Vec::new() })
                .collect(),
            enrichers,
            actors: self.actors,
            latest: Arc::new(ArcSwap::from_pointee(Snapshot::default())),
            subscribers: Mutex::new(Vec::new()),
            seq: 0,
            prev_groups: HashMap::new(),
            prev_pressure: None,
        })
    }
}

pub struct Engine {
    collectors: Vec<CollectorSlot>,
    enrichers: Vec<Box<dyn Enricher>>,
    actors: Vec<Box<dyn Actor>>,
    latest: Arc<ArcSwap<Snapshot>>,
    subscribers: Mutex<Vec<Sender<Event>>>,
    seq: u64,
    prev_groups: HashMap<GroupId, String>,
    prev_pressure: Option<Pressure>,
}

impl Engine {
    pub fn builder() -> EngineBuilder {
        EngineBuilder { collectors: Vec::new(), enrichers: Vec::new(), actors: Vec::new() }
    }

    /// The latest published snapshot. Cheap: an arc-swap load.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.latest.load_full()
    }

    pub fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = channel();
        self.subscribers.lock().expect("subscriber lock").push(tx);
        rx
    }

    /// Discoverable actions across all registered actors.
    pub fn actions(&self) -> Vec<ActionSpec> {
        self.actors.iter().flat_map(|a| a.actions()).collect()
    }

    /// Routes an action request to the actor that declares it, validating
    /// against the latest snapshot.
    pub fn execute(&self, req: &ActionRequest) -> Result<ActionOutcome, EngineError> {
        let snap = self.snapshot();
        for actor in &self.actors {
            if actor.actions().iter().any(|s| s.action == req.action) {
                return Ok(actor.execute(req, &snap)?);
            }
        }
        Err(EngineError::UnknownAction(req.action.clone()))
    }

    /// One synchronous tick: collect due collectors, enrich, publish, emit events.
    pub fn tick(&mut self) {
        self.tick_inner(false);
    }

    /// A tick that ignores `interval_hint` and re-runs every collector.
    /// One-shot consumers (CLI default/json) need two collections closer
    /// together than the hints allow — per-process CPU% is delta-based.
    pub fn tick_forced(&mut self) {
        self.tick_inner(true);
    }

    fn tick_inner(&mut self, force: bool) {
        let now = Instant::now();

        let mut collected_any = false;
        for slot in &mut self.collectors {
            let due = force
                || slot
                    .last_run
                    .is_none_or(|t| now.duration_since(t) >= slot.collector.interval_hint());
            if due {
                let ctx = CollectCtx {
                    seq: self.seq + 1,
                    since_last: slot.last_run.map_or(Duration::ZERO, |t| now.duration_since(t)),
                };
                match slot.collector.collect(&ctx) {
                    Ok(m) => {
                        slot.cached = m;
                        slot.last_run = Some(now);
                        collected_any = true;
                    }
                    Err(e) => {
                        // A failing collector never poisons the snapshot:
                        // log, keep last cached metrics.
                        eprintln!("simon: collector '{}' failed: {e}", slot.collector.id());
                    }
                }
            }
        }
        if !collected_any {
            // Nothing new — don't burn CPU re-enriching and re-publishing
            // identical state (run loops poll faster than any interval hint).
            return;
        }
        self.seq += 1;

        let mut metrics: Vec<Metric> = Vec::new();
        for slot in &self.collectors {
            metrics.extend(slot.cached.iter().cloned());
        }

        let mut snapshot = assemble(self.seq, &metrics);

        for enricher in &self.enrichers {
            if let Err(e) = enricher.enrich(&mut snapshot) {
                eprintln!("simon: enricher '{}' failed: {e}", enricher.id());
            }
        }

        snapshot.apps.sort_by_key(|g| std::cmp::Reverse(g.mem_bytes));

        let published = Arc::new(snapshot);
        self.latest.store(published.clone());
        self.emit_events(&published);
    }

    /// Runs the tick loop forever at 250 ms granularity (collectors honor
    /// their own `interval_hint`).
    pub fn run(&mut self) -> ! {
        loop {
            let started = Instant::now();
            self.tick();
            let elapsed = started.elapsed();
            if elapsed < Duration::from_millis(250) {
                std::thread::sleep(Duration::from_millis(250) - elapsed);
            }
        }
    }

    fn emit_events(&mut self, snap: &Arc<Snapshot>) {
        let mut events = vec![Event::SnapshotReady(snap.clone())];

        let current: HashMap<GroupId, String> =
            snap.apps.iter().map(|g| (g.id, g.display_name.clone())).collect();
        for (id, name) in &current {
            if !self.prev_groups.contains_key(id) && !self.prev_groups.is_empty() {
                events.push(Event::AppAppeared(*id, name.clone()));
            }
        }
        for (id, name) in &self.prev_groups {
            if !current.contains_key(id) {
                events.push(Event::AppGone(*id, name.clone()));
            }
        }
        self.prev_groups = current;

        let pressure = snap.memory.pressure;
        if self.prev_pressure.is_some_and(|p| p != pressure) {
            events.push(Event::PressureChanged(pressure));
        }
        self.prev_pressure = Some(pressure);

        let mut subs = self.subscribers.lock().expect("subscriber lock");
        subs.retain(|tx| events.iter().all(|e| tx.send(e.clone()).is_ok()));
    }
}

/// Builds the raw snapshot from collected metrics. Raw procs travel to the
/// GroupEnricher via `extra["proc.list"]`; the enricher removes the key.
fn assemble(seq: u64, metrics: &[Metric]) -> Snapshot {
    let mut memory = MemoryInfo::default();
    let mut cpu = CpuInfo::default();
    let mut extra = BTreeMap::new();

    for m in metrics {
        match (m.key.as_str(), &m.value) {
            ("mem.total", MetricValue::Bytes(v)) => memory.total = *v,
            ("mem.used", MetricValue::Bytes(v)) => memory.used = *v,
            ("mem.available", MetricValue::Bytes(v)) => memory.available = *v,
            ("mem.swap_used", MetricValue::Bytes(v)) => memory.swap_used = *v,
            ("mem.pressure", MetricValue::Json(v)) => {
                if let Ok(p) = serde_json::from_value(v.clone()) {
                    memory.pressure = p;
                }
            }
            ("cpu.aggregate", MetricValue::Pct(v)) => cpu.aggregate_pct = *v,
            ("cpu.per_core", MetricValue::Json(v)) => {
                if let Ok(cores) = serde_json::from_value::<Vec<f32>>(v.clone()) {
                    cpu.core_count = cores.len();
                    cpu.per_core = cores;
                }
            }
            ("proc.list", MetricValue::Procs(procs)) => {
                if let Ok(v) = serde_json::to_value(procs) {
                    extra.insert("proc.list".to_string(), v.into());
                }
            }
            // Unknown keys land in extra untouched — the plugin escape hatch.
            (key, MetricValue::Json(v)) => {
                extra.insert(key.to_string(), v.clone().into());
            }
            (key, MetricValue::Bytes(v)) => {
                extra.insert(key.to_string(), serde_json::json!(v).into());
            }
            (key, MetricValue::Pct(v)) => {
                extra.insert(key.to_string(), serde_json::json!(v).into());
            }
            (key, MetricValue::Count(v)) => {
                extra.insert(key.to_string(), serde_json::json!(v).into());
            }
            (key, MetricValue::Procs(_)) => {
                eprintln!("simon: ignoring unexpected proc list under key '{key}'");
            }
        }
    }

    Snapshot { seq, taken_at: SystemTime::now(), memory, cpu, apps: Vec::new(), extra }
}

#[cfg(test)]
mod tests {
    use super::*;
    use simon_plugin_api::{EnrichStage, Pid, ProcRecord};

    struct FakeProcs(Vec<ProcRecord>);

    impl Collector for FakeProcs {
        fn id(&self) -> &'static str {
            "fake-proc"
        }
        fn collect(&mut self, _: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
            Ok(vec![Metric::new("proc.list", MetricValue::Procs(self.0.clone()))])
        }
    }

    struct Failing;

    impl Collector for Failing {
        fn id(&self) -> &'static str {
            "failing"
        }
        fn collect(&mut self, _: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
            Err(PluginError::Collect("boom".into()))
        }
    }

    struct MemOnly;

    impl Collector for MemOnly {
        fn id(&self) -> &'static str {
            "mem-only"
        }
        fn collect(&mut self, _: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
            Ok(vec![Metric::new("mem.total", MetricValue::Bytes(16_000_000_000))])
        }
    }

    fn rec(pid: u32, name: &str) -> ProcRecord {
        ProcRecord {
            pid: Pid(pid),
            parent: None,
            name: name.into(),
            exe: None,
            cpu_pct: 1.0,
            rss_bytes: 100,
        }
    }

    #[test]
    fn tick_publishes_and_raw_procs_land_in_extra() {
        let mut engine = Engine::builder()
            .collector(FakeProcs(vec![rec(1, "a"), rec(2, "b")]))
            .build()
            .unwrap();
        engine.tick();
        let snap = engine.snapshot();
        assert_eq!(snap.seq, 1);
        let procs = snap.extra.get("proc.list").expect("raw procs in extra");
        assert_eq!(procs.as_array().unwrap().len(), 2);
    }

    #[test]
    fn failing_collector_does_not_poison() {
        let mut engine =
            Engine::builder().collector(Failing).collector(MemOnly).build().unwrap();
        engine.tick();
        let snap = engine.snapshot();
        assert_eq!(snap.memory.total, 16_000_000_000);
    }

    #[test]
    fn unknown_action_is_an_error() {
        let engine = Engine::builder().collector(MemOnly).build().unwrap();
        let req = ActionRequest { action: "nope".into(), params: BTreeMap::new() };
        assert!(matches!(engine.execute(&req), Err(EngineError::UnknownAction(_))));
    }

    // AppGone/AppAppeared events are exercised in enrich::group tests where
    // real groups exist; a slim version here uses a stub enricher.
    struct StubGrouper;

    impl Enricher for StubGrouper {
        fn id(&self) -> &'static str {
            "stub-group"
        }
        fn stage(&self) -> EnrichStage {
            EnrichStage::Group
        }
        fn enrich(&self, snapshot: &mut Snapshot) -> Result<(), PluginError> {
            // One group per raw proc, keyed by name.
            let Some(raw) = snapshot.extra.remove("proc.list") else {
                return Ok(());
            };
            let procs: Vec<ProcRecord> =
                serde_json::from_value(raw.0).map_err(|e| PluginError::Enrich(e.to_string()))?;
            for p in procs {
                snapshot.apps.push(simon_plugin_api::AppGroup {
                    id: GroupId::from_name(&p.name),
                    display_name: p.name.clone(),
                    kind: simon_plugin_api::GroupKind::Background,
                    pids: vec![p.pid],
                    root_pid: p.pid,
                    cpu_pct: p.cpu_pct,
                    mem_bytes: p.rss_bytes,
                    human: Default::default(),
                });
            }
            Ok(())
        }
    }

    struct SwappableProcs(Arc<Mutex<Vec<ProcRecord>>>);

    impl Collector for SwappableProcs {
        fn id(&self) -> &'static str {
            "swappable"
        }
        fn interval_hint(&self) -> Duration {
            Duration::ZERO
        }
        fn collect(&mut self, _: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
            Ok(vec![Metric::new(
                "proc.list",
                MetricValue::Procs(self.0.lock().unwrap().clone()),
            )])
        }
    }

    #[test]
    fn app_gone_event_on_disappearance() {
        let procs = Arc::new(Mutex::new(vec![rec(1, "keeper"), rec(2, "goner")]));
        let mut engine = Engine::builder()
            .collector(SwappableProcs(procs.clone()))
            .enricher(StubGrouper)
            .build()
            .unwrap();
        let rx = engine.subscribe();
        engine.tick();
        procs.lock().unwrap().retain(|p| p.name != "goner");
        engine.tick();

        let gone: Vec<String> = rx
            .try_iter()
            .filter_map(|e| match e {
                Event::AppGone(_, name) => Some(name),
                _ => None,
            })
            .collect();
        assert_eq!(gone, vec!["goner".to_string()]);
    }
}
