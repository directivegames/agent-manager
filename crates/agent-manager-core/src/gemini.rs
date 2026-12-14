//! Gemini CLI's sessions: `~/.gemini/tmp/<project>/chats/session-<time>-<id>.jsonl`,
//! with a subagent's in `chats/<parent session id>/<id>.jsonl`. The folder a
//! project stands for is in `tmp/<project>/.project_root`. Older versions
//! wrote one JSON document per session (`session-*.json`).
//!
//! A JSONL file is a log to replay, as Gemini CLI does: a message line adds
//! or replaces the message with its id, `$rewindTo` drops a message and all
//! after it, `$patch` edits, removes or reorders messages, and `$set`
//! changes the session's details (its summary, or all its messages).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::usage::Usage;

use crate::claude::{MAX_TEXT, MAX_TOOL_OUTPUT, tool_input};
use crate::image::{self, Unshown};
use crate::sessions::{
    Agent, AgentKind, ChildKind, Entry, EntryKind, Role, SessionInfo, cut, one_line, tidy_path,
};

pub struct Gemini {
    /// Gemini CLI's folder: `.gemini` in `GEMINI_CLI_HOME`, or `~/.gemini`.
    root: PathBuf,
}

impl Gemini {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Gemini CLI's folder on this machine, if it has any projects.
    pub fn from_env() -> Option<Self> {
        let home = std::env::var_os("GEMINI_CLI_HOME")
            .map(PathBuf::from)
            .or_else(dirs::home_dir)?;
        let root = home.join(".gemini");
        root.join("tmp").is_dir().then(|| Self::new(root))
    }
}

impl Agent for Gemini {
    fn kind(&self) -> AgentKind {
        AgentKind::Gemini
    }

    fn scan(&self) -> Result<Vec<SessionInfo>> {
        let tmp = self.root.join("tmp");
        let names = project_names(&self.root.join("projects.json"));
        let projects =
            std::fs::read_dir(&tmp).with_context(|| format!("reading {}", tmp.display()))?;
        let mut sessions = Vec::new();
        for project in projects.flatten() {
            let dir = project.path();
            let name = project.file_name().to_string_lossy().into_owned();
            let folder = std::fs::read_to_string(dir.join(".project_root"))
                .ok()
                .map(|root| root.trim().to_string())
                .filter(|root| !root.is_empty())
                .or_else(|| names.get(&name).cloned())
                .map(|root| tidy_path(&root))
                .unwrap_or(name);
            let chats = dir.join("chats");
            for file in session_files(&chats) {
                if let Ok(Some(info)) = scan_file(&file, &folder) {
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

/// The project names Gemini CLI gave folders, the other way round: name to
/// folder.
fn project_names(path: &Path) -> HashMap<String, String> {
    let Some(projects) = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return HashMap::new();
    };
    projects
        .get("projects")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(folder, name)| Some((name.as_str()?.to_string(), folder.clone())))
        .collect()
}

/// The session files in a project's `chats` folder, and its subagents' in
/// the folders named after their parent.
fn session_files(chats: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(chats) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if let Ok(kids) = std::fs::read_dir(&path) {
                found.extend(
                    kids.flatten()
                        .map(|k| k.path())
                        .filter(|p| p.extension().is_some_and(|e| e == "jsonl")),
                );
            }
        } else if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.starts_with("session-") && (n.ends_with(".jsonl") || n.ends_with(".json"))
        }) {
            found.push(path);
        }
    }
    found
}

/// A session as Gemini CLI would load it.
#[derive(Default)]
struct Conversation {
    session_id: Option<String>,
    summary: Option<String>,
    /// Messages in order, by id.
    messages: Vec<(String, Value)>,
}

impl Conversation {
    fn read(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut conversation = Self::default();
        if path.extension().is_some_and(|e| e == "json") {
            if let Ok(record) = serde_json::from_str::<Value>(&text) {
                conversation.apply(record);
            }
        } else {
            // A file being written can end in half a line: it fails and is
            // skipped.
            for line in text.lines() {
                if let Ok(record) = serde_json::from_str::<Value>(line) {
                    conversation.apply(record);
                }
            }
        }
        Ok(conversation)
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.messages.iter().position(|(m, _)| m == id)
    }

    /// Adds a message, or replaces the one with its id where it stands.
    fn put(&mut self, message: Value) {
        let Some(id) = text_of(&message, "id").map(String::from) else {
            return;
        };
        match self.position(&id) {
            Some(at) => self.messages[at].1 = message,
            None => self.messages.push((id, message)),
        }
    }

    fn details(&mut self, record: &Value) {
        if let Some(id) = text_of(record, "sessionId") {
            self.session_id = Some(id.to_string());
        }
        if let Some(summary) = text_of(record, "summary") {
            self.summary = Some(summary.to_string());
        }
    }

    fn apply(&mut self, record: Value) {
        if let Some(id) = text_of(&record, "$rewindTo") {
            match self.position(id) {
                Some(at) => self.messages.truncate(at),
                None => self.messages.clear(),
            }
        } else if let Some(patch) = record.get("$patch") {
            if text_of(patch, "id").is_some() {
                self.patch(patch);
            }
            for update in blocks(patch.get("updates")) {
                self.patch(update);
            }
            for id in blocks(patch.get("removeIds")).filter_map(Value::as_str) {
                self.messages.retain(|(m, _)| m != id);
            }
            let order: Vec<&str> = blocks(patch.get("orderIds"))
                .filter_map(Value::as_str)
                .collect();
            if !order.is_empty() {
                // The listed messages go last, in the order given.
                let (mut listed, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.messages)
                    .into_iter()
                    .partition(|(m, _)| order.contains(&m.as_str()));
                listed.sort_by_key(|(m, _)| order.iter().position(|o| o == m));
                self.messages = rest;
                self.messages.extend(listed);
            }
        } else if let Some(set) = record.get("$set") {
            self.details(set);
            if let Some(messages) = set.get("messages").and_then(Value::as_array) {
                self.messages.clear();
                for message in messages {
                    self.put(message.clone());
                }
            }
        } else if text_of(&record, "id").is_some() {
            self.put(record);
        } else {
            // The first line, or an old JSON file: the session's details,
            // perhaps with its messages.
            self.details(&record);
            if let Some(messages) = record.get("messages").and_then(Value::as_array) {
                for message in messages {
                    self.put(message.clone());
                }
            }
        }
    }

    fn patch(&mut self, patch: &Value) {
        let Some(at) = text_of(patch, "id").and_then(|id| self.position(id)) else {
            return;
        };
        let message = &mut self.messages[at].1;
        if let Some(content) = patch.get("content") {
            message["content"] = content.clone();
        }
        for call_patch in blocks(patch.get("toolCalls")) {
            let (Some(id), Some(result)) = (text_of(call_patch, "id"), call_patch.get("result"))
            else {
                continue;
            };
            let calls = message.get_mut("toolCalls").and_then(Value::as_array_mut);
            if let Some(call) = calls
                .into_iter()
                .flatten()
                .find(|c| text_of(c, "id") == Some(id))
            {
                call["result"] = result.clone();
            }
        }
    }
}

/// The list entry for one session file, or `None` for a session nobody
/// typed in.
pub fn scan_file(path: &Path, folder: &str) -> Result<Option<SessionInfo>> {
    let meta = std::fs::metadata(path).with_context(|| format!("{}", path.display()))?;
    let conversation = Conversation::read(path)?;
    let prompt = conversation
        .messages
        .iter()
        .find_map(|(_, m)| (kind(m) == "user").then(|| typed_text(m)).flatten());
    let answered = conversation
        .messages
        .iter()
        .any(|(_, m)| kind(m) == "gemini");
    if prompt.is_none() && !answered {
        return Ok(None);
    }

    // A subagent's file is in a folder named after its parent session.
    let parent = path
        .parent()
        .filter(|dir| dir.file_name().is_some_and(|n| n != "chats"))
        .and_then(|dir| dir.file_name())
        .map(|name| (name.to_string_lossy().into_owned(), ChildKind::Subagent));
    let id = conversation.session_id.unwrap_or_else(|| {
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let title = conversation
        .summary
        .or(prompt)
        .map(|t| one_line(&t, 120))
        .unwrap_or_else(|| "(no prompt)".into());
    Ok(Some(SessionInfo {
        agent: AgentKind::Gemini,
        id,
        path: path.to_path_buf(),
        project: if parent.is_some() {
            String::new()
        } else {
            folder.to_string()
        },
        title,
        modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
        size: meta.len(),
        parent,
        profile: None,
        account: None,
    }))
}

/// What the user typed in a message, leaving out the context Gemini CLI
/// adds (`<session_context>` and the like).
fn typed_text(message: &Value) -> Option<String> {
    let content = message
        .get("displayContent")
        .or_else(|| message.get("content"))?;
    let text: String = parts(content)
        .filter_map(|p| p.as_str().or_else(|| text_of(p, "text")))
        .collect();
    let text = text.trim();
    (!text.is_empty() && !is_added(text)).then(|| text.to_string())
}

/// Text Gemini CLI adds to a user message: the environment at the start of
/// a session, and what hooks add.
fn is_added(text: &str) -> bool {
    text.starts_with("<session_context>") || text.starts_with("<hook_context>")
}

/// The whole transcript of one session file.
pub fn load_file(path: &Path) -> Result<Vec<Entry>> {
    let conversation = Conversation::read(path)?;
    let mut entries = Vec::new();
    for (_, message) in &conversation.messages {
        entries_of(message, &mut entries);
    }
    Ok(entries)
}

/// The tokens a session's replies used, from the counts Gemini CLI keeps
/// with each reply. Its input count includes cached input.
pub fn usage_file(path: &Path) -> Result<Usage> {
    let conversation = Conversation::read(path)?;
    let mut usage = Usage::default();
    for (_, message) in &conversation.messages {
        let Some(tokens) = message.get("tokens") else {
            continue;
        };
        let n = |key: &str| tokens.get(key).and_then(Value::as_u64).unwrap_or(0);
        usage.model(text_of(message, "model").unwrap_or(""));
        usage.replies += 1;
        usage.cache_read += n("cached");
        usage.input += n("input").saturating_sub(n("cached"));
        usage.output += n("output") + n("thoughts");
    }
    Ok(usage)
}

/// Adds the parts of the transcript one message holds.
fn entries_of(message: &Value, out: &mut Vec<Entry>) {
    let timestamp = text_of(message, "timestamp").unwrap_or("").to_string();
    let mut push = |role, kind| {
        out.push(Entry {
            role,
            timestamp: timestamp.clone(),
            kind,
        })
    };
    let content = || {
        message
            .get("displayContent")
            .or_else(|| message.get("content"))
    };
    match kind(message) {
        "user" => {
            for part in content().map(parts).into_iter().flatten() {
                match part_entry(part, false) {
                    Some(EntryKind::Text(text)) if is_added(&text) => {}
                    Some(kind) => push(Role::User, kind),
                    None => {}
                }
            }
        }
        "gemini" => {
            for thought in blocks(message.get("thoughts")) {
                let text = [text_of(thought, "subject"), text_of(thought, "description")]
                    .into_iter()
                    .flatten()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    push(Role::Assistant, EntryKind::Thinking(cut(&text, MAX_TEXT)));
                }
            }
            for part in message.get("content").map(parts).into_iter().flatten() {
                if let Some(kind) = part_entry(part, false) {
                    push(Role::Assistant, kind);
                }
            }
            for call in blocks(message.get("toolCalls")) {
                let name = text_of(call, "displayName")
                    .or_else(|| text_of(call, "name"))
                    .unwrap_or("");
                push(
                    Role::Assistant,
                    EntryKind::ToolUse {
                        name: name.to_string(),
                        input: tool_input(call.get("args").unwrap_or(&Value::Null)),
                    },
                );
                let (output, pictures) = call_result(call);
                if !output.is_empty() || pictures.is_empty() {
                    push(
                        Role::User,
                        EntryKind::ToolResult {
                            output: cut(output.trim(), MAX_TOOL_OUTPUT),
                            is_error: text_of(call, "status") == Some("error"),
                        },
                    );
                }
                for picture in pictures {
                    push(Role::User, picture);
                }
            }
        }
        "info" | "warning" | "error" => {
            let text: String = content()
                .map(parts)
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().or_else(|| text_of(p, "text")))
                .collect();
            if !text.trim().is_empty() {
                push(
                    Role::System,
                    EntryKind::Text(cut(text.trim(), MAX_TOOL_OUTPUT)),
                );
            }
        }
        _ => {}
    }
}

/// One part of a message: its text, or a picture.
fn part_entry(part: &Value, from_tool: bool) -> Option<EntryKind> {
    if let Some(text) = part.as_str().or_else(|| text_of(part, "text")) {
        let text = text.trim();
        return (!text.is_empty()).then(|| EntryKind::Text(cut(text, MAX_TEXT)));
    }
    let data = part.get("inlineData")?;
    let decoded = image::decode(
        text_of(data, "mimeType").unwrap_or(""),
        text_of(data, "data").unwrap_or(""),
    );
    Some(picture(decoded, from_tool))
}

fn picture(decoded: Result<image::Picture, Unshown>, from_tool: bool) -> EntryKind {
    match decoded {
        Ok(picture) => EntryKind::Image { picture, from_tool },
        Err(why) => EntryKind::Unshown { why, from_tool },
    }
}

/// A tool call's output, and the pictures it returned. The output is in the
/// function response Gemini got; what the CLI showed is the fallback.
fn call_result(call: &Value) -> (String, Vec<EntryKind>) {
    let mut texts = Vec::new();
    let mut pictures = Vec::new();
    for part in call.get("result").map(parts).into_iter().flatten() {
        if let Some(response) = part.get("functionResponse").and_then(|f| f.get("response")) {
            let text = text_of(response, "output")
                .or_else(|| text_of(response, "error"))
                .map(String::from)
                .unwrap_or_else(|| response.to_string());
            texts.push(text);
        } else if let Some(kind) = part_entry(part, true) {
            match kind {
                EntryKind::Text(text) => texts.push(text),
                picture => pictures.push(picture),
            }
        }
    }
    if texts.is_empty()
        && let Some(shown) = text_of(call, "resultDisplay")
    {
        texts.push(shown.to_string());
    }
    (texts.join("\n"), pictures)
}

/// The parts of content that may be one part, a string, or a list of them.
fn parts(content: &Value) -> Box<dyn Iterator<Item = &Value> + '_> {
    match content {
        Value::Array(list) => Box::new(list.iter()),
        Value::Null => Box::new(std::iter::empty()),
        one => Box::new(std::iter::once(one)),
    }
}

fn blocks(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

fn kind(value: &Value) -> &str {
    text_of(value, "type").unwrap_or("")
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEElEQVR4nGP4z8AAQQxwFgBB0gX7h/C5SAAAAABJRU5ErkJggg==";

    fn session() -> String {
        [
            r#"{"sessionId":"s1","projectHash":"h","startTime":"2026-12-01T10:00:00Z","kind":"main"}"#.to_string(),
            r#"{"id":"m0","timestamp":"2026-12-01T10:00:00Z","type":"user","content":[{"text":"<session_context>\nThis is the Gemini CLI.</session_context>"}]}"#.to_string(),
            r#"{"id":"m1","timestamp":"2026-12-01T10:00:01Z","type":"user","content":[{"text":"Fix the\nlogin bug"}]}"#.to_string(),
            r#"{"id":"m2","timestamp":"2026-12-01T10:00:02Z","type":"gemini","content":"","thoughts":[{"subject":"Auth","description":"Look at auth.","timestamp":"t"}],"toolCalls":[{"id":"c1","name":"run_shell_command","displayName":"Shell","args":{"command":"cargo test"},"status":"error","timestamp":"t","result":[{"functionResponse":{"id":"c1","name":"run_shell_command","response":{"output":"1 failed"}}}]}]}"#.to_string(),
            r#"{"id":"m3","timestamp":"2026-12-01T10:00:03Z","type":"gemini","content":"Wrong."}"#.to_string(),
            r#"{"$rewindTo":"m3"}"#.to_string(),
            r#"{"id":"m3","timestamp":"2026-12-01T10:00:04Z","type":"gemini","content":"Fixed."}"#.to_string(),
            r#"{"$patch":{"id":"m3","content":"Fixed it."}}"#.to_string(),
            r#"{"$set":{"lastUpdated":"2026-12-01T10:00:05Z"}}"#.to_string(),
            r#"{"id":"m4","type":"gem"#.to_string(),
        ]
        .join("\n")
    }

    fn write(path: &Path, text: &str) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        path.to_path_buf()
    }

    #[test]
    fn a_scan_finds_the_folder_title_and_subagents() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("tmp/app");
        write(&project.join(".project_root"), "d:\\work\\app\n");
        write(
            &project.join("chats/session-2026-12-01T10-00-s1.jsonl"),
            &session(),
        );
        write(
            &project.join("chats/s1/kid.jsonl"),
            r#"{"sessionId":"kid","projectHash":"h","kind":"subagent"}
{"id":"k1","type":"user","content":"Find the login code"}"#,
        );
        write(
            &project.join("chats/session-2026-12-01T09-00-empty.jsonl"),
            r#"{"sessionId":"empty","projectHash":"h"}
{"id":"e1","type":"user","content":[{"text":"<session_context>x</session_context>"}]}"#,
        );
        let found = Gemini::new(dir.path().to_path_buf()).scan().unwrap();
        assert_eq!(found.len(), 2);
        let main = found.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(main.project, r"D:\work\app");
        assert_eq!(main.title, "Fix the login bug");
        let kid = found.iter().find(|s| s.id == "kid").unwrap();
        assert_eq!(kid.parent, Some(("s1".into(), ChildKind::Subagent)));
        assert_eq!(kid.title, "Find the login code");
    }

    #[test]
    fn a_summary_titles_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!("{}\n{{\"$set\":{{\"summary\":\"Login fix\"}}}}", session());
        let file = write(&dir.path().join("chats/session-x.jsonl"), &text);
        assert_eq!(scan_file(&file, "f").unwrap().unwrap().title, "Login fix");
    }

    #[test]
    fn the_transcript_replays_rewinds_and_patches() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(&dir.path().join("chats/session-x.jsonl"), &session());
        let kinds: Vec<(Role, EntryKind)> = load_file(&file)
            .unwrap()
            .into_iter()
            .map(|e| (e.role, e.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (Role::User, EntryKind::Text("Fix the\nlogin bug".into())),
                (
                    Role::Assistant,
                    EntryKind::Thinking("Auth\nLook at auth.".into())
                ),
                (
                    Role::Assistant,
                    EntryKind::ToolUse {
                        name: "Shell".into(),
                        input: "cargo test".into()
                    }
                ),
                (
                    Role::User,
                    EntryKind::ToolResult {
                        output: "1 failed".into(),
                        is_error: true
                    }
                ),
                (Role::Assistant, EntryKind::Text("Fixed it.".into())),
            ]
        );
    }

    #[test]
    fn old_json_sessions_and_pictures_read_too() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!(
            r#"{{"sessionId":"old","projectHash":"h","messages":[{{"id":"m1","type":"user","content":[{{"text":"See this"}},{{"inlineData":{{"mimeType":"image/png","data":"{PNG}"}}}}]}}]}}"#
        );
        let file = write(&dir.path().join("chats/session-old.json"), &text);
        assert_eq!(scan_file(&file, "f").unwrap().unwrap().id, "old");
        let kinds: Vec<String> = load_file(&file)
            .unwrap()
            .into_iter()
            .map(|e| match e.kind {
                EntryKind::Text(t) => t,
                EntryKind::Image { picture, .. } => format!("{}x{}", picture.width, picture.height),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(kinds, ["See this", "3x2"]);
    }
}
