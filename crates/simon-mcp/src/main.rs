//! simon-mcp: Claude answers "what's eating my RAM?" with real data.
//!
//! Design rule (docs/06): return humanized strings + compact numbers, never
//! raw process dumps — the consumer is a language model; pre-digested data
//! means fewer tokens and better answers.

use std::sync::Mutex;
use std::time::Duration;

use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    schemars, tool, tool_handler, tool_router,
    transport::stdio,
};
use simon_core::act::{QuitAppActor, quit::quit_request};
use simon_core::collect::{CpuCollector, MemCollector, ProcCollector};
use simon_core::engine::Engine;
use simon_core::enrich::{ClassifyEnricher, GroupEnricher, HumanizeEnricher};
use simon_plugin_api::{ActionOutcome, GroupKind, Snapshot};

/// Prefer a running simond (collection state benefits from continuity —
/// Claude sessions are ephemeral); fall back to an embedded engine.
enum Backend {
    Daemon,
    Embedded(Mutex<Engine>),
}

impl Backend {
    fn detect() -> Self {
        if simon_client::Client::connect_default().is_ok() {
            eprintln!("simon-mcp: using running simond");
            return Backend::Daemon;
        }
        eprintln!("simon-mcp: no daemon; embedding engine");
        let mut engine = Engine::builder()
            .collector(ProcCollector::new())
            .collector(MemCollector::new())
            .collector(CpuCollector::new())
            .collector(simon_plugin_extensions::ExtensionsCollector::new())
            .enricher(GroupEnricher)
            .enricher(ClassifyEnricher)
            .enricher(HumanizeEnricher)
            .actor(QuitAppActor)
            .build()
            .expect("built-in engine construction cannot fail");
        engine.tick();
        std::thread::sleep(Duration::from_millis(400));
        engine.tick_forced();
        Backend::Embedded(Mutex::new(engine))
    }

    fn snapshot(&self) -> Result<Snapshot, McpError> {
        match self {
            Backend::Daemon => simon_client::Client::connect_default()
                .and_then(|mut c| c.snapshot())
                .map_err(internal),
            Backend::Embedded(engine) => {
                let mut engine = engine.lock().expect("engine lock");
                engine.tick_forced();
                Ok((*engine.snapshot()).clone())
            }
        }
    }

    fn quit(&self, group_id: simon_plugin_api::GroupId, force: bool) -> Result<ActionOutcome, McpError> {
        let req = quit_request(group_id, force);
        match self {
            Backend::Daemon => simon_client::Client::connect_default()
                .and_then(|mut c| c.action(req))
                .map_err(internal),
            Backend::Embedded(engine) => {
                engine.lock().expect("engine lock").execute(&req).map_err(internal)
            }
        }
    }
}

fn internal(e: impl std::fmt::Display) -> McpError {
    McpError::internal_error(e.to_string(), None)
}

fn kind_label(kind: &GroupKind) -> &'static str {
    match kind {
        GroupKind::UserApp { .. } => "your app",
        GroupKind::System => "system (untouchable)",
        GroupKind::Background => "background helper",
        GroupKind::Dev => "dev tool",
    }
}

fn extra_str<'a>(snap: &'a Snapshot, key: &str) -> &'a str {
    snap.extra.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListAppsRequest {
    /// Include system processes (hidden by default; they're not actionable)
    #[serde(default)]
    pub include_system: bool,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct AppDetailRequest {
    /// App name, case-insensitive substring match ("brave", "slack")
    pub name: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct QuitAppRequest {
    /// App name, case-insensitive substring match
    pub name: String,
    /// SIGKILL instead of a graceful quit (only after graceful failed)
    #[serde(default)]
    pub force: bool,
}

#[derive(Clone)]
pub struct SimonServer {
    backend: std::sync::Arc<Backend>,
    // Read by the #[tool_handler] macro expansion; rustc's dead-code lint
    // can't see through it.
    #[allow(dead_code)]
    tool_router: ToolRouter<SimonServer>,
}

impl SimonServer {
    pub fn new() -> Self {
        Self {
            backend: std::sync::Arc::new(Backend::detect()),
            tool_router: Self::tool_router(),
        }
    }

    fn find_group<'a>(
        snap: &'a Snapshot,
        name: &str,
    ) -> Result<&'a simon_plugin_api::AppGroup, McpError> {
        let needle = name.to_lowercase();
        let matches: Vec<_> = snap
            .apps
            .iter()
            .filter(|g| g.display_name.to_lowercase().contains(&needle))
            .collect();
        match matches.as_slice() {
            [] => Err(McpError::invalid_params(
                format!("no running app matches \"{name}\""),
                None,
            )),
            [one] => Ok(one),
            several => several
                .iter()
                .find(|g| g.display_name.to_lowercase() == needle)
                .copied()
                .ok_or_else(|| {
                    let names: Vec<_> =
                        several.iter().map(|g| g.display_name.clone()).collect();
                    McpError::invalid_params(
                        format!("\"{name}\" is ambiguous: {}", names.join(", ")),
                        None,
                    )
                }),
        }
    }
}

impl Default for SimonServer {
    fn default() -> Self {
        Self::new()
    }
}

#[tool_router]
impl SimonServer {
    #[tool(
        description = "One-paragraph humanized overview: memory state, CPU state, and the top 5 memory users grouped by app. Call this first.",
        annotations(title = "System overview", read_only_hint = true, destructive_hint = false)
    )]
    fn system_overview(&self) -> Result<CallToolResult, McpError> {
        let snap = self.backend.snapshot()?;
        let mut lines = vec![
            format!(
                "Memory: {} — {}",
                extra_str(&snap, "human.memory_amounts"),
                extra_str(&snap, "human.memory")
            ),
            format!("CPU: {}", extra_str(&snap, "human.cpu")),
            String::new(),
            "Top memory users:".to_string(),
        ];
        for g in snap.apps.iter().take(5) {
            lines.push(format!(
                "- {} — {} ({}, {})",
                g.display_name,
                g.human.summary,
                kind_label(&g.kind),
                g.human.cpu,
            ));
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(lines.join("\n"))]))
    }

    #[tool(
        description = "All app groups sorted by memory. Each row: name, memory, CPU, classification, process count.",
        annotations(title = "List apps", read_only_hint = true, destructive_hint = false)
    )]
    fn list_apps(
        &self,
        Parameters(req): Parameters<ListAppsRequest>,
    ) -> Result<CallToolResult, McpError> {
        let snap = self.backend.snapshot()?;
        let rows: Vec<String> = snap
            .apps
            .iter()
            .filter(|g| req.include_system || g.kind != GroupKind::System)
            .map(|g| {
                format!(
                    "{} | {} | {:.0}% cpu | {} | {} procs",
                    g.display_name,
                    g.human.mem,
                    g.cpu_pct,
                    kind_label(&g.kind),
                    g.pids.len()
                )
            })
            .collect();
        Ok(CallToolResult::success(vec![ContentBlock::text(rows.join("\n"))]))
    }

    #[tool(
        description = "Detail for one app group: memory, CPU, classification, pids, and per-extension breakdown when the app hosts extensions.",
        annotations(title = "App detail", read_only_hint = true, destructive_hint = false)
    )]
    fn app_detail(
        &self,
        Parameters(req): Parameters<AppDetailRequest>,
    ) -> Result<CallToolResult, McpError> {
        let snap = self.backend.snapshot()?;
        let g = Self::find_group(&snap, &req.name)?;
        let mut lines = vec![
            format!("{} — {}", g.display_name, g.human.summary),
            format!("kind: {}", kind_label(&g.kind)),
            format!("cpu: {}", g.human.cpu),
            format!(
                "pids: {}",
                g.pids.iter().map(|p| p.0.to_string()).collect::<Vec<_>>().join(", ")
            ),
        ];
        // Extensions breakdown, if this app hosts any.
        if let Some(reports) = snap.extra.get("extensions.by_app").and_then(|v| v.as_array()) {
            for report in reports {
                let host = report.get("host").and_then(|v| v.as_str()).unwrap_or("");
                if !host.to_lowercase().contains(&req.name.to_lowercase()) {
                    continue;
                }
                lines.push("inside it:".to_string());
                for row in report.get("rows").and_then(|v| v.as_array()).into_iter().flatten() {
                    let name = row.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                    let mem = row.get("mem_bytes").and_then(|v| v.as_u64()).unwrap_or(0);
                    let note = row
                        .get("note")
                        .and_then(|v| v.as_str())
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default();
                    lines.push(format!(
                        "- {name}: {}{note}",
                        simon_core::enrich::humanize::bytes(mem)
                    ));
                }
            }
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(lines.join("\n"))]))
    }

    #[tool(
        description = "Quit an app (graceful; force=true to SIGKILL after a graceful attempt failed). Refuses system processes and simon itself. Frees the memory the app was using.",
        annotations(
            title = "Quit app",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false
        )
    )]
    fn quit_app(
        &self,
        Parameters(req): Parameters<QuitAppRequest>,
    ) -> Result<CallToolResult, McpError> {
        let snap = self.backend.snapshot()?;
        let g = Self::find_group(&snap, &req.name)?;
        match self.backend.quit(g.id, req.force)? {
            ActionOutcome::Done { message } | ActionOutcome::Pending { hint: message } => {
                Ok(CallToolResult::success(vec![ContentBlock::text(message)]))
            }
            // Refusals surface as tool errors with the friendly reason —
            // the model relays it verbatim.
            ActionOutcome::Refused { reason } => Err(McpError::invalid_params(reason, None)),
        }
    }
}

#[tool_handler]
impl ServerHandler for SimonServer {
    fn get_info(&self) -> ServerInfo {
        let mut implementation = Implementation::from_build_env();
        implementation.name = "simon".into();
        implementation.version = env!("CARGO_PKG_VERSION").into();
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(implementation)
            .with_instructions(
                "simon: a human-friendly system monitor. Call system_overview first \
                 for the digest; use quit_app only when the user asks to close something."
                    .to_string(),
            )
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // stdout is the protocol channel — never print to it.
    let service = SimonServer::new().serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
