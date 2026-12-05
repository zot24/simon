//! The `[ai]` section of `~/.simon/config.toml`:
//!
//! ```toml
//! [ai]
//! # Folders whose agent usage is never read (prefix match, ~ allowed).
//! skip = ["~/clients/secret"]
//!
//! # What you pay per month, to compare with the API-price estimate and to
//! # split over projects and models. Key: a tool ("claude", "codex",
//! # "grok", "kimi"), or tool:plan as Codex reports it ("codex:plus").
//! [ai.subscriptions.claude]
//! name = "Claude Max"
//! monthly_usd = 200
//!
//! [ai.subscriptions."codex:plus"]
//! monthly_usd = 20
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::report::Tool;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AiConfig {
    #[serde(default)]
    pub skip: Vec<String>,
    #[serde(default)]
    pub subscriptions: BTreeMap<String, SubscriptionConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SubscriptionConfig {
    pub name: Option<String>,
    pub monthly_usd: f64,
}

#[derive(Deserialize, Default)]
struct File {
    #[serde(default)]
    ai: AiConfig,
}

impl AiConfig {
    /// Reads `~/.simon/config.toml`; a missing file or section means defaults.
    /// A malformed file is reported once on stderr and ignored.
    pub fn load(home: &Path) -> Self {
        let path = home.join(".simon").join("config.toml");
        let Ok(text) = std::fs::read_to_string(&path) else { return Self::default() };
        match toml::from_str::<File>(&text) {
            Ok(f) => f.ai,
            Err(e) => {
                eprintln!("simon: ignoring [ai] in {}: {e}", path.display());
                Self::default()
            }
        }
    }

    pub fn skip_paths(&self, home: &Path) -> Vec<PathBuf> {
        self.skip
            .iter()
            .map(|s| match s.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None if s == "~" => home.to_path_buf(),
                None => PathBuf::from(s),
            })
            .collect()
    }

    /// Exact `tool:plan` key first, then the tool alone.
    pub fn subscription(&self, key: &str, tool: Tool) -> Option<&SubscriptionConfig> {
        self.subscriptions.get(key).or_else(|| self.subscriptions.get(tool.key()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_section_and_ignores_rest() {
        let text = r#"
notify_on = ["pressure_critical"]
[telegram]
bot_token = "x"
chat_id = "y"
[ai]
skip = ["~/secret", "/tmp/x"]
[ai.subscriptions.claude]
name = "Claude Max"
monthly_usd = 200
[ai.subscriptions."codex:plus"]
monthly_usd = 20
"#;
        let f: File = toml::from_str(text).unwrap();
        let c = f.ai;
        assert_eq!(
            c.skip_paths(Path::new("/Users/me")),
            vec![PathBuf::from("/Users/me/secret"), PathBuf::from("/tmp/x")]
        );
        assert_eq!(c.subscription("claude", Tool::Claude).unwrap().monthly_usd, 200.0);
        assert_eq!(c.subscription("codex:plus", Tool::Codex).unwrap().monthly_usd, 20.0);
        assert!(c.subscription("codex:free", Tool::Codex).is_none());
    }
}
