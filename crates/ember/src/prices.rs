// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! API list prices, for the cost estimate in `ember tokens`.
//!
//! Copied by hand from the providers' own pages on [`AS_OF`]:
//! - Anthropic: <https://platform.claude.com/docs/en/about-claude/pricing>
//! - OpenAI: <https://developers.openai.com/api/docs/pricing>, and the model
//!   pages under <https://developers.openai.com/api/docs/models> for older models.
//!
//! A model that isn't listed here has no price, and is shown as unknown rather
//! than guessed from a similar name. When you change a price, change [`AS_OF`].

/// The day the prices below were read.
pub const AS_OF: &str = "2026-12-23";

/// Nanodollars per token, which is the same number as dollars per billion
/// tokens: $3 per million is `3_000`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Price {
    input: u64,
    cache_read: u64,
    cache_write_5m: u64,
    cache_write_1h: u64,
    output: u64,
}

/// One reply's tokens, as the provider bills them.
#[derive(Debug, Clone, Copy, Default)]
pub struct Reply {
    /// Input that was neither read from nor written to the cache.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub output: u64,
    /// Anthropic's fast mode.
    pub fast: bool,
}

/// Claude: input, cache read, 5 minute write, 1 hour write, output.
fn claude(model: &str) -> Option<Price> {
    let [input, cache_read, cache_write_5m, cache_write_1h, output] = match model {
        "claude-fable-5-2" | "claude-mythos-5-2" => [8_000, 200, 10_000, 16_000, 40_000],
        "claude-fable-5-1" | "claude-mythos-5-1" => [10_000, 250, 12_500, 20_000, 50_000],
        "claude-fable-5" | "claude-mythos-5" => [10_000, 1_000, 12_500, 20_000, 50_000],
        "claude-opus-5-6" | "claude-opus-5-5" => [4_000, 200, 5_000, 8_000, 20_000],
        "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6"
        | "claude-opus-4-5" => [5_000, 500, 6_250, 10_000, 25_000],
        "claude-opus-4-1" | "claude-opus-4" => [15_000, 1_500, 18_750, 30_000, 75_000],
        "claude-sonnet-5-6" | "claude-sonnet-5-5" => [2_000, 100, 2_500, 4_000, 10_000],
        "claude-sonnet-5" => [2_000, 200, 2_500, 4_000, 10_000],
        "claude-sonnet-4-6" | "claude-sonnet-4-5" | "claude-sonnet-4" => {
            [3_000, 300, 3_750, 6_000, 15_000]
        }
        "claude-haiku-5-5" => [100, 10, 125, 200, 500],
        "claude-haiku-4-5" => [1_000, 100, 1_250, 2_000, 5_000],
        _ => return None,
    };
    Some(Price {
        input,
        cache_read,
        cache_write_5m,
        cache_write_1h,
        output,
    })
}

/// OpenAI: input, cached input, output, and whether a prompt over 272K tokens
/// costs more. Codex's logs don't say which input was written to the cache, so
/// all uncached input is priced as ordinary input.
fn openai(model: &str) -> Option<(Price, bool)> {
    let (input, cache_read, output, long) = match model {
        "gpt-6.3-astra" => (8_000, 400, 40_000, true),
        "gpt-6.2-sol" | "gpt-6.1-sol" => (2_000, 100, 10_000, true),
        "gpt-6.1-terra" => (1_000, 50, 5_000, true),
        "gpt-6-astra" => (10_000, 1_000, 50_000, true),
        "gpt-6-sol" => (2_000, 200, 10_000, true),
        "gpt-6-luna" => (100, 10, 500, true),
        "gpt-5.6-sol" => (5_000, 500, 30_000, true),
        "gpt-5.6-terra" => (2_000, 200, 12_000, true),
        "gpt-5.6-luna" => (200, 20, 1_200, true),
        "gpt-5.5" => (5_000, 500, 30_000, true),
        "gpt-5.4" => (2_500, 250, 15_000, true),
        "gpt-5.4-mini" => (750, 75, 4_500, false),
        "gpt-5.3-codex" | "gpt-5.2-codex" | "gpt-5.2" => (1_750, 175, 14_000, false),
        "gpt-5.1-codex-max" | "gpt-5.1-codex" | "gpt-5.1" | "gpt-5-codex" | "gpt-5" => {
            (1_250, 125, 10_000, false)
        }
        "gpt-5.1-codex-mini" => (250, 25, 2_000, false),
        _ => return None,
    };
    let price = Price {
        input,
        cache_read,
        cache_write_5m: input,
        cache_write_1h: input,
        output,
    };
    Some((price, long))
}

/// The model id without a release date (`-20250929`, `-2026-04-23`) or the
/// `[1m]` long-context tag, which don't change the price.
fn base_name(model: &str) -> &str {
    let model = model.strip_suffix("[1m]").unwrap_or(model);
    let without = |date: usize| &model[..model.len() - date - 1];
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = model.rsplitn(4, '-').collect();
    match parts.as_slice() {
        [date, _, ..] if date.len() == 8 && digits(date) => without(8),
        [d, m, y, _] if d.len() == 2 && m.len() == 2 && y.len() == 4 => {
            if digits(d) && digits(m) && digits(y) {
                without(10)
            } else {
                model
            }
        }
        _ => model,
    }
}

/// What one reply would cost at list price, in nanodollars. `None` if the
/// model has no price here.
pub fn cost(model: &str, reply: Reply) -> Option<u64> {
    let model = base_name(model);
    // Every input token counts toward the long-prompt thresholds.
    let prompt = reply.input + reply.cache_read + reply.cache_write_5m + reply.cache_write_1h;
    // (price, multiplier for input and cache, multiplier for output), in halves.
    let (price, in_halves, out_halves) = if let Some(price) = claude(model) {
        let fast_model = matches!(
            model,
            "claude-fable-5-2"
                | "claude-mythos-5-2"
                | "claude-opus-5-6"
                | "claude-opus-5-5"
                | "claude-opus-5"
                | "claude-opus-4-8"
        );
        let all = if model == "claude-haiku-5-5" && prompt > 100_000 {
            10
        } else if reply.fast && fast_model {
            4
        } else {
            2
        };
        (price, all, all)
    } else {
        let (price, long) = openai(model)?;
        if long && prompt > 272_000 {
            (price, 4, 3)
        } else {
            (price, 2, 2)
        }
    };
    let input = reply.input * price.input
        + reply.cache_read * price.cache_read
        + reply.cache_write_5m * price.cache_write_5m
        + reply.cache_write_1h * price.cache_write_1h;
    Some((input * in_halves + reply.output * price.output * out_halves) / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: u64 = 1_000_000;
    const USD: u64 = 1_000_000_000;

    fn io(input: u64, output: u64) -> Reply {
        Reply {
            input,
            output,
            ..Reply::default()
        }
    }

    #[test]
    fn prices_a_reply_by_kind_of_token() {
        let reply = Reply {
            input: 10_000,
            cache_read: 40_000,
            cache_write_5m: 1_000,
            cache_write_1h: 2_000,
            output: 15_000,
            fast: false,
        };
        // Opus 5.6: $4, $0.20, $5, $8, $20 per million.
        let want = 10_000 * 4_000 + 40_000 * 200 + 1_000 * 5_000 + 2_000 * 8_000 + 15_000 * 20_000;
        assert_eq!(cost("claude-opus-5-6", reply), Some(want));
        assert_eq!(
            cost(
                "claude-opus-5-6",
                Reply {
                    fast: true,
                    ..reply
                }
            ),
            Some(want * 2)
        );
    }

    #[test]
    fn fast_mode_on_opus_4_8_is_double() {
        let fast = Reply {
            fast: true,
            ..io(M, M)
        };
        // $10 in, $50 out per million.
        assert_eq!(cost("claude-opus-4-8", fast), Some(60 * USD));
    }

    #[test]
    fn long_prompts_cost_more_where_the_provider_says_so() {
        assert_eq!(cost("claude-haiku-5-5", io(100_000, 0)), Some(USD / 100));
        assert_eq!(
            cost("claude-haiku-5-5", io(200_000, 0)),
            Some(USD / 10) // $0.50 per million
        );
        assert_eq!(cost("claude-sonnet-4-6", io(M, 0)), Some(3 * USD));
        // Over 272K: input doubles, output goes up by half.
        assert_eq!(
            cost("gpt-5.5", io(M, M)),
            Some(2 * 5 * USD + 30 * USD * 3 / 2)
        );
        assert_eq!(cost("gpt-5.3-codex", io(M, M)), Some(15_750_000_000));
        // Nothing but a date, which used to crash.
        assert_eq!(cost("20260101", io(M, M)), None);
    }

    #[test]
    fn dates_and_tags_are_ignored_but_other_names_are_not() {
        let one = |m: &str| cost(m, io(1_000, 0));
        assert_eq!(one("claude-sonnet-4-5-20250929"), one("claude-sonnet-4-5"));
        assert_eq!(one("claude-opus-4-20250514"), one("claude-opus-4"));
        assert_eq!(one("claude-sonnet-4-6[1m]"), one("claude-sonnet-4-6"));
        assert_eq!(one("gpt-5.5-2026-04-23"), one("gpt-5.5"));
        for unknown in [
            "claude-opus-9",
            "claude-sonnet-4-6-preview",
            "gpt-5.5-pro",
            "anthropic.claude-sonnet-4-5-20250929-v1:0",
            "llama-4",
            "",
            "-20250929",
        ] {
            assert_eq!(one(unknown), None, "{unknown}");
        }
    }
}
