use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::probe::canonical_provider_id;
use crate::types::{CostSource, UsageLedgerEntry};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelPricing {
    /// USD per one million uncached input tokens.
    pub input_per_million_usd: f64,
    /// USD per one million output tokens. Reasoning tokens are already included in output.
    pub output_per_million_usd: f64,
    /// USD per one million cached input tokens read from provider cache.
    pub cache_read_per_million_usd: f64,
    /// USD per one million cache creation tokens with the default short TTL.
    pub cache_write_per_million_usd: f64,
    /// USD per one million cache creation tokens with one-hour TTL.
    pub cache_write_1h_per_million_usd: f64,
}

impl ModelPricing {
    pub const fn new(
        input_per_million_usd: f64,
        output_per_million_usd: f64,
        cache_read_per_million_usd: f64,
        cache_write_per_million_usd: f64,
        cache_write_1h_per_million_usd: f64,
    ) -> Self {
        Self {
            input_per_million_usd,
            output_per_million_usd,
            cache_read_per_million_usd,
            cache_write_per_million_usd,
            cache_write_1h_per_million_usd,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct TokenUsage {
    pub uncached_input_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub output_tokens: i64,
    /// Subset of output; retained for analytics but intentionally not separately charged.
    pub reasoning_tokens: i64,
}

impl TokenUsage {
    /// Total token channels that represent distinct provider work. Reasoning tokens
    /// are deliberately excluded because they are a subset of output tokens.
    pub fn total_billable_tokens(&self) -> i64 {
        self.uncached_input_tokens.max(0)
            + self.cached_input_tokens.max(0)
            + self.cache_creation_tokens.max(0)
            + self.cache_creation_1h_tokens.max(0)
            + self.output_tokens.max(0)
    }

    pub fn add_assign(&mut self, other: &TokenUsage) {
        self.uncached_input_tokens += other.uncached_input_tokens;
        self.cached_input_tokens += other.cached_input_tokens;
        self.cache_creation_tokens += other.cache_creation_tokens;
        self.cache_creation_1h_tokens += other.cache_creation_1h_tokens;
        self.output_tokens += other.output_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }

    pub fn is_zero(&self) -> bool {
        self.total_billable_tokens() == 0
    }
}

impl From<&UsageLedgerEntry> for TokenUsage {
    fn from(entry: &UsageLedgerEntry) -> Self {
        Self {
            uncached_input_tokens: entry.uncached_input_tokens,
            cached_input_tokens: entry.cached_input_tokens,
            cache_creation_tokens: entry.cache_creation_tokens,
            cache_creation_1h_tokens: entry.cache_creation_1h_tokens,
            output_tokens: entry.output_tokens,
            reasoning_tokens: entry.reasoning_tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CostBreakdown {
    pub input_cost_usd: f64,
    pub cache_read_cost_usd: f64,
    pub cache_write_cost_usd: f64,
    pub output_cost_usd: f64,
    pub speed_premium_usd: f64,
    pub total_cost_usd: f64,
    pub cache_savings_usd: f64,
}

#[derive(Debug, Clone)]
pub struct PricingEngine {
    exact: HashMap<String, ModelPricing>,
    aliases: HashMap<String, String>,
    provider_exact: HashMap<(String, String), ModelPricing>,
    provider_aliases: HashMap<(String, String), String>,
}

pub const LOCAL_MODEL_PRICING: ModelPricing = ModelPricing::new(0.0, 0.0, 0.0, 0.0, 0.0);

pub fn is_local_provider(provider: &str) -> bool {
    canonical_provider_id(provider) == "local"
}

fn zero_cost_breakdown() -> CostBreakdown {
    CostBreakdown {
        input_cost_usd: 0.0,
        cache_read_cost_usd: 0.0,
        cache_write_cost_usd: 0.0,
        output_cost_usd: 0.0,
        speed_premium_usd: 0.0,
        total_cost_usd: 0.0,
        cache_savings_usd: 0.0,
    }
}

impl Default for PricingEngine {
    fn default() -> Self {
        let mut exact = HashMap::new();
        // Public list-price approximations used only when the provider does not report cost.
        // Operators can override every row in usage_price_overrides.
        exact.insert(
            "claude-opus-4-5".to_string(),
            ModelPricing::new(15.0, 75.0, 1.50, 18.75, 30.0),
        );
        exact.insert(
            "claude-sonnet-4-5".to_string(),
            ModelPricing::new(3.0, 15.0, 0.30, 3.75, 6.0),
        );
        exact.insert(
            "claude-haiku-4-5".to_string(),
            ModelPricing::new(0.80, 4.0, 0.08, 1.0, 1.6),
        );
        // 2026 coding-harness catalog. Public API-equivalent prices for harness-native
        // subscription models are approximations unless the provider reports cost;
        // operators can replace every row through usage_price_overrides.
        exact.insert(
            "claude-opus-5-5".to_string(),
            ModelPricing::new(15.0, 75.0, 1.50, 18.75, 30.0),
        );
        exact.insert(
            "claude-sonnet-5-5".to_string(),
            ModelPricing::new(3.0, 15.0, 0.30, 3.75, 6.0),
        );
        exact.insert(
            "claude-haiku-5-5".to_string(),
            ModelPricing::new(0.80, 4.0, 0.08, 1.0, 1.6),
        );
        exact.insert(
            "gpt-6.2-sol".to_string(),
            ModelPricing::new(1.25, 10.0, 0.125, 1.25, 1.25),
        );
        exact.insert(
            "gpt-6.2-astra".to_string(),
            ModelPricing::new(0.60, 5.0, 0.06, 0.75, 1.20),
        );
        exact.insert(
            "gpt-6.1-terra".to_string(),
            ModelPricing::new(0.30, 2.0, 0.03, 0.40, 0.60),
        );
        exact.insert(
            "gemini-2.5-pro".to_string(),
            ModelPricing::new(1.25, 10.0, 0.125, 1.25, 1.25),
        );
        exact.insert(
            "gemini-2.5-flash".to_string(),
            ModelPricing::new(0.30, 2.50, 0.03, 0.30, 0.30),
        );
        // SWE 2.1 is normally billed through a subscription/agent harness rather
        // than public per-token API metering. Keep a conservative API-equivalent
        // estimate for comparison dashboards; quota windows remain authoritative.
        exact.insert(
            "swe-2-1-medium".to_string(),
            ModelPricing::new(2.0, 10.0, 0.20, 2.5, 4.0),
        );
        exact.insert(
            "gpt-5-codex".to_string(),
            ModelPricing::new(1.25, 10.0, 0.125, 1.25, 1.25),
        );
        exact.insert(
            "codex-mini".to_string(),
            ModelPricing::new(0.30, 1.20, 0.03, 0.30, 0.30),
        );
        exact.insert(
            "gemini-3-pro".to_string(),
            ModelPricing::new(1.25, 10.0, 0.125, 1.25, 1.25),
        );
        exact.insert(
            "gemini-3-flash".to_string(),
            ModelPricing::new(0.30, 2.50, 0.03, 0.30, 0.30),
        );
        exact.insert(
            "opencode-go".to_string(),
            ModelPricing::new(0.50, 2.0, 0.05, 0.50, 0.50),
        );
        exact.insert(
            "local-model".to_string(),
            ModelPricing::new(0.0, 0.0, 0.0, 0.0, 0.0),
        );
        Self {
            exact,
            aliases: HashMap::new(),
            provider_exact: HashMap::new(),
            provider_aliases: HashMap::new(),
        }
    }
}

impl PricingEngine {
    pub fn with_defaults() -> Self {
        Self::default()
    }

    pub fn set_override(
        &mut self,
        model: impl Into<String>,
        pricing: ModelPricing,
        map_to_model: Option<String>,
    ) {
        let model = model.into().to_ascii_lowercase();
        if let Some(target) = map_to_model {
            self.aliases
                .insert(model.clone(), target.to_ascii_lowercase());
        }
        self.exact.insert(model, pricing);
    }

    pub fn set_provider_override(
        &mut self,
        provider: &str,
        model: impl Into<String>,
        pricing: ModelPricing,
        map_to_model: Option<String>,
    ) {
        let provider = canonical_provider_id(provider);
        let model = model.into().to_ascii_lowercase();
        if let Some(target) = map_to_model {
            self.provider_aliases.insert(
                (provider.clone(), model.clone()),
                target.to_ascii_lowercase(),
            );
        }
        self.provider_exact.insert((provider, model), pricing);
    }

    pub fn pricing_for(&self, model: &str) -> Option<ModelPricing> {
        let normalized = model.to_ascii_lowercase();
        let normalized = self.aliases.get(&normalized).cloned().unwrap_or(normalized);
        if let Some(pricing) = self
            .provider_exact
            .iter()
            .find(|((_, known), _)| *known == normalized)
            .map(|(_, pricing)| *pricing)
        {
            return Some(pricing);
        }
        if let Some(pricing) = self.exact.get(&normalized) {
            return Some(*pricing);
        }
        self.exact
            .iter()
            .filter(|(known, _)| {
                normalized.contains(known.as_str()) || known.contains(normalized.as_str())
            })
            .max_by_key(|(known, _)| known.len())
            .map(|(_, pricing)| *pricing)
            .or_else(|| {
                self.provider_exact
                    .iter()
                    .filter(|((_, known), _)| {
                        normalized.contains(known.as_str()) || known.contains(normalized.as_str())
                    })
                    .max_by_key(|((_, known), _)| known.len())
                    .map(|(_, pricing)| *pricing)
            })
    }

    pub fn pricing_for_provider(&self, provider: &str, model: &str) -> Option<ModelPricing> {
        if is_local_provider(provider) {
            return Some(LOCAL_MODEL_PRICING);
        }
        let provider = canonical_provider_id(provider);
        let normalized = model.to_ascii_lowercase();
        let normalized = self
            .provider_aliases
            .get(&(provider.clone(), normalized.clone()))
            .cloned()
            .or_else(|| self.aliases.get(&normalized).cloned())
            .unwrap_or(normalized);
        if let Some(pricing) = self
            .provider_exact
            .get(&(provider.clone(), normalized.clone()))
        {
            return Some(*pricing);
        }
        if let Some(pricing) = self.exact.get(&normalized) {
            return Some(*pricing);
        }
        self.provider_exact
            .iter()
            .filter(|((known_provider, known), _)| {
                *known_provider == provider
                    && (normalized.contains(known.as_str()) || known.contains(normalized.as_str()))
            })
            .max_by_key(|((_, known), _)| known.len())
            .map(|(_, pricing)| *pricing)
            .or_else(|| {
                self.exact
                    .iter()
                    .filter(|(known, _)| {
                        normalized.contains(known.as_str()) || known.contains(normalized.as_str())
                    })
                    .max_by_key(|(known, _)| known.len())
                    .map(|(_, pricing)| *pricing)
            })
    }

    fn cost_with_pricing(pricing: ModelPricing, usage: TokenUsage) -> CostBreakdown {
        let million = 1_000_000.0;
        let input_cost_usd =
            usage.uncached_input_tokens.max(0) as f64 / million * pricing.input_per_million_usd;
        let cache_read_cost_usd =
            usage.cached_input_tokens.max(0) as f64 / million * pricing.cache_read_per_million_usd;
        let cache_write_cost_usd = usage.cache_creation_tokens.max(0) as f64 / million
            * pricing.cache_write_per_million_usd
            + usage.cache_creation_1h_tokens.max(0) as f64 / million
                * pricing.cache_write_1h_per_million_usd;
        let output_cost_usd =
            usage.output_tokens.max(0) as f64 / million * pricing.output_per_million_usd;
        let cache_savings_usd = usage.cached_input_tokens.max(0) as f64 / million
            * (pricing.input_per_million_usd - pricing.cache_read_per_million_usd).max(0.0);
        let total_cost_usd =
            input_cost_usd + cache_read_cost_usd + cache_write_cost_usd + output_cost_usd;
        CostBreakdown {
            input_cost_usd,
            cache_read_cost_usd,
            cache_write_cost_usd,
            output_cost_usd,
            speed_premium_usd: 0.0,
            total_cost_usd,
            cache_savings_usd,
        }
    }

    /// Price exact token channels. `reasoning_tokens` is deliberately ignored because
    /// providers report it as a subset of `output_tokens`; charging it again would double count.
    pub fn price_tokens(&self, model: &str, usage: TokenUsage) -> Option<CostBreakdown> {
        if model.to_ascii_lowercase().starts_with("local") {
            return Some(zero_cost_breakdown());
        }
        let pricing = self.pricing_for(model)?;
        Some(Self::cost_with_pricing(pricing, usage))
    }

    /// Provider-aware pricing. Local provider classes are always zero marginal
    /// dollar cost regardless of the model name (qwen/deepseek/custom endpoint).
    pub fn price_tokens_for_provider(
        &self,
        provider: &str,
        model: &str,
        usage: TokenUsage,
    ) -> Option<CostBreakdown> {
        if is_local_provider(provider) {
            return Some(zero_cost_breakdown());
        }
        let pricing = self.pricing_for_provider(provider, model)?;
        Some(Self::cost_with_pricing(pricing, usage))
    }

    pub fn price_tokens_with_provider(
        &self,
        provider: &str,
        model: &str,
        usage: TokenUsage,
    ) -> Option<CostBreakdown> {
        self.price_tokens_for_provider(provider, model, usage)
    }

    /// Fill model-priced cost fields on an entry. Provider-reported cost remains authoritative
    /// and is never overwritten.
    pub fn price_entry(&self, entry: &mut UsageLedgerEntry) {
        if entry.cost_source == CostSource::ProviderReported {
            return;
        }
        let model = entry
            .executed_model
            .as_deref()
            .unwrap_or(entry.requested_model.as_str());
        if let Some(cost) =
            self.price_tokens_for_provider(&entry.provider, model, TokenUsage::from(&*entry))
        {
            entry.input_cost_usd = Some(cost.input_cost_usd);
            entry.cache_read_cost_usd = Some(cost.cache_read_cost_usd);
            entry.cache_write_cost_usd = Some(cost.cache_write_cost_usd);
            entry.output_cost_usd = Some(cost.output_cost_usd);
            entry.speed_premium_usd = cost.speed_premium_usd;
            entry.cost_usd = cost.total_cost_usd;
            entry.cache_savings_usd = cost.cache_savings_usd;
            entry.cost_source = CostSource::ModelPriced;
        } else {
            entry.cost_source = CostSource::Unpriced;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_tokens_are_not_charged_twice() {
        let engine = PricingEngine::with_defaults();
        let base = engine
            .price_tokens(
                "claude-sonnet-4-5",
                TokenUsage {
                    output_tokens: 1_000_000,
                    reasoning_tokens: 0,
                    ..TokenUsage::default()
                },
            )
            .unwrap();
        let with_reasoning = engine
            .price_tokens(
                "claude-sonnet-4-5",
                TokenUsage {
                    output_tokens: 1_000_000,
                    reasoning_tokens: 900_000,
                    ..TokenUsage::default()
                },
            )
            .unwrap();
        assert_eq!(base.total_cost_usd, with_reasoning.total_cost_usd);
    }

    #[test]
    fn cache_savings_uses_input_minus_cache_read_rate() {
        let engine = PricingEngine::with_defaults();
        let cost = engine
            .price_tokens(
                "claude-sonnet-4-5",
                TokenUsage {
                    cached_input_tokens: 1_000_000,
                    ..TokenUsage::default()
                },
            )
            .unwrap();
        assert!((cost.cache_savings_usd - 2.7).abs() < 0.000_001);
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    fn usage() -> TokenUsage {
        TokenUsage {
            uncached_input_tokens: 1_000_000,
            cached_input_tokens: 1_000_000,
            cache_creation_tokens: 1_000_000,
            cache_creation_1h_tokens: 0,
            output_tokens: 1_000_000,
            reasoning_tokens: 100,
        }
    }

    #[test]
    fn current_2026_models_have_catalog_prices() {
        let engine = PricingEngine::with_defaults();
        for model in [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-terra",
            "gemini-2.5-pro",
            "gemini-2.5-flash",
            "swe-2-1-medium",
        ] {
            let pricing = engine
                .pricing_for(model)
                .unwrap_or_else(|| panic!("missing {model}"));
            assert!(pricing.input_per_million_usd > 0.0, "{model}");
            assert!(
                engine.price_tokens(model, usage()).unwrap().total_cost_usd > 0.0,
                "{model}"
            );
        }
    }

    #[test]
    fn all_local_provider_models_have_zero_marginal_cost() {
        let engine = PricingEngine::with_defaults();
        for provider in ["local", "local_gpu", "local-gpu", "ollama", "vllm"] {
            let cost = engine
                .price_tokens_for_provider(provider, "qwen3-coder-local", usage())
                .unwrap();
            assert_eq!(cost.total_cost_usd, 0.0, "{provider}");
        }
    }

    #[test]
    fn provider_override_beats_builtin_and_legacy_lookup_remains_available() {
        let mut engine = PricingEngine::with_defaults();
        engine.set_provider_override(
            "claude",
            "claude-opus-5-5",
            ModelPricing::new(1.0, 2.0, 0.1, 1.5, 2.0),
            None,
        );
        assert_eq!(
            engine
                .pricing_for_provider("claude-code", "claude-opus-5-5")
                .unwrap()
                .input_per_million_usd,
            1.0
        );
        assert_eq!(
            engine
                .pricing_for("claude-opus-5-5")
                .unwrap()
                .input_per_million_usd,
            1.0
        );
        assert_eq!(
            engine
                .pricing_for_provider("codex", "claude-opus-5-5")
                .unwrap()
                .input_per_million_usd,
            15.0
        );
    }
}
