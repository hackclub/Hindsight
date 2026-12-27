//! What agent tokens would cost at each provider's first-party API list prices.
//!
//! Claude Code, Codex and other subscribers don't pay these, so the dashboard shows them next
//! to what the subscription actually cost. Prices are US dollars per million tokens at the
//! standard tier, as published in December 2026. Where a provider has a long-context tier
//! (Gemini 3.1 Pro and 2.5 Pro above 200K, OpenAI above 272K, xAI above 200K) we use the
//! short-context price, so a rare very long prompt comes out low. DeepSeek is priced at its
//! peak rate; it halves outside peak hours.

/// Per-million-token prices for one model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// Cache writes cost this many times the input price.
    cache_write_mult: f64,
}

impl Price {
    /// Cache writes at 1.25x input: Anthropic's 5-minute writes (Claude Code also writes
    /// 1-hour entries at 2x, so long sessions come out slightly low) and OpenAI's 30-minute
    /// writes on the GPT-5.6 and GPT-6 families.
    const fn new(input: f64, output: f64, cache_read: f64) -> Self {
        Price {
            input,
            output,
            cache_read,
            cache_write_mult: 1.25,
        }
    }

    /// Cache writes at the plain input price: providers that cache implicitly and charge
    /// nothing extra to fill the cache.
    const fn flat(input: f64, output: f64, cache_read: f64) -> Self {
        Price {
            input,
            output,
            cache_read,
            cache_write_mult: 1.0,
        }
    }

    pub fn cache_write(&self) -> f64 {
        self.input * self.cache_write_mult
    }
}

/// Model id prefixes. The longest matching prefix wins, so `gpt-5.5-pro` beats `gpt-5.5` and
/// the order here doesn't matter. Ids may carry a date, a reasoning-effort suffix or a `[1m]`,
/// but not a newer version or another size ([`same_model`]): those need a row of their own.
const PRICES: &[(&str, Price)] = &[
    // --- Anthropic ---
    ("claude-fable-5-2", Price::new(8.0, 40.0, 0.20)),
    ("claude-mythos-5-2", Price::new(8.0, 40.0, 0.20)),
    ("claude-fable-5-1", Price::new(10.0, 50.0, 0.25)),
    ("claude-mythos-5-1", Price::new(10.0, 50.0, 0.25)),
    ("claude-fable-5", Price::new(10.0, 50.0, 1.0)),
    ("claude-mythos-5", Price::new(10.0, 50.0, 1.0)),
    ("claude-opus-5-6", Price::new(4.0, 20.0, 0.20)),
    ("claude-opus-5-5", Price::new(4.0, 20.0, 0.20)),
    ("claude-opus-5", Price::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-8", Price::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-7", Price::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-6", Price::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-5", Price::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-1", Price::new(15.0, 75.0, 1.50)),
    ("claude-opus-4-0", Price::new(15.0, 75.0, 1.50)),
    ("claude-opus-4", Price::new(15.0, 75.0, 1.50)),
    ("claude-sonnet-5-6", Price::new(2.0, 10.0, 0.10)),
    ("claude-sonnet-5-5", Price::new(2.0, 10.0, 0.10)),
    ("claude-sonnet-5", Price::new(2.0, 10.0, 0.20)),
    ("claude-sonnet-4-6", Price::new(3.0, 15.0, 0.30)),
    ("claude-sonnet-4-5", Price::new(3.0, 15.0, 0.30)),
    ("claude-sonnet-4-0", Price::new(3.0, 15.0, 0.30)),
    ("claude-sonnet-4", Price::new(3.0, 15.0, 0.30)),
    ("claude-haiku-5-5", Price::new(0.10, 0.50, 0.01)),
    ("claude-haiku-4-5", Price::new(1.0, 5.0, 0.10)),
    ("claude-3-5-haiku", Price::new(0.80, 4.0, 0.08)),
    // --- OpenAI ---
    ("gpt-6.2-astra", Price::new(8.0, 40.0, 0.40)),
    ("gpt-6.2-sol", Price::new(2.0, 10.0, 0.10)),
    ("gpt-6.1-sol", Price::new(2.0, 10.0, 0.10)),
    ("gpt-6.1-terra", Price::new(1.0, 5.0, 0.05)),
    ("gpt-6-astra", Price::new(10.0, 50.0, 1.0)),
    ("gpt-6-sol", Price::new(2.0, 10.0, 0.20)),
    ("gpt-6-luna", Price::new(0.10, 0.50, 0.01)),
    ("gpt-5.6-sol", Price::new(5.0, 30.0, 0.50)),
    ("gpt-5.6-terra", Price::new(2.0, 12.0, 0.20)),
    ("gpt-5.6-luna", Price::new(0.20, 1.20, 0.02)),
    ("gpt-5.5-pro", Price::flat(30.0, 180.0, 30.0)),
    ("gpt-5.5", Price::flat(5.0, 30.0, 0.50)),
    ("chat-latest", Price::flat(5.0, 30.0, 0.50)),
    ("gpt-5.4-pro", Price::flat(30.0, 180.0, 30.0)),
    ("gpt-5.4-mini", Price::flat(0.75, 4.50, 0.075)),
    ("gpt-5.4-nano", Price::flat(0.20, 1.25, 0.02)),
    ("gpt-5.4", Price::flat(2.50, 15.0, 0.25)),
    ("gpt-5.3-codex", Price::flat(1.75, 14.0, 0.175)),
    ("gpt-5.2-pro", Price::flat(21.0, 168.0, 21.0)),
    ("gpt-5.2", Price::flat(1.75, 14.0, 0.175)),
    ("gpt-5.1-codex-mini", Price::flat(0.25, 2.0, 0.025)),
    ("gpt-5.1", Price::flat(1.25, 10.0, 0.125)),
    ("gpt-5-pro", Price::flat(15.0, 120.0, 15.0)),
    ("gpt-5-mini", Price::flat(0.25, 2.0, 0.025)),
    ("gpt-5-nano", Price::flat(0.05, 0.40, 0.005)),
    ("gpt-5-search-api", Price::flat(1.25, 10.0, 0.125)),
    ("gpt-5", Price::flat(1.25, 10.0, 0.125)),
    ("gpt-4.1-nano", Price::flat(0.10, 0.40, 0.025)),
    ("gpt-4.1-mini", Price::flat(0.40, 1.60, 0.10)),
    ("gpt-4.1", Price::flat(2.0, 8.0, 0.50)),
    ("gpt-4o-mini", Price::flat(0.15, 0.60, 0.075)),
    ("gpt-4o", Price::flat(2.50, 10.0, 1.25)),
    ("o4-mini", Price::flat(1.10, 4.40, 0.275)),
    ("o3-mini", Price::flat(1.10, 4.40, 0.55)),
    ("o3-pro", Price::flat(20.0, 80.0, 20.0)),
    ("o3", Price::flat(2.0, 8.0, 0.50)),
    ("o1", Price::flat(15.0, 60.0, 7.50)),
    // --- Google Gemini (explicit-cache storage fees are not counted) ---
    ("gemini-4-carbon", Price::flat(4.0, 20.0, 0.20)),
    ("gemini-4-argon", Price::flat(4.0, 20.0, 0.20)),
    ("gemini-4-neon", Price::flat(3.0, 15.0, 0.15)),
    ("gemini-4-hydrogen", Price::flat(1.50, 7.50, 0.075)),
    ("gemini-3.1-pro", Price::flat(2.0, 12.0, 0.20)),
    // Half of this until the end of 2026.
    ("gemini-3.8-flash", Price::flat(1.50, 7.50, 0.15)),
    ("gemini-3.6-flash", Price::flat(1.50, 7.50, 0.15)),
    ("gemini-3.5-flash-lite", Price::flat(0.30, 2.50, 0.03)),
    ("gemini-3.1-flash-lite", Price::flat(0.25, 1.50, 0.025)),
    ("gemini-3-flash", Price::flat(0.50, 3.0, 0.05)),
    ("gemini-2.5-pro", Price::flat(1.25, 10.0, 0.125)),
    ("gemini-2.5-flash-lite", Price::flat(0.10, 0.40, 0.01)),
    ("gemini-2.5-flash", Price::flat(0.30, 2.50, 0.03)),
    // --- DeepSeek (peak rates) ---
    ("deepseek-v4-pro", Price::flat(1.32, 3.96, 0.044)),
    ("deepseek-v4-flash", Price::flat(0.30, 1.20, 0.006)),
    ("deepseek-flash", Price::flat(0.30, 1.20, 0.006)),
    // --- xAI ---
    ("grok-4.7", Price::flat(2.0, 6.0, 0.50)),
    ("grok-4.6", Price::flat(2.0, 6.0, 0.50)),
    ("grok-4.5", Price::flat(2.0, 6.0, 0.30)),
    ("grok-4.3", Price::flat(1.25, 2.50, 0.20)),
    ("grok-4.20", Price::flat(1.25, 2.50, 0.20)),
    // --- Mistral (from aggregator listings; Mistral's own table did not load) ---
    ("mistral-large", Price::flat(0.50, 1.50, 0.05)),
    ("mistral-medium", Price::flat(1.50, 7.50, 0.15)),
    ("mistral-small", Price::flat(0.15, 0.60, 0.015)),
    ("codestral", Price::flat(0.30, 0.90, 0.03)),
    ("ministral-14b", Price::flat(0.20, 0.20, 0.02)),
    ("ministral-8b", Price::flat(0.15, 0.15, 0.015)),
    ("ministral-3b", Price::flat(0.10, 0.10, 0.01)),
    // --- Moonshot Kimi ---
    ("kimi-k3.1-pro", Price::flat(2.0, 10.0, 0.20)),
    ("kimi-k3", Price::flat(3.0, 15.0, 0.30)),
    ("kimi-k2.6", Price::flat(0.95, 4.0, 0.16)),
    // --- Alibaba Qwen (international) ---
    ("qwen3.8-max", Price::flat(2.0, 6.0, 0.20)),
    ("qwen-plus", Price::flat(0.40, 1.20, 0.04)),
    // --- Zhipu / Z.ai GLM ---
    ("glm-5.3-flashx", Price::flat(0.37, 1.25, 0.075)),
    ("glm-5.3-flash", Price::flat(0.15, 0.50, 0.03)),
    ("glm-5.3", Price::flat(1.40, 4.40, 0.26)),
    ("glm-5.2", Price::flat(1.40, 4.40, 0.26)),
    ("glm-5.1", Price::flat(1.40, 4.40, 0.26)),
    ("glm-5", Price::flat(1.0, 3.20, 0.20)),
    ("glm-4.7-flashx", Price::flat(0.07, 0.40, 0.01)),
    ("glm-4.7-flash", Price::flat(0.0, 0.0, 0.0)),
    ("glm-4.7", Price::flat(0.60, 2.20, 0.11)),
    ("glm-4.6", Price::flat(0.60, 2.20, 0.11)),
    ("glm-4.5-flash", Price::flat(0.0, 0.0, 0.0)),
    ("glm-4.5-airx", Price::flat(1.10, 4.50, 0.22)),
    ("glm-4.5-air", Price::flat(0.20, 1.10, 0.03)),
    ("glm-4.5-x", Price::flat(2.20, 8.90, 0.45)),
    ("glm-4.5", Price::flat(0.60, 2.20, 0.11)),
    // --- MiniMax ---
    ("minimax-m3.1-flash", Price::flat(0.15, 0.60, 0.015)),
    ("minimax-m3", Price::flat(0.30, 1.20, 0.06)),
];

/// Sizes a provider sells next to the plain model, at a price of their own.
const SIZES: &[&str] = &[
    "mini", "nano", "lite", "flash", "flashx", "air", "airx", "pro", "sol", "luna", "terra",
    "astra",
];

/// Whether `rest`, what an id says after `prefix`, still means the model the prefix names. A
/// later release isn't it (`claude-opus-5` and `-7`, `gpt-5` and `.7`), and neither is another
/// size (`gpt-5.7-mini`). A date is (`-20251001`, `-2512`), and so is anything else.
fn same_model(prefix: &str, rest: &str) -> bool {
    if rest.split(['-', '[', ':', '@']).any(|w| SIZES.contains(&w)) {
        return false;
    }
    if !prefix.ends_with(|c: char| c.is_ascii_digit()) {
        return true;
    }
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    match rest.as_bytes().first() {
        Some(b'.') => digits(&rest[1..]) == 0,
        Some(b'-') => !(1..=2).contains(&digits(&rest[1..])),
        Some(c) => !c.is_ascii_digit(),
        None => true,
    }
}

/// Price for a model id, or `None` for a model we don't know (it then costs nothing here
/// rather than a made-up amount).
pub fn price(model: &str) -> Option<Price> {
    let m = model.trim().to_ascii_lowercase();
    PRICES
        .iter()
        .filter(|(prefix, _)| {
            m.strip_prefix(prefix)
                .is_some_and(|rest| same_model(prefix, rest))
        })
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, p)| *p)
}

/// Token counts of one or more agent runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }

    pub fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
    }

    /// API cost in US dollars, or `None` when the model isn't known.
    pub fn cost_usd(&self, model: &str) -> Option<f64> {
        let p = price(model)?;
        let m = |n: u64| n as f64 / 1_000_000.0;
        Some(
            m(self.input) * p.input
                + m(self.output) * p.output
                + m(self.cache_read) * p.cache_read
                + m(self.cache_write) * p.cache_write(),
        )
    }

    /// What the cache reads saved: their cost at the input price minus their cost at the
    /// cache-read price. `None` when the model isn't known.
    pub fn cache_savings_usd(&self, model: &str) -> Option<f64> {
        let p = price(model)?;
        Some(self.cache_read as f64 / 1_000_000.0 * (p.input - p.cache_read))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_specific_prefix_wins() {
        assert_eq!(price("claude-opus-5-5").unwrap().input, 4.0);
        assert_eq!(price("claude-opus-5").unwrap().input, 5.0);
        assert_eq!(price("claude-sonnet-4-6").unwrap().output, 15.0);
        assert_eq!(price("claude-opus-4-8[1m]").unwrap().input, 5.0);
        assert_eq!(price("claude-haiku-4-5-20251001").unwrap().input, 1.0);
        assert!(price("mystery-model").is_none());
    }

    #[test]
    fn a_newer_version_or_another_size_isnt_priced_as_an_older_model() {
        for unknown in [
            "claude-opus-5-7",
            "claude-sonnet-5-9-20270301",
            "claude-opus-6",
            "gpt-5.7",
            "gpt-5.5-mini",
            "gpt-6.2-sol-mini",
            "gemini-3.1-pro-lite",
            "o1-mini",
            "o10",
        ] {
            assert!(price(unknown).is_none(), "{unknown}");
        }
        for (id, input) in [
            ("claude-opus-5-6", 4.0),
            ("claude-opus-5-6[1m]", 4.0),
            ("claude-sonnet-5-6-20261130", 2.0),
            ("claude-opus-4-20250514", 15.0),
            ("claude-opus-4-1-20250805", 15.0),
            ("claude-opus-5-5-max", 4.0),
            ("gpt-5-2025-08-07", 1.25),
            ("gpt-5.5-xhigh", 5.0),
            ("gpt-5.6-sol-high", 5.0),
            ("gpt-5.2-codex", 1.75),
            ("gemini-3.1-pro-preview", 2.0),
            ("mistral-large-2512", 0.50),
            ("glm-4.5-airx", 1.10),
        ] {
            assert_eq!(price(id).map(|p| p.input), Some(input), "{id}");
        }
    }

    #[test]
    fn other_providers_price_by_longest_prefix() {
        assert_eq!(price("gpt-6.2-sol").unwrap().input, 2.0);
        assert_eq!(price("gpt-5.5-pro").unwrap().input, 30.0);
        assert_eq!(price("gpt-5.5").unwrap().input, 5.0);
        assert_eq!(price("gpt-5-codex").unwrap().input, 1.25);
        assert_eq!(price("o3-mini").unwrap().input, 1.10);
        assert_eq!(price("gemini-4-hydrogen-high").unwrap().output, 7.50);
        assert_eq!(price("gemini-2.5-flash-lite").unwrap().input, 0.10);
        assert_eq!(price("gemini-2.5-flash").unwrap().input, 0.30);
        assert_eq!(price("grok-4.7-medium").unwrap().output, 6.0);
        assert_eq!(price("deepseek-v4-pro").unwrap().input, 1.32);
        assert_eq!(price("GLM-5.3-Flash").unwrap().input, 0.15);
        assert_eq!(price("MiniMax-M3.1-Flash").unwrap().input, 0.15);
        assert_eq!(price("kimi-k3.1-pro").unwrap().input, 2.0);
        assert_eq!(price("glm-4.7-flash").unwrap().input, 0.0);
    }

    #[test]
    fn cache_writes_cost_extra_only_where_the_provider_charges() {
        assert_eq!(price("claude-opus-5-5").unwrap().cache_write(), 5.0);
        assert_eq!(price("gpt-6.2-sol").unwrap().cache_write(), 2.5);
        assert_eq!(price("gemini-4-hydrogen").unwrap().cache_write(), 1.50);
        assert_eq!(price("deepseek-flash").unwrap().cache_write(), 0.30);
    }

    #[test]
    fn cost_adds_up() {
        let t = Tokens {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 1_000_000,
        };
        // 4 + 20 + 0.20 + 5
        let c = t.cost_usd("claude-opus-5-5").unwrap();
        assert!((c - 29.2).abs() < 1e-9, "{c}");
        assert_eq!(t.cost_usd("mystery"), None);
        // 1M cache reads at 4.00 input instead of 0.20.
        let s = t.cache_savings_usd("claude-opus-5-5").unwrap();
        assert!((s - 3.8).abs() < 1e-9, "{s}");
        assert_eq!(t.cache_savings_usd("mystery"), None);
    }
}
