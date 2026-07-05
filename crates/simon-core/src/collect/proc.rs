//! Process list collector.

use simon_plugin_api::{CollectCtx, Collector, Metric, MetricValue, Pid, PluginError, ProcRecord};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Collects the raw process list. Holds a `sysinfo::System` across ticks —
/// per-process CPU% is delta-based and needs the previous refresh.
pub struct ProcCollector {
    sys: System,
}

impl ProcCollector {
    pub fn new() -> Self {
        Self { sys: System::new() }
    }

    fn refresh_kind() -> ProcessRefreshKind {
        ProcessRefreshKind::nothing()
            .with_memory()
            .with_cpu()
            .with_exe(UpdateKind::OnlyIfNotSet)
    }
}

impl Default for ProcCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for ProcCollector {
    fn id(&self) -> &'static str {
        "proc"
    }

    fn collect(&mut self, _ctx: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
        self.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, Self::refresh_kind());
        let procs: Vec<ProcRecord> = self
            .sys
            .processes()
            .values()
            .map(|p| ProcRecord {
                pid: Pid(p.pid().as_u32()),
                parent: p.parent().map(|pp| Pid(pp.as_u32())),
                name: p.name().to_string_lossy().into_owned(),
                exe: p.exe().map(|e| e.to_path_buf()),
                cpu_pct: p.cpu_usage(),
                rss_bytes: p.memory(),
            })
            .collect();
        Ok(vec![Metric::new("proc.list", MetricValue::Procs(procs))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_smoke() {
        let mut c = ProcCollector::new();
        let ctx = CollectCtx { seq: 0, since_last: std::time::Duration::ZERO };
        let metrics = c.collect(&ctx).unwrap();
        let MetricValue::Procs(procs) = &metrics[0].value else {
            panic!("proc.list should be Procs");
        };
        assert!(procs.len() > 10, "a live system has more than 10 processes");
        // Some processes must expose an exe path; some (SIP) may not.
        assert!(procs.iter().any(|p| p.exe.is_some()));
    }
}
