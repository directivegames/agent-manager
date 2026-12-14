//! What every coding agent's sessions look like to the app: a list of
//! sessions, and the transcript of one. Each agent (Claude Code, Codex,
//! Cursor, Gemini CLI, Antigravity) turns its own files into these types.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Result;

use crate::image::{Picture, Unshown};

/// The coding agents the app knows how to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Claude,
    Codex,
    Cursor,
    Gemini,
    Antigravity,
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
            AgentKind::Cursor => "Cursor",
            AgentKind::Gemini => "Gemini CLI",
            AgentKind::Antigravity => "Antigravity",
        }
    }

    /// The name of the agent's desktop app, which makes a folder of its own
    /// for a chat that has no project.
    pub fn app_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude",
            AgentKind::Codex => "Codex",
            AgentKind::Cursor => "Cursor",
            AgentKind::Gemini => "Gemini",
            AgentKind::Antigravity => "Antigravity",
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
    /// The Claude Code profile the session is from, as the tree names it:
    /// `~/.claude-<name>`, or another folder `CLAUDE_CONFIG_DIR` names.
    /// `None` for `~/.claude` and for other agents.
    pub profile: Option<String>,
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
    for claude in crate::claude::Claude::from_env() {
        found.push(Box::new(claude));
    }
    if let Some(codex) = crate::codex::Codex::from_env() {
        found.push(Box::new(codex));
    }
    if let Some(cursor) = crate::cursor::Cursor::from_env() {
        found.push(Box::new(cursor));
    }
    if let Some(gemini) = crate::gemini::Gemini::from_env() {
        found.push(Box::new(gemini));
    }
    if let Some(antigravity) = crate::antigravity::Antigravity::from_env() {
        found.push(Box::new(antigravity));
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
        AgentKind::Cursor => crate::cursor::load_file(&session.path),
        AgentKind::Gemini => crate::gemini::load_file(&session.path),
        AgentKind::Antigravity => crate::antigravity::load_path(&session.path),
    }
}

/// The files and folders that hold `session`, for Delete: its transcript,
/// and the folder beside it where the agent keeps its subagents, tool
/// output and other parts. Some may not exist.
pub fn files(session: &SessionInfo) -> Vec<PathBuf> {
    let path = &session.path;
    let subagent = session.child_kind() == Some(ChildKind::Subagent);
    let with_ext = |ext: &str| path.with_extension(ext);
    match session.agent {
        // `<id>.jsonl` and the `<id>` folder; a subagent's `.meta.json`.
        AgentKind::Claude if subagent => vec![path.clone(), with_ext("meta.json")],
        AgentKind::Claude => vec![path.clone(), with_ext("")],
        AgentKind::Codex => vec![path.clone()],
        // `<id>/<id>.jsonl`, with the subagents in `<id>/subagents`.
        AgentKind::Cursor => match path.parent() {
            Some(dir) if !subagent && dir.file_name() == path.file_stem() => {
                vec![dir.to_path_buf()]
            }
            _ => vec![path.clone()],
        },
        // The chat file, and `chats/<session id>` with its subagents.
        AgentKind::Gemini => {
            let mut found = vec![path.clone()];
            if !subagent && let Some(chats) = path.parent() {
                found.push(chats.join(&session.id));
            }
            found
        }
        // `brain/<id>` (the transcript is in it), the app's encrypted
        // conversation, and its title.
        AgentKind::Antigravity => {
            let brain = if path.is_dir() {
                Some(path.as_path())
            } else {
                path.ancestors()
                    .find(|a| a.file_name().is_some_and(|n| *n == *session.id))
            };
            let Some(brain) = brain else {
                return vec![path.clone()];
            };
            let mut found = vec![brain.to_path_buf()];
            if let Some(root) = brain.parent().and_then(Path::parent) {
                let id = &session.id;
                found.push(root.join("conversations").join(format!("{id}.pb")));
                found.push(root.join("conversations").join(format!("{id}.db")));
                found.push(root.join("annotations").join(format!("{id}.pbtxt")));
            }
            found
        }
    }
}

/// Whether `session` matches what the user typed in the search box: every
/// word must appear in the title, the project, the agent's name or the
/// profile's, in any case.
pub fn matches(session: &SessionInfo, query: &str) -> bool {
    let haystack = format!(
        "{} {} {} {} {}",
        session.title,
        session.project,
        session.agent.label(),
        session.child_kind().map_or("", ChildKind::label),
        session.profile.as_deref().unwrap_or("")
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

/// A folder as the tree shows it: without Windows' `\\?\` and with the drive
/// letter in capitals, so `d:\work` and `D:\work` are one folder.
pub fn tidy_path(path: &str) -> String {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut chars = path.chars();
    match (chars.next(), chars.next()) {
        (Some(drive), Some(':')) if drive.is_ascii_alphabetic() => {
            format!("{}{}", drive.to_ascii_uppercase(), &path[1..])
        }
        _ => path.to_string(),
    }
}

/// The path a `file:` URL names: `file:///d%3A/work/x` is `D:\work\x` on
/// Windows, and `file:///Users/me/x` is `/Users/me/x` elsewhere.
pub fn path_from_file_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (
            bytes[i],
            bytes.get(i + 1).copied().and_then(hex),
            bytes.get(i + 2).copied().and_then(hex),
        ) {
            (b'%', Some(hi), Some(lo)) => {
                decoded.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (b, _, _) => {
                decoded.push(b);
                i += 1;
            }
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    // `/d:/work` is a Windows path: drop the slash and turn the rest.
    let windows = path.as_bytes().get(2) == Some(&b':') && path.starts_with('/');
    Some(if windows {
        tidy_path(&path[1..].replace('/', "\\"))
    } else {
        path
    })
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

    fn session(agent: AgentKind, id: &str, path: &str, parent: Option<ChildKind>) -> SessionInfo {
        SessionInfo {
            agent,
            id: id.into(),
            path: PathBuf::from(path),
            project: String::new(),
            title: String::new(),
            modified: SystemTime::UNIX_EPOCH,
            size: 0,
            parent: parent.map(|k| ("p".to_string(), k)),
            profile: None,
        }
    }

    #[test]
    fn delete_takes_each_agents_files_for_a_session() {
        let files = |s: SessionInfo| files(&s);
        assert_eq!(
            files(session(AgentKind::Claude, "s", "/p/s.jsonl", None)),
            [PathBuf::from("/p/s.jsonl"), PathBuf::from("/p/s")]
        );
        assert_eq!(
            files(session(
                AgentKind::Claude,
                "a",
                "/p/s/subagents/agent-a.jsonl",
                Some(ChildKind::Subagent)
            )),
            [
                PathBuf::from("/p/s/subagents/agent-a.jsonl"),
                PathBuf::from("/p/s/subagents/agent-a.meta.json")
            ]
        );
        assert_eq!(
            files(session(AgentKind::Cursor, "c", "/t/c/c.jsonl", None)),
            [PathBuf::from("/t/c")]
        );
        assert_eq!(
            files(session(
                AgentKind::Gemini,
                "g1",
                "/chats/session-1.json",
                None
            )),
            [
                PathBuf::from("/chats/session-1.json"),
                PathBuf::from("/chats/g1")
            ]
        );
        let path = "/ag/brain/x/.system_generated/logs/transcript_full.jsonl";
        assert_eq!(
            files(session(AgentKind::Antigravity, "x", path, None)),
            [
                PathBuf::from("/ag/brain/x"),
                PathBuf::from("/ag/conversations/x.pb"),
                PathBuf::from("/ag/conversations/x.db"),
                PathBuf::from("/ag/annotations/x.pbtxt")
            ]
        );
    }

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
            profile: None,
        };
        assert!(matches(&session, ""));
        assert!(matches(&session, "LOGIN grit"));
        assert!(matches(&session, "claude"));
        assert!(!matches(&session, "login periscope"));
    }

    #[test]
    fn paths_are_tidied_and_read_from_file_urls() {
        assert_eq!(tidy_path(r"\\?\d:\work"), r"D:\work");
        assert_eq!(
            path_from_file_url("file:///d%3A/work/My%20App").as_deref(),
            Some(r"D:\work\My App")
        );
        assert_eq!(
            path_from_file_url("file:///Users/me/app").as_deref(),
            Some("/Users/me/app")
        );
    }

    #[test]
    fn one_line_joins_lines_and_cuts_on_a_character_boundary() {
        assert_eq!(one_line("a\n  b\tc", 10), "a b c");
        assert_eq!(one_line("héllo wörld", 4), "héll…");
    }
}
