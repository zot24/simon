//! Every user-facing string in the ecosystem is generated here — one module,
//! one future i18n point. Frontends never invent copy.

use simon_plugin_api::{EnrichStage, Enricher, PluginError, Pressure, Snapshot};

pub struct HumanizeEnricher;

impl Default for HumanizeEnricher {
    fn default() -> Self {
        Self
    }
}

/// Decimal units, 1 decimal place at ≥ 1 GB: "640 MB", "3.8 GB".
pub fn bytes(n: u64) -> String {
    const GB: f64 = 1_000_000_000.0;
    const MB: f64 = 1_000_000.0;
    const KB: f64 = 1_000.0;
    let n = n as f64;
    if n >= GB {
        format!("{:.1} GB", n / GB)
    } else if n >= MB {
        format!("{:.0} MB", n / MB)
    } else if n >= KB {
        format!("{:.0} KB", n / KB)
    } else {
        format!("{n:.0} B")
    }
}

/// Group-level CPU phrase. `pct` is summed per-core (can exceed 100).
pub fn cpu_phrase(pct: f32) -> String {
    if pct < 5.0 {
        "barely using the processor".to_string()
    } else if pct < 90.0 {
        format!("using {pct:.0}% of a core")
    } else {
        let cores = (pct / 100.0).round().max(1.0) as u32;
        if cores == 1 {
            "using about 1 full core".to_string()
        } else {
            format!("using about {cores} full cores")
        }
    }
}

pub fn pressure_sentence(p: Pressure) -> &'static str {
    match p {
        Pressure::Ok => "Memory is fine",
        Pressure::Warn => "Memory is getting full — closing an app would help",
        Pressure::Critical => {
            "Memory is nearly full — your Mac is slowing down because of it"
        }
    }
}

/// Whole-machine CPU phrase for the header gauge.
pub fn machine_cpu_sentence(aggregate_pct: f32) -> String {
    if aggregate_pct < 30.0 {
        format!("{aggregate_pct:.0}% busy — plenty of headroom")
    } else if aggregate_pct < 75.0 {
        format!("{aggregate_pct:.0}% busy — working, but fine")
    } else {
        format!("{aggregate_pct:.0}% busy — the processor is under real load")
    }
}

fn proc_count(n: usize) -> String {
    if n == 1 { "1 process".to_string() } else { format!("{n} processes") }
}

impl Enricher for HumanizeEnricher {
    fn id(&self) -> &'static str {
        "humanize"
    }

    fn stage(&self) -> EnrichStage {
        EnrichStage::Humanize
    }

    fn enrich(&self, snapshot: &mut Snapshot) -> Result<(), PluginError> {
        for group in &mut snapshot.apps {
            group.human.mem = bytes(group.mem_bytes);
            group.human.cpu = cpu_phrase(group.cpu_pct);
            group.human.summary =
                format!("{} across {}", bytes(group.mem_bytes), proc_count(group.pids.len()));
        }
        // Machine-level sentences for remote frontends (dashboard, menu bar):
        // they must render our copy, never invent their own.
        snapshot.extra.insert(
            "human.memory".into(),
            serde_json::json!(pressure_sentence(snapshot.memory.pressure)).into(),
        );
        snapshot.extra.insert(
            "human.memory_amounts".into(),
            serde_json::json!(format!(
                "{} of {}",
                bytes(snapshot.memory.used),
                bytes(snapshot.memory.total)
            ))
            .into(),
        );
        snapshot.extra.insert(
            "human.cpu".into(),
            serde_json::json!(machine_cpu_sentence(snapshot.cpu.aggregate_pct)).into(),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_formatting() {
        // (input, expected) — decimal units, 1 dp at ≥ 1 GB
        let cases: &[(u64, &str)] = &[
            (0, "0 B"),
            (999, "999 B"),
            (1_000, "1 KB"),
            (640_000_000, "640 MB"),
            (999_499_999, "999 MB"),
            (1_000_000_000, "1.0 GB"),
            (1_500_000_000, "1.5 GB"),
            (3_800_000_000, "3.8 GB"),
            (17_179_869_184, "17.2 GB"),
        ];
        for (input, expected) in cases {
            assert_eq!(bytes(*input), *expected, "bytes({input})");
        }
    }

    #[test]
    fn cpu_phrases() {
        assert_eq!(cpu_phrase(0.5), "barely using the processor");
        assert_eq!(cpu_phrase(12.0), "using 12% of a core");
        assert_eq!(cpu_phrase(101.0), "using about 1 full core");
        assert_eq!(cpu_phrase(297.0), "using about 3 full cores");
    }

    #[test]
    fn pressure_sentences() {
        assert_eq!(pressure_sentence(Pressure::Ok), "Memory is fine");
        assert!(pressure_sentence(Pressure::Warn).contains("getting full"));
        assert!(pressure_sentence(Pressure::Critical).contains("nearly full"));
    }

    #[test]
    fn summaries_written() {
        use simon_plugin_api::{AppGroup, GroupId, GroupKind, HumanText, Pid};
        let mut snap = Snapshot::default();
        snap.apps.push(AppGroup {
            id: GroupId::from_name("node"),
            display_name: "node".into(),
            kind: GroupKind::Dev,
            pids: vec![Pid(1), Pid(2)],
            root_pid: Pid(1),
            cpu_pct: 1.0,
            mem_bytes: 3_800_000_000,
            human: HumanText::default(),
        });
        HumanizeEnricher.enrich(&mut snap).unwrap();
        assert_eq!(snap.apps[0].human.summary, "3.8 GB across 2 processes");
    }
}
