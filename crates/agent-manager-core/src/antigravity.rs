//! Antigravity's conversations, from its command line (`~/.gemini/antigravity-cli`)
//! and its app (`~/.gemini/antigravity`). Each conversation has a folder,
//! `brain/<id>`, and its title is in `annotations/<id>.pbtxt`.
//!
//! The command line writes each conversation's steps as JSONL in
//! `brain/<id>/.system_generated/logs/transcript_full.jsonl`, and the folder
//! it ran in to `history.jsonl`. The app keeps its conversations encrypted
//! (`conversations/<id>.pb`): all that can be read of them are the
//! documents it wrote in `brain/<id>`, such as `task.md` and
//! `walkthrough.md`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::claude::{MAX_TEXT, MAX_TOOL_INPUT, MAX_TOOL_OUTPUT, tool_input};
use crate::image::{self, Format, Unshown};
use crate::sessions::{
    Agent, AgentKind, ChildKind, Entry, EntryKind, Role, SessionInfo, cut, one_line,
    path_from_file_url, tidy_path,
};

/// The folder of a conversation that did not record one.
pub const NO_FOLDER: &str = "No folder recorded";
/// The documents of an app conversation, in the order they are shown.
const DOCUMENTS: [&str; 3] = ["task.md", "implementation_plan.md", "walkthrough.md"];

pub struct Antigravity {
    /// The command line's and the app's folders that exist.
    roots: Vec<PathBuf>,
}

impl Antigravity {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }

    /// Antigravity's folders on this machine, if there are any.
    pub fn from_env() -> Option<Self> {
        let gemini = dirs::home_dir()?.join(".gemini");
        let roots: Vec<PathBuf> = ["antigravity-cli", "antigravity"]
            .into_iter()
            .map(|name| gemini.join(name))
            .filter(|root| root.join("brain").is_dir())
            .collect();
        (!roots.is_empty()).then(|| Self::new(roots))
    }
}

impl Agent for Antigravity {
    fn kind(&self) -> AgentKind {
        AgentKind::Antigravity
    }

    fn scan(&self) -> Result<Vec<SessionInfo>> {
        let mut sessions = Vec::new();
        for root in &self.roots {
            let brain = root.join("brain");
            let folders = workspaces(&root.join("history.jsonl"));
            let dirs = std::fs::read_dir(&brain)
                .with_context(|| format!("reading {}", brain.display()))?;
            for dir in dirs.flatten() {
                if !dir.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let id = dir.file_name().to_string_lossy().into_owned();
                if let Some(info) = scan_conversation(root, &id, &folders) {
                    sessions.push(info);
                }
            }
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
        Ok(sessions)
    }

    fn load(&self, session: &SessionInfo) -> Result<Vec<Entry>> {
        load_path(&session.path)
    }
}

/// The folder each command-line conversation ran in, from the prompts in
/// `history.jsonl`.
fn workspaces(history: &Path) -> HashMap<String, String> {
    let Ok(text) = std::fs::read_to_string(history) else {
        return HashMap::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|r| {
            let id = text_of(&r, "conversationId")?;
            let folder = text_of(&r, "workspace")?;
            Some((id.to_string(), tidy_path(folder)))
        })
        .collect()
}

/// The transcript of a command-line conversation, if it has one.
fn transcript(root: &Path, id: &str) -> Option<PathBuf> {
    let logs = root
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs");
    ["transcript_full.jsonl", "transcript.jsonl"]
        .into_iter()
        .map(|name| logs.join(name))
        .find(|path| path.is_file())
}

/// The title Antigravity gave a conversation: `title:"..."` in its
/// annotations.
fn annotated_title(root: &Path, id: &str) -> Option<String> {
    let text =
        std::fs::read_to_string(root.join("annotations").join(format!("{id}.pbtxt"))).ok()?;
    let start = text.find("title:\"")? + "title:\"".len();
    let mut title = String::new();
    let mut chars = text[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => title.extend(chars.next()),
            c => title.push(c),
        }
    }
    (!title.trim().is_empty()).then(|| title.trim().to_string())
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn scan_conversation(
    root: &Path,
    id: &str,
    folders: &HashMap<String, String>,
) -> Option<SessionInfo> {
    let brain = root.join("brain").join(id);
    let (path, first_prompt, parent) = match transcript(root, id) {
        Some(path) => {
            let (prompt, parent) = scan_transcript(&path);
            if prompt.is_none() && parent.is_none() {
                return None;
            }
            (path, prompt, parent)
        }
        None => {
            let heading = DOCUMENTS
                .iter()
                .find_map(|name| std::fs::read_to_string(brain.join(name)).ok())
                .and_then(|text| heading(&text))?;
            (brain.clone(), Some(heading), None)
        }
    };
    // The conversation's own file changes as it goes on.
    let modified = ["pb", "db"]
        .iter()
        .filter_map(|ext| modified(&root.join("conversations").join(format!("{id}.{ext}"))))
        .chain(modified(&path))
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let title = annotated_title(root, id)
        .or(first_prompt)
        .map(|t| one_line(&t, 120))
        .unwrap_or_else(|| "(no prompt)".into());
    Some(SessionInfo {
        agent: AgentKind::Antigravity,
        id: id.to_string(),
        path,
        project: if parent.is_some() {
            String::new()
        } else {
            folders.get(id).cloned().unwrap_or_else(|| NO_FOLDER.into())
        },
        title,
        modified,
        size,
        parent,
        profile: None,
        account: None,
    })
}

/// A document's first heading, without its `#`s and a `Task:` label.
fn heading(text: &str) -> Option<String> {
    let line = text.lines().find(|l| l.starts_with('#'))?;
    let title = line.trim_start_matches('#').trim();
    let title = title.strip_prefix("Task:").unwrap_or(title).trim();
    (!title.is_empty()).then(|| title.to_string())
}

/// The first request in a transcript, and the conversation that sent this
/// one its task, if one did.
fn scan_transcript(path: &Path) -> (Option<String>, Option<(String, ChildKind)>) {
    let Ok(file) = File::open(path) else {
        return (None, None);
    };
    let mut parent = None;
    let mut prompt = None;
    for line in BufReader::new(file).lines().take(50).map_while(Result::ok) {
        let Ok(step) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let content = text_of(&step, "content").unwrap_or("");
        match text_of(&step, "type") {
            Some("USER_INPUT") => {
                let request = between(content, "<USER_REQUEST>", "</USER_REQUEST>")
                    .unwrap_or(content)
                    .trim();
                if !request.is_empty() {
                    return (Some(request.to_string()), parent);
                }
            }
            Some("SYSTEM_MESSAGE") if parent.is_none() => {
                // A task from another conversation names it as the sender.
                if let Some(sender) = content
                    .split_once("sender=")
                    .and_then(|(_, rest)| rest.split_whitespace().next())
                {
                    parent = Some((sender.to_string(), ChildKind::Started));
                    // Its task titles it, unless a request follows.
                    let task = content
                        .split_once(" content=")
                        .map(|(_, rest)| rest.split("</SYSTEM_MESSAGE>").next().unwrap_or(rest))
                        .map(str::trim)
                        .filter(|t| !t.is_empty());
                    if let Some(task) = task {
                        prompt = Some(task.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    (prompt, parent)
}

/// A conversation's transcript, or for an app conversation its documents.
pub fn load_path(path: &Path) -> Result<Vec<Entry>> {
    if path.is_dir() {
        return Ok(documents(path));
    }
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut entries = Vec::new();
    for line in BufReader::new(file).split(b'\n') {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        if let Ok(step) = serde_json::from_slice::<Value>(&line) {
            entries_of(&step, &mut entries);
        }
    }
    Ok(entries)
}

/// What can be read of an app conversation: the documents it wrote.
fn documents(brain: &Path) -> Vec<Entry> {
    let note = |text: &str| Entry {
        role: Role::System,
        timestamp: String::new(),
        kind: EntryKind::Text(text.into()),
    };
    let mut entries = vec![note(
        "Antigravity keeps this conversation encrypted. These are the documents it wrote.",
    )];
    for name in DOCUMENTS {
        let Ok(text) = std::fs::read_to_string(brain.join(name)) else {
            continue;
        };
        let timestamp = json_file(&brain.join(format!("{name}.metadata.json")))
            .as_ref()
            .and_then(|m| text_of(m, "updatedAt"))
            .unwrap_or("")
            .to_string();
        entries.push(Entry {
            role: Role::Assistant,
            timestamp,
            kind: EntryKind::Text(cut(text.trim(), MAX_TEXT)),
        });
    }
    entries
}

fn entries_of(step: &Value, out: &mut Vec<Entry>) {
    let timestamp = text_of(step, "created_at").unwrap_or("").to_string();
    let mut push = |role, kind| {
        out.push(Entry {
            role,
            timestamp: timestamp.clone(),
            kind,
        })
    };
    let content = text_of(step, "content").unwrap_or("").trim();
    match text_of(step, "type").unwrap_or("") {
        "USER_INPUT" => {
            // Around the request: the local time and settings changes.
            let request = between(content, "<USER_REQUEST>", "</USER_REQUEST>").unwrap_or(content);
            if !request.trim().is_empty() {
                push(Role::User, EntryKind::Text(cut(request.trim(), MAX_TEXT)));
            }
        }
        "SYSTEM_MESSAGE" => {
            let message =
                between(content, "<SYSTEM_MESSAGE>", "</SYSTEM_MESSAGE>").unwrap_or(content);
            if !message.trim().is_empty() {
                push(
                    Role::System,
                    EntryKind::Text(cut(message.trim(), MAX_TOOL_OUTPUT)),
                );
            }
        }
        "PLANNER_RESPONSE" => {
            if let Some(thinking) = text_of(step, "thinking").map(str::trim)
                && !thinking.is_empty()
            {
                push(
                    Role::Assistant,
                    EntryKind::Thinking(cut(thinking, MAX_TEXT)),
                );
            }
            if !content.is_empty() {
                push(Role::Assistant, EntryKind::Text(cut(content, MAX_TEXT)));
            }
            for call in step
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                push(
                    Role::Assistant,
                    EntryKind::ToolUse {
                        name: text_of(call, "name").unwrap_or("").to_string(),
                        input: call_input(call.get("args").unwrap_or(&Value::Null)),
                    },
                );
            }
        }
        "GENERIC" => {
            let failed = text_of(step, "status") == Some("ERROR");
            let output = if content.is_empty() {
                text_of(step, "error").unwrap_or("")
            } else {
                content
            };
            push(
                Role::User,
                EntryKind::ToolResult {
                    output: cut(output.trim(), MAX_TOOL_OUTPUT),
                    is_error: failed,
                },
            );
            for media in step
                .get("media")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                push(Role::User, saved_picture(media));
            }
        }
        _ => {}
    }
}

/// A tool call's arguments in brief. Antigravity names them in capitals
/// (`CommandLine`, `AbsolutePath`).
fn call_input(args: &Value) -> String {
    const TELLING: [&str; 9] = [
        "CommandLine",
        "Command",
        "AbsolutePath",
        "TargetFile",
        "SearchPath",
        "Query",
        "Url",
        "Prompt",
        "Message",
    ];
    TELLING
        .iter()
        .find_map(|key| text_of(args, key))
        .map(|text| cut(text, MAX_TOOL_INPUT))
        .unwrap_or_else(|| tool_input(args))
}

/// A picture a tool saved, read from its file.
fn saved_picture(media: &Value) -> EntryKind {
    let mime = text_of(media, "mime_type").unwrap_or("");
    let read = Format::from_media_type(mime)
        .ok_or_else(|| Unshown::Format(mime.to_string()))
        .and_then(|format| {
            let path = text_of(media, "uri")
                .and_then(path_from_file_url)
                .ok_or(Unshown::Broken)?;
            let bytes = std::fs::read(path).map_err(|_| Unshown::Broken)?;
            image::from_bytes(format, bytes)
        });
    match read {
        Ok(picture) => EntryKind::Image {
            picture,
            from_tool: true,
        },
        Err(why) => EntryKind::Unshown {
            why,
            from_tool: true,
        },
    }
}

/// The text between `open` and `close`.
fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = start + text[start..].find(close)?;
    Some(&text[start..end])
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

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEElEQVR4nGP4z8AAQQxwFgBB0gX7h/C5SAAAAABJRU5ErkJggg==";

    fn write(path: &Path, text: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn logs(root: &Path, id: &str) -> PathBuf {
        root.join("brain")
            .join(id)
            .join(".system_generated/logs/transcript_full.jsonl")
    }

    #[test]
    fn command_line_conversations_read_with_title_folder_and_parent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        write(
            &logs(&root, "c1"),
            br#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-06T14:35:04Z","content":"<USER_REQUEST>\nCount to three\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: now.\n</ADDITIONAL_METADATA>"}"#,
        );
        write(
            &logs(&root, "c2"),
            br#"{"step_index":0,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","content":"<SYSTEM_MESSAGE>\n[Message] timestamp=t sender=c1 priority=HIGH content=Draw an island\n</SYSTEM_MESSAGE>"}"#,
        );
        write(
            &root.join("annotations/c1.pbtxt"),
            br#"title:"Counting \"To\" Three""#,
        );
        write(
            &root.join("history.jsonl"),
            br#"{"display":"hi","workspace":"d:\\work\\app","conversationId":"c1"}"#,
        );
        let found = Antigravity::new(vec![root]).scan().unwrap();
        let get = |id: &str| found.iter().find(|s| s.id == id).unwrap();
        assert_eq!(get("c1").title, "Counting \"To\" Three");
        assert_eq!(get("c1").project, r"D:\work\app");
        assert_eq!(get("c2").parent, Some(("c1".into(), ChildKind::Started)));
        assert_eq!(get("c2").title, "Draw an island");
    }

    #[test]
    fn the_transcript_shows_requests_thinking_tools_and_saved_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("island.png");
        write(
            &picture,
            &base64::Engine::decode(&base64::engine::general_purpose::STANDARD, PNG).unwrap(),
        );
        let path = picture.to_string_lossy().replace('\\', "/");
        let url = format!(
            "file://{}{path}",
            if path.starts_with('/') { "" } else { "/" }
        );
        let text = [
            r#"{"type":"USER_INPUT","created_at":"2026-12-06T14:35:04Z","content":"<USER_REQUEST>\nDraw an island\n</USER_REQUEST>"}"#.to_string(),
            r#"{"type":"PLANNER_RESPONSE","thinking":"Low poly.","content":"Drawing.","tool_calls":[{"name":"run_command","args":{"CommandLine":"magick a.png","Cwd":"x"}}]}"#.to_string(),
            r#"{"type":"GENERIC","status":"ERROR","error":"permission check failed"}"#.to_string(),
            format!(r#"{{"type":"GENERIC","status":"DONE","content":"Saved.","media":[{{"mime_type":"image/png","uri":"{url}"}}]}}"#),
        ]
        .join("\n");
        let file = dir.path().join("t.jsonl");
        write(&file, text.as_bytes());
        let kinds: Vec<String> = load_path(&file)
            .unwrap()
            .into_iter()
            .map(|e| match e.kind {
                EntryKind::Text(t) => t,
                EntryKind::Thinking(t) => format!("thinking {t}"),
                EntryKind::ToolUse { name, input } => format!("{name} {input}"),
                EntryKind::ToolResult { output, is_error } => format!("result {output} {is_error}"),
                EntryKind::Image { picture, .. } => format!("{}x{}", picture.width, picture.height),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "Draw an island",
                "thinking Low poly.",
                "Drawing.",
                "run_command magick a.png",
                "result permission check failed true",
                "result Saved. false",
                "3x2",
            ]
        );
    }

    #[test]
    fn app_conversations_show_their_documents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity");
        write(
            &root.join("brain/a1/task.md"),
            b"# Task: Add a debug setup\n\n- [ ] Look at launch.json\n",
        );
        write(&root.join("brain/a2/notes.txt"), b"nothing to show");
        let found = Antigravity::new(vec![root]).scan().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Add a debug setup");
        assert_eq!(found[0].project, NO_FOLDER);
        let entries = load_path(&found[0].path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].role, Role::Assistant);
    }
}
