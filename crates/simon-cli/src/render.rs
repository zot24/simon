//! Terminal rendering: gauges + the app table. All prose comes from the
//! core's humanizer — this module lays out, never invents copy.

use std::io::IsTerminal;

use owo_colors::OwoColorize;
use simon_core::enrich::humanize;
use simon_plugin_api::{GroupKind, Pressure, Snapshot};

const BAR_WIDTH: usize = 18;

pub fn use_color() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn bar(ratio: f64) -> String {
    let filled = ((ratio.clamp(0.0, 1.0)) * BAR_WIDTH as f64).round() as usize;
    format!("{}{}", "█".repeat(filled), "░".repeat(BAR_WIDTH - filled))
}

fn kind_badge(kind: &GroupKind) -> &'static str {
    match kind {
        GroupKind::UserApp { .. } => "🟢 your app",
        GroupKind::System => "🔒 system",
        GroupKind::Background => "⚙️ background",
        GroupKind::Dev => "🛠 dev tool",
    }
}

pub fn render(snap: &Snapshot, show_all: bool, color: bool) -> String {
    let mut out = String::new();

    // Gauges.
    let mem = &snap.memory;
    let mem_ratio = if mem.total > 0 { mem.used as f64 / mem.total as f64 } else { 0.0 };
    let mem_bar = bar(mem_ratio);
    let mem_bar = if color {
        match mem.pressure {
            Pressure::Ok => mem_bar.green().to_string(),
            Pressure::Warn => mem_bar.yellow().to_string(),
            Pressure::Critical => mem_bar.red().to_string(),
        }
    } else {
        mem_bar
    };
    out.push_str(&format!(
        "Memory: {} {} of {} — {}\n",
        mem_bar,
        humanize::bytes(mem.used),
        humanize::bytes(mem.total),
        humanize::pressure_sentence(mem.pressure).to_lowercase(),
    ));

    let cpu_ratio = (snap.cpu.aggregate_pct as f64 / 100.0).clamp(0.0, 1.0);
    let cpu_bar = bar(cpu_ratio);
    let cpu_bar = if color {
        if cpu_ratio < 0.75 { cpu_bar.green().to_string() } else { cpu_bar.red().to_string() }
    } else {
        cpu_bar
    };
    out.push_str(&format!(
        "CPU:    {} {}\n\n",
        cpu_bar,
        humanize::machine_cpu_sentence(snap.cpu.aggregate_pct),
    ));

    // Table.
    let visible: Vec<_> = snap
        .apps
        .iter()
        .filter(|g| show_all || g.kind != GroupKind::System)
        .collect();

    let name_width = visible
        .iter()
        .map(|g| g.display_name.chars().count())
        .chain(std::iter::once("APP".len()))
        .max()
        .unwrap_or(3)
        .min(32);

    out.push_str(&format!(
        "{:<name_width$}  {:>8}  {:>5}  WHAT IS IT?\n",
        "APP", "MEMORY", "CPU"
    ));
    for g in &visible {
        let name: String = g.display_name.chars().take(32).collect();
        let procs = if g.pids.len() > 1 {
            format!(" · {} processes", g.pids.len())
        } else {
            String::new()
        };
        let cpu_cell = format!("{:>4.0}%", g.cpu_pct);
        // A whole busy core deserves attention — match the dashboard's cue.
        let cpu_cell = if color && g.cpu_pct >= 90.0 {
            cpu_cell.yellow().bold().to_string()
        } else {
            cpu_cell
        };
        out.push_str(&format!(
            "{name:<name_width$}  {:>8}  {cpu_cell}  {}{procs}\n",
            g.human.mem,
            kind_badge(&g.kind),
        ));
    }

    let hidden = snap.apps.len() - visible.len();
    if hidden > 0 {
        out.push_str(&format!(
            "\n({hidden} system items hidden — safe to ignore; --all to show)\n"
        ));
    }
    if snap
        .extra
        .get("extensions.by_app")
        .and_then(|v| v.as_array())
        .is_some_and(|r| !r.is_empty())
    {
        out.push_str("(some apps host extensions — `simon ext` looks inside them)\n");
    }
    out
}

/// The `simon ext` view: what's running INSIDE your apps.
pub fn render_extensions(snap: &Snapshot) -> String {
    let Some(reports) = snap.extra.get("extensions.by_app").and_then(|v| v.as_array()) else {
        return "No extension data yet — is the extensions plugin registered?\n".to_string();
    };
    if reports.is_empty() {
        return "No extension-hosting apps (browsers, editors) are running right now.\n"
            .to_string();
    }

    let mut out = String::new();
    out.push_str("Inside your apps:\n");
    for report in reports {
        let host = report.get("host").and_then(|v| v.as_str()).unwrap_or("?");
        out.push_str(&format!("\n{host}\n"));
        let Some(rows) = report.get("rows").and_then(|v| v.as_array()) else { continue };
        for row in rows {
            let name = row.get("name").and_then(|v| v.as_str()).unwrap_or("?");
            let mem = row.get("mem_bytes").and_then(|v| v.as_u64()).unwrap_or(0);
            let cpu = row.get("cpu_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let name_short: String = name.chars().take(42).collect();
            out.push_str(&format!(
                "  {name_short:<42} {:>8}  {cpu:>4.0}%\n",
                humanize::bytes(mem)
            ));
            if let Some(note) = row.get("note").and_then(|v| v.as_str()) {
                out.push_str(&format!("      ({note})\n"));
            }
            if let Some(installed) = row.get("installed").and_then(|v| v.as_array()) {
                let names: Vec<&str> =
                    installed.iter().filter_map(|v| v.as_str()).collect();
                out.push_str(&format!(
                    "      installed: {}\n",
                    names.join(", ")
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use simon_plugin_api::{AppGroup, GroupId, HumanText, MemoryInfo, Pid};

    #[test]
    fn renders_and_hides_system() {
        let mut snap = Snapshot {
            memory: MemoryInfo {
                total: 16_000_000_000,
                used: 15_000_000_000,
                available: 1_000_000_000,
                swap_used: 0,
                pressure: Pressure::Warn,
            },
            ..Snapshot::default()
        };
        snap.apps.push(AppGroup {
            id: GroupId::from_name("Brave Browser"),
            display_name: "Brave Browser".into(),
            kind: GroupKind::UserApp { bundle_path: "/Applications/Brave Browser.app".into() },
            pids: vec![Pid(1), Pid(2)],
            root_pid: Pid(1),
            cpu_pct: 2.0,
            mem_bytes: 3_800_000_000,
            human: HumanText {
                mem: "3.8 GB".into(),
                cpu: String::new(),
                summary: String::new(),
            },
        });
        snap.apps.push(AppGroup {
            id: GroupId::from_name("Finder"),
            display_name: "Finder".into(),
            kind: GroupKind::System,
            pids: vec![Pid(3)],
            root_pid: Pid(3),
            cpu_pct: 0.0,
            mem_bytes: 100_000_000,
            human: HumanText { mem: "100 MB".into(), cpu: String::new(), summary: String::new() },
        });

        let plain = render(&snap, false, false);
        assert!(plain.contains("Brave Browser"));
        assert!(!plain.contains("Finder"), "System hidden by default");
        assert!(plain.contains("1 system items hidden"));
        assert!(plain.contains("getting full"));

        let all = render(&snap, true, false);
        assert!(all.contains("Finder"));
        assert!(all.contains("🔒 system"));
    }
}
