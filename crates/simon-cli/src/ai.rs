//! `simon ai`: running agents (top-style) and token/cost totals.

use std::io::Write as _;

use owo_colors::OwoColorize;
use simon_plugin_ai::{
    AgentRow, AgentState, AiReport, AiUsage, Cost, GroupBy, Period, TotalsRow, Usage,
};

/// "950", "12.3k", "4.5M", "1.2B".
pub fn tokens(n: u64) -> String {
    let f = n as f64;
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", f / 1e3)
    } else if n < 1_000_000_000 {
        format!("{:.1}M", f / 1e6)
    } else {
        format!("{:.2}B", f / 1e9)
    }
}

fn usd(v: f64) -> String {
    if v >= 100.0 { format!("${v:.0}") } else if v >= 0.01 { format!("${v:.2}") } else if v > 0.0 { "<$0.01".into() } else { "$0".into() }
}

/// "—" when nothing was priced; "≥ $x" when some tokens had no price.
pub fn cost(c: &Cost, u: &Usage) -> String {
    match c.known_usd(u.total()) {
        None => "—".to_string(),
        Some(v) if c.unpriced_tokens > 0 => format!("≥ {}", usd(v)),
        Some(v) => usd(v),
    }
}

fn clip(s: &str, w: usize) -> String {
    if s.chars().count() <= w {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(w.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

/// Windows are round numbers: "1M", "200k", "258k".
fn window(n: u64) -> String {
    if n >= 1_000_000 && n % 1_000_000 == 0 {
        format!("{}M", n / 1_000_000)
    } else if n >= 1_000 {
        format!("{}k", n / 1_000)
    } else {
        n.to_string()
    }
}

fn context(a: &AgentRow) -> String {
    match (a.context_used, a.context_window) {
        (Some(u), Some(w)) if w > 0 => {
            format!("{}/{} {:>3.0}%", tokens(u), window(w), u as f64 * 100.0 / w as f64)
        }
        (Some(u), None) => tokens(u),
        _ => "—".to_string(),
    }
}

pub fn render_live(r: &AiReport, color: bool) -> String {
    let mut out = String::new();
    let working = r.agents.iter().filter(|a| a.state == AgentState::Working).count();
    let head = format!(
        "AI agents — {} running, {} working   (≈ costs at API list prices as of {})\n\n",
        r.agents.len(),
        working,
        r.prices.as_of
    );
    out.push_str(&if color { head.bold().to_string() } else { head });

    if r.agents.is_empty() {
        out.push_str("No Claude Code, Codex, Grok or Kimi agents are running.\n");
    } else {
        let pw = r.agents.iter().map(|a| a.project.chars().count()).max().unwrap_or(7).clamp(7, 22);
        let mw = r
            .agents
            .iter()
            .map(|a| a.model.as_deref().unwrap_or("—").chars().count())
            .max()
            .unwrap_or(5)
            .clamp(5, 22);
        out.push_str(&format!(
            "{:<12} {:<pw$}  {:<mw$}  {:<6}  {:<7}  {:>7}  {:>14}  {:>7}  {:>8}\n",
            "TOOL", "PROJECT", "MODEL", "EFFORT", "STATE", "TOK/MIN", "CONTEXT", "SESSION", "≈ COST"
        ));
        for a in &r.agents {
            let state = format!("{:<7}", a.state.label());
            let state = if color {
                match a.state {
                    AgentState::Working => state.green().bold().to_string(),
                    AgentState::Waiting => state.yellow().to_string(),
                    AgentState::Idle => state.dimmed().to_string(),
                }
            } else {
                state
            };
            out.push_str(&format!(
                "{:<12} {:<pw$}  {:<mw$}  {:<6}  {state}  {:>7}  {:>14}  {:>7}  {:>8}\n",
                a.tool.label(),
                clip(&a.project, pw),
                clip(a.model.as_deref().unwrap_or("—"), mw),
                clip(a.effort.as_deref().unwrap_or("—"), 6),
                if a.tokens_per_min == 0 { "—".to_string() } else { tokens(a.tokens_per_min) },
                context(a),
                tokens(a.session.total()),
                cost(&a.session_cost, &a.session),
            ));
        }
    }

    if let Some(today) = r.period(Period::Today) {
        out.push_str(&format!(
            "\nToday: {} tokens · ≈ {}",
            tokens(today.total.total()),
            cost(&today.cost, &today.total)
        ));
        if let Some(sub) = today.subscription_usd {
            out.push_str(&format!(" (your subscriptions: {} a day)", usd(sub)));
        }
        out.push('\n');
        let top: Vec<String> = today.by["project"]
            .iter()
            .take(5)
            .map(|row| format!("{} {}", row.label, cost(&row.cost, &row.usage)))
            .collect();
        if !top.is_empty() {
            out.push_str(&format!("Top projects: {}\n", top.join(" · ")));
        }
    }
    out.push_str("(`simon ai totals --period 7d --by model` for more)\n");
    out
}

pub fn render_totals(r: &AiReport, period: Period, by: GroupBy, color: bool) -> String {
    let Some(t) = r.period(period) else { return "No totals yet.\n".to_string() };
    let rows: &[TotalsRow] = t.by.get(by.key()).map_or(&[], Vec::as_slice);
    let span = match period {
        Period::Today => "Today",
        Period::Week => "Last 7 days",
        Period::Month => "Last 30 days",
        Period::All => "All time",
    };
    let mut out = String::new();
    let head = format!(
        "{span} · by {}   (≈ cost at API list prices as of {})\n\n",
        by.key(),
        r.prices.as_of
    );
    out.push_str(&if color { head.bold().to_string() } else { head });
    if rows.is_empty() {
        out.push_str("No agent usage in this period.\n");
        return out;
    }
    let show_sub = t.subscription_usd.is_some();
    let lw = rows.iter().map(|r| r.label.chars().count()).max().unwrap_or(5).clamp(7, 36);
    let mut header = format!(
        "{:<lw$}  {:>8}  {:>8}  {:>8}  {:>8}  {:>8}  {:>10}",
        by.key().to_uppercase(),
        "INPUT",
        "OUTPUT",
        "CACHE W",
        "CACHE R",
        "TOTAL",
        "≈ API COST"
    );
    if show_sub {
        header.push_str(&format!("  {:>12}", "SUBSCRIPTION"));
    }
    out.push_str(&header);
    out.push('\n');
    let line = |label: &str, u: &Usage, c: &Cost, sub: Option<f64>| {
        let mut s = format!(
            "{:<lw$}  {:>8}  {:>8}  {:>8}  {:>8}  {:>8}  {:>10}",
            clip(label, lw),
            tokens(u.input),
            tokens(u.output),
            tokens(u.cache_write),
            tokens(u.cache_read),
            tokens(u.total()),
            cost(c, u)
        );
        if show_sub {
            s.push_str(&format!("  {:>12}", sub.map_or("—".to_string(), usd)));
        }
        s.push('\n');
        s
    };
    for row in rows {
        out.push_str(&line(&row.label, &row.usage, &row.cost, row.subscription_usd));
    }
    let total = line("TOTAL", &t.total, &t.cost, t.subscription_usd);
    out.push_str(&if color { total.bold().to_string() } else { total });

    if rows.iter().any(|r| r.cost.unpriced_tokens > 0) {
        out.push_str("\n— = model not in the price table (not guessed); ≥ = partly unpriced.\n");
    }
    if !show_sub {
        out.push_str(
            "\nPaying a subscription? Add its monthly price under [ai.subscriptions] in\n\
             ~/.simon/config.toml to see what it costs per project and model.\n",
        );
    }
    out
}

/// Where the report comes from: a running simond (its index is warm and
/// incremental) or a one-shot local scan.
pub enum Source {
    Local(Box<AiUsage>),
    Daemon(simon_client::Client),
}

impl Source {
    pub fn open(daemon: bool) -> Self {
        if daemon {
            match simon_client::Client::connect_default() {
                Ok(c) => Source::Daemon(c),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        } else {
            let mut usage = AiUsage::new();
            let started = std::time::Instant::now();
            usage.refresh();
            if started.elapsed().as_secs() >= 2 {
                eprintln!(
                    "(read every agent log in {:.1} s — `simond` keeps this warm: `simon --daemon ai`)",
                    started.elapsed().as_secs_f64()
                );
            }
            Source::Local(Box::new(usage))
        }
    }

    pub fn report(&mut self) -> AiReport {
        match self {
            Source::Local(u) => {
                u.refresh();
                u.report()
            }
            Source::Daemon(c) => {
                let snap = c.snapshot().unwrap_or_else(|e| {
                    eprintln!("{e}");
                    std::process::exit(1);
                });
                simon_plugin_ai::from_snapshot(&snap).unwrap_or_else(|| {
                    eprintln!(
                        "simond has no AI usage yet — it is still reading agent logs (first scan), \
                         or it is an older simond without the AI plugin."
                    );
                    std::process::exit(1);
                })
            }
        }
    }
}

pub fn watch(mut source: Source, color: bool) -> ! {
    loop {
        let r = source.report();
        print!(
            "\x1b[H{}\n(live — updates every 2 seconds · ctrl-c to quit)\x1b[J",
            render_live(&r, color)
        );
        let _ = std::io::stdout().flush();
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}
