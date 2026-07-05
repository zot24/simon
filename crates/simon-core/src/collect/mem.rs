//! Memory totals + pressure collector.

use std::time::Duration;

use simon_plugin_api::{CollectCtx, Collector, Metric, MetricValue, PluginError, Pressure};
use sysinfo::{MemoryRefreshKind, System};

use super::macos;

pub struct MemCollector {
    sys: System,
}

impl MemCollector {
    pub fn new() -> Self {
        Self { sys: System::new() }
    }
}

impl Default for MemCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// Threshold fallback when the kernel doesn't report a pressure level.
fn pressure_from_usage(used: u64, total: u64) -> Pressure {
    if total == 0 {
        return Pressure::Ok;
    }
    let ratio = used as f64 / total as f64;
    if ratio > 0.95 {
        Pressure::Critical
    } else if ratio > 0.85 {
        Pressure::Warn
    } else {
        Pressure::Ok
    }
}

impl Collector for MemCollector {
    fn id(&self) -> &'static str {
        "mem"
    }

    fn interval_hint(&self) -> Duration {
        Duration::from_secs(2)
    }

    fn collect(&mut self, _ctx: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
        self.sys
            .refresh_memory_specifics(MemoryRefreshKind::everything());
        let total = self.sys.total_memory();
        let used = self.sys.used_memory();
        let pressure =
            macos::memory_pressure_level().unwrap_or_else(|| pressure_from_usage(used, total));
        Ok(vec![
            Metric::new("mem.total", MetricValue::Bytes(total)),
            Metric::new("mem.used", MetricValue::Bytes(used)),
            Metric::new("mem.available", MetricValue::Bytes(self.sys.available_memory())),
            Metric::new("mem.swap_used", MetricValue::Bytes(self.sys.used_swap())),
            Metric::new(
                "mem.pressure",
                MetricValue::Json(
                    serde_json::to_value(pressure)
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
    fn thresholds() {
        assert_eq!(pressure_from_usage(50, 100), Pressure::Ok);
        assert_eq!(pressure_from_usage(86, 100), Pressure::Warn);
        assert_eq!(pressure_from_usage(96, 100), Pressure::Critical);
        assert_eq!(pressure_from_usage(0, 0), Pressure::Ok);
    }

    #[test]
    fn live_smoke() {
        let mut c = MemCollector::new();
        let ctx = CollectCtx { seq: 0, since_last: Duration::ZERO };
        let metrics = c.collect(&ctx).unwrap();
        let MetricValue::Bytes(total) = metrics[0].value else {
            panic!("mem.total should be Bytes");
        };
        // Guards the bytes-vs-KB regression: any real machine has ≥ 1 GB.
        assert!(total >= 1_000_000_000, "total memory {total} looks like KB, not bytes");
    }
}
