//! Push notifiers — edge consumers of engine events (deliberately NOT part
//! of the core plugin API; doc 05). First implementation: Telegram.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use simon_plugin_api::{Pressure, Snapshot};

use crate::source::{Happening, Hub};

/// Rate limit: at most one message per rule per this window.
const RULE_COOLDOWN: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(try_from = "String")]
pub enum Rule {
    /// "pressure_critical" — memory pressure reached Critical.
    PressureCritical,
    /// "app_over_gb:4" — some app group crossed N GB.
    AppOverGb(f64),
}

impl TryFrom<String> for Rule {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        if s == "pressure_critical" {
            return Ok(Rule::PressureCritical);
        }
        if let Some(n) = s.strip_prefix("app_over_gb:") {
            return n
                .parse::<f64>()
                .map(Rule::AppOverGb)
                .map_err(|e| format!("bad app_over_gb value: {e}"));
        }
        Err(format!("unknown notify rule: {s}"))
    }
}

pub trait Notifier: Send + Sync {
    fn name(&self) -> &'static str;
    fn notify(&self, text: &str) -> Result<(), String>;
}

/// Telegram Bot API sender. Config: bot token + chat id.
pub struct TelegramNotifier {
    pub bot_token: String,
    pub chat_id: String,
}

impl Notifier for TelegramNotifier {
    fn name(&self) -> &'static str {
        "telegram"
    }

    fn notify(&self, text: &str) -> Result<(), String> {
        let url = format!("https://api.telegram.org/bot{}/sendMessage", self.bot_token);
        ureq::post(&url)
            .send_json(serde_json::json!({ "chat_id": self.chat_id, "text": text }))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Watches hub events + snapshots, applies rules, rate-limits, sends.
/// Runs on its own thread; everything here is best-effort.
pub fn spawn_watcher(hub: &Hub, rules: Vec<Rule>, notifiers: Vec<Box<dyn Notifier>>) {
    if rules.is_empty() || notifiers.is_empty() {
        return;
    }
    let mut events = hub.events.subscribe();
    let snapshots = hub.snapshots.clone();

    std::thread::spawn(move || {
        let mut last_fired: HashMap<String, Instant> = HashMap::new();
        let mut fire = |key: String, text: String| {
            let now = Instant::now();
            if last_fired
                .get(&key)
                .is_some_and(|t| now.duration_since(*t) < RULE_COOLDOWN)
            {
                return;
            }
            last_fired.insert(key, now);
            for n in &notifiers {
                if let Err(e) = n.notify(&text) {
                    eprintln!("simon-server: {} notify failed: {e}", n.name());
                }
            }
        };

        loop {
            // blocking_recv: this is a plain thread, not a tokio task.
            let Ok(happening) = events.blocking_recv() else {
                return; // hub gone
            };
            let snap = snapshots.borrow().clone();
            match happening {
                Happening::PressureChanged(Pressure::Critical)
                    if rules.contains(&Rule::PressureCritical) =>
                {
                    fire("pressure_critical".into(), critical_text(&snap));
                }
                _ => {}
            }
            // Threshold rules are evaluated against the fresh snapshot on
            // every event (events arrive at least on app appear/gone).
            for rule in &rules {
                if let Rule::AppOverGb(gb) = rule {
                    let limit = (gb * 1e9) as u64;
                    for g in snap.apps.iter().filter(|g| g.mem_bytes > limit) {
                        fire(
                            format!("app_over_gb:{}:{}", gb, g.display_name),
                            format!(
                                "⚠️ {} is using {} — that's over your {gb} GB alert level.",
                                g.display_name, g.human.mem
                            ),
                        );
                    }
                }
            }
        }
    });
}

fn critical_text(snap: &Arc<Snapshot>) -> String {
    let top = snap
        .apps
        .first()
        .map(|g| format!(" {} is the biggest user at {}.", g.display_name, g.human.mem))
        .unwrap_or_default();
    format!("⚠️ Your Mac's memory is nearly full.{top}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_parse() {
        assert_eq!(Rule::try_from("pressure_critical".to_string()).unwrap(), Rule::PressureCritical);
        assert_eq!(Rule::try_from("app_over_gb:4".to_string()).unwrap(), Rule::AppOverGb(4.0));
        assert!(Rule::try_from("bogus".to_string()).is_err());
    }
}
