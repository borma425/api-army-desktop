use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Default)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub cache_write: u64,
}

impl Tokens {
    pub fn from_upstream(reply: &Value) -> Option<Self> {
        let usage = reply.get("usage")?;
        let input = usage["prompt_tokens"].as_u64()?;
        let output = usage["completion_tokens"].as_u64()?;
        let cached = usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            .min(input);
        let cache_write = usage
            .pointer("/prompt_tokens_details/cache_write_tokens")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            .min(input - cached);
        Some(Self {
            input,
            output,
            cached,
            cache_write,
        })
    }

    fn estimate(self, model: &str) -> Option<f64> {
        let (input, output, cached, cache_write) = rates(model, self.input)?;
        let regular = self.input - self.cached - self.cache_write;
        Some(
            (regular as f64 * input
                + self.output as f64 * output
                + self.cached as f64 * cached
                + self.cache_write as f64 * cache_write)
                / 1_000_000.0,
        )
    }
}

// Standard public reference rates checked 2026-12-11. Amounts are USD per million
// tokens. Cache writes use each vendor's shortest listed duration when reported.
fn rates(model: &str, tokens: u64) -> Option<(f64, f64, f64, f64)> {
    let long = tokens > 272_000;
    Some(match model {
        "openai/gpt-6.2-sol" | "openai/gpt-6.1-sol" if long => (4.0, 15.0, 0.20, 5.0),
        "openai/gpt-6.2-sol" | "openai/gpt-6.1-sol" => (2.0, 10.0, 0.10, 2.50),
        "openai/gpt-6.2-astra" if long => (16.0, 60.0, 0.80, 20.0),
        "openai/gpt-6.2-astra" => (8.0, 40.0, 0.40, 10.0),
        "openai/gpt-6-sol" if long => (4.0, 15.0, 0.40, 5.0),
        "openai/gpt-6-sol" => (2.0, 10.0, 0.20, 2.50),
        "openai/gpt-6-astra" if long => (20.0, 75.0, 2.0, 25.0),
        "openai/gpt-6-astra" => (10.0, 50.0, 1.0, 12.50),
        "openai/gpt-6-luna" if long => (0.20, 0.75, 0.02, 0.25),
        "openai/gpt-6-luna" => (0.10, 0.50, 0.01, 0.125),
        "openai/gpt-6.1-terra" if long => (2.0, 7.50, 0.10, 2.50),
        "openai/gpt-6.1-terra" => (1.0, 5.0, 0.05, 1.25),
        "openai/gpt-5.6-sol" if long => (10.0, 45.0, 1.0, 12.50),
        "openai/gpt-5.6-sol" => (5.0, 30.0, 0.50, 6.25),
        "openai/gpt-5.6-terra" if long => (4.0, 18.0, 0.40, 5.0),
        "openai/gpt-5.6-terra" => (2.0, 12.0, 0.20, 2.50),
        "openai/gpt-5.6-luna" if long => (0.40, 1.80, 0.04, 0.50),
        "openai/gpt-5.6-luna" => (0.20, 1.20, 0.02, 0.25),
        "anthropic/claude-fable-5-2" => (8.0, 40.0, 0.20, 10.0),
        "anthropic/claude-fable-5-1" => (10.0, 50.0, 0.25, 12.50),
        "anthropic/claude-fable-5" => (10.0, 50.0, 1.0, 12.50),
        "anthropic/claude-opus-5"
        | "anthropic/claude-opus-4-8"
        | "anthropic/claude-opus-4-7"
        | "anthropic/claude-opus-4-6"
        | "anthropic/claude-opus-4-5" => (5.0, 25.0, 0.50, 6.25),
        "anthropic/claude-opus-4-1-20250805" | "anthropic/claude-opus-4-20250514" => {
            (15.0, 75.0, 1.50, 18.75)
        }
        "anthropic/claude-haiku-5-5" if tokens > 100_000 => (0.50, 2.50, 0.05, 0.625),
        "anthropic/claude-haiku-5-5" => (0.10, 0.50, 0.01, 0.125),
        "anthropic/claude-haiku-4-5-20251001" => (1.0, 5.0, 0.10, 1.25),
        _ => return None,
    })
}

#[derive(Clone, Default)]
pub struct Usage(Arc<Mutex<BTreeMap<(&'static str, String), Row>>>);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    client: &'static str,
    model: String,
    requests: u64,
    input: u64,
    output: u64,
    cached: u64,
    cache_write: u64,
    estimated_usd: Option<f64>,
    unpriced_requests: u64,
}

impl Usage {
    pub fn record(&self, client: &'static str, model: &str, tokens: Option<Tokens>) {
        if let Ok(mut rows) = self.0.lock() {
            let row = rows
                .entry((client, model.to_owned()))
                .or_insert_with(|| Row {
                    client,
                    model: model.to_owned(),
                    requests: 0,
                    input: 0,
                    output: 0,
                    cached: 0,
                    cache_write: 0,
                    estimated_usd: None,
                    unpriced_requests: 0,
                });
            row.requests = row.requests.saturating_add(1);
            if let Some(tokens) = tokens {
                row.input = row.input.saturating_add(tokens.input);
                row.output = row.output.saturating_add(tokens.output);
                row.cached = row.cached.saturating_add(tokens.cached);
                row.cache_write = row.cache_write.saturating_add(tokens.cache_write);
                if let Some(cost) = tokens.estimate(model) {
                    row.estimated_usd = Some(row.estimated_usd.unwrap_or_default() + cost);
                    return;
                }
            }
            row.unpriced_requests = row.unpriced_requests.saturating_add(1);
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        self.0
            .lock()
            .map(|rows| rows.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut rows) = self.0.lock() {
            rows.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rates_count_cached_once_and_leave_unknown_cost_unpriced() {
        let tokens = Tokens::from_upstream(&json!({"usage":{
            "prompt_tokens":1000, "completion_tokens":200,
            "prompt_tokens_details":{"cached_tokens":400},
            "completion_tokens_details":{"reasoning_tokens":100}
        }}))
        .unwrap();
        assert!((tokens.estimate("openai/gpt-6.2-sol").unwrap() - 0.00324).abs() < 1e-10);
        assert!(tokens.estimate("provider/unknown").is_none());
    }
}
