//! Claude Code's sessions: one JSONL file per session in
//! `~/.claude/projects/<project>/<session id>.jsonl`. Each line is a record;
//! `user` and `assistant` records hold the conversation, and the rest
//! (titles, requests, file history and more) is bookkeeping we mostly skip.
//!
//! Child sessions: a subagent's transcript is in
//! `<project>/<parent id>/subagents/agent-<id>.jsonl`, with its type and task
//! in `agent-<id>.meta.json` beside it. A session that was started, forked or
//! continued from another one says so in a `derived-from` record.
//!
//! Accounts: a transcript does not say which Claude account ran it, except
//! with Remote Control on (a `bridge-session` record names the owner). The
//! Claude desktop app files its own record of each of its sessions under
//! `claude-code-sessions/<account id>/<organization id>/` in its data
//! folder, with the transcript's id in it. Each profile's `.claude.json`
//! says who it is signed in to now, and names that organization.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::usage::Usage;

use crate::image::{self, Unshown};

use crate::sessions::{
    Account, Agent, AgentKind, ChildKind, Entry, EntryKind, KnownFrom, Role, SessionInfo, cut,
    one_line,
};

/// How much of the start and of the end of a file a scan reads.
const PEEK: u64 = 64 * 1024;
/// Longest text kept for one part of a transcript, so one huge tool result
/// cannot make the view slow.
pub(crate) const MAX_TEXT: usize = 20_000;
pub(crate) const MAX_TOOL_OUTPUT: usize = 4_000;
pub(crate) const MAX_TOOL_INPUT: usize = 2_000;

pub struct Claude {
    /// One Claude Code profile's folder, such as `~/.claude`.
    root: PathBuf,
    /// The profile's name, given to each of its sessions.
    profile: Option<String>,
    /// Who the profile is signed in to now.
    signed_in: Option<Account>,
    /// What every profile shares to find a session's account.
    accounts: Arc<Accounts>,
}

/// What is known about accounts across profiles.
#[derive(Debug, Default)]
struct Accounts {
    /// The desktop app's records: a transcript's id, and the account and
    /// organization it is filed under.
    desktop: HashMap<String, (String, String)>,
    /// Organization names by id, from every profile's sign-in.
    names: HashMap<String, String>,
}

impl Claude {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            profile: None,
            signed_in: None,
            accounts: Arc::default(),
        }
    }

    /// Every Claude Code profile on this machine that has sessions.
    pub fn from_env() -> Vec<Self> {
        let Some(home) = dirs::home_dir() else {
            return Vec::new();
        };
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
        let roots = profile_roots(&home, config_dir);
        if !crate::sessions::SHOW_ACCOUNTS {
            return roots
                .into_iter()
                .map(|root| Self {
                    profile: profile_name(&home, &root),
                    ..Self::new(root)
                })
                .collect();
        }
        let signed_in: Vec<Option<Account>> = roots
            .iter()
            .map(|root| sign_in(&config_file(&home, root)))
            .collect();
        let desktop = dirs::config_dir()
            .map(|dir| desktop_records(&dir.join("Claude").join("claude-code-sessions")))
            .unwrap_or_default();
        let accounts = Arc::new(Accounts {
            desktop,
            names: names(signed_in.iter().flatten()),
        });
        roots
            .into_iter()
            .zip(signed_in)
            .map(|(root, signed_in)| Self {
                profile: profile_name(&home, &root),
                root,
                signed_in,
                accounts: accounts.clone(),
            })
            .collect()
    }

    /// The account a session ran as: from the desktop app's record, else
    /// from the transcript, else a guess from who is signed in now.
    fn account(&self, session: &SessionInfo) -> Option<Account> {
        // A subagent's id is `<session id>/agent-<id>`: it ran as its parent.
        let id = session.id.split('/').next().unwrap_or(&session.id);
        let mut account = match self.accounts.desktop.get(id) {
            Some((account, organization)) => Some(Account {
                account_id: account.clone(),
                organization_id: organization.clone(),
                organization: None,
                known_from: KnownFrom::DesktopApp,
            }),
            None => session.account.clone().or_else(|| self.signed_in.clone()),
        }?;
        if account.organization.is_none() {
            account.organization = self.accounts.names.get(&account.organization_id).cloned();
        }
        Some(account)
    }
}

/// Where a profile keeps its settings and sign-in: `~/.claude.json` for
/// `~/.claude`, and `.claude.json` inside any other profile's folder.
fn config_file(home: &Path, root: &Path) -> PathBuf {
    if root == home.join(".claude") {
        home.join(".claude.json")
    } else {
        root.join(".claude.json")
    }
}

/// Who a profile is signed in to, from its `.claude.json`.
fn sign_in(config: &Path) -> Option<Account> {
    let config: Value = serde_json::from_slice(&std::fs::read(config).ok()?).ok()?;
    let oauth = config.get("oauthAccount")?;
    let text = |key: &str| oauth.get(key).and_then(Value::as_str).map(String::from);
    Some(Account {
        account_id: text("accountUuid")?,
        organization_id: text("organizationUuid")?,
        organization: text("organizationName"),
        known_from: KnownFrom::SignedInNow,
    })
}

/// Organization names by id.
fn names<'a>(accounts: impl Iterator<Item = &'a Account>) -> HashMap<String, String> {
    accounts
        .filter_map(|a| Some((a.organization_id.clone(), a.organization.clone()?)))
        .collect()
}

/// The desktop app's session records under `dir`
/// (`<account id>/<organization id>/<record>.json`): each transcript id
/// they name, with the account and organization it is filed under.
fn desktop_records(dir: &Path) -> HashMap<String, (String, String)> {
    let mut found = HashMap::new();
    let folders = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect::<Vec<_>>()
    };
    for (account, path) in folders(dir) {
        for (organization, path) in folders(&path) {
            for file in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                let path = file.path();
                if path.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let Some(record) = std::fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                else {
                    continue;
                };
                for key in ["cliSessionId", "lastAssistantCliSessionId"] {
                    if let Some(id) = record.get(key).and_then(Value::as_str) {
                        found.insert(id.to_string(), (account.clone(), organization.clone()));
                    }
                }
            }
        }
    }
    found
}

/// The folders of the Claude Code profiles that have sessions (a `projects`
/// folder): `CLAUDE_CONFIG_DIR`, `~/.claude`, then each `~/.claude-<name>`,
/// each once.
fn profile_roots(home: &Path, config_dir: Option<PathBuf>) -> Vec<PathBuf> {
    let mut more: Vec<PathBuf> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".claude-"))
        .map(|e| e.path())
        .collect();
    more.sort();
    let mut found: Vec<PathBuf> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in config_dir
        .into_iter()
        .chain([home.join(".claude")])
        .chain(more)
    {
        let same = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if root.join("projects").is_dir() && seen.insert(same) {
            found.push(root);
        }
    }
    found
}

/// The name a profile's sessions show: none for `~/.claude`, and the
/// folder for any other, from the home folder when it is in it, as
/// `~/.claude-sb`.
fn profile_name(home: &Path, root: &Path) -> Option<String> {
    (root != home.join(".claude")).then(|| crate::shared::short(root, home))
}

impl Agent for Claude {
    fn kind(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn scan(&self) -> Result<Vec<SessionInfo>> {
        let projects = self.root.join("projects");
        let dirs = std::fs::read_dir(&projects)
            .with_context(|| format!("reading {}", projects.display()))?;
        let mut sessions: Vec<SessionInfo> = dirs
            .flatten()
            .flat_map(|dir| scan_project(&dir.path()))
            .map(|s| SessionInfo {
                profile: self.profile.clone(),
                account: self.account(&s),
                ..s
            })
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
        Ok(sessions)
    }

    fn load(&self, session: &SessionInfo) -> Result<Vec<Entry>> {
        load_file(
            &session.path,
            session.child_kind() == Some(ChildKind::Subagent),
        )
    }
}

/// The sessions in one project folder, subagents included.
fn scan_project(dir: &Path) -> Vec<SessionInfo> {
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sessions = Vec::new();
    for file in files.flatten() {
        let path = file.path();
        if file.file_type().is_ok_and(|t| t.is_dir()) {
            sessions.extend(scan_subagents(&path));
        } else if path.extension().is_some_and(|ext| ext == "jsonl")
            && let Ok(Some(info)) = scan_file(&path)
        {
            sessions.push(info);
        }
    }
    sessions
}

/// The subagents of the session whose folder is `dir`
/// (`<project>/<session id>`). A subagent's id is `<session id>/agent-<id>`.
pub fn scan_subagents(dir: &Path) -> Vec<SessionInfo> {
    let Some(parent) = dir.file_name().map(|s| s.to_string_lossy().into_owned()) else {
        return Vec::new();
    };
    let Ok(files) = std::fs::read_dir(dir.join("subagents")) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for file in files.flatten() {
        let path = file.path();
        let is_agent = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("agent-") && n.ends_with(".jsonl"));
        if !is_agent {
            continue;
        }
        // There are many subagents: with a meta file, the scan reads only
        // that. Its folder is its parent's, which the tree shows it under.
        let info = match subagent_title(&path.with_extension("meta.json")) {
            Some(title) => {
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                SessionInfo {
                    agent: AgentKind::Claude,
                    id: file_stem(&path),
                    path: path.clone(),
                    project: String::new(),
                    title,
                    modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
                    size: meta.len(),
                    parent: None,
                    profile: None,
                    account: None,
                }
            }
            None => match scan_file(&path) {
                Ok(Some(info)) => info,
                _ => continue,
            },
        };
        found.push(SessionInfo {
            id: format!("{parent}/{}", info.id),
            parent: Some((parent.clone(), ChildKind::Subagent)),
            ..info
        });
    }
    found
}

/// "<task> · <agent type>" from a subagent's `.meta.json`: the task first,
/// as a row cut short should still say what the subagent did.
fn subagent_title(meta: &Path) -> Option<String> {
    let meta: Value = serde_json::from_slice(&std::fs::read(meta).ok()?).ok()?;
    let kind = meta.get("agentType").and_then(Value::as_str);
    let task = meta.get("description").and_then(Value::as_str);
    let title = match (kind, task) {
        (Some(kind), Some(task)) => format!("{task} · {kind}"),
        (Some(one), None) | (None, Some(one)) => one.to_string(),
        (None, None) => return None,
    };
    Some(one_line(&title, 120))
}

/// The session this one came from, from a `derived-from` record. Compacting
/// a session in place names the session itself: that is not a parent.
fn derived_from(record: &Value) -> Option<(String, ChildKind)> {
    let own = record.get("sessionId").and_then(Value::as_str);
    record.get("sessions")?.as_array()?.iter().find_map(|from| {
        let id = from.get("id").and_then(Value::as_str)?;
        if Some(id) == own {
            return None;
        }
        let kind = match from.get("via").and_then(Value::as_str) {
            Some("fork") => ChildKind::Fork,
            Some("compact") => ChildKind::Continued,
            _ => ChildKind::Started,
        };
        Some((id.to_string(), kind))
    })
}

/// The list entry for one session file, or `None` for a file with no
/// conversation in it (some hold only bookkeeping).
pub fn scan_file(path: &Path) -> Result<Option<SessionInfo>> {
    let meta = std::fs::metadata(path).with_context(|| format!("{}", path.display()))?;
    let size = meta.len();
    let mut file = File::open(path).with_context(|| format!("{}", path.display()))?;

    let mut head = Vec::new();
    (&mut file).take(PEEK).read_to_end(&mut head)?;
    let mut tail = Vec::new();
    if size > PEEK {
        file.seek(SeekFrom::Start(size.saturating_sub(PEEK).max(PEEK)))?;
        file.read_to_end(&mut tail)?;
    }

    let mut cwd = None;
    let mut prompt = None;
    let mut title = None;
    let mut talk = false;
    let mut parent = None;
    let mut account = None;
    // The head's last line and the tail's first line may be cut: they fail
    // to parse and are skipped.
    for record in records(&head).chain(records(&tail)) {
        match record.get("type").and_then(Value::as_str) {
            Some("custom-title") => {
                if let Some(t) = record.get("customTitle").and_then(Value::as_str) {
                    title = Some(t.to_string());
                }
            }
            Some("derived-from") => {
                if parent.is_none() {
                    parent = derived_from(&record);
                }
            }
            Some("bridge-session") => {
                let text = |key: &str| record.get(key).and_then(Value::as_str).map(String::from);
                if let (Some(account_id), Some(organization_id)) =
                    (text("ownerAccountUuid"), text("ownerOrganizationUuid"))
                {
                    account = Some(Account {
                        account_id,
                        organization_id,
                        organization: None,
                        known_from: KnownFrom::RemoteControl,
                    });
                }
            }
            Some(kind @ ("user" | "assistant")) => {
                talk = true;
                if cwd.is_none() {
                    cwd = record.get("cwd").and_then(Value::as_str).map(String::from);
                }
                if kind == "user" && prompt.is_none() && !is_meta(&record) {
                    prompt = first_prompt(&record);
                }
            }
            _ => {}
        }
    }
    if !talk {
        return Ok(None);
    }

    let id = file_stem(path);
    let project = cwd.unwrap_or_else(|| {
        path.parent()
            .and_then(Path::file_name)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let title = title
        .or(prompt)
        .map(|t| one_line(&t, 120))
        .unwrap_or_else(|| "(no prompt)".into());
    Ok(Some(SessionInfo {
        agent: AgentKind::Claude,
        id,
        path: path.to_path_buf(),
        project,
        title,
        modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
        size,
        parent,
        profile: None,
        account,
    }))
}

/// The whole transcript of one session file. Lines that do not parse are
/// skipped: a file being written can end in half a line. A subagent's own
/// file is all sidechain records, so `sidechain` keeps them.
pub fn load_file(path: &Path, sidechain: bool) -> Result<Vec<Entry>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut entries = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        if let Ok(record) = serde_json::from_str::<Value>(&line) {
            entries_of(&record, sidechain, &mut entries);
        }
    }
    Ok(entries)
}

/// The tokens a session's replies used. Claude Code writes a reply once per
/// part (text, tool call), each with the reply's usage: the last line of a
/// reply counts.
pub fn usage_file(path: &Path) -> Result<Usage> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut replies: Vec<(String, Value)> = Vec::new();
    for record in records(&bytes) {
        let Some(message) = record.get("message") else {
            continue;
        };
        let Some(used) = message.get("usage") else {
            continue;
        };
        let id = message.get("id").and_then(Value::as_str).unwrap_or("");
        let model = message.get("model").and_then(Value::as_str).unwrap_or("");
        let reply = serde_json::json!({ "model": model, "usage": used });
        match replies
            .iter_mut()
            .find(|(seen, _)| !id.is_empty() && seen == id)
        {
            Some(slot) => slot.1 = reply,
            None => replies.push((id.to_string(), reply)),
        }
    }
    let mut usage = Usage::default();
    let mut cost = Some(0.);
    for (_, reply) in &replies {
        let model = reply["model"].as_str().unwrap_or("");
        // Claude Code's own notes ("<synthetic>") cost nothing.
        if model.starts_with('<') {
            continue;
        }
        let used = &reply["usage"];
        let n = |key: &str| used.get(key).and_then(Value::as_u64).unwrap_or(0);
        let write = n("cache_creation_input_tokens");
        let write_1h = used
            .pointer("/cache_creation/ephemeral_1h_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(write);
        usage.model(model);
        usage.replies += 1;
        usage.input += n("input_tokens");
        usage.output += n("output_tokens");
        usage.cache_read += n("cache_read_input_tokens");
        usage.cache_write += write;
        cost = cost
            .zip(crate::usage::claude_cost(
                model,
                n("input_tokens"),
                n("output_tokens"),
                n("cache_read_input_tokens"),
                write - write_1h,
                write_1h,
            ))
            .map(|(a, b)| a + b);
    }
    usage.cost = cost.filter(|_| usage.replies > 0);
    Ok(usage)
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The JSON records in `bytes`, one per line, skipping lines that fail.
fn records(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
    bytes
        .split(|&b| b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
}

fn is_meta(record: &Value) -> bool {
    record.get("isMeta").and_then(Value::as_bool) == Some(true)
}

/// The text the user typed, if this record holds some. Text that starts
/// with `<` is a command or a reminder the app added, not the user's words.
fn first_prompt(record: &Value) -> Option<String> {
    let content = record.get("message")?.get("content")?;
    let texts: Vec<&str> = match content {
        Value::String(s) => vec![s.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => vec![],
    };
    texts
        .into_iter()
        .map(str::trim)
        .find(|t| !t.is_empty() && !t.starts_with('<'))
        .map(String::from)
}

/// Adds the parts of the transcript one record holds.
fn entries_of(record: &Value, sidechain: bool, out: &mut Vec<Entry>) {
    let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
    // Subagents' records are their own conversation, not this one's.
    let is_sidechain = record.get("isSidechain").and_then(Value::as_bool) == Some(true);
    if (is_sidechain && !sidechain) || is_meta(record) {
        return;
    }
    let timestamp = record
        .get("timestamp")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut push = |role, kind| {
        out.push(Entry {
            role,
            timestamp: timestamp.clone(),
            kind,
        })
    };
    match kind {
        "user" | "assistant" => {
            let role = if kind == "user" {
                Role::User
            } else {
                Role::Assistant
            };
            if record.get("isCompactSummary").and_then(Value::as_bool) == Some(true) {
                push(
                    Role::System,
                    EntryKind::Text("The conversation was compacted here.".into()),
                );
                return;
            }
            let Some(content) = record.get("message").and_then(|m| m.get("content")) else {
                return;
            };
            match content {
                Value::String(text) => {
                    if !text.trim().is_empty() {
                        push(role, EntryKind::Text(cut(text.trim(), MAX_TEXT)));
                    }
                }
                Value::Array(blocks) => {
                    let mut kinds = Vec::new();
                    for block in blocks {
                        block_entries(block, &mut kinds);
                    }
                    for kind in kinds {
                        push(role, kind);
                    }
                }
                _ => {}
            }
        }
        "system" => {
            if let Some(text) = record.get("content").and_then(Value::as_str)
                && !text.trim().is_empty()
            {
                push(
                    Role::System,
                    EntryKind::Text(cut(text.trim(), MAX_TOOL_OUTPUT)),
                );
            }
        }
        _ => {}
    }
}

/// Adds the parts of the transcript one content block of a message holds:
/// usually one, but a tool's result can bring pictures after its text.
fn block_entries(block: &Value, out: &mut Vec<EntryKind>) {
    let text_of = |key| block.get(key).and_then(Value::as_str).unwrap_or("").trim();
    match block.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => {
            let text = text_of("text");
            if !text.is_empty() {
                out.push(EntryKind::Text(cut(text, MAX_TEXT)));
            }
        }
        "thinking" => {
            let text = text_of("thinking");
            if !text.is_empty() {
                out.push(EntryKind::Thinking(cut(text, MAX_TEXT)));
            }
        }
        "redacted_thinking" => out.push(EntryKind::Thinking("(redacted)".into())),
        "image" => out.push(picture(block, false)),
        "tool_use" => out.push(EntryKind::ToolUse {
            name: text_of("name").to_string(),
            input: tool_input(block.get("input").unwrap_or(&Value::Null)),
        }),
        "tool_result" => {
            let content = block.get("content");
            let pictures: Vec<EntryKind> = match content {
                Some(Value::Array(blocks)) => blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("image"))
                    .map(|b| picture(b, true))
                    .collect(),
                _ => Vec::new(),
            };
            let output = cut(tool_output(content).trim(), MAX_TOOL_OUTPUT);
            // A result that is only a picture shows as the picture.
            if !output.is_empty() || pictures.is_empty() {
                out.push(EntryKind::ToolResult {
                    output,
                    is_error: block.get("is_error").and_then(Value::as_bool) == Some(true),
                });
            }
            out.extend(pictures);
        }
        _ => {}
    }
}

/// An image block as a picture, or as the reason it cannot be shown.
fn picture(block: &Value, from_tool: bool) -> EntryKind {
    let source = block.get("source");
    let field = |key| {
        source
            .and_then(|s| s.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    let decoded = if field("type") == "base64" {
        image::decode(field("media_type"), field("data"))
    } else {
        Err(Unshown::Format(field("type").to_string()))
    };
    match decoded {
        Ok(picture) => EntryKind::Image { picture, from_tool },
        Err(why) => EntryKind::Unshown { why, from_tool },
    }
}

/// A tool call's input in brief: the field that says the most (the command,
/// the file, the pattern), or else the whole input as JSON.
pub(crate) fn tool_input(input: &Value) -> String {
    const TELLING: [&str; 9] = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "skill",
        "description",
        "prompt",
    ];
    let summary = TELLING
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
        .map(String::from)
        .unwrap_or_else(|| input.to_string());
    cut(&summary, MAX_TOOL_INPUT)
}

/// A tool result's text: a string, or the text blocks of a list that may
/// also hold pictures.
fn tool_output(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| match b.get("type").and_then(Value::as_str) {
                Some("text") => b.get("text").and_then(Value::as_str).unwrap_or(""),
                _ => "",
            })
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = r#"{"type":"mode","mode":"normal","sessionId":"s1"}
{"type":"user","cwd":"D:\\work\\app","timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":"<command-name>/clear</command-name>"}}
{"type":"user","cwd":"D:\\work\\app","isMeta":true,"message":{"role":"user","content":"a reminder"}}
{"type":"user","cwd":"D:\\work\\app","timestamp":"2026-12-01T10:00:01Z","message":{"role":"user","content":[{"type":"text","text":"Fix the\nlogin bug"}]}}
{"type":"assistant","timestamp":"2026-12-01T10:00:02Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Look at auth."}]}}
{"type":"assistant","timestamp":"2026-12-01T10:00:03Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test","description":"Run tests"}}]}}
{"type":"user","timestamp":"2026-12-01T10:00:04Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":[{"type":"text","text":"1 failed"}]}]}}
{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"subagent talk"}]}}
{"type":"assistant","timestamp":"2026-12-01T10:00:05Z","message":{"role":"assistant","content":[{"type":"text","text":"Fixed."}]}}
{"type":"custom-title","customTitle":"Login fix","sessionId":"s1"}
{"type":"user","message":{"content":"half a li"#;

    fn write(dir: &Path, project: &str, name: &str, text: &str) -> PathBuf {
        let folder = dir.join("projects").join(project);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(name);
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn a_scan_finds_the_title_and_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "D--work-app", "s1.jsonl", SESSION);
        let info = scan_file(&file).unwrap().unwrap();
        assert_eq!(info.id, "s1");
        assert_eq!(info.project, r"D:\work\app");
        assert_eq!(info.title, "Login fix");
    }

    #[test]
    fn without_a_title_the_first_typed_prompt_names_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let text = SESSION.replace(r#""customTitle":"Login fix""#, r#""x":1"#);
        let file = write(dir.path(), "p", "s1.jsonl", &text);
        assert_eq!(
            scan_file(&file).unwrap().unwrap().title,
            "Fix the login bug"
        );
    }

    #[test]
    fn a_file_with_only_bookkeeping_is_not_a_session() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "p", "s2.jsonl", r#"{"type":"mode","mode":"x"}"#);
        assert_eq!(scan_file(&file).unwrap(), None);
    }

    #[test]
    fn a_large_file_is_titled_from_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let filler = r#"{"type":"api-request","pad":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}"#;
        let mut text = SESSION.lines().take(9).collect::<Vec<_>>().join("\n");
        for _ in 0..3000 {
            text.push('\n');
            text.push_str(filler);
        }
        text.push_str("\n{\"type\":\"custom-title\",\"customTitle\":\"Late title\"}\n");
        let file = write(dir.path(), "p", "big.jsonl", &text);
        assert!(std::fs::metadata(&file).unwrap().len() > 2 * PEEK);
        assert_eq!(scan_file(&file).unwrap().unwrap().title, "Late title");
    }

    #[test]
    fn the_transcript_keeps_the_conversation_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "p", "s1.jsonl", SESSION);
        let kinds: Vec<(Role, EntryKind)> = load_file(&file, false)
            .unwrap()
            .into_iter()
            .map(|e| (e.role, e.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (
                    Role::User,
                    EntryKind::Text("<command-name>/clear</command-name>".into())
                ),
                (Role::User, EntryKind::Text("Fix the\nlogin bug".into())),
                (Role::Assistant, EntryKind::Thinking("Look at auth.".into())),
                (
                    Role::Assistant,
                    EntryKind::ToolUse {
                        name: "Bash".into(),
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
                (Role::Assistant, EntryKind::Text("Fixed.".into())),
            ]
        );
    }

    #[test]
    fn a_scan_of_the_folder_lists_sessions_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a", "old.jsonl", SESSION);
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(dir.path(), "b", "new.jsonl", SESSION);
        write(dir.path(), "b", "notes.txt", "not a session");
        let ids: Vec<String> = Claude::new(dir.path().to_path_buf())
            .scan()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, ["new", "old"]);
    }

    #[test]
    fn a_launched_or_forked_session_names_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let derived = |own: &str, from: &str, via: &str| {
            format!(
                "{{\"type\":\"derived-from\",\"sessionId\":\"{own}\",\"sessions\":[{{\"id\":\"{from}\",\"via\":\"{via}\"}}]}}\n{SESSION}"
            )
        };
        let started = write(
            dir.path(),
            "p",
            "kid.jsonl",
            &derived("kid", "dad", "launch"),
        );
        let forked = write(
            dir.path(),
            "p",
            "fork.jsonl",
            &derived("fork", "dad", "fork"),
        );
        let compacted = write(
            dir.path(),
            "p",
            "same.jsonl",
            &derived("same", "same", "compact"),
        );
        let parent = |file: &Path| scan_file(file).unwrap().unwrap().parent;
        assert_eq!(parent(&started), Some(("dad".into(), ChildKind::Started)));
        assert_eq!(parent(&forked), Some(("dad".into(), ChildKind::Fork)));
        assert_eq!(parent(&compacted), None);
    }

    #[test]
    fn every_profile_with_sessions_is_found_once() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let other = tempfile::tempdir().unwrap();
        write(h.join(".claude").as_path(), "p", "a.jsonl", SESSION);
        write(h.join(".claude-sb").as_path(), "p", "b.jsonl", SESSION);
        write(h.join(".claude-zz").as_path(), "p", "c.jsonl", SESSION);
        write(other.path(), "p", "d.jsonl", SESSION);
        // A profile that has never run a session has no `projects` folder.
        std::fs::create_dir_all(h.join(".claude-new")).unwrap();

        let roots = profile_roots(h, Some(other.path().to_path_buf()));
        assert_eq!(
            roots,
            [
                other.path().to_path_buf(),
                h.join(".claude"),
                h.join(".claude-sb"),
                h.join(".claude-zz"),
            ]
        );
        // `CLAUDE_CONFIG_DIR` naming a profile does not list it twice.
        assert_eq!(profile_roots(h, Some(h.join(".claude-sb"))).len(), 3);

        let names: Vec<Option<String>> = roots.iter().map(|r| profile_name(h, r)).collect();
        assert_eq!(
            names,
            [
                Some(other.path().display().to_string()),
                None,
                Some("~/.claude-sb".into()),
                Some("~/.claude-zz".into())
            ]
        );
    }

    #[test]
    fn a_profiles_sessions_carry_its_name() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "p", "s1.jsonl", SESSION);
        let claude = Claude {
            profile: Some("~/.claude-sb".into()),
            ..Claude::new(dir.path().to_path_buf())
        };
        let found = claude.scan().unwrap();
        assert_eq!(found[0].profile.as_deref(), Some("~/.claude-sb"));
        assert!(crate::sessions::matches(&found[0], "login sb"));
    }

    #[test]
    fn a_sessions_account_comes_from_the_desktop_app_then_the_transcript_then_the_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let root = home.join(".claude");
        write(&root, "p", "desk.jsonl", SESSION);
        let bridge = r#"{"type":"bridge-session","ownerAccountUuid":"acct-2","ownerOrganizationUuid":"org-2"}"#;
        write(
            &root,
            "p",
            "remote.jsonl",
            &format!("{SESSION}\n{bridge}\n"),
        );
        write(&root, "p", "cli.jsonl", SESSION);
        // The desktop app's record of one session.
        let records = home.join("app").join("acct-1").join("org-1");
        std::fs::create_dir_all(&records).unwrap();
        std::fs::write(
            records.join("local_1.json"),
            r#"{"sessionId":"local_1","cliSessionId":"desk"}"#,
        )
        .unwrap();
        // The profile is signed in to a third account now.
        std::fs::write(
            home.join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"acct-3","organizationUuid":"org-3","organizationName":"Acme"}}"#,
        )
        .unwrap();
        let signed_in = sign_in(&config_file(home, &root));
        let claude = Claude {
            accounts: Arc::new(Accounts {
                desktop: desktop_records(&home.join("app")),
                names: names(signed_in.iter().chain([&Account {
                    account_id: "acct-1".into(),
                    organization_id: "org-1".into(),
                    organization: Some("Studio".into()),
                    known_from: KnownFrom::SignedInNow,
                }])),
            }),
            signed_in,
            ..Claude::new(root)
        };
        let found = claude.scan().unwrap();
        let account = |id: &str| {
            let a = found
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .account
                .clone()
                .unwrap();
            (a.label(), a.account_id, a.known_from)
        };
        assert_eq!(
            account("desk"),
            ("Studio".into(), "acct-1".into(), KnownFrom::DesktopApp)
        );
        // No name for org-2: its id stands in.
        assert_eq!(
            account("remote"),
            ("org".into(), "acct-2".into(), KnownFrom::RemoteControl)
        );
        assert_eq!(
            account("cli"),
            ("Acme".into(), "acct-3".into(), KnownFrom::SignedInNow)
        );
        let desk = found.iter().find(|s| s.id == "desk").unwrap();
        assert_eq!(
            crate::sessions::matches(desk, "studio"),
            crate::sessions::SHOW_ACCOUNTS
        );
        let cli = found.iter().find(|s| s.id == "cli").unwrap();
        assert!(
            !crate::sessions::matches(cli, "acme"),
            "a guess is not searched"
        );
    }

    #[test]
    fn subagents_are_children_titled_from_their_meta_file() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "p", "dad.jsonl", SESSION);
        let sub = SESSION.replace(
            "\"type\":\"assistant\",",
            "\"type\":\"assistant\",\"isSidechain\":true,",
        );
        let file = write(dir.path(), "p/dad/subagents", "agent-a1.jsonl", &sub);
        std::fs::write(
            file.with_extension("meta.json"),
            r#"{"agentType":"Explore","description":"Find the login code"}"#,
        )
        .unwrap();
        write(
            dir.path(),
            "p/dad/subagents/model-calls",
            "x.jsonl",
            SESSION,
        );

        let found = Claude::new(dir.path().to_path_buf()).scan().unwrap();
        let kid = found.iter().find(|s| s.id == "dad/agent-a1").unwrap();
        assert_eq!(kid.title, "Find the login code · Explore");
        assert_eq!(kid.parent, Some(("dad".into(), ChildKind::Subagent)));
        assert_eq!(found.len(), 2);
        // A subagent's transcript keeps its sidechain records.
        let entries = crate::sessions::load(kid).unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e.kind == EntryKind::Text("subagent talk".into()))
        );
    }

    #[test]
    fn pictures_show_where_the_user_pasted_them_or_a_tool_returned_them() {
        let dir = tempfile::tempdir().unwrap();
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEElEQVR4nGP4z8AAQQxwFgBB0gX7h/C5SAAAAABJRU5ErkJggg==";
        let image = format!(
            r#"{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{png}"}}}}"#
        );
        let text = [
            format!(
                r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"text","text":"See this"}},{image}]}}}}"#
            ),
            format!(
                r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t1","content":[{{"type":"text","text":"Saved shot.png"}},{image}]}}]}}}}"#
            ),
            format!(
                r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t2","content":[{image}]}}]}}}}"#
            ),
            r#"{"type":"user","message":{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/svg+xml","data":"PHN2Zy8+"}}]}}"#.to_string(),
        ]
        .join("\n");
        let file = write(dir.path(), "p", "s.jsonl", &text);
        let kinds: Vec<String> = load_file(&file, false)
            .unwrap()
            .into_iter()
            .map(|e| match e.kind {
                EntryKind::Text(t) => t,
                EntryKind::ToolResult { output, .. } => format!("result {output}"),
                EntryKind::Image { picture, from_tool } => {
                    format!("{}x{} tool={from_tool}", picture.width, picture.height)
                }
                EntryKind::Unshown { why, .. } => format!("{why:?}"),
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
                "3x2 tool=true",
                r#"Format("image/svg+xml")"#,
            ]
        );
    }
}
