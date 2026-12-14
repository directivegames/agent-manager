//! Token counts, to show how much of an agent's context a file or a
//! skill's header takes.
//!
//! Text is counted with tiktoken's o200k_base, over `\n` line ends, the
//! same as the Genesys skill-check. Claude's own tokenizer does not run
//! offline, so for Claude the counts are close, not exact.
//!
//! The first count loads the tokenizer, which takes a moment: count off
//! the UI thread.

use tiktoken_rs::o200k_base_singleton;

/// How many tokens the text takes.
pub fn count(text: &str) -> usize {
    let text = text.replace("\r\n", "\n");
    // Special tokens such as <|endoftext|> count as plain text.
    o200k_base_singleton().encode_ordinary(&text).len()
}

/// A skill's header tokens: its name and description, which every session
/// loads so the agent knows the skill is there. Nothing that joins them is
/// counted.
pub fn header(name: &str, description: &str) -> usize {
    count(name) + count(description)
}

/// A count with a comma between thousands, as people read it.
pub fn format(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_counted_with_o200k_base() {
        assert_eq!(count(""), 0);
        assert_eq!(count("hello world"), 2);
        assert_eq!(count("a\r\nb"), count("a\nb"));
    }

    #[test]
    fn a_header_counts_the_name_and_description_and_nothing_between() {
        assert_eq!(
            header("backlog", "Read my backlog."),
            count("backlog") + count("Read my backlog.")
        );
        assert_eq!(header("backlog", ""), count("backlog"));
    }

    #[test]
    fn counts_show_commas_between_thousands() {
        assert_eq!(format(0), "0");
        assert_eq!(format(999), "999");
        assert_eq!(format(1930), "1,930");
        assert_eq!(format(1234567), "1,234,567");
    }
}
