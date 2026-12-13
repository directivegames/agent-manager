//! What a session cost: the tokens the agent recorded, and for Claude
//! models an estimate in dollars at the API's list prices. Agents that
//! record no tokens (Cursor, Antigravity) have no usage.

use crate::sessions::{AgentKind, SessionInfo};

/// The tokens one session used, added up over its replies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    /// The models that answered, in the order they first did.
    pub models: Vec<String>,
    /// Input tokens read fresh, not from the cache.
    pub input: u64,
    /// Output tokens, thinking included.
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// The replies counted.
    pub replies: usize,
    /// Dollars at the API's list prices, when every model's price is known.
    pub cost: Option<f64>,
}

impl Usage {
    /// Notes the model of a reply.
    pub(crate) fn model(&mut self, model: &str) {
        if !model.is_empty() && !self.models.iter().any(|m| m == model) {
            self.models.push(model.to_string());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.input + self.output + self.cache_read + self.cache_write == 0
    }
}

/// The usage of one session, if its agent records any. Reads the whole
/// file: call it off the UI thread.
pub fn of(session: &SessionInfo) -> Option<Usage> {
    let usage = match session.agent {
        AgentKind::Claude => crate::claude::usage_file(&session.path),
        AgentKind::Codex => crate::codex::usage_file(&session.path),
        AgentKind::Gemini => crate::gemini::usage_file(&session.path),
        AgentKind::Cursor | AgentKind::Antigravity => return None,
    };
    usage.ok().filter(|u| !u.is_empty())
}

/// A Claude model's list price in dollars per million tokens: input,
/// output, and cache reads. Writing to the cache costs 1.25 times the input
/// price for five minutes and twice the input price for an hour. Prices
/// from Anthropic's model table of 2026-11-03.
pub fn claude_price(model: &str) -> Option<(f64, f64, f64)> {
    const PRICES: &[(&str, f64, f64, Option<f64>)] = &[
        ("claude-fable-5-2", 8., 40., Some(0.2)),
        ("claude-mythos-5-2", 8., 40., Some(0.2)),
        ("claude-fable-5-1", 10., 50., None),
        ("claude-mythos-5-1", 10., 50., None),
        ("claude-fable-5", 10., 50., None),
        ("claude-opus-5-5", 4., 20., Some(0.2)),
        ("claude-opus-5", 5., 25., None),
        ("claude-opus-4-8", 5., 25., None),
        ("claude-opus-4-7", 5., 25., None),
        ("claude-opus-4-6", 5., 25., None),
        ("claude-sonnet-5-5", 2., 10., Some(0.1)),
        ("claude-sonnet-5", 2., 10., None),
        ("claude-sonnet-4-6", 3., 15., None),
        ("claude-haiku-5-5", 0.1, 0.5, None),
        ("claude-haiku-4-5", 1., 5., None),
    ];
    // The name, then a date (`-20260101`), a context size (`[1m]`) or a
    // snapshot (`@...`), but not another version: `claude-opus-5-6` is not
    // priced as `claude-opus-5`.
    let fits = |rest: &str| {
        rest.is_empty()
            || rest.starts_with(['[', '@'])
            || rest
                .strip_prefix('-')
                .is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
    };
    PRICES
        .iter()
        .find(|(name, ..)| model.strip_prefix(name).is_some_and(fits))
        .map(|&(_, input, output, read)| (input, output, read.unwrap_or(input / 10.)))
}

/// The cost of one Claude reply, if its model's price is known.
pub(crate) fn claude_cost(
    model: &str,
    input: u64,
    output: u64,
    cache_read: u64,
    write_5m: u64,
    write_1h: u64,
) -> Option<f64> {
    let (inp, out, read) = claude_price(model)?;
    let tokens = |n: u64, price: f64| n as f64 * price / 1_000_000.;
    Some(
        tokens(input, inp)
            + tokens(output, out)
            + tokens(cache_read, read)
            + tokens(write_5m, inp * 1.25)
            + tokens(write_1h, inp * 2.),
    )
}

/// `950`, `9.4k`, `182k`, `1.2M`.
pub fn tokens(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..10_000 => format!("{:.1}k", n as f64 / 1000.),
        10_000..1_000_000 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_prices_match_the_longest_model_name() {
        assert_eq!(claude_price("claude-opus-5-5"), Some((4., 20., 0.2)));
        assert_eq!(claude_price("claude-opus-5"), Some((5., 25., 0.5)));
        assert_eq!(claude_price("claude-opus-5-20260101"), Some((5., 25., 0.5)));
        assert_eq!(claude_price("claude-sonnet-4-6[1m]"), Some((3., 15., 0.3)));
        assert_eq!(claude_price("claude-opus-5-6"), None);
        assert_eq!(claude_price("gpt-6.2-sol"), None);
        assert_eq!(claude_price("<synthetic>"), None);
    }

    #[test]
    fn cache_writes_cost_more_for_an_hour() {
        let cost = claude_cost("claude-opus-5-5", 0, 0, 0, 1_000_000, 1_000_000).unwrap();
        assert!((cost - (5. + 8.)).abs() < 1e-9);
    }

    #[test]
    fn token_counts_read_short() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(9_400), "9.4k");
        assert_eq!(tokens(182_300), "182k");
        assert_eq!(tokens(1_234_567), "1.2M");
    }
}
