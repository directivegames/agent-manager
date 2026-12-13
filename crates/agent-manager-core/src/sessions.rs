//! What every coding agent's sessions look like to the app: a list of
//! sessions, and the transcript of one. Each agent (Claude Code, Codex) turns
//! its own files into these types.

use std::path::PathBuf;
use std::time::SystemTime;

use anyhow::Result;

use crate::image::{Picture, Unshown};

/// The coding agents the app knows how to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Claude,
    Codex,
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
        }
    }

    /// The name of the agent's desktop app, which makes a folder of its own
    /// for a chat that has no project.
    pub fn app_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude",
            AgentKind::Codex => "Codex",
        }
    }
}

/// How a session came from another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildKind {
    /// A helper the parent ran for one task.
    Subagent,
    /// A copy of the parent's conversation that went its own way.
    Fork,
    /// A new session the parent started.
    Started,
    /// The parent's conversation, carried on after it was compacted.
    Continued,
}

impl ChildKind {
    pub fn label(self) -> &'static str {
        match self {
            ChildKind::Subagent => "subagent",
            ChildKind::Fork => "fork",
            ChildKind::Started => "started",
            ChildKind::Continued => "continued",
        }
    }
}

/// One session in the list. Cheap to make: scanning reads only the start
/// and end of each file.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub agent: AgentKind,
    /// Unique among the agent's sessions.
    pub id: String,
    pub path: PathBuf,
    /// The folder the agent worked in, or the agent's own name for it.
    pub project: String,
    /// The session's title, or its first prompt, on one line.
    pub title: String,
    pub modified: SystemTime,
    pub size: u64,
    /// The id of the session this one came from, and how.
    pub parent: Option<(String, ChildKind)>,
}

impl SessionInfo {
    pub fn child_kind(&self) -> Option<ChildKind> {
        self.parent.as_ref().map(|(_, kind)| *kind)
    }
}

/// Who wrote a part of the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
}

/// What a part of the transcript is.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryKind {
    Text(String),
    Thinking(String),
    /// A tool call: the tool's name and a short summary of its input.
    ToolUse {
        name: String,
        input: String,
    },
    ToolResult {
        output: String,
        is_error: bool,
    },
    /// A picture the user pasted, or one a tool returned (a screenshot):
    /// `from_tool` says which.
    Image {
        picture: Picture,
        from_tool: bool,
    },
    /// A picture that cannot be shown, and why.
    Unshown {
        why: Unshown,
        from_tool: bool,
    },
}

/// One part of the transcript, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub role: Role,
    /// As the agent wrote it, usually RFC 3339. Empty when unknown.
    pub timestamp: String,
    pub kind: EntryKind,
}

/// A coding agent whose sessions the app can list and read.
pub trait Agent: Send + Sync {
    fn kind(&self) -> AgentKind;
    /// Every session found, newest first. A file that cannot be read is
    /// skipped, not an error: one bad file must not hide the rest.
    fn scan(&self) -> Result<Vec<SessionInfo>>;
    /// The whole transcript of one session.
    fn load(&self, session: &SessionInfo) -> Result<Vec<Entry>>;
}

/// The agents found on this machine.
pub fn agents() -> Vec<Box<dyn Agent>> {
    let mut found: Vec<Box<dyn Agent>> = Vec::new();
    if let Some(claude) = crate::claude::Claude::from_env() {
        found.push(Box::new(claude));
    }
    if let Some(codex) = crate::codex::Codex::from_env() {
        found.push(Box::new(codex));
    }
    found
}

/// Every session of every agent found, newest first, with the errors of
/// the agents that failed.
pub fn scan_all() -> (Vec<SessionInfo>, Vec<String>) {
    let mut sessions = Vec::new();
    let mut errors = Vec::new();
    for agent in agents() {
        match agent.scan() {
            Ok(found) => sessions.extend(found),
            Err(err) => errors.push(format!("{}: {err:#}", agent.kind().label())),
        }
    }
    sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
    (sessions, errors)
}

/// Reads one session with the agent that wrote it.
pub fn load(session: &SessionInfo) -> Result<Vec<Entry>> {
    match session.agent {
        AgentKind::Claude => crate::claude::load_file(
            &session.path,
            session.child_kind() == Some(ChildKind::Subagent),
        ),
        AgentKind::Codex => crate::codex::load_file(&session.path),
    }
}

/// Whether `session` matches what the user typed in the search box: every
/// word must appear in the title, the project or the agent's name, in any
/// case.
pub fn matches(session: &SessionInfo, query: &str) -> bool {
    let haystack = format!(
        "{} {} {} {}",
        session.title,
        session.project,
        session.agent.label(),
        session.child_kind().map_or("", ChildKind::label)
    )
    .to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

/// How long ago `then` was, in words: "just now", "5 min ago", "3 h ago",
/// "2 d ago".
pub fn age(then: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(then).map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86400),
    }
}

/// `text` on one line, cut to `max` characters with an ellipsis.
pub fn one_line(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&flat, max)
}

/// `text` cut to `max` characters with an ellipsis, on a character boundary.
pub fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn age_reads_as_words() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let ago = |s| age(now - Duration::from_secs(s), now);
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(300), "5 min ago");
        assert_eq!(ago(3 * 3600), "3 h ago");
        assert_eq!(ago(2 * 86400), "2 d ago");
    }

    #[test]
    fn a_time_in_the_future_is_just_now() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(age(now + Duration::from_secs(50), now), "just now");
    }

    #[test]
    fn a_search_needs_every_word_in_any_case() {
        let session = SessionInfo {
            agent: AgentKind::Claude,
            id: "s1".into(),
            path: PathBuf::from("s1.jsonl"),
            project: r"D:\work\Grit".into(),
            title: "Fix the login bug".into(),
            modified: SystemTime::UNIX_EPOCH,
            size: 0,
            parent: None,
        };
        assert!(matches(&session, ""));
        assert!(matches(&session, "LOGIN grit"));
        assert!(matches(&session, "claude"));
        assert!(!matches(&session, "login periscope"));
    }

    #[test]
    fn one_line_joins_lines_and_cuts_on_a_character_boundary() {
        assert_eq!(one_line("a\n  b\tc", 10), "a b c");
        assert_eq!(one_line("héllo wörld", 4), "héll…");
    }
}
