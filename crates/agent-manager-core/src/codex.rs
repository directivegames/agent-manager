//! Codex's sessions. Each one is a JSONL "rollout" file in
//! `~/.codex/sessions/<year>/<month>/<day>/rollout-<time>-<id>.jsonl`, moved
//! to `~/.codex/archived_sessions` when the user archives it. Codex
//! compresses older files with zstd (`.jsonl.zst`).
//!
//! The first record, `session_meta`, gives the session's id, its folder and
//! the thread that spawned it. `response_item` records hold the
//! conversation; the rest is bookkeeping. The names of threads are in
//! `session_index.jsonl`. The oldest files put each item straight on its
//! line, without the `response_item` wrapper, and name the folder only in
//! the `<environment_context>` Codex adds to the conversation.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead as _, BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::usage::Usage;

use crate::claude::{MAX_TEXT, MAX_TOOL_INPUT, MAX_TOOL_OUTPUT, tool_input};
use crate::image;
use crate::sessions::{
    Agent, AgentKind, ChildKind, Entry, EntryKind, Role, SessionInfo, cut, one_line, tidy_path,
};

/// How much of the start of a file a scan reads, looking for the first
/// prompt. Codex writes long instructions before it. The line that crosses
/// the limit is read whole: a prompt with pictures pasted in can be one line
/// of many megabytes.
const PEEK: u64 = 512 * 1024;
/// Longest text kept for a note Codex added to the conversation, such as
/// AGENTS.md: the start says what it is.
const MAX_NOTE: usize = 600;

pub struct Codex {
    /// Codex's folder: `CODEX_HOME`, or `~/.codex`.
    root: PathBuf,
}

impl Codex {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Codex's folder on this machine, if it has any sessions.
    pub fn from_env() -> Option<Self> {
        let root = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|home| home.join(".codex")))?;
        let has_sessions =
            root.join("sessions").is_dir() || root.join("archived_sessions").is_dir();
        has_sessions.then(|| Self::new(root))
    }
}

impl Agent for Codex {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn scan(&self) -> Result<Vec<SessionInfo>> {
        let names = thread_names(&self.root.join("session_index.jsonl"));
        let mut files = Vec::new();
        rollouts(&self.root.join("sessions"), 0, &mut files);
        rollouts(&self.root.join("archived_sessions"), 0, &mut files);

        let mut by_id: HashMap<String, SessionInfo> = HashMap::new();
        for path in files {
            let Ok(Some(mut info)) = scan_file(&path) else {
                continue;
            };
            if let Some(name) = names.get(&info.id) {
                info.title = one_line(name, 120);
            }
            // A session caught moving to the archive is in both folders:
            // keep the newer file.
            if by_id
                .get(&info.id)
                .is_none_or(|old| old.modified < info.modified)
            {
                by_id.insert(info.id.clone(), info);
            }
        }
        let mut sessions: Vec<SessionInfo> = by_id.into_values().collect();
        sessions.sort_by_key(|s| Reverse(s.modified));
        Ok(sessions)
    }

    fn load(&self, session: &SessionInfo) -> Result<Vec<Entry>> {
        load_file(&session.path)
    }
}

/// The rollout files under `dir`, which may be dated folders
/// (`<year>/<month>/<day>`) or flat, as the archive is.
fn rollouts(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if depth < 3 {
                rollouts(&path, depth + 1, out);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("rollout-") && stem(n).is_some())
        {
            out.push(path);
        }
    }
}

/// A rollout file's name without `.jsonl` or `.jsonl.zst`.
fn stem(name: &str) -> Option<&str> {
    name.strip_suffix(".jsonl")
        .or_else(|| name.strip_suffix(".jsonl.zst"))
}

/// The id in a rollout file's name: `rollout-<time>-<id>`, where the time
/// is `2026-12-12T20-15-54`.
fn id_from_name(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let stem = stem(name).unwrap_or(name);
    let rest = stem.strip_prefix("rollout-").unwrap_or(stem);
    rest.get(20..).unwrap_or(rest).to_string()
}

/// The names of threads, by id, from `session_index.jsonl`. A thread renamed
/// later has a later line.
fn thread_names(index: &Path) -> HashMap<String, String> {
    let Ok(text) = std::fs::read_to_string(index) else {
        return HashMap::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|record| {
            let id = text_of(&record, "id")?;
            let name = text_of(&record, "thread_name")?.trim();
            (!name.is_empty()).then(|| (id.to_string(), name.to_string()))
        })
        .collect()
}

/// A rollout file's text, decompressed if it is a `.zst` file.
/// The tokens a thread used: Codex writes the running total after each
/// reply, so the last total counts. Its input count includes cached input.
pub fn usage_file(path: &Path) -> Result<Usage> {
    let mut usage = Usage::default();
    let mut total = None;
    for line in BufReader::new(open(path)?).split(b'\n') {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let payload = record.get("payload").unwrap_or(&Value::Null);
        match (kind(&record), kind(payload)) {
            ("turn_context", _) => usage.model(text_of(payload, "model").unwrap_or("")),
            ("event_msg", "token_count") => {
                if let Some(sum) = payload.pointer("/info/total_token_usage") {
                    total = Some(sum.clone());
                    usage.replies += 1;
                }
            }
            _ => {}
        }
    }
    if let Some(sum) = total {
        let n = |key: &str| sum.get(key).and_then(Value::as_u64).unwrap_or(0);
        usage.cache_read = n("cached_input_tokens");
        usage.cache_write = n("cache_write_input_tokens");
        usage.input = n("input_tokens").saturating_sub(usage.cache_read + usage.cache_write);
        usage.output = n("output_tokens");
    }
    Ok(usage)
}

fn open(path: &Path) -> Result<Box<dyn Read>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    if path.extension().is_some_and(|ext| ext == "zst") {
        let decoder = ruzstd::decoding::StreamingDecoder::new(BufReader::new(file))
            .with_context(|| format!("decompressing {}", path.display()))?;
        Ok(Box::new(decoder))
    } else {
        Ok(Box::new(file))
    }
}

/// The list entry for one rollout file, or `None` for a thread nobody
/// typed in: Codex writes the file as soon as a thread opens.
pub fn scan_file(path: &Path) -> Result<Option<SessionInfo>> {
    let meta = std::fs::metadata(path).with_context(|| format!("{}", path.display()))?;
    let mut reader = BufReader::new(open(path)?);

    let mut id = None;
    let mut cwd = None;
    let mut parent = None;
    let mut spawned_as = None;
    let mut prompt = None;
    let mut talk = false;
    let mut answered = false;
    let mut whole = false;
    let mut read = 0;
    let mut line = Vec::new();
    while read < PEEK {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => {
                whole = true;
                break;
            }
            Ok(n) => read += n as u64,
            // A compressed file cut short ends the scan.
            Err(_) => break,
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if kind(&record) == "session_meta" {
            // A spawned thread's file goes on with its parent's records,
            // its parent's `session_meta` among them: the first one is its own.
            let Some(meta) = record.get("payload").filter(|_| id.is_none()) else {
                continue;
            };
            id = text_of(meta, "id").map(String::from);
            cwd = text_of(meta, "cwd").map(String::from);
            (parent, spawned_as) = spawned_from(meta);
        } else if record.get("type").is_none() {
            // The oldest files start with a line of their own.
            if id.is_none() {
                id = text_of(&record, "id").map(String::from);
            }
        } else if let Some(item) = item(&record)
            && kind(item) == "message"
        {
            talk = true;
            answered |= text_of(item, "role") == Some("assistant");
            if text_of(item, "role") == Some("user") {
                for text in texts(item) {
                    if cwd.is_none() {
                        cwd = context_cwd(text);
                    }
                    if prompt.is_none() && !is_added(text) {
                        prompt = Some(request(text).to_string());
                    }
                }
            }
        }
        if id.is_some() && cwd.is_some() && prompt.is_some() {
            break;
        }
    }
    let untouched = whole && prompt.is_none() && !answered && spawned_as.is_none();
    if !talk || untouched {
        return Ok(None);
    }

    let title = spawned_as
        .or(prompt)
        .map(|t| one_line(&t, 120))
        .unwrap_or_else(|| "(no prompt)".into());
    Ok(Some(SessionInfo {
        agent: AgentKind::Codex,
        id: id.unwrap_or_else(|| id_from_name(path)),
        path: path.to_path_buf(),
        project: cwd
            .map(|cwd| tidy_path(&cwd))
            .unwrap_or_else(|| "(no folder)".into()),
        title,
        modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
        size: meta.len(),
        parent,
        profile: None,
        account: None,
    }))
}

/// The thread a session came from, and the title a spawned thread gets: its
/// task and nickname, or what kind of helper it is.
fn spawned_from(meta: &Value) -> (Option<(String, ChildKind)>, Option<String>) {
    let helper = meta.get("source").and_then(|s| s.get("subagent"));
    let spawn = helper.and_then(|h| h.get("thread_spawn"));
    let parent = text_of(meta, "parent_thread_id")
        .or_else(|| spawn.and_then(|s| text_of(s, "parent_thread_id")))
        .map(|id| {
            let how = if helper.is_some() {
                ChildKind::Subagent
            } else {
                ChildKind::Fork
            };
            (id.to_string(), how)
        });
    let title = match (spawn, helper.and_then(|h| text_of(h, "other"))) {
        (Some(spawn), _) => {
            let task = text_of(spawn, "agent_path").and_then(|p| p.rsplit('/').next());
            let nickname = text_of(spawn, "agent_nickname");
            match (task, nickname) {
                (Some(task), Some(nickname)) => Some(format!("{task} · {nickname}")),
                (Some(one), None) | (None, Some(one)) => Some(one.to_string()),
                (None, None) => None,
            }
        }
        (None, Some("guardian")) => Some("Approval review".into()),
        (None, Some(other)) => Some(other.to_string()),
        (None, None) => None,
    };
    (parent, title)
}

/// The folder in the `<environment_context>` Codex adds to the conversation.
fn context_cwd(text: &str) -> Option<String> {
    let start = text.find("<cwd>")? + "<cwd>".len();
    let end = start + text[start..].find("</cwd>")?;
    Some(text[start..end].trim().to_string())
}

/// Whether a user message's text is something Codex added (the folder and
/// shell, AGENTS.md, notes on an interrupted turn) rather than what the
/// user typed.
fn is_added(text: &str) -> bool {
    let text = text.trim_start();
    text.is_empty()
        || text.starts_with('<')
        || text.starts_with("# AGENTS.md instructions")
        || text.starts_with(">>> ")
}

/// Text Codex adds to every turn that says nothing the header does not:
/// the folder, shell and sandbox, and the plugins it suggests.
fn is_plumbing(text: &str) -> bool {
    text.starts_with("<environment_context>") || text.starts_with("<recommended_plugins>")
}

/// What the user asked, without the editor context the IDE extension puts
/// before it.
fn request(text: &str) -> &str {
    const MARK: &str = "## My request for Codex:";
    match text.find(MARK) {
        Some(at) => text[at + MARK.len()..].trim(),
        None => text.trim(),
    }
}

/// The text around a pasted picture: `<image name=[Image #1]>` and
/// `</image>`. The picture shows on its own.
fn is_picture_tag(text: &str) -> bool {
    let text = text.trim();
    text == "</image>"
        || (text.starts_with("<image ") && text.ends_with('>') && !text.contains('\n'))
}

/// The whole transcript of one rollout file. Lines that do not parse are
/// skipped: a file being written can end in half a line.
pub fn load_file(path: &Path) -> Result<Vec<Entry>> {
    let reader = BufReader::new(open(path)?);
    let mut entries = Vec::new();
    for line in reader.split(b'\n') {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        if let Ok(record) = serde_json::from_slice::<Value>(&line) {
            entries_of(&record, &mut entries);
        }
    }
    Ok(entries)
}

/// Adds the parts of the transcript one record holds.
fn entries_of(record: &Value, out: &mut Vec<Entry>) {
    let timestamp = text_of(record, "timestamp").unwrap_or("").to_string();
    let mut push = |role, kind| {
        out.push(Entry {
            role,
            timestamp: timestamp.clone(),
            kind,
        })
    };
    let compacted = || EntryKind::Text("The conversation was compacted here.".into());
    if kind(record) == "compacted" {
        push(Role::System, compacted());
        return;
    }
    let Some(item) = item(record) else {
        return;
    };
    match kind(item) {
        "message" => {
            let role = match text_of(item, "role") {
                Some("user") => Role::User,
                Some("assistant") => Role::Assistant,
                // Developer and system messages are Codex's own instructions.
                _ => return,
            };
            for block in blocks(item.get("content")) {
                match kind(block) {
                    "input_text" | "output_text" => {
                        let text = text_of(block, "text").unwrap_or("").trim();
                        if text.is_empty() || is_picture_tag(text) || is_plumbing(text) {
                            continue;
                        }
                        if role == Role::User && is_added(text) {
                            push(Role::System, EntryKind::Text(cut(text, MAX_NOTE)));
                        } else {
                            push(role, EntryKind::Text(cut(text, MAX_TEXT)));
                        }
                    }
                    "input_image" => push(role, picture(block, false)),
                    _ => {}
                }
            }
        }
        "reasoning" => {
            // Most reasoning is encrypted; only its summary can be read.
            let text = blocks(item.get("summary"))
                .chain(blocks(item.get("content")))
                .filter_map(|b| text_of(b, "text"))
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            if !text.is_empty() {
                push(Role::Assistant, EntryKind::Thinking(cut(&text, MAX_TEXT)));
            }
        }
        "function_call" => push(
            Role::Assistant,
            EntryKind::ToolUse {
                name: text_of(item, "name").unwrap_or("").to_string(),
                input: call_input(text_of(item, "arguments").unwrap_or("")),
            },
        ),
        "custom_tool_call" => push(
            Role::Assistant,
            EntryKind::ToolUse {
                name: text_of(item, "name").unwrap_or("").to_string(),
                input: cut(text_of(item, "input").unwrap_or("").trim(), MAX_TOOL_INPUT),
            },
        ),
        "local_shell_call" => {
            let command = item
                .get("action")
                .and_then(|a| a.get("command"))
                .and_then(Value::as_array)
                .map(|words| command_line(words))
                .unwrap_or_default();
            push(
                Role::Assistant,
                EntryKind::ToolUse {
                    name: "shell".into(),
                    input: cut(&command, MAX_TOOL_INPUT),
                },
            );
        }
        "web_search_call" => {
            let query = item
                .get("action")
                .and_then(|a| text_of(a, "query"))
                .unwrap_or("");
            push(
                Role::Assistant,
                EntryKind::ToolUse {
                    name: "web search".into(),
                    input: cut(query, MAX_TOOL_INPUT),
                },
            );
        }
        "function_call_output" | "custom_tool_call_output" => {
            for kind in output_entries(item.get("output")) {
                push(Role::User, kind);
            }
        }
        "agent_message" => {
            // A message between threads: its readable part says who sent it.
            let text = blocks(item.get("content"))
                .filter_map(|b| text_of(b, "text"))
                .collect::<Vec<_>>()
                .join("\n");
            if !text.trim().is_empty() {
                push(
                    Role::System,
                    EntryKind::Text(cut(text.trim(), MAX_TOOL_OUTPUT)),
                );
            }
        }
        "compaction" => push(Role::System, compacted()),
        _ => {}
    }
}

/// A tool's output: its text, and any pictures after it.
fn output_entries(output: Option<&Value>) -> Vec<EntryKind> {
    let (text, is_error, pictures) = match output {
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            // Older Codex wrapped a command's output in JSON with its exit
            // code.
            Ok(wrapped) if wrapped.get("output").is_some_and(Value::is_string) => {
                let code = wrapped
                    .get("metadata")
                    .and_then(|m| m.get("exit_code"))
                    .and_then(Value::as_i64);
                let text = text_of(&wrapped, "output").unwrap_or("").to_string();
                (text, code.is_some_and(|c| c != 0), Vec::new())
            }
            _ => (s.clone(), failed(s), Vec::new()),
        },
        Some(Value::Array(parts)) => {
            let text = parts
                .iter()
                .filter(|b| matches!(kind(b), "input_text" | "output_text"))
                .filter_map(|b| text_of(b, "text"))
                .collect::<Vec<_>>()
                .join("");
            let pictures = parts
                .iter()
                .filter(|b| kind(b) == "input_image")
                .map(|b| picture(b, true))
                .collect();
            let is_error = failed(&text);
            (text, is_error, pictures)
        }
        _ => (String::new(), false, Vec::new()),
    };
    let mut out = Vec::new();
    let output = cut(text.trim(), MAX_TOOL_OUTPUT);
    // An output that is only a picture shows as the picture.
    if !output.is_empty() || pictures.is_empty() {
        out.push(EntryKind::ToolResult { output, is_error });
    }
    out.extend(pictures);
    out
}

/// Whether a command's output reports that it failed: Codex starts it with
/// `Exit code: <n>`.
fn failed(output: &str) -> bool {
    output
        .trim_start()
        .strip_prefix("Exit code: ")
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|code| code != "0")
}

/// A function call's arguments in brief. Codex gives a command as a list
/// of words, which shows as one line.
fn call_input(arguments: &str) -> String {
    let Ok(mut args) = serde_json::from_str::<Value>(arguments) else {
        return cut(arguments.trim(), MAX_TOOL_INPUT);
    };
    if let Some(words) = args.get("command").and_then(Value::as_array) {
        let line = command_line(words);
        args["command"] = Value::String(line);
    }
    tool_input(&args)
}

/// A command given as a list of words, as one line. `bash -lc <script>` and
/// the like show only the script.
fn command_line(words: &[Value]) -> String {
    let words: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
    match words.as_slice() {
        [_, flag, script] if matches!(*flag, "-lc" | "-c" | "-Command" | "/c") => {
            script.to_string()
        }
        _ => words.join(" "),
    }
}

/// A pasted or returned picture, or the reason it cannot be shown.
fn picture(block: &Value, from_tool: bool) -> EntryKind {
    let url = match block.get("image_url") {
        Some(Value::String(url)) => url.as_str(),
        Some(other) => text_of(other, "url").unwrap_or(""),
        None => "",
    };
    match image::decode_data_url(url) {
        Ok(picture) => EntryKind::Image { picture, from_tool },
        Err(why) => EntryKind::Unshown { why, from_tool },
    }
}

/// The conversation item a record holds: the payload of a `response_item`,
/// or, in the oldest files, the record itself.
fn item(record: &Value) -> Option<&Value> {
    match kind(record) {
        "response_item" => record.get("payload"),
        "message"
        | "reasoning"
        | "function_call"
        | "function_call_output"
        | "custom_tool_call"
        | "custom_tool_call_output"
        | "local_shell_call"
        | "web_search_call" => Some(record),
        _ => None,
    }
}

/// The texts of a message.
fn texts(item: &Value) -> impl Iterator<Item = &str> {
    blocks(item.get("content")).filter_map(|b| text_of(b, "text"))
}

/// The parts of a list, or nothing if `value` is not one.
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

    /// One line of a rollout file: `kind` with `payload`.
    fn line(kind: &str, payload: &str) -> String {
        format!(r#"{{"timestamp":"2026-12-01T10:00:00Z","type":"{kind}","payload":{payload}}}"#)
    }

    fn user(text: &str) -> String {
        let text = serde_json::to_string(text).unwrap();
        line(
            "response_item",
            &format!(
                r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":{text}}}]}}"#
            ),
        )
    }

    fn session(id: &str, extra_meta: &str) -> String {
        [
            line(
                "session_meta",
                &format!(r#"{{"id":"{id}","cwd":"d:\\work\\app"{extra_meta}}}"#),
            ),
            line(
                "response_item",
                r#"{"type":"message","role":"developer","content":[{"type":"input_text","text":"You are Codex."}]}"#,
            ),
            user("# AGENTS.md instructions for D:\\work\\app\n\nBe brief."),
            user("<environment_context>\n  <cwd>d:\\work\\app</cwd>\n</environment_context>"),
            user("Fix the\nlogin bug"),
            line(
                "response_item",
                r#"{"type":"reasoning","summary":[{"type":"summary_text","text":"Look at auth."}],"encrypted_content":"x"}"#,
            ),
            line(
                "response_item",
                r#"{"type":"function_call","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"cargo test\"],\"workdir\":\"d:\\\\work\"}","call_id":"c1"}"#,
            ),
            line(
                "response_item",
                r#"{"type":"function_call_output","call_id":"c1","output":"Exit code: 101\nWall time: 3 seconds\nOutput:\n1 failed"}"#,
            ),
            line(
                "response_item",
                r#"{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch","call_id":"c2"}"#,
            ),
            line(
                "response_item",
                r#"{"type":"custom_tool_call_output","call_id":"c2","output":"{\"output\":\"Done\",\"metadata\":{\"exit_code\":0}}"}"#,
            ),
            line("event_msg", r#"{"type":"token_count"}"#),
            line(
                "response_item",
                r#"{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Fixed."}]}"#,
            ),
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","con"#
                .to_string(),
        ]
        .join("\n")
    }

    fn write(path: &Path, text: &str) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        path.to_path_buf()
    }

    fn rollout(root: &Path, id: &str) -> PathBuf {
        root.join(format!(
            "sessions/2026/12/01/rollout-2026-12-01T10-00-00-{id}.jsonl"
        ))
    }

    #[test]
    fn a_scan_finds_the_folder_and_the_first_typed_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(&rollout(dir.path(), "s1"), &session("s1", ""));
        let info = scan_file(&file).unwrap().unwrap();
        assert_eq!(info.agent, AgentKind::Codex);
        assert_eq!(info.id, "s1");
        assert_eq!(info.project, r"D:\work\app");
        assert_eq!(info.title, "Fix the login bug");
        assert_eq!(info.parent, None);
    }

    #[test]
    fn thread_names_title_sessions_and_archived_ones_are_found() {
        let dir = tempfile::tempdir().unwrap();
        write(&rollout(dir.path(), "s1"), &session("s1", ""));
        write(
            &dir.path()
                .join("archived_sessions/rollout-2026-11-01T10-00-00-s2.jsonl"),
            &session("s2", ""),
        );
        write(&dir.path().join("sessions/notes.txt"), "not a session");
        write(
            &dir.path().join("session_index.jsonl"),
            "{\"id\":\"s1\",\"thread_name\":\"Old name\"}\n{\"id\":\"s1\",\"thread_name\":\"Login fix\"}\n",
        );
        let found = Codex::new(dir.path().to_path_buf()).scan().unwrap();
        let title = |id: &str| found.iter().find(|s| s.id == id).unwrap().title.clone();
        assert_eq!(found.len(), 2);
        assert_eq!(title("s1"), "Login fix");
        assert_eq!(title("s2"), "Fix the login bug");
    }

    #[test]
    fn compressed_sessions_read_like_plain_ones() {
        let dir = tempfile::tempdir().unwrap();
        let text = session("s1", "");
        let packed = ruzstd::encoding::compress_to_vec(
            text.as_bytes(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let file = dir
            .path()
            .join("sessions/2026/12/01/rollout-2026-12-01T10-00-00-s1.jsonl.zst");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, packed).unwrap();

        let found = Codex::new(dir.path().to_path_buf()).scan().unwrap();
        assert_eq!(found[0].title, "Fix the login bug");
        let plain = write(&rollout(dir.path(), "s9"), &text);
        assert_eq!(load_file(&file).unwrap(), load_file(&plain).unwrap());
    }

    #[test]
    fn spawned_threads_are_children_of_their_parent() {
        let dir = tempfile::tempdir().unwrap();
        // A spawned thread's file goes on with its parent's history.
        let kid = format!(
            "{}\n{}",
            session(
                "kid",
                r#","parent_thread_id":"dad","source":{"subagent":{"thread_spawn":{"parent_thread_id":"dad","agent_path":"/root/review_login","agent_nickname":"Ada"}}}"#,
            ),
            session("dad", ""),
        );
        let spawned = write(&rollout(dir.path(), "kid"), &kid);
        let review = write(
            &rollout(dir.path(), "guard"),
            &session(
                "guard",
                r#","parent_thread_id":"dad","source":{"subagent":{"other":"guardian"}}"#,
            ),
        );
        let kid = scan_file(&spawned).unwrap().unwrap();
        assert_eq!(kid.parent, Some(("dad".into(), ChildKind::Subagent)));
        assert_eq!(kid.title, "review_login · Ada");
        assert_eq!(
            scan_file(&review).unwrap().unwrap().title,
            "Approval review"
        );
    }

    #[test]
    fn the_transcript_keeps_the_conversation_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(&rollout(dir.path(), "s1"), &session("s1", ""));
        let kinds: Vec<(Role, EntryKind)> = load_file(&file)
            .unwrap()
            .into_iter()
            .map(|e| (e.role, e.kind))
            .collect();
        let text = |s: &str| EntryKind::Text(s.into());
        assert_eq!(
            kinds,
            vec![
                (
                    Role::System,
                    text("# AGENTS.md instructions for D:\\work\\app\n\nBe brief.")
                ),
                (Role::User, text("Fix the\nlogin bug")),
                (Role::Assistant, EntryKind::Thinking("Look at auth.".into())),
                (
                    Role::Assistant,
                    EntryKind::ToolUse {
                        name: "shell".into(),
                        input: "cargo test".into()
                    }
                ),
                (
                    Role::User,
                    EntryKind::ToolResult {
                        output: "Exit code: 101\nWall time: 3 seconds\nOutput:\n1 failed".into(),
                        is_error: true
                    }
                ),
                (
                    Role::Assistant,
                    EntryKind::ToolUse {
                        name: "apply_patch".into(),
                        input: "*** Begin Patch".into()
                    }
                ),
                (
                    Role::User,
                    EntryKind::ToolResult {
                        output: "Done".into(),
                        is_error: false
                    }
                ),
                (Role::Assistant, text("Fixed.")),
            ]
        );
    }

    #[test]
    fn pictures_show_where_the_user_pasted_them_or_a_tool_returned_them() {
        let dir = tempfile::tempdir().unwrap();
        let image =
            format!(r#"{{"type":"input_image","image_url":"data:image/png;base64,{PNG}"}}"#);
        let text = [
            line(
                "response_item",
                &format!(
                    r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":"See this"}},{{"type":"input_text","text":"<image name=[Image #1]>"}},{image},{{"type":"input_text","text":"</image>"}}]}}"#
                ),
            ),
            line(
                "response_item",
                &format!(
                    r#"{{"type":"function_call_output","call_id":"c1","output":[{{"type":"input_text","text":"Saved shot.png"}},{image}]}}"#
                ),
            ),
            line(
                "response_item",
                r#"{"type":"function_call_output","call_id":"c2","output":[{"type":"input_image","image_url":"https://example.com/a.png"}]}"#,
            ),
        ]
        .join("\n");
        let file = write(&rollout(dir.path(), "p"), &text);
        let kinds: Vec<String> = load_file(&file)
            .unwrap()
            .into_iter()
            .map(|e| match e.kind {
                EntryKind::Text(t) => t,
                EntryKind::ToolResult { output, .. } => format!("result {output}"),
                EntryKind::Image { picture, from_tool } => {
                    format!("{}x{} tool={from_tool}", picture.width, picture.height)
                }
                EntryKind::Unshown { why, from_tool } => format!("{why:?} tool={from_tool}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "See this",
                "3x2 tool=false",
                "result Saved shot.png",
                "3x2 tool=true",
                r#"Format("a link") tool=true"#,
            ]
        );
    }

    #[test]
    fn the_oldest_files_read_without_the_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let text = [
            r#"{"id":"old1","timestamp":"2025-09-10T04:57:35Z","instructions":null}"#,
            r#"{"record_type":"state"}"#,
            r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>D:\\work\\agent</cwd>\n</environment_context>"}]}"#,
            r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"Summarize the repo"}]}"#,
            r#"{"type":"function_call","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"rg --files\"]}","call_id":"c1"}"#,
            r#"{"type":"function_call_output","call_id":"c1","output":"{\"output\":\"rg: not found\\n\",\"metadata\":{\"exit_code\":127}}"}"#,
        ]
        .join("\n");
        let file = write(
            &dir.path()
                .join("sessions/2025/09/10/rollout-2025-09-10T12-57-35-old1.jsonl"),
            &text,
        );
        let info = scan_file(&file).unwrap().unwrap();
        assert_eq!(
            (info.id.as_str(), info.project.as_str(), info.title.as_str()),
            ("old1", r"D:\work\agent", "Summarize the repo")
        );
        let last = load_file(&file).unwrap().pop().unwrap().kind;
        assert_eq!(
            last,
            EntryKind::ToolResult {
                output: "rg: not found".into(),
                is_error: true
            }
        );
    }

    #[test]
    fn a_thread_nobody_typed_in_is_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        let text = session("s1", "")
            .lines()
            .take(4)
            .collect::<Vec<_>>()
            .join("\n");
        let file = write(&rollout(dir.path(), "s1"), &text);
        assert_eq!(scan_file(&file).unwrap(), None);
    }

    #[test]
    fn a_prompt_on_a_long_line_past_the_peek_is_still_found() {
        let dir = tempfile::tempdir().unwrap();
        let padding = format!(
            r#"{{"type":"input_image","image_url":"data:image/png;base64,{}"}}"#,
            "A".repeat(PEEK as usize)
        );
        let prompt = line(
            "response_item",
            &format!(
                r#"{{"type":"message","role":"user","content":[{padding},{{"type":"input_text","text":"Draw an icon"}}]}}"#
            ),
        );
        let text = format!(
            "{}\n{prompt}",
            session("s1", "")
                .lines()
                .take(4)
                .collect::<Vec<_>>()
                .join("\n")
        );
        let file = write(&rollout(dir.path(), "s1"), &text);
        assert_eq!(scan_file(&file).unwrap().unwrap().title, "Draw an icon");
    }

    #[test]
    fn the_id_comes_from_the_file_name_when_the_file_has_none() {
        let path = Path::new("rollout-2026-12-12T20-15-54-01a26a2e-6349.jsonl.zst");
        assert_eq!(id_from_name(path), "01a26a2e-6349");
    }

    #[test]
    fn the_ide_context_before_a_request_is_left_out_of_the_title() {
        let text = "# Context from my IDE setup:\n\n## Open tabs:\n- a.ts\n\n## My request for Codex:\nAdd a test\n";
        assert_eq!(request(text), "Add a test");
        assert_eq!(tidy_path(r"\\?\d:\work"), r"D:\work");
    }
}
