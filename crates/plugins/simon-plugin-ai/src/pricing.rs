//! API list prices, dated and versioned. A model missing from the table is
//! never guessed: its tokens are counted as unpriced and shown as "—".
//!
//! Prices are USD per million tokens. When a provider publishes no price
//! for a model (subscription-only models, internal reviewers), it stays out.

use crate::report::{Cost, PriceInfo, Usage};

pub const PRICES_AS_OF: &str = "2026-11-30";
pub const PRICES_VERSION: u32 = 1;

pub fn info() -> PriceInfo {
    PriceInfo { as_of: PRICES_AS_OF.to_string(), version: PRICES_VERSION }
}

/// One set of per-million-token prices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tier {
    pub input: f64,
    pub output: f64,
    /// Default cache write (Anthropic 5 min, OpenAI 30 min).
    pub cache_write: f64,
    /// Long-lived cache write (Anthropic 1 hour).
    pub cache_write_1h: f64,
    pub cache_read: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub base: Tier,
    /// Requests whose prompt exceeds `.0` tokens are billed entirely at `.1`.
    pub long: Option<(u64, Tier)>,
    /// Context window in tokens, when the provider documents it.
    pub context: Option<u64>,
}

const M: u64 = 1_000_000;

/// Anthropic: cache writes are 1.25× input (5 min) and 2× input (1 hour).
const fn anthropic_tier(input: f64, output: f64, cache_read: f64) -> Tier {
    Tier { input, output, cache_write: input * 1.25, cache_write_1h: input * 2.0, cache_read }
}

const fn claude(input: f64, output: f64, cache_read: f64, context: u64) -> Price {
    Price { base: anthropic_tier(input, output, cache_read), long: None, context: Some(context) }
}

/// OpenAI / xAI / Moonshot shape: (input, cached input, output, cache write).
/// Providers that publish no cache-write price bill writes as input.
const fn tier(input: f64, cached: f64, output: f64, write: Option<f64>) -> Tier {
    let w = match write {
        Some(w) => w,
        None => input,
    };
    Tier { input, output, cache_write: w, cache_write_1h: w, cache_read: cached }
}

const fn openai(base: Tier, long: Option<Tier>) -> Price {
    Price {
        base,
        long: match long {
            Some(t) => Some((272_000, t)),
            None => None,
        },
        context: None,
    }
}

/// (model id, price). Sources and dates per block. Models with no published
/// API price (codex-auto-review, Grok Build models) are deliberately absent.
static TABLE: &[(&str, Price)] = &[
    // Anthropic — platform.claude.com pricing, as cached 2026-11-03.
    ("claude-fable-5-2", claude(8.0, 40.0, 0.20, M)),
    ("claude-mythos-5-2", claude(8.0, 40.0, 0.20, M)),
    ("claude-fable-5-1", claude(10.0, 50.0, 0.25, M)),
    ("claude-mythos-5-1", claude(10.0, 50.0, 0.25, M)),
    ("claude-fable-5", claude(10.0, 50.0, 1.00, M)),
    ("claude-opus-5-5", claude(4.0, 20.0, 0.20, M)),
    ("claude-opus-5", claude(5.0, 25.0, 0.50, M)),
    ("claude-opus-4-8", claude(5.0, 25.0, 0.50, M)),
    ("claude-opus-4-7", claude(5.0, 25.0, 0.50, M)),
    ("claude-opus-4-6", claude(5.0, 25.0, 0.50, M)),
    ("claude-sonnet-5-5", claude(2.0, 10.0, 0.10, M)),
    ("claude-sonnet-5", claude(2.0, 10.0, 0.20, M)),
    ("claude-sonnet-4-6", claude(3.0, 15.0, 0.30, M)),
    // Haiku 5.5: $0.10/$0.50 up to 100K prompt tokens, $0.50/$2.50 above.
    // Cache prices above 100K scale the same 5× (not separately published).
    (
        "claude-haiku-5-5",
        Price {
            base: anthropic_tier(0.10, 0.50, 0.01),
            long: Some((100_000, anthropic_tier(0.50, 2.50, 0.05))),
            context: Some(M),
        },
    ),
    ("claude-haiku-4-5", claude(1.0, 5.0, 0.10, 200_000)),
    // OpenAI — developers.openai.com/api/docs/pricing, read 2026-11-30
    // (undated page). Long tier = prompts over 272K tokens. gpt-5.6-sol is
    // marked promotional "until November 30, 2026".
    ("gpt-6-astra", openai(tier(10.0, 1.00, 50.0, Some(12.50)), Some(tier(20.0, 2.00, 75.0, Some(25.0))))),
    ("gpt-5.6-sol", openai(tier(4.0, 0.40, 20.0, Some(5.0)), Some(tier(8.0, 0.80, 30.0, Some(10.0))))),
    ("gpt-5.6-terra", openai(tier(2.0, 0.20, 12.0, Some(2.50)), Some(tier(4.0, 0.40, 18.0, Some(5.0))))),
    ("gpt-5.6-luna", openai(tier(0.20, 0.02, 1.20, Some(0.25)), Some(tier(0.40, 0.04, 1.80, Some(0.50))))),
    ("gpt-5.5", openai(tier(5.0, 0.50, 30.0, None), Some(tier(10.0, 1.00, 45.0, None)))),
    ("gpt-5.4", openai(tier(2.50, 0.25, 15.0, None), Some(tier(5.0, 0.50, 22.50, None)))),
    ("gpt-5.3-codex", openai(tier(1.75, 0.175, 14.0, None), None)),
    ("gpt-5.2", openai(tier(1.75, 0.175, 14.0, None), None)),
    // Shut-down models, priced on their model pages.
    ("gpt-5.2-codex", openai(tier(1.75, 0.175, 14.0, None), None)),
    ("gpt-5.1-codex-max", openai(tier(1.25, 0.125, 10.0, None), None)),
    ("gpt-5.1-codex", openai(tier(1.25, 0.125, 10.0, None), None)),
    ("gpt-5-codex", openai(tier(1.25, 0.125, 10.0, None), None)),
    // Moonshot — platform.kimi.ai/docs/pricing/chat, read 2026-11-30.
    ("kimi-k3.1-pro", Price { base: tier(2.0, 0.20, 10.0, Some(2.0)), long: None, context: None }),
    ("kimi-k3", Price { base: tier(3.0, 0.30, 15.0, Some(3.0)), long: None, context: None }),
    ("kimi-k2.7-code", Price { base: tier(0.95, 0.19, 4.0, None), long: None, context: None }),
    ("kimi-k2.6", Price { base: tier(0.95, 0.16, 4.0, None), long: None, context: None }),
];

/// "claude-haiku-4-5-20251001" → "claude-haiku-4-5"; "claude-opus-5-5[1m]" →
/// "claude-opus-5-5"; "anthropic/claude-x" → "claude-x". Lowercased.
pub fn normalize(model: &str) -> String {
    let mut m = model.trim().to_ascii_lowercase();
    if let Some(i) = m.find('[') {
        m.truncate(i);
    }
    if let Some(i) = m.rfind('/') {
        m = m[i + 1..].to_string();
    }
    for prefix in ["us.anthropic.", "eu.anthropic.", "global.anthropic.", "anthropic."] {
        if let Some(rest) = m.strip_prefix(prefix) {
            m = rest.to_string();
        }
    }
    // Trailing -YYYYMMDD date snapshot.
    if let Some(i) = m.rfind('-') {
        let tail = &m[i + 1..];
        if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_digit()) {
            m.truncate(i);
        }
    }
    m
}

pub fn lookup(model: &str) -> Option<&'static Price> {
    let key = normalize(model);
    TABLE.iter().find(|(id, _)| *id == key).map(|(_, p)| p)
}

pub fn context_window(model: &str) -> Option<u64> {
    lookup(model).and_then(|p| p.context)
}

/// Cost of one request's usage. Per request matters: long-prompt tiers are
/// decided by that request's prompt size.
pub fn cost(model: &str, u: &Usage) -> Cost {
    let Some(p) = lookup(model) else {
        return Cost { usd: 0.0, unpriced_tokens: u.total() };
    };
    let prompt = u.input + u.cache_write + u.cache_read;
    let t = match p.long {
        Some((threshold, long)) if prompt > threshold => long,
        _ => p.base,
    };
    let write_1h = u.cache_write_1h.min(u.cache_write);
    let write_default = u.cache_write - write_1h;
    let usd = (u.input as f64 * t.input
        + u.output as f64 * t.output
        + write_default as f64 * t.cache_write
        + write_1h as f64 * t.cache_write_1h
        + u.cache_read as f64 * t.cache_read)
        / M as f64;
    Cost { usd, unpriced_tokens: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_ids() {
        assert_eq!(normalize("claude-haiku-4-5-20251001"), "claude-haiku-4-5");
        assert_eq!(normalize("claude-opus-5-5[1m]"), "claude-opus-5-5");
        assert_eq!(normalize("us.anthropic.claude-sonnet-5"), "claude-sonnet-5");
        assert_eq!(normalize("GPT-5.2"), "gpt-5.2");
    }

    #[test]
    fn prices_claude_with_cache_tiers() {
        let u = Usage {
            input: 1_000_000,
            output: 1_000_000,
            cache_write: 2_000_000,
            cache_write_1h: 1_000_000,
            cache_read: 1_000_000,
        };
        // 4 + 20 + 5 (5m) + 8 (1h) + 0.2
        let c = cost("claude-opus-5-5", &u);
        assert!((c.usd - 37.2).abs() < 1e-9, "{}", c.usd);
        assert_eq!(c.unpriced_tokens, 0);
    }

    #[test]
    fn long_prompt_tier() {
        let short = Usage { input: 50_000, ..Default::default() };
        let long = Usage { input: 200_000, ..Default::default() };
        assert!((cost("claude-haiku-5-5", &short).usd - 0.005).abs() < 1e-12);
        assert!((cost("claude-haiku-5-5", &long).usd - 0.1).abs() < 1e-12);
    }

    #[test]
    fn openai_long_tier() {
        let long = Usage { input: 300_000, output: 1_000, ..Default::default() };
        let c = cost("gpt-5.5", &long);
        assert!((c.usd - (0.3 * 10.0 + 0.001 * 45.0)).abs() < 1e-9, "{}", c.usd);
    }

    #[test]
    fn unknown_models_are_not_guessed() {
        let u = Usage { input: 10, output: 5, ..Default::default() };
        let c = cost("some-new-model", &u);
        assert_eq!(c.usd, 0.0);
        assert_eq!(c.unpriced_tokens, 15);
        assert_eq!(c.known_usd(15), None);
    }
}
