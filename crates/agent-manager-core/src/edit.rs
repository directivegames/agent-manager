//! Reading a Markdown file to edit, and saving the edit back.
//!
//! Text is held with `\n` line ends while it is edited. Saving puts back
//! the file's own line ends, and refuses to overwrite a change made to the
//! file since it was read unless told to.

use std::path::Path;

use anyhow::{Context as _, Result};

use crate::shared::follow;

/// What saving did.
#[derive(Debug, PartialEq)]
pub enum Saved {
    /// The edit is in the file.
    Written,
    /// The file changed since it was read, so nothing was written. This is
    /// what it holds now.
    Changed(String),
}

/// Reads a file to edit. A link is followed, so the text is the file it
/// points to.
pub fn read(path: &Path) -> Result<String> {
    let real = follow(path);
    let text = std::fs::read_to_string(&real)
        .with_context(|| format!("Could not read {}", real.display()))?;
    Ok(plain(&text))
}

/// Saves `text` to the file at `path`, or to the file it links to, so the
/// link stays a link. `read` is what the file held when it was read: unless
/// `force` is set, a file that holds something else now is left alone.
pub fn save(path: &Path, text: &str, read: &str, force: bool) -> Result<Saved> {
    let real = follow(path);
    let now = std::fs::read_to_string(&real)
        .with_context(|| format!("Could not read {}", real.display()))?;
    if !force && plain(&now) != plain(read) {
        return Ok(Saved::Changed(plain(&now)));
    }
    let text = plain(text);
    let text = if now.contains("\r\n") {
        text.replace('\n', "\r\n")
    } else {
        text
    };
    std::fs::write(&real, text).with_context(|| format!("Could not save {}", real.display()))?;
    Ok(Saved::Written)
}

/// The text with `\n` line ends.
fn plain(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_edit_is_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("SKILL.md");
        std::fs::write(&file, "old\n").unwrap();
        let read = read(&file).unwrap();
        assert_eq!(save(&file, "new\n", &read, false).unwrap(), Saved::Written);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new\n");
    }

    #[test]
    fn a_change_made_elsewhere_is_not_overwritten_unless_forced() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.md");
        std::fs::write(&file, "first\n").unwrap();
        let read = read(&file).unwrap();
        std::fs::write(&file, "theirs\n").unwrap();
        assert_eq!(
            save(&file, "mine\n", &read, false).unwrap(),
            Saved::Changed("theirs\n".into())
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs\n");
        assert_eq!(save(&file, "mine\n", &read, true).unwrap(), Saved::Written);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n");
    }

    #[test]
    fn a_file_keeps_its_own_line_ends() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("AGENTS.md");
        std::fs::write(&file, "a\r\nb\r\n").unwrap();
        let read = read(&file).unwrap();
        assert_eq!(read, "a\nb\n");
        save(&file, "a\nc\n", &read, false).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\r\nc\r\n");
    }

    #[test]
    fn a_file_that_is_gone_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gone.md");
        let err = save(&file, "text", "", false).unwrap_err();
        assert!(format!("{err:#}").contains("gone.md"));
    }
}
