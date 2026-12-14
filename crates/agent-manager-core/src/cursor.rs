//! Cursor's agent sessions, from the editor and from the `cursor-agent`
//! command line alike: `~/.cursor/projects/<folder>/agent-transcripts/<id>/<id>.jsonl`,
//! with the subagents a session ran in `<id>/subagents/<id>.jsonl`. Each
//! line is a message (`role` and `message.content`, as in Claude Code) or
//! the end of a turn that failed or was stopped.
//!
//! The transcripts keep no folder, no tool results and no times. The
//! project folder's name is the path with every other character turned
//! into `-` (`D-work-grit`): the folders Cursor opened are matched against
//! it, and else the disk is searched for a folder of that name. A prompt
//! starts with the time it was sent.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::claude::{MAX_TEXT, tool_input};
use crate::sessions::{
    Agent, AgentKind, ChildKind, Entry, EntryKind, Role, SessionInfo, cut, one_line,
    path_from_file_url, tidy_path,
};

/// How much of the start of a file a scan reads for the first prompt. The
/// line that crosses it is read whole.
const PEEK: u64 = 64 * 1024;
/// Longest text kept for context Cursor added to a prompt.
const MAX_NOTE: usize = 600;
/// The project folder of a window that had no folder open.
pub const NO_FOLDER: &str = "No folder";

pub struct Cursor {
    /// Cursor's folder: `~/.cursor`.
    root: PathBuf,
    /// The editor's own settings folder, which lists the folders it opened.
    editor: Option<PathBuf>,
}

impl Cursor {
    pub fn new(root: PathBuf, editor: Option<PathBuf>) -> Self {
        Self { root, editor }
    }

    /// Cursor's folder on this machine, if it has any agent sessions.
    pub fn from_env() -> Option<Self> {
        let root = dirs::home_dir()?.join(".cursor");
        let editor = dirs::config_dir().map(|dir| dir.join("Cursor").join("User"));
        root.join("projects")
            .is_dir()
            .then(|| Self::new(root, editor))
    }

    /// The folders Cursor has worked in, by their mangled name.
    fn known_folders(&self) -> HashMap<String, String> {
        let mut folders = HashMap::new();
        let mut add = |path: String| {
            folders.insert(mangle(&path).to_ascii_lowercase(), tidy_path(&path));
        };
        // The command line keeps each chat's folder in `chats/*/<id>/meta.json`.
        for dir in read_dirs(&self.root.join("chats")) {
            for chat in read_dirs(&dir) {
                if let Some(cwd) = json_file(&chat.join("meta.json"))
                    .as_ref()
                    .and_then(|m| text_of(m, "cwd"))
                {
                    add(cwd.to_string());
                }
            }
        }
        // The editor keeps each window's folder in its workspace storage.
        if let Some(editor) = &self.editor {
            for dir in read_dirs(&editor.join("workspaceStorage")) {
                // A window opens a folder or a `.code-workspace` file.
                let Some(workspace) = json_file(&dir.join("workspace.json")) else {
                    continue;
                };
                for key in ["folder", "workspace"] {
                    if let Some(path) = text_of(&workspace, key).and_then(path_from_file_url) {
                        add(path);
                    }
                }
            }
        }
        folders
    }
}

impl Agent for Cursor {
    fn kind(&self) -> AgentKind {
        AgentKind::Cursor
    }

    fn scan(&self) -> Result<Vec<SessionInfo>> {
        let projects = self.root.join("projects");
        let dirs = std::fs::read_dir(&projects)
            .with_context(|| format!("reading {}", projects.display()))?;
        let known = self.known_folders();
        let mut sessions = Vec::new();
        for dir in dirs.flatten() {
            let transcripts = dir.path().join("agent-transcripts");
            if !transcripts.is_dir() {
                continue;
            }
            let name = dir.file_name().to_string_lossy().into_owned();
            let folder = folder_of(&name, &known);
            for entry in std::fs::read_dir(&transcripts)
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = entry.path();
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    let id = entry.file_name().to_string_lossy().into_owned();
                    let main = path.join(format!("{id}.jsonl"));
                    if let Ok(Some(info)) = scan_file(&main, &folder) {
                        sessions.push(info);
                    }
                    for sub in read_files(&path.join("subagents"), "jsonl") {
                        if let Ok(Some(info)) = scan_file(&sub, "") {
                            sessions.push(SessionInfo {
                                parent: Some((id.clone(), ChildKind::Subagent)),
                                ..info
                            });
                        }
                    }
                } else if path.extension().is_some_and(|e| e == "jsonl")
                    && let Ok(Some(info)) = scan_file(&path, &folder)
                {
                    sessions.push(info);
                }
            }
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
        Ok(sessions)
    }

    fn load(&self, session: &SessionInfo) -> Result<Vec<Entry>> {
        load_file(&session.path)
    }
}

/// A path as Cursor names its project folder: every character that is not
/// a letter or a digit becomes `-`, and runs of `-` become one.
pub fn mangle(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// The folder a project folder's name stands for.
fn folder_of(name: &str, known: &HashMap<String, String>) -> String {
    // A window with no folder gets a number (the time it opened).
    if name == "empty-window" || name.bytes().all(|b| b.is_ascii_digit()) {
        return NO_FOLDER.into();
    }
    known
        .get(&name.to_ascii_lowercase())
        .cloned()
        .or_else(|| find_folder(name).map(|p| p.to_string_lossy().into_owned()))
        .map(|p| tidy_path(&p))
        .unwrap_or_else(|| name.to_string())
}

/// Where a mangled name starts on disk: a drive on Windows (`D-...`), or
/// else `/`.
fn start(name: &str) -> (PathBuf, &str) {
    if let Some((drive, rest)) = name.split_once('-')
        && drive.len() == 1
    {
        let root = PathBuf::from(format!("{}:\\", drive.to_ascii_uppercase()));
        if root.is_dir() {
            return (root, rest);
        }
    }
    (PathBuf::from("/"), name)
}

/// Searches the disk for the folder (or workspace file) whose mangled path
/// is `name`, one folder at a time: `D-work-my-app` may be `D:\work\my-app`
/// or `D:\work\my\app`. For a folder that is gone, the part that is still
/// there, with the rest of the name as its last folder.
fn find_folder(name: &str) -> Option<PathBuf> {
    let (root, rest) = start(name);
    search(&root, rest, 0).or_else(|| {
        let (found, rest) = deepest(&root, rest);
        (found != root).then(|| found.join(rest))
    })
}

/// How far down a mangled name the disk goes: the deepest folder found,
/// and the rest of the name.
fn deepest(dir: &Path, rest: &str) -> (PathBuf, String) {
    for entry in read_dirs(dir) {
        let name = entry
            .file_name()
            .map(|n| mangle(&n.to_string_lossy()))
            .unwrap_or_default();
        if let Some(tail) = after(rest, &name).and_then(|t| t.strip_prefix('-')) {
            return deepest(&entry, tail);
        }
    }
    (dir.to_path_buf(), rest.to_string())
}

/// What follows `head` at the start of `text`, in any case.
fn after<'a>(text: &'a str, head: &str) -> Option<&'a str> {
    let start = text.get(..head.len())?;
    (!head.is_empty() && start.eq_ignore_ascii_case(head)).then(|| &text[head.len()..])
}

fn search(dir: &Path, rest: &str, depth: usize) -> Option<PathBuf> {
    if rest.is_empty() {
        return Some(dir.to_path_buf());
    }
    if depth > 16 {
        return None;
    }
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    for entry in entries {
        let name = mangle(&entry.file_name().to_string_lossy());
        let Some(tail) = after(rest, &name) else {
            continue;
        };
        if tail.is_empty() {
            return Some(entry.path());
        }
        if let Some(tail) = tail.strip_prefix('-')
            && entry.file_type().is_ok_and(|t| t.is_dir())
            && let Some(found) = search(&entry.path(), tail, depth + 1)
        {
            return Some(found);
        }
    }
    None
}

/// The list entry for one transcript, or `None` for an empty one.
pub fn scan_file(path: &Path, folder: &str) -> Result<Option<SessionInfo>> {
    let meta = std::fs::metadata(path).with_context(|| format!("{}", path.display()))?;
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut read = 0;
    let mut talk = false;
    let mut prompt = None;
    while read < PEEK && prompt.is_none() {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(n) => read += n as u64,
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(role) = text_of(&record, "role") else {
            continue;
        };
        talk = true;
        if role == "user" {
            prompt = texts(&record).find_map(|text| Prompt::read(text).query);
        }
    }
    if !talk {
        return Ok(None);
    }
    let id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Some(SessionInfo {
        agent: AgentKind::Cursor,
        id,
        path: path.to_path_buf(),
        project: folder.to_string(),
        title: prompt
            .map(|t| one_line(&t, 120))
            .unwrap_or_else(|| "(no prompt)".into()),
        modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
        size: meta.len(),
        parent: None,
        profile: None,
        account: None,
    }))
}

/// A user message's text, taken apart: Cursor wraps what the user typed in
/// `<user_query>`, after the time it was sent and among context it adds
/// (attached files, available tools).
#[derive(Debug, PartialEq)]
struct Prompt {
    time: Option<String>,
    query: Option<String>,
    /// The rest: context Cursor added.
    note: Option<String>,
}

impl Prompt {
    fn read(text: &str) -> Self {
        let mut rest = text.to_string();
        let time = take_tag(&mut rest, "timestamp").and_then(|t| parse_time(&t));
        let mut query = take_tag(&mut rest, "user_query");
        let rest = rest.trim();
        // A subagent's prompt is plain text.
        if query.is_none() && !rest.is_empty() && !rest.starts_with('<') {
            query = Some(rest.to_string());
            return Self {
                time,
                query,
                note: None,
            };
        }
        Self {
            time,
            query: query.filter(|q| !q.is_empty()),
            note: (!rest.is_empty()).then(|| rest.to_string()),
        }
    }
}

/// Takes `<tag>…</tag>` out of `text` and returns what was inside.
fn take_tag(text: &mut String, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)?;
    let end = start + text[start..].find(&close)?;
    let inside = text[start + open.len()..end].trim().to_string();
    text.replace_range(start..end + close.len(), "");
    Some(inside)
}

/// `Thursday, Nov 5, 2026, 9:07 AM (UTC+8)` as `2026-11-05T09:07:00`, the
/// time where it was written.
fn parse_time(text: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut fields = text.split(", ").skip(1);
    let (month, day) = fields.next()?.split_once(' ')?;
    let month = MONTHS.iter().position(|m| month.starts_with(m))? + 1;
    let day: u32 = day.parse().ok()?;
    let year: u32 = fields.next()?.parse().ok()?;
    let mut clock = fields.next()?.split_whitespace();
    let (hour, minute) = clock.next()?.split_once(':')?;
    let (mut hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    match clock.next() {
        Some("PM") if hour < 12 => hour += 12,
        Some("AM") if hour == 12 => hour = 0,
        _ => {}
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00"
    ))
}

/// The whole transcript of one file.
pub fn load_file(path: &Path) -> Result<Vec<Entry>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut entries = Vec::new();
    for line in BufReader::new(file).split(b'\n') {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        if let Ok(record) = serde_json::from_slice::<Value>(&line) {
            entries_of(&record, &mut entries);
        }
    }
    Ok(entries)
}

fn entries_of(record: &Value, out: &mut Vec<Entry>) {
    let mut push = |role, timestamp: &str, kind| {
        out.push(Entry {
            role,
            timestamp: timestamp.to_string(),
            kind,
        })
    };
    if text_of(record, "type") == Some("turn_ended") {
        let why = text_of(record, "error").unwrap_or("");
        let text = match text_of(record, "status") {
            Some("aborted") => "The turn was stopped.".to_string(),
            _ if why.is_empty() => "The turn ended with an error.".to_string(),
            _ => format!("The turn ended with an error: {why}"),
        };
        push(Role::System, "", EntryKind::Text(text));
        return;
    }
    let blocks = record
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    match text_of(record, "role") {
        Some("user") => {
            for text in blocks.filter_map(|b| text_of(b, "text")) {
                let prompt = Prompt::read(text);
                let time = prompt.time.as_deref().unwrap_or("");
                if let Some(query) = prompt.query {
                    push(Role::User, time, EntryKind::Text(cut(&query, MAX_TEXT)));
                }
                if let Some(note) = prompt.note {
                    push(Role::System, time, EntryKind::Text(cut(&note, MAX_NOTE)));
                }
            }
        }
        Some("assistant") => {
            for block in blocks {
                match text_of(block, "type") {
                    Some("text") => {
                        let text = text_of(block, "text").unwrap_or("").trim();
                        if !text.is_empty() {
                            push(Role::Assistant, "", EntryKind::Text(cut(text, MAX_TEXT)));
                        }
                    }
                    Some("tool_use") => push(
                        Role::Assistant,
                        "",
                        EntryKind::ToolUse {
                            name: text_of(block, "name").unwrap_or("").to_string(),
                            input: tool_input(block.get("input").unwrap_or(&Value::Null)),
                        },
                    ),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn texts(record: &Value) -> impl Iterator<Item = &str> {
    record
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| text_of(b, "text"))
}

fn read_dirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

fn read_files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .collect()
}

fn json_file(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = r#"{"role":"user","message":{"content":[{"type":"text","text":"<timestamp>Thursday, Nov 5, 2026, 9:07 PM (UTC+8)</timestamp>\n<attached_files>\na.rs\n</attached_files>\n<user_query>\nFix the\nlogin bug\n</user_query>"}]}}
{"role":"assistant","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use","name":"Shell","input":{"command":"cargo test"}}]}}
{"type":"turn_ended","status":"aborted","error":"User aborted/interrupted manually."}
{"role":"assistant","message":{"content":[{"type":"te"#;

    fn write(path: &Path, text: &str) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        path.to_path_buf()
    }

    #[test]
    fn paths_mangle_as_cursor_names_its_folders() {
        assert_eq!(
            mangle(r"C:\Users\me\AppData\Roaming\Sandbox Studio Dev\nce-agent"),
            "C-Users-me-AppData-Roaming-Sandbox-Studio-Dev-nce-agent"
        );
        assert_eq!(mangle("/Users/me/my.app"), "Users-me-my-app");
    }

    #[test]
    fn a_mangled_name_is_found_on_disk_even_with_dashes_in_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("work").join("my-app")).unwrap();
        std::fs::create_dir_all(dir.path().join("work").join("my")).unwrap();
        let found = search(dir.path(), "work-My-app", 0).unwrap();
        assert_eq!(found, dir.path().join("work").join("my-app"));
    }

    #[test]
    fn a_workspace_file_or_a_gone_folder_still_finds_a_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        std::fs::write(dir.path().join("work").join("app.code-workspace"), "{}").unwrap();
        assert_eq!(
            search(dir.path(), "work-app-code-workspace", 0),
            Some(dir.path().join("work").join("app.code-workspace"))
        );
        assert_eq!(
            deepest(dir.path(), "work-old-app"),
            (dir.path().join("work"), "old-app".to_string())
        );
    }

    #[test]
    fn a_scan_finds_sessions_their_subagents_and_known_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".cursor");
        let transcripts = root.join("projects/D-work-my-app/agent-transcripts");
        write(&transcripts.join("s1/s1.jsonl"), SESSION);
        write(
            &transcripts.join("s1/subagents/k1.jsonl"),
            r#"{"role":"user","message":{"content":[{"type":"text","text":"Find the login code"}]}}"#,
        );
        write(
            &root.join("projects/1778811530358/agent-transcripts/s2/s2.jsonl"),
            SESSION,
        );
        write(
            &root.join("chats/abc/s1/meta.json"),
            r#"{"cwd":"d:\\work\\my-app"}"#,
        );
        let found = Cursor::new(root, None).scan().unwrap();
        let get = |id: &str| found.iter().find(|s| s.id == id).unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(get("s1").project, r"D:\work\my-app");
        assert_eq!(get("s1").title, "Fix the login bug");
        assert_eq!(get("s2").project, NO_FOLDER);
        assert_eq!(get("k1").parent, Some(("s1".into(), ChildKind::Subagent)));
        assert_eq!(get("k1").title, "Find the login code");
    }

    #[test]
    fn the_transcript_shows_the_prompt_its_time_and_the_stopped_turn() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(&dir.path().join("s1.jsonl"), SESSION);
        let entries = load_file(&file).unwrap();
        assert_eq!(entries[0].timestamp, "2026-11-05T21:07:00");
        let kinds: Vec<(Role, EntryKind)> = entries.into_iter().map(|e| (e.role, e.kind)).collect();
        assert_eq!(
            kinds,
            vec![
                (Role::User, EntryKind::Text("Fix the\nlogin bug".into())),
                (
                    Role::System,
                    EntryKind::Text("<attached_files>\na.rs\n</attached_files>".into())
                ),
                (Role::Assistant, EntryKind::Text("Looking.".into())),
                (
                    Role::Assistant,
                    EntryKind::ToolUse {
                        name: "Shell".into(),
                        input: "cargo test".into()
                    }
                ),
                (
                    Role::System,
                    EntryKind::Text("The turn was stopped.".into())
                ),
            ]
        );
    }

    #[test]
    fn prompt_times_read_in_twelve_hour_clock() {
        assert_eq!(
            parse_time("Monday, Jan 12, 2026, 12:30 AM (UTC-5)").as_deref(),
            Some("2026-01-12T00:30:00")
        );
    }
}
