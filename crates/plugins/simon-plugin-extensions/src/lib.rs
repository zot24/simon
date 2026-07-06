//! simon-plugin-extensions: which extensions are eating your RAM?
//!
//! Tier 0 of docs/07 — pure process inspection, zero configuration:
//! - Editors (VS Code, Cursor, Windsurf, VSCodium): **per-extension** rows
//!   for spawned children (language servers, agent binaries — the heavy
//!   hitters), plus one honest shared-host row for in-editor JS.
//! - Chromium browsers: extensions **as a class** (one process per
//!   extension, countable but not nameable without a debug session).
//! - Raycast: one bucket (all extensions share a single Node process).
//!
//! Data lands in `Snapshot.extra["extensions.by_app"]`; graduation to a
//! typed field is an open ADR.

mod browser_profile;
mod model;

pub use model::{ExtRow, HostKind, HostReport, RawProc, analyze};

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use simon_plugin_api::{CollectCtx, Collector, Metric, MetricValue, PluginError};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Installed-extension lists change rarely; rescan the profile this often.
const INSTALLED_TTL: Duration = Duration::from_secs(300);

pub struct ExtensionsCollector {
    sys: System,
    /// package.json displayName cache, keyed by extension dir name.
    names: HashMap<String, String>,
    /// Per-browser installed-extension names, TTL-cached (fs scans).
    installed: HashMap<String, (Instant, Vec<String>)>,
    home: String,
}

impl ExtensionsCollector {
    pub fn new() -> Self {
        Self {
            sys: System::new(),
            names: HashMap::new(),
            installed: HashMap::new(),
            home: std::env::var("HOME").unwrap_or_default(),
        }
    }

    fn installed_for(&mut self, browser: &str) -> Vec<String> {
        if let Some((at, cached)) = self.installed.get(browser)
            && at.elapsed() < INSTALLED_TTL
        {
            return cached.clone();
        }
        let names =
            browser_profile::installed_extensions(browser, Path::new(&self.home));
        self.installed
            .insert(browser.to_string(), (Instant::now(), names.clone()));
        names
    }

    /// "ms-python.vscode-pylance" → "Pylance" via the extension's
    /// package.json displayName (cached; falls back to the name field,
    /// then to the identifier itself).
    fn display_name(&mut self, source: &str) -> String {
        if let Some(hit) = self.names.get(source) {
            return hit.clone();
        }
        let resolved = self.resolve_display_name(source).unwrap_or_else(|| source.to_string());
        self.names.insert(source.to_string(), resolved.clone());
        resolved
    }

    fn resolve_display_name(&self, source: &str) -> Option<String> {
        if let Some(builtin) = source.strip_prefix("built-in: ") {
            return Some(format!("{builtin} (built into the editor)"));
        }
        // Find the versioned dir for this ident under any known root.
        for root in [".vscode", ".cursor", ".windsurf", ".vscode-oss", ".vscode-insiders"] {
            let dir = Path::new(&self.home).join(root).join("extensions");
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with(source) {
                    continue;
                }
                let pkg = entry.path().join("package.json");
                let Ok(text) = std::fs::read_to_string(pkg) else { continue };
                let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                for key in ["displayName", "name"] {
                    if let Some(display) = json.get(key).and_then(|v| v.as_str())
                        && !display.starts_with('%') // unlocalized token
                    {
                        return Some(display.to_string());
                    }
                }
            }
        }
        None
    }
}

impl Default for ExtensionsCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for ExtensionsCollector {
    fn id(&self) -> &'static str {
        "extensions"
    }

    fn interval_hint(&self) -> Duration {
        // argv scanning is heavier than plain stats; 5 s is plenty for
        // "which extension is eating my RAM".
        Duration::from_secs(5)
    }

    fn collect(&mut self, _ctx: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_memory()
                .with_cpu()
                .with_exe(UpdateKind::OnlyIfNotSet)
                .with_cmd(UpdateKind::OnlyIfNotSet),
        );

        let procs: Vec<RawProc> = self
            .sys
            .processes()
            .values()
            .map(|p| RawProc {
                pid: p.pid().as_u32(),
                ppid: p.parent().map(|pp| pp.as_u32()),
                name: p.name().to_string_lossy().into_owned(),
                exe: p.exe().map(|e| e.to_string_lossy().into_owned()),
                argv: p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect(),
                rss_bytes: p.memory(),
                cpu_pct: p.cpu_usage(),
            })
            .collect();

        let mut reports = analyze(&procs, &self.home);

        // Prettify sources into human display names (cached fs lookups).
        for report in &mut reports {
            for row in &mut report.rows {
                if let Some(source) = row.source.clone() {
                    row.name = self.display_name(&source);
                }
            }
        }

        // Browser aggregates: attach the installed-extension names from the
        // profile on disk — "this memory belongs to some of these".
        for report in &mut reports {
            if report.kind != HostKind::Browser {
                continue;
            }
            let installed = self.installed_for(&report.host.clone());
            if installed.is_empty() {
                continue;
            }
            for row in &mut report.rows {
                row.installed = Some(installed.clone());
            }
        }

        Ok(vec![Metric::new(
            "extensions.by_app",
            MetricValue::Json(
                serde_json::to_value(&reports)
                    .map_err(|e| PluginError::Collect(e.to_string()))?,
            ),
        )])
    }
}
