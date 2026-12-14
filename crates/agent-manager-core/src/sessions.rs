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
    /// The Claude account and organization a Claude Code session ran as,
    /// when it can be worked out. `None` for other agents.
    pub account: Option<Account>,
}

/// Whether Claude Code sessions show the account they ran as. Off for now:
/// the tags did not look right. While off, the scan does not look for
/// accounts and search does not match them.
pub const SHOW_ACCOUNTS: bool = false;

/// A Claude account and organization, and how a session is tied to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub account_id: String,
    pub organization_id: String,
    /// The organization's name, when a profile's sign-in names it.
    pub organization: Option<String>,
    pub known_from: KnownFrom,
}

/// How a session's account is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFrom {
    /// The Claude desktop app files its record of the session under it.
    DesktopApp,
    /// The transcript names it, as sessions with Remote Control on do.
    RemoteControl,
    /// Not known: this is only who the session's profile is signed in to
    /// now.
    SignedInNow,
}

impl Account {
    /// The organization's name, or the start of its id.
    pub fn label(&self) -> String {
        self.organization
            .clone()
            .unwrap_or_else(|| short_id(&self.organization_id))
    }

    /// Whether the session is known to have run as this account, not only
    /// guessed from who is signed in now.
    pub fn is_known(&self) -> bool {
        self.known_from != KnownFrom::SignedInNow
    }
}

/// The first part of a UUID, enough to tell accounts apart.
pub fn short_id(id: &str) -> String {
    id.split('-').next().unwrap_or(id).to_string()
}

impl SessionInfo {
    pub fn child_kind(&self) -> Option<ChildKind> {
        self.parent.as_ref().map(|(_, kind)| *kind)
    }

    /// A prompt to give a new session, of any agent, so it carries on from
    /// this one: where the transcript is and how to read it, and what to
    /// do with it. For a session the agent cannot open again itself, such
    /// as one from another account. It reads nothing from the disk.
    pub fn resume_prompt(&self) -> String {
        let path = self.path.display();
        // Transcripts are files with an extension; an Antigravity app
        // conversation is its `brain/<id>` folder.
        let folder_only = self.path.extension().is_none();
        let file = match self.path.extension().and_then(|e| e.to_str()) {
            None => format!(
                "What can be read of it is in the folder {path}: the notes it wrote, such as task.md and walkthrough.md. The conversation itself is kept encrypted."
            ),
            Some("zst") => format!(
                "Its transcript is {path}: JSON Lines compressed with zstd, one record per line, {}. Decompress it to read it.",
                size(self.size)
            ),
            Some("json") => format!(
                "Its transcript is {path}: one JSON document, {}.",
                size(self.size)
            ),
            _ => format!(
                "Its transcript is {path}: JSON Lines, one record per line, {}.",
                size(self.size)
            ),
        };
        let long = if self.size > LONG && !folder_only {
            " It is long: read it in parts, starting from the end."
        } else {
            ""
        };
        // Sessions with no folder recorded sit under a name, not a path.
        let folder = if Path::new(&self.project).is_absolute() {
            format!(" and worked in {}", self.project)
        } else {
            String::new()
        };
        format!(
            "Pick up where an earlier {agent} session left off.\n\n\
             {file}{long}\n\
             It was titled \"{title}\"{folder}.\n\n\
             From it, work out what I asked for, what was done and decided, and what is still open. \
             Then tell me in a few lines where things stand, and wait for me before you change anything.\n",
            agent = self.agent.label(),
            title = self.title,
        )
    }
}

/// Above this size a transcript is best read in parts.
const LONG: u64 = 256 * 1024;

/// A file's size, as `12 KB` or `3.4 MB`.
pub fn size(bytes: u64) -> String {
    const KB: u64 = 1024;
    match bytes {
        b if b < KB => format!("{b} bytes"),
        b if b < KB * KB => format!("{} KB", b.div_ceil(KB)),
        b => format!("{:.1} MB", b as f64 / (KB * KB) as f64),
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
        "{} {} {} {} {} {}",
        session.title,
        session.project,
        session.agent.label(),
        session.child_kind().map_or("", ChildKind::label),
        session.profile.as_deref().unwrap_or(""),
        session
            .account
            .as_ref()
            .filter(|a| SHOW_ACCOUNTS && a.is_known())
            .map_or(String::new(), Account::label)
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

    #[test]
    fn a_resume_prompt_says_where_the_transcript_is_and_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let mut s = session(AgentKind::Claude, "a", path.to_str().unwrap(), None);
        s.title = "Fix the build".into();
        s.project = dir.path().display().to_string();
        s.size = 3 * 1024;
        let prompt = s.resume_prompt();
        assert!(prompt.starts_with("Pick up where an earlier Claude Code session left off."));
        assert!(prompt.contains(&format!(
            "Its transcript is {}: JSON Lines, one record per line, 3 KB.",
            path.display()
        )));
        assert!(prompt.contains(&format!(
            "It was titled \"Fix the build\" and worked in {}.",
            dir.path().display()
        )));
        assert!(prompt.contains("wait for me before you change anything"));
        assert!(!prompt.contains("read it in parts"));
    }

    #[test]
    fn a_resume_prompt_says_how_to_read_each_kind_of_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let prompt = |name: &str, size: u64| {
            let mut s = session(AgentKind::Codex, "a", "", None);
            s.path = dir.path().join(name);
            s.project = "No folder recorded".into();
            s.size = size;
            s.resume_prompt()
        };
        let big = prompt("a.jsonl.zst", 3 * 1024 * 1024);
        assert!(big.contains("compressed with zstd") && big.contains("3.0 MB"));
        assert!(big.contains("read it in parts, starting from the end"));
        assert!(prompt("a.json", 10).contains("one JSON document, 10 bytes"));
        // No folder recorded: the prompt names none.
        assert!(prompt("a.json", 10).contains("It was titled \"\".\n"));
        let notes = prompt("brain", LONG + 1);
        assert!(notes.contains("the notes it wrote") && !notes.contains("read it in parts"));
    }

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
            account: None,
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
            account: None,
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
