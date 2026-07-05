//! CPU aggregate + per-core collector.

use simon_plugin_api::{CollectCtx, Collector, Metric, MetricValue, PluginError};
use sysinfo::System;

pub struct CpuCollector {
    sys: System,
}

impl CpuCollector {
    pub fn new() -> Self {
        Self { sys: System::new() }
    }
}

impl Default for CpuCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for CpuCollector {
    fn id(&self) -> &'static str {
        "cpu"
    }

    fn collect(&mut self, _ctx: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
        self.sys.refresh_cpu_usage();
        let per_core: Vec<f32> = self.sys.cpus().iter().map(|c| c.cpu_usage()).collect();
        Ok(vec![
            Metric::new("cpu.aggregate", MetricValue::Pct(self.sys.global_cpu_usage())),
            Metric::new(
                "cpu.per_core",
                MetricValue::Json(
                    serde_json::to_value(&per_core)
                        .map_err(|e| PluginError::Collect(e.to_string()))?,
                ),
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_smoke_two_refreshes() {
        let mut c = CpuCollector::new();
        let ctx = CollectCtx { seq: 0, since_last: std::time::Duration::ZERO };
        c.collect(&ctx).unwrap(); // first tick: deltas undefined
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL + std::time::Duration::from_millis(50));
        let metrics = c.collect(&ctx).unwrap();
        let MetricValue::Json(cores) = &metrics[1].value else {
            panic!("cpu.per_core should be Json");
        };
        assert!(!cores.as_array().unwrap().is_empty());
    }
}
