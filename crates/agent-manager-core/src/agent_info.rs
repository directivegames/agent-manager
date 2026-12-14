//! What an agent row shows: the agent's own setup on this computer. Its
//! user-wide instructions, its skills, its memory, and its version, with a
//! check for a newer one and the agent's own command to update. And what a
//! project folder's row shows: the project's own skills and memory files.
//!
//! Each agent keeps these in its own place: Claude Code in `~/.claude`,
//! Codex in `~/.codex` (and skills in `~/.agents`), Gemini CLI and
//! Antigravity in `~/.gemini` (Antigravity's skills in `~/.gemini/config`),
//! Cursor in `~/.cursor`. Besides the skills a
//! user adds, agents load skills they come with, skills from plugins, and
//! (for Claude Code in the Claude app) the app's own skills.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};

use crate::sessions::AgentKind;
use crate::shared::{follow, link_target};

/// More than this of an instruction file is left out.
const MAX_TEXT: usize = 32 * 1024;
/// How deep below a skills folder a `SKILL.md` is looked for.
const SKILL_DEPTH: usize = 4;

/// An agent's setup, read from disk.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    /// The user-wide instruction files, and the files they import.
    pub instructions: Vec<Note>,
    /// Where the agent keeps what this panel cannot read, such as rules
    /// stored in its settings.
    pub elsewhere: Option<&'static str>,
    /// The skill folders the agent loads, in the order it looks.
    pub skills: Vec<SkillDir>,
    /// User-wide memory, when the agent keeps any.
    pub memory: Option<Memory>,
    /// The agent's command-line program, when it is installed.
    pub program: Option<PathBuf>,
    /// The installed version, from `--version`.
    pub version: Option<String>,
}

/// An instruction file. `text` is `None` when the file is missing.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub path: PathBuf,
    pub text: Option<String>,
    /// Where the file points, when it is a link.
    pub link: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// The skill's `SKILL.md`.
    pub path: PathBuf,
    /// The whole `SKILL.md`, cut at a length that is plenty to read.
    pub text: String,
    /// Where the skill's folder points, when it is a link.
    pub link: Option<PathBuf>,
    /// The tokens its name and description take: the part every session
    /// loads.
    pub header_tokens: usize,
    /// The tokens the rest of `SKILL.md` takes after its front matter: the
    /// part loaded when the skill is used. Counted over the whole file,
    /// not the cut `text`.
    pub body_tokens: usize,
}

/// A folder an agent loads skills from, and the skills in it.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillDir {
    pub path: PathBuf,
    /// Where the skills come from.
    pub source: SkillSource,
    pub skills: Vec<Skill>,
    /// Why the folder could not be read, when it is there but unreadable,
    /// such as a link to a folder that is gone.
    pub error: Option<String>,
    /// Where the folder points, when it is a link.
    pub link: Option<PathBuf>,
    /// The lock file of the skills the `skills` tool installed here, if
    /// it installed any.
    pub lock: Option<crate::skill_updates::Lock>,
}

/// Where a folder of skills comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillSource {
    /// The agent's own folder for the user's skills, or the project's.
    Own,
    /// `.agents/skills`, which several agents load.
    Shared,
    /// Skills that come with the agent.
    BuiltIn,
    /// The skills of a plugin, by its name.
    Plugin(String),
    /// The Claude app's own skills, which only its sessions load.
    App,
}

/// Memory notes, and the folder or file that holds them.
#[derive(Debug, Clone, PartialEq)]
pub struct Memory {
    pub path: PathBuf,
    pub files: Vec<MemoryFile>,
}

/// A memory note, with its whole text.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryFile {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub text: String,
}

/// The header and body tokens of all the skills in the folders, added up.
pub fn skill_tokens(dirs: &[SkillDir]) -> (usize, usize) {
    dirs.iter()
        .flat_map(|d| &d.skills)
        .fold((0, 0), |(header, body), s| {
            (header + s.header_tokens, body + s.body_tokens)
        })
}

/// How many skills the folders hold together.
pub fn skill_count(dirs: &[SkillDir]) -> usize {
    dirs.iter().map(|d| d.skills.len()).sum()
}

/// Reads an agent's setup: files, and the version its program reports.
/// Runs a program: call it off the UI thread.
pub fn read(agent: AgentKind) -> Info {
    let Some(home) = dirs::home_dir() else {
        return Info::default();
    };
    let app_data = dirs::config_dir().unwrap_or_else(|| home.clone());
    let mut info = read_files(agent, &home, &app_data);
    info.program = program_name(agent).and_then(find_program);
    info.version = info.program.as_deref().and_then(|program| {
        let out = run(program, &["--version"], Duration::from_secs(20)).ok()?;
        parse_version(&out)
    });
    info
}

/// The files part of [`read`], below `home`, and below `app_data` for
/// what apps keep there (`~/Library/Application Support`, `%APPDATA%`).
pub fn read_files(agent: AgentKind, home: &Path, app_data: &Path) -> Info {
    let mut info = Info::default();
    match agent {
        AgentKind::Claude => {
            let claude = home.join(".claude");
            info.instructions = with_imports(&claude.join("CLAUDE.md"), home);
            // Claude Code keeps memory per project.
            info.skills = vec![skill_dir(claude.join("skills"), SkillSource::Own)];
            info.skills.extend(plugin_dirs(claude_plugins(&claude)));
            if let Some(dir) = claude_app_skills(app_data) {
                info.skills.push(skill_dir(dir, SkillSource::App));
            }
        }
        AgentKind::Codex => {
            let codex = home.join(".codex");
            let over = codex.join("AGENTS.override.md");
            let path = if over.is_file() {
                over
            } else {
                codex.join("AGENTS.md")
            };
            info.instructions = vec![note(&path)];
            info.skills = skill_dirs(vec![codex.join("skills"), shared_skills(home)]);
            // Codex keeps the skills it comes with in a hidden folder,
            // which the walk through its own folder leaves out.
            let system = codex.join("skills").join(".system");
            info.skills.push(skill_dir(system, SkillSource::BuiltIn));
            let memories = codex.join("memories");
            info.memory = memory(memory_files(&memories, 2), &memories);
        }
        AgentKind::Gemini => {
            let gemini = home.join(".gemini");
            let file = gemini.join("GEMINI.md");
            let note = note(&file);
            if let Some(text) = note.text.as_deref().and_then(gemini_memories) {
                let saved = MemoryFile {
                    name: GEMINI_MEMORIES.into(),
                    description: "Saved by Gemini CLI's memory tool, in GEMINI.md".into(),
                    path: file.clone(),
                    text,
                };
                info.memory = memory(vec![saved], &file);
            }
            info.instructions = vec![note];
            info.skills = skill_dirs(vec![gemini.join("skills"), shared_skills(home)]);
        }
        AgentKind::Antigravity => {
            let gemini = home.join(".gemini");
            info.instructions = vec![note(&gemini.join("GEMINI.md"))];
            let antigravity = gemini.join("antigravity");
            // Antigravity's own guide (its built-in `agy-customizations`
            // skill) names `~/.gemini/config` as the one place for the
            // user's skills. Earlier versions of its app used their own
            // folder, which is shown while it is still there.
            info.skills = vec![skill_dir(
                gemini.join("config").join("skills"),
                SkillSource::Own,
            )];
            let old = antigravity.join("skills");
            if old.is_dir() {
                info.skills.push(skill_dir(old, SkillSource::Own));
            }
            let built_in = gemini
                .join("antigravity-cli")
                .join("builtin")
                .join("skills");
            info.skills.push(skill_dir(built_in, SkillSource::BuiltIn));
            let knowledge = antigravity.join("knowledge");
            info.memory = memory(knowledge_items(&knowledge), &knowledge);
        }
        AgentKind::Cursor => {
            info.elsewhere =
                Some("Cursor keeps its user rules and memories in its settings, not in files.");
            let cursor = home.join(".cursor");
            info.skills = skill_dirs(vec![cursor.join("skills"), shared_skills(home)]);
            info.skills.push(skill_dir(
                cursor.join("skills-cursor"),
                SkillSource::BuiltIn,
            ));
        }
    }
    info
}

/// A project folder's own setup for one agent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Project {
    /// The project's skill folders the agent loads.
    pub skills: Vec<SkillDir>,
    /// The project's memory, for agents that keep memory per project.
    pub memory: Option<Memory>,
    /// Whether the folder is still there, so the panel can say so without
    /// looking at the disk itself.
    pub found: bool,
}

/// Reads a project's skills, and its memory files from `memory_dir` (for
/// Claude Code, the project's folder in `~/.claude/projects`, from
/// [`claude_memory_dir`]).
pub fn read_project(agent: AgentKind, folder: &Path, memory_dir: Option<&Path>) -> Project {
    // Sessions with no folder recorded sit under a name, not a path: there
    // is nothing to read, and a relative path would read the app's own.
    if !folder.is_absolute() {
        return Project::default();
    }
    let own = |name: &str| folder.join(name).join("skills");
    let dirs = match agent {
        AgentKind::Claude => vec![own(".claude")],
        AgentKind::Codex => vec![own(".codex"), shared_skills(folder)],
        AgentKind::Gemini => vec![own(".gemini"), shared_skills(folder)],
        AgentKind::Cursor => vec![own(".cursor"), shared_skills(folder)],
        AgentKind::Antigravity => antigravity_project_skills(folder),
    };
    Project {
        found: folder.is_dir(),
        skills: skill_dirs(dirs),
        memory: match (agent, memory_dir) {
            (AgentKind::Claude, Some(dir)) => memory(memory_files(dir, 0), dir),
            _ => None,
        },
    }
}

/// The skill folders Antigravity loads for a project, nearest first: in
/// `.agents`, `.agent`, `_agents` or `_agent`, in the folder and in each
/// folder above it up to the repository's root (the one with `.git`).
/// `.agents/skills` in the folder itself is always listed, so an empty
/// panel says where skills would go.
fn antigravity_project_skills(folder: &Path) -> Vec<PathBuf> {
    let root = folder.ancestors().find(|dir| dir.join(".git").exists());
    let mut found = vec![shared_skills(folder)];
    for dir in folder.ancestors() {
        for name in [".agents", ".agent", "_agents", "_agent"] {
            let skills = dir.join(name).join("skills");
            if !found.contains(&skills) && skills.is_dir() {
                found.push(skills);
            }
        }
        if Some(dir) == root || root.is_none() {
            break;
        }
    }
    found
}

/// `.agents/skills` below `dir`: the skills folder several agents share.
fn shared_skills(dir: &Path) -> PathBuf {
    dir.join(".agents").join("skills")
}

/// The user's or project's own skill folders, and `.agents/skills`.
fn skill_dirs(paths: Vec<PathBuf>) -> Vec<SkillDir> {
    paths
        .into_iter()
        .map(|path| {
            let shared = path.parent().and_then(Path::file_name) == Some(".agents".as_ref());
            let source = if shared {
                SkillSource::Shared
            } else {
                SkillSource::Own
            };
            skill_dir(path, source)
        })
        .collect()
}

fn skill_dir(path: PathBuf, source: SkillSource) -> SkillDir {
    let lock = matches!(source, SkillSource::Own | SkillSource::Shared)
        .then(|| crate::skill_updates::lock_for(&path))
        .flatten();
    skill_dir_with(path, source, lock)
}

/// `~/.agents/skills` below `home`, read as an agent's skills folder is,
/// with the `skills` tool's lock file that lists where each came from.
pub(crate) fn shared_skill_dir(home: &Path) -> SkillDir {
    let path = shared_skills(home);
    let lock = crate::skill_updates::lock_in(&path, home);
    skill_dir_with(path, SkillSource::Shared, lock)
}

fn skill_dir_with(
    path: PathBuf,
    source: SkillSource,
    lock: Option<crate::skill_updates::Lock>,
) -> SkillDir {
    SkillDir {
        lock,
        source,
        skills: skills(&path),
        error: unreadable(&path),
        link: link_target(&path),
        path,
    }
}

/// A folder for each plugin's skills, named after the plugin. Plugins
/// that bring no skills, only tools, are left out.
fn plugin_dirs(plugins: Vec<(String, PathBuf)>) -> Vec<SkillDir> {
    plugins
        .into_iter()
        .map(|(name, path)| skill_dir(path, SkillSource::Plugin(name)))
        .filter(|dir| !dir.skills.is_empty())
        .collect()
}

/// The skills folders of the Claude Code plugins installed for the user
/// and not turned off, by plugin name. `installed_plugins.json` says where
/// each one is; `enabledPlugins` in `settings.json` turns one off.
fn claude_plugins(claude: &Path) -> Vec<(String, PathBuf)> {
    let read = |path: PathBuf| -> serde_json::Value {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    };
    let installed = read(claude.join("plugins").join("installed_plugins.json"));
    let settings = read(claude.join("settings.json"));
    let Some(plugins) = installed["plugins"].as_object() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (id, installs) in plugins {
        if settings["enabledPlugins"][id].as_bool() == Some(false) {
            continue;
        }
        // One install per scope; an older file has the install itself.
        let installs = match installs {
            serde_json::Value::Array(list) => list.iter().collect(),
            one => vec![one],
        };
        let user = installs.into_iter().find(|i| {
            i["scope"].as_str().is_none_or(|s| s == "user") && i["installPath"].is_string()
        });
        let Some(path) = user.and_then(|i| i["installPath"].as_str()) else {
            continue;
        };
        let skills = Path::new(path).join("skills");
        if skills.is_dir() {
            let name = id.split('@').next().unwrap_or(id).to_string();
            found.push((name, skills));
        }
    }
    found.sort_by_key(|(name, _)| name.to_lowercase());
    found
}

/// The Claude app's own skills, which its sessions load as the
/// `anthropic-skills` plugin. It keeps a copy for each account it was
/// signed in to; the one it wrote last is the one in use.
fn claude_app_skills(app_data: &Path) -> Option<PathBuf> {
    let root = app_data
        .join("Claude")
        .join("local-agent-mode-sessions")
        .join("skills-plugin");
    sub_dirs(&root)
        .iter()
        .flat_map(|account| sub_dirs(account))
        .map(|dir| dir.join("skills"))
        .filter(|dir| dir.is_dir())
        .max_by_key(|dir| {
            std::fs::metadata(dir.with_file_name("manifest.json"))
                .or_else(|_| std::fs::metadata(dir))
                .and_then(|m| m.modified())
                .ok()
        })
}

/// The folders in `dir` that are not hidden, by name.
fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// Why a folder that is there cannot be listed; none when it can be, or
/// when nothing is there at all.
fn unreadable(dir: &Path) -> Option<String> {
    // A link is there even when what it points to is not.
    std::fs::symlink_metadata(dir).ok()?;
    match std::fs::read_dir(follow(dir)) {
        Ok(_) => None,
        Err(err) => Some(match std::fs::read_link(dir) {
            Ok(target) => format!(
                "It links to {}, which cannot be read: {err}",
                target.display()
            ),
            Err(_) => format!("It cannot be read: {err}"),
        }),
    }
}

/// Memory when there are notes, else none.
fn memory(files: Vec<MemoryFile>, path: &Path) -> Option<Memory> {
    (!files.is_empty()).then(|| Memory {
        path: path.to_path_buf(),
        files,
    })
}

/// Antigravity's knowledge items: a folder each, with a `metadata.json`
/// (title and summary) and the notes in `artifacts`.
fn knowledge_items(dir: &Path) -> Vec<MemoryFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<MemoryFile> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| {
            let path = e.path();
            let meta: serde_json::Value = std::fs::read_to_string(path.join("metadata.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            let notes = memory_files(&path.join("artifacts"), 2);
            let text = notes
                .iter()
                .map(|n| n.text.trim())
                .collect::<Vec<_>>()
                .join("\n\n");
            MemoryFile {
                name: meta["title"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| e.file_name().to_string_lossy().into_owned()),
                description: meta["summary"].as_str().unwrap_or_default().to_string(),
                path,
                text,
            }
        })
        .collect();
    items.sort_by_key(|f| f.name.to_lowercase());
    items
}

/// The memory folder of the Claude Code project a transcript belongs to:
/// `memory` in the project's folder under `projects`. Subagents'
/// transcripts sit deeper in the same folder.
pub fn claude_memory_dir(transcript: &Path) -> Option<PathBuf> {
    transcript
        .ancestors()
        .find(|dir| {
            dir.parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "projects")
        })
        .map(|dir| dir.join("memory"))
}

/// The notes in a memory folder and `depth` folders below it, without
/// Claude Code's index (`MEMORY.md`), by name.
fn memory_files(dir: &Path, depth: usize) -> Vec<MemoryFile> {
    let mut files = Vec::new();
    collect_memory(dir, depth, &mut files);
    files.sort_by_key(|f| f.name.to_lowercase());
    files
}

fn collect_memory(dir: &Path, depth: usize, files: &mut Vec<MemoryFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        if path.is_dir() {
            if depth > 0 {
                collect_memory(&path, depth - 1, files);
            }
            continue;
        }
        let is_note = path.extension().is_some_and(|x| x == "md")
            && !path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("MEMORY.md"));
        if !is_note {
            continue;
        }
        let text = note(&path).text.unwrap_or_default();
        let (name, description) = front_matter(&text);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        files.push(MemoryFile {
            name: name.unwrap_or(stem),
            description: description.unwrap_or_default(),
            path,
            text,
        });
    }
}

/// The newest version of an agent, from the npm registry (Codex writes it
/// down itself). `None` when there is no way to know. Uses the network:
/// call it off the UI thread.
pub fn latest(agent: AgentKind) -> Result<Option<String>> {
    if agent == AgentKind::Codex
        && let Some(home) = dirs::home_dir()
        && let Ok(text) = std::fs::read_to_string(home.join(".codex").join("version.json"))
        && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(version) = json["latest_version"].as_str()
    {
        return Ok(Some(version.to_string()));
    }
    let Some(package) = npm_package(agent) else {
        return Ok(None);
    };
    let url = format!(
        "https://registry.npmjs.org/{}/latest",
        package.replace('/', "%2F")
    );
    // The system's certificates, so company proxies with their own
    // certificate authority work.
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(15)))
        .https_only(true)
        .build()
        .into();
    let body = agent
        .get(&url)
        .call()
        .and_then(|mut response| response.body_mut().read_to_string())
        .with_context(|| format!("asking {url} for the newest version"))?;
    let json: serde_json::Value =
        serde_json::from_str(&body).with_context(|| format!("reading the answer from {url}"))?;
    Ok(json["version"].as_str().map(str::to_string))
}

/// Whether `latest` is a newer version than `installed`.
pub fn is_newer(latest: &str, installed: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parts(latest), parts(installed));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

/// The command that updates an agent, as it would be typed. `None` when
/// the agent updates itself some other way, such as from its app.
pub fn update_command(agent: AgentKind, info: &Info) -> Option<Vec<String>> {
    let program = info.program.as_ref()?;
    let npm = |package: &str| {
        Some(vec![
            "npm".into(),
            "install".into(),
            "-g".into(),
            format!("{package}@latest"),
        ])
    };
    // A copy inside an app updates with the app.
    if program.to_string_lossy().contains(".app/Contents/") {
        return None;
    }
    match agent {
        AgentKind::Claude | AgentKind::Cursor => {
            Some(vec![program_name(agent)?.to_string(), "update".into()])
        }
        AgentKind::Gemini => npm("@google/gemini-cli"),
        // Codex installed with npm updates with npm; the Codex app updates
        // its own copy.
        AgentKind::Codex => {
            let path = program.to_string_lossy().to_lowercase();
            (path.contains("npm") || path.contains("node_modules"))
                .then(|| npm("@openai/codex"))
                .flatten()
        }
        AgentKind::Antigravity => None,
    }
}

/// Runs [`update_command`] and returns the last line it wrote. Can take a
/// few minutes: call it off the UI thread.
pub fn update(command: &[String]) -> Result<String> {
    let (name, args) = command.split_first().context("no update command")?;
    let program = find_program(name).with_context(|| format!("finding {name} on the PATH"))?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run(&program, &args, Duration::from_secs(600))
        .with_context(|| format!("running {}", command.join(" ")))?;
    Ok(out
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string())
}

/// The name of an agent's command-line program.
fn program_name(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Claude => Some("claude"),
        AgentKind::Codex => Some("codex"),
        AgentKind::Gemini => Some("gemini"),
        AgentKind::Cursor => Some("cursor-agent"),
        AgentKind::Antigravity => None,
    }
}

fn npm_package(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Claude => Some("@anthropic-ai/claude-code"),
        AgentKind::Codex => Some("@openai/codex"),
        AgentKind::Gemini => Some("@google/gemini-cli"),
        AgentKind::Cursor | AgentKind::Antigravity => None,
    }
}

/// The first word of a program's `--version` line that looks like a
/// version: `2.1.346 (Claude Code)` and `codex-cli 0.177.3` both work.
pub fn parse_version(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches('v').trim_end_matches([',', ')']);
        let mut parts = word.split('.');
        let ok = parts.clone().count() >= 2
            && parts.next().is_some_and(|p| p.parse::<u64>().is_ok())
            && parts
                .next()
                .is_some_and(|p| p.chars().next().is_some_and(|c| c.is_ascii_digit()));
        ok.then(|| word.to_string())
    })
}

fn note(path: &Path) -> Note {
    Note {
        path: path.to_path_buf(),
        text: std::fs::read_to_string(follow(path)).ok().map(cut),
        link: link_target(path),
    }
}

/// The text, cut at a length that is plenty to read.
fn cut(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n…");
    }
    text
}

/// A Claude Code instruction file and the files it imports with
/// `@path` lines, each once.
fn with_imports(path: &Path, home: &Path) -> Vec<Note> {
    let mut notes = Vec::new();
    let mut todo = vec![(path.to_path_buf(), 0)];
    while let Some((path, depth)) = todo.pop() {
        if notes.iter().any(|n: &Note| n.path == path) {
            continue;
        }
        let note = note(&path);
        if depth < 4
            && let Some(text) = &note.text
        {
            let dir = path.parent().unwrap_or(Path::new("."));
            let imports: Vec<PathBuf> = text
                .lines()
                .filter_map(|line| line.trim().strip_prefix('@'))
                .filter(|rest| !rest.is_empty() && !rest.contains(char::is_whitespace))
                .map(|rest| match rest.strip_prefix("~/") {
                    Some(rel) => home.join(rel),
                    None => dir.join(rest),
                })
                .collect();
            todo.extend(imports.into_iter().rev().map(|p| (p, depth + 1)));
        }
        notes.push(note);
    }
    notes
}

/// The skills in a folder: each `SKILL.md`, named by its front matter or
/// else by its folder.
fn skills(root: &Path) -> Vec<Skill> {
    let mut found = Vec::new();
    find_skills(root, SKILL_DEPTH, &mut found);
    found.sort_by_key(|s: &Skill| s.name.to_lowercase());
    // The same skill can be there twice, such as two synced copies, which
    // may differ by a version.
    found.dedup_by(|a, b| a.name == b.name);
    found
}

fn find_skills(dir: &Path, depth: usize, found: &mut Vec<Skill>) {
    let link = link_target(dir);
    let real = follow(dir);
    let file = real.join("SKILL.md");
    if let Ok(text) = std::fs::read_to_string(&file) {
        let (name, description) = front_matter(&text);
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = name.unwrap_or(folder);
        let description = description.unwrap_or_default();
        found.push(Skill {
            header_tokens: crate::tokens::header(&name, &description),
            body_tokens: crate::tokens::count(body(&text)),
            name,
            description,
            path: file,
            text: cut(text),
            link,
        });
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&real) else {
        return;
    };
    // A linked skill folder counts as a folder: on Windows its entry says
    // only that it is a link. The folders inside are reached from where
    // the link points, not through it: Windows may refuse a path that goes
    // through a link (see `follow`).
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| {
            e.file_type()
                .is_ok_and(|t| t.is_dir() || (t.is_symlink() && follow(&e.path()).is_dir()))
        })
        .map(|e| real.join(e.file_name()))
        .collect();
    dirs.sort();
    for dir in dirs {
        find_skills(&dir, depth - 1, found);
    }
}

/// A Markdown file without its front matter: what a preview shows.
pub fn body(text: &str) -> &str {
    let mut lines = text.split_inclusive('\n');
    if lines.next().map(str::trim) != Some("---") {
        return text;
    }
    let mut at = text.find('\n').map_or(text.len(), |n| n + 1);
    for line in lines {
        at += line.len();
        if line.trim() == "---" {
            return text[at..].trim_start_matches(['\r', '\n']);
        }
    }
    text
}

/// `name` and `description` from a `SKILL.md`'s front matter. A value on
/// the lines after `>` or `|` is joined into one line.
pub fn front_matter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let (mut name, mut description) = (None, None);
    let mut lines = lines.take_while(|l| l.trim() != "---").peekable();
    while let Some(line) = lines.next() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let mut value = value.trim().to_string();
        if value.starts_with('>') || value.starts_with('|') {
            let mut joined = Vec::new();
            while let Some(next) = lines.peek() {
                if !next.starts_with(char::is_whitespace) && !next.is_empty() {
                    break;
                }
                joined.push(next.trim());
                lines.next();
            }
            value = joined.join(" ").trim().to_string();
        }
        let value = value
            .trim_matches(|c| c == '"' || c == '\'')
            .trim()
            .to_string();
        match key.trim() {
            "name" => name = Some(value),
            "description" => description = Some(value),
            _ => {}
        }
    }
    (name.filter(|n| !n.is_empty()), description)
}

const GEMINI_MEMORIES: &str = "Gemini Added Memories";

/// The facts Gemini CLI saved with its memory tool: the list under
/// `## Gemini Added Memories`, or `None` when it saved none.
fn gemini_memories(text: &str) -> Option<String> {
    let mut inside = false;
    let mut facts = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            inside = line.trim_start_matches('#').trim() == GEMINI_MEMORIES;
        } else if inside && line.starts_with("- ") {
            facts.push(line);
        }
    }
    (!facts.is_empty()).then(|| facts.join("\n"))
}

/// A program on the PATH, or where the agent's installer or app puts it
/// when the PATH does not have it. An app started from the macOS Finder
/// gets a short PATH, without what the user's shell adds; on Windows the
/// app's PATH can be older than the one saved in the registry.
pub(crate) fn find_program(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .and_then(|path| on_path(name, &path))
        .or_else(|| elsewhere::find(name))
}

/// A program in one of the folders of `path`. On Windows npm installs
/// `.cmd` files, so those count too.
fn on_path(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|x| format!("{name}.{x}"))
            .collect()
    } else {
        vec![name.to_string()]
    };
    std::env::split_paths(path)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

/// `path` with `dir` in front, or `None` when `path` has it already. A
/// program found outside the app's PATH runs with its own folder on it, so
/// it finds what sits next to it: `npx` needs `node`.
fn with_folder(path: &std::ffi::OsStr, dir: &Path) -> Option<std::ffi::OsString> {
    if dir.as_os_str().is_empty() || std::env::split_paths(path).any(|d| d == dir) {
        return None;
    }
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(path))).ok()
}

/// Runs a program with no window and no input, and returns what it wrote.
/// Gives up after `timeout`, leaving the program to finish on its own.
pub(crate) fn run(program: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    let (ok, text) = run_with(os::command(program), program, args, timeout)?;
    if !ok {
        let last = text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        bail!("{} failed: {}", program.display(), last.trim());
    }
    Ok(text)
}

/// Runs a program in `dir` with extra environment variables, and returns
/// whether it worked and what it wrote, so a failure's output can be shown.
pub(crate) fn run_in(
    program: &Path,
    args: &[&str],
    dir: &Path,
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<(bool, String)> {
    let mut command = os::command(program);
    command.current_dir(dir).envs(env.iter().copied());
    run_with(command, program, args, timeout)
}

fn run_with(
    mut command: std::process::Command,
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(bool, String)> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if let Some(path) = program.parent().and_then(|dir| with_folder(&path, dir)) {
        command.env("PATH", path);
    }
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command
        .spawn()
        .with_context(|| format!("starting {}", program.display()))?;
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(child.wait_with_output());
    });
    let output = receive
        .recv_timeout(timeout)
        .map_err(|_| anyhow::anyhow!("{} took too long", program.display()))?
        .with_context(|| format!("running {}", program.display()))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok((output.status.success(), text))
}

#[cfg(windows)]
mod os {
    use std::os::windows::process::CommandExt as _;
    use std::path::Path;
    use std::process::Command;

    /// No console window flashes up: the app has none of its own.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub fn command(program: &Path) -> Command {
        let is_script = program
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("cmd") || x.eq_ignore_ascii_case("bat"));
        let mut command = if is_script {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(program);
            c
        } else {
            Command::new(program)
        };
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
}

#[cfg(not(windows))]
mod os {
    use std::path::Path;
    use std::process::Command;

    pub fn command(program: &Path) -> Command {
        Command::new(program)
    }
}

#[cfg(target_os = "macos")]
mod elsewhere {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::time::Duration;

    /// Looks in the PATH the user's shell sets, in the folders installers
    /// use, and in the apps that bring their own copy.
    pub fn find(name: &str) -> Option<PathBuf> {
        if let Some(path) = shell_path()
            && let Some(found) = super::on_path(name, path.as_ref())
        {
            return Some(found);
        }
        let home = dirs::home_dir()?;
        let folders = [
            home.join(".local").join("bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ];
        if let Some(found) = folders.iter().map(|d| d.join(name)).find(|p| p.is_file()) {
            return Some(found);
        }
        match name {
            "claude" => claude_app_copy(&dirs::config_dir()?),
            "codex" => Some(PathBuf::from(
                "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
            ))
            .filter(|p| p.is_file()),
            _ => None,
        }
    }

    /// The PATH of the user's login shell, asked once: it reads the
    /// user's startup files, which can take a moment.
    fn shell_path() -> Option<&'static String> {
        static PATH: OnceLock<Option<String>> = OnceLock::new();
        PATH.get_or_init(|| {
            const MARK: &str = "__agent_manager_path__";
            let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
            let script = format!("printf '{MARK}%s' \"$PATH\"");
            let out = super::run(
                Path::new(&shell),
                &["-ilc", &script],
                Duration::from_secs(5),
            )
            .ok()?;
            let path = out.rsplit(MARK).next()?.lines().next()?.trim().to_string();
            (!path.is_empty()).then_some(path)
        })
        .as_ref()
    }

    fn file_name(path: &Path) -> String {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Of two folders named after versions, the one with the newer version.
    fn newer_dir(a: PathBuf, b: PathBuf) -> PathBuf {
        if super::is_newer(&file_name(&b), &file_name(&a)) {
            b
        } else {
            a
        }
    }

    /// The newest copy of Claude Code that the Claude app keeps for its
    /// own sessions.
    fn claude_app_copy(app_data: &Path) -> Option<PathBuf> {
        super::sub_dirs(&app_data.join("Claude").join("claude-code"))
            .into_iter()
            .reduce(newer_dir)
            .and_then(|version| {
                super::sub_dirs(&version)
                    .into_iter()
                    .map(|build| build.join("claude.app/Contents/MacOS/claude"))
                    .find(|p| p.is_file())
            })
    }
}

#[cfg(windows)]
mod elsewhere {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use std::path::PathBuf;

    /// Looks in the PATH saved in the registry. An app keeps the PATH it
    /// started with, so it misses a folder added after that, such as
    /// Node's when Node was installed while the app was open, and a
    /// program that starts it may hand it a PATH of its own.
    pub fn find(name: &str) -> Option<PathBuf> {
        super::on_path(name, &saved_path()?)
    }

    /// The system's PATH and then the user's, as Windows joins them for a
    /// new sign-in.
    pub(super) fn saved_path() -> Option<OsString> {
        let parts: Vec<OsString> = [
            (HKEY_LOCAL_MACHINE, MACHINE_KEY),
            (HKEY_CURRENT_USER, USER_KEY),
        ]
        .into_iter()
        .filter_map(|(root, key)| read_string(root, key, "Path"))
        .collect();
        (!parts.is_empty()).then(|| parts.join(std::ffi::OsStr::new(";")))
    }

    type Hkey = isize;
    const HKEY_CURRENT_USER: Hkey = -2_147_483_647;
    const HKEY_LOCAL_MACHINE: Hkey = -2_147_483_646;
    const MACHINE_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
    const USER_KEY: &str = "Environment";
    /// A string value. One saved as `REG_EXPAND_SZ` comes back expanded.
    const RRF_RT_REG_SZ: u32 = 0x2;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: Hkey,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut std::ffi::c_void,
            size: *mut u32,
        ) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    /// A string value from the registry, or `None` when it is not there.
    fn read_string(root: Hkey, key: &str, value: &str) -> Option<OsString> {
        let (key, value) = (wide(key), wide(value));
        let get = |data: *mut u16, size: &mut u32| {
            // SAFETY: the names end in a zero, and `data` holds `size` bytes
            // or is null.
            unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    value.as_ptr(),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    data.cast(),
                    size,
                )
            }
        };
        // The value can grow between the two calls, so try again then.
        for _ in 0..3 {
            let mut size = 0;
            if get(std::ptr::null_mut(), &mut size) != 0 {
                return None;
            }
            let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
            match get(buffer.as_mut_ptr(), &mut size) {
                0 => {
                    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
                    return Some(OsString::from_wide(&buffer[..len]));
                }
                ERROR_MORE_DATA => continue,
                _ => return None,
            }
        }
        None
    }

    const ERROR_MORE_DATA: i32 = 234;
}

#[cfg(not(any(windows, target_os = "macos")))]
mod elsewhere {
    use std::path::PathBuf;

    /// Other systems: nowhere else to look.
    pub fn find(_name: &str) -> Option<PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_program_runs_with_its_folder_first_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([other.path()]).unwrap();
        let joined = with_folder(&path, dir.path()).unwrap();
        let folders: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(folders, [dir.path(), other.path()]);
    }

    #[test]
    fn a_program_whose_folder_is_on_the_path_keeps_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(with_folder(&path, dir.path()), None);
    }

    #[test]
    fn a_program_running_from_outside_the_path_can_start_its_neighbours() {
        let dir = tempfile::tempdir().unwrap();
        let (program, script) = if cfg!(windows) {
            ("outer.cmd", "@echo off\r\ninner\r\n")
        } else {
            ("outer", "#!/bin/sh\ninner\n")
        };
        let (inner, inner_script) = if cfg!(windows) {
            ("inner.cmd", "@echo off\r\necho inner ran\r\n")
        } else {
            ("inner", "#!/bin/sh\necho inner ran\n")
        };
        write(&dir.path().join(program), script);
        write(&dir.path().join(inner), inner_script);
        #[cfg(unix)]
        for name in [program, inner] {
            use std::os::unix::fs::PermissionsExt as _;
            let file = dir.path().join(name);
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let text = run(&dir.path().join(program), &[], Duration::from_secs(30)).unwrap();
        assert_eq!(text.trim(), "inner ran");
    }

    #[cfg(windows)]
    #[test]
    fn the_saved_path_has_the_windows_folder() {
        let path = elsewhere::saved_path().unwrap();
        let windows = std::env::var_os("SystemRoot").unwrap();
        assert!(
            std::env::split_paths(&path).any(|d| d.as_os_str().eq_ignore_ascii_case(&windows)),
            "{}",
            path.display()
        );
    }

    #[test]
    fn versions_are_read_from_what_programs_print() {
        assert_eq!(
            parse_version("2.1.346 (Claude Code)").as_deref(),
            Some("2.1.346")
        );
        assert_eq!(
            parse_version("codex-cli 0.177.3\n").as_deref(),
            Some("0.177.3")
        );
        assert_eq!(parse_version("v0.21.0").as_deref(), Some("0.21.0"));
        assert_eq!(parse_version("no version here"), None);
    }

    #[test]
    fn newer_versions_compare_by_number_not_text() {
        assert!(is_newer("2.1.350", "2.1.346"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("2.1.346", "2.1.346"));
        assert!(!is_newer("1.9", "1.10"));
        assert!(is_newer("1.0.1", "1.0"));
    }

    #[test]
    fn skills_take_their_name_and_description_from_front_matter() {
        let (name, description) =
            front_matter("---\nname: graphify\ndescription: \"Any input to a graph\"\n---\nbody");
        assert_eq!(name.as_deref(), Some("graphify"));
        assert_eq!(description.as_deref(), Some("Any input to a graph"));

        let (name, description) = front_matter(
            "---\nname: x\ndescription: >\n  first line\n  second line\nlicense: MIT\n---",
        );
        assert_eq!(name.as_deref(), Some("x"));
        assert_eq!(description.as_deref(), Some("first line second line"));

        assert_eq!(front_matter("no front matter"), (None, None));
    }

    #[test]
    fn a_skill_counts_its_header_and_its_whole_body() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("big");
        let body = "Do the thing well. ".repeat(MAX_TEXT / 8);
        write(
            &dir.join("SKILL.md"),
            &format!("---\nname: big\ndescription: A big skill\nlicense: MIT\n---\n{body}"),
        );
        let mut found = Vec::new();
        find_skills(&dir, 0, &mut found);
        let skill = &found[0];
        assert_eq!(
            skill.header_tokens,
            crate::tokens::header("big", "A big skill")
        );
        assert_eq!(skill.body_tokens, crate::tokens::count(&body));
        assert!(skill.text.len() < body.len());
    }

    #[test]
    fn previews_leave_out_the_front_matter() {
        assert_eq!(body("---\nname: x\n---\n\n# Title\nText"), "# Title\nText");
        assert_eq!(body("---\r\nname: x\r\n---\r\nText"), "Text");
        assert_eq!(body("# No front matter"), "# No front matter");
        assert_eq!(body("---\nnever closed"), "---\nnever closed");
    }

    #[test]
    fn claude_setup_follows_imports_and_lists_skills() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let shared = home.join("shared").join("CLAUDE.md");
        write(
            &home.join(".claude").join("CLAUDE.md"),
            &format!("# Mine\n@{}\n@~/missing.md\n", shared.display()),
        );
        write(&shared, "Shared rules");
        write(
            &home.join(".claude/skills/graphify/SKILL.md"),
            "---\nname: graphify\ndescription: graphs\n---\n",
        );
        write(
            &home.join(".claude/skills/nested/deep/SKILL.md"),
            "no front matter",
        );
        write(
            &home.join(".claude/skills/synced/copy/graphify/SKILL.md"),
            "---\nname: graphify\ndescription: graphs\n---\n",
        );
        let info = read_files(AgentKind::Claude, home, home);
        let paths: Vec<_> = info.instructions.iter().map(|n| n.path.clone()).collect();
        assert_eq!(
            paths,
            [
                home.join(".claude").join("CLAUDE.md"),
                shared.clone(),
                home.join("missing.md")
            ]
        );
        assert_eq!(info.instructions[1].text.as_deref(), Some("Shared rules"));
        assert_eq!(info.instructions[2].text, None);
        assert_eq!(info.skills.len(), 1);
        let names: Vec<_> = info.skills[0]
            .skills
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, ["deep", "graphify"]);
        // Claude Code's memory is per project, not in the agent's panel.
        assert_eq!(info.memory, None);
    }

    #[test]
    fn codex_lists_its_own_and_the_shared_skills_and_its_memories() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        write(&home.join(".codex/skills/imagegen/SKILL.md"), "x");
        write(&home.join(".agents/skills/archify/SKILL.md"), "x");
        write(
            &home.join(".codex/memories/2026/shell.md"),
            "Uses PowerShell.",
        );
        let info = read_files(AgentKind::Codex, home, home);
        let dirs: Vec<_> = info
            .skills
            .iter()
            .filter(|d| !d.skills.is_empty())
            .map(|d| (d.source.clone(), d.skills[0].name.as_str()))
            .collect();
        assert_eq!(
            dirs,
            [
                (SkillSource::Own, "imagegen"),
                (SkillSource::Shared, "archify")
            ]
        );
        assert_eq!(skill_count(&info.skills), 2);
        let memory = info.memory.unwrap();
        assert_eq!(memory.path, home.join(".codex").join("memories"));
        assert_eq!(memory.files[0].name, "shell");
        assert_eq!(memory.files[0].text, "Uses PowerShell.");
    }

    #[test]
    fn linked_skill_folders_and_files_are_followed_and_say_where_they_point() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let shared = home.join(".agents/skills/backlog");
        write(&shared.join("SKILL.md"), "---\nname: backlog\n---\n");
        write(&home.join(".agents/AGENTS.md"), "shared");
        std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
        symlink_dir(&shared, home.join(".claude/skills/backlog")).unwrap();
        symlink_file(
            home.join(".agents/AGENTS.md"),
            home.join(".claude/CLAUDE.md"),
        )
        .unwrap();

        let info = read_files(AgentKind::Claude, home, home);
        let skill = &info.skills[0].skills[0];
        assert_eq!(skill.name, "backlog");
        assert_eq!(skill.link.as_deref(), Some(shared.as_path()));
        let note = &info.instructions[0];
        assert_eq!(note.text.as_deref(), Some("shared"));
        assert_eq!(
            note.link.as_deref(),
            Some(home.join(".agents/AGENTS.md").as_path())
        );
    }

    #[test]
    fn skills_in_a_linked_skills_folder_are_read_from_where_it_points() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir;
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("app");
        let shared = folder.join(".agents").join("skills");
        write(
            &shared.join("release/SKILL.md"),
            "---\nname: release\n---\n",
        );
        std::fs::create_dir_all(folder.join(".claude")).unwrap();
        // A relative link, as `npx skills` and the setup scripts make it.
        symlink_dir(
            Path::new("..").join(".agents").join("skills"),
            folder.join(".claude").join("skills"),
        )
        .unwrap();

        let project = read_project(AgentKind::Claude, &folder, None);
        let dir = &project.skills[0];
        assert_eq!(dir.link.as_deref(), Some(shared.as_path()));
        // Not through the link: Windows can refuse such a path.
        assert_eq!(dir.skills[0].path, shared.join("release").join("SKILL.md"));
    }

    /// Each folder that holds skills, as its source and its skills' names.
    fn listed(info: &Info) -> Vec<(SkillSource, Vec<&str>)> {
        info.skills
            .iter()
            .filter(|d| !d.skills.is_empty())
            .map(|d| {
                let names = d.skills.iter().map(|s| s.name.as_str()).collect();
                (d.source.clone(), names)
            })
            .collect()
    }

    #[test]
    fn codex_lists_its_system_skills_but_not_its_plugins() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let codex = home.join(".codex");
        write(&codex.join("skills/.system/imagegen/SKILL.md"), "x");
        write(
            &codex.join("plugins/cache/bundled/pdf/1.0.0/skills/pdf/SKILL.md"),
            "x",
        );
        let info = read_files(AgentKind::Codex, home, home);
        assert_eq!(listed(&info), [(SkillSource::BuiltIn, vec!["imagegen"])]);
    }

    #[test]
    fn cursor_lists_the_skills_it_comes_with() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        write(
            &home.join(".cursor/skills-cursor/create-rule/SKILL.md"),
            "x",
        );
        write(
            &home.join(".cursor/skills-cursor/.sync-manifest.json"),
            "{}",
        );
        let info = read_files(AgentKind::Cursor, home, home);
        assert_eq!(listed(&info), [(SkillSource::BuiltIn, vec!["create-rule"])]);
    }

    #[test]
    fn claude_lists_its_turned_on_plugins_and_the_claude_apps_skills() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let claude = home.join(".claude");
        let review = home.join("cache/review/1.0.0");
        let off = home.join("cache/off/1.0.0");
        write(&review.join("skills/code-review/SKILL.md"), "x");
        write(&off.join("skills/hidden/SKILL.md"), "x");
        let installed = serde_json::json!({
            "version": 2,
            "plugins": {
                "review@official": [{"scope": "user", "installPath": review}],
                "off@official": [{"scope": "user", "installPath": off}],
            }
        });
        write(
            &claude.join("plugins/installed_plugins.json"),
            &installed.to_string(),
        );
        write(
            &claude.join("settings.json"),
            r#"{"enabledPlugins": {"review@official": true, "off@official": false}}"#,
        );
        let app_data = home.join("app-data");
        let app = app_data.join("Claude/local-agent-mode-sessions/skills-plugin/org/account");
        write(&app.join("manifest.json"), "{}");
        write(&app.join("skills/docx/SKILL.md"), "x");

        let info = read_files(AgentKind::Claude, home, &app_data);
        assert_eq!(
            listed(&info),
            [
                (SkillSource::Plugin("review".into()), vec!["code-review"]),
                (SkillSource::App, vec!["docx"]),
            ]
        );
    }

    #[test]
    fn antigravity_knowledge_items_take_their_title_and_notes() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let item = home.join(".gemini/antigravity/knowledge/k1");
        write(
            &item.join("metadata.json"),
            r#"{"title":"Build steps","summary":"How it builds"}"#,
        );
        write(&item.join("artifacts/overview.md"), "Run cargo build.");
        let info = read_files(AgentKind::Antigravity, home, home);
        let files = info.memory.unwrap().files;
        assert_eq!(files[0].name, "Build steps");
        assert_eq!(files[0].description, "How it builds");
        assert_eq!(files[0].text, "Run cargo build.");
    }

    #[test]
    fn a_skills_folder_that_cannot_be_read_says_why() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("app");
        // A file where the folder should be.
        write(&folder.join(".claude/skills"), "not a folder");
        let project = read_project(AgentKind::Claude, &folder, None);
        assert!(project.skills[0].skills.is_empty());
        assert!(project.skills[0].error.is_some());

        let missing = read_project(AgentKind::Claude, &root.path().join("none"), None);
        assert_eq!(missing.skills[0].error, None);
    }

    #[test]
    fn a_project_says_whether_its_folder_is_still_there() {
        let root = tempfile::tempdir().unwrap();
        assert!(read_project(AgentKind::Claude, root.path(), None).found);
        let gone = root.path().join("gone");
        assert!(!read_project(AgentKind::Claude, &gone, None).found);
        let no_folder = Path::new("No folder recorded");
        assert!(!read_project(AgentKind::Antigravity, no_folder, None).found);
    }

    #[test]
    fn a_claude_project_shows_its_skills_and_memory_files() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("app");
        write(
            &folder.join(".claude/skills/release/SKILL.md"),
            "---\nname: release\ndescription: Ship it\n---\n",
        );
        let projects = root.path().join(".claude").join("projects");
        let transcript = projects
            .join("D--app")
            .join("abc")
            .join("subagents")
            .join("x.jsonl");
        let memory = claude_memory_dir(&transcript).unwrap();
        assert_eq!(memory, projects.join("D--app").join("memory"));
        write(&memory.join("MEMORY.md"), "- [Tea](tea.md)");
        write(
            &memory.join("tea.md"),
            "---\nname: likes-tea\ndescription: The user likes tea\n---\nTea.",
        );
        write(&memory.join("plain.md"), "no front matter");

        let project = read_project(AgentKind::Claude, &folder, Some(&memory));
        assert_eq!(project.skills.len(), 1);
        assert_eq!(project.skills[0].skills[0].name, "release");
        let memory = project.memory.unwrap();
        assert_eq!(memory.path, memory_dir_of(&projects));
        let notes: Vec<_> = memory
            .files
            .iter()
            .map(|m| (m.name.as_str(), m.description.as_str()))
            .collect();
        assert_eq!(notes, [("likes-tea", "The user likes tea"), ("plain", "")]);
        assert!(memory.files[0].text.ends_with("Tea."));

        // Codex looks in the shared folder too, and keeps no project memory.
        let codex = read_project(AgentKind::Codex, &folder, None);
        let sources: Vec<_> = codex.skills.iter().map(|d| d.source.clone()).collect();
        assert_eq!(sources, [SkillSource::Own, SkillSource::Shared]);
        assert_eq!(codex.memory, None);
    }

    #[test]
    fn antigravity_reads_its_config_skills_and_its_built_in_ones() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let gemini = home.join(".gemini");
        write(&gemini.join("config/skills/release/SKILL.md"), "x");
        write(
            &gemini.join("antigravity-cli/builtin/skills/automation/SKILL.md"),
            "x",
        );
        // Antigravity does not load the home folder's `.agents/skills`.
        write(&home.join(".agents/skills/archify/SKILL.md"), "x");
        let info = read_files(AgentKind::Antigravity, home, home);
        assert_eq!(
            listed(&info),
            [
                (SkillSource::Own, vec!["release"]),
                (SkillSource::BuiltIn, vec!["automation"]),
            ]
        );
    }

    #[test]
    fn antigravity_project_skills_come_from_each_folder_up_to_the_repository() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path();
        let repo = outside.join("repo");
        let folder = repo.join("game");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        write(&repo.join(".agents/skills/build/SKILL.md"), "x");
        write(&folder.join("_agent/skills/levels/SKILL.md"), "x");
        // Above the repository: not loaded.
        write(&outside.join(".agents/skills/far/SKILL.md"), "x");

        let project = read_project(AgentKind::Antigravity, &folder, None);
        let names: Vec<&str> = project
            .skills
            .iter()
            .flat_map(|d| &d.skills)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, ["levels", "build"]);
        // The folder's own `.agents/skills` is listed even when missing.
        assert_eq!(
            project.skills[0].path,
            folder.join(".agents").join("skills")
        );
    }

    #[test]
    fn sessions_with_no_folder_recorded_have_no_project_skills() {
        let project = read_project(
            AgentKind::Antigravity,
            Path::new("No folder recorded"),
            None,
        );
        assert_eq!(project, Project::default());
    }

    fn memory_dir_of(projects: &Path) -> PathBuf {
        projects.join("D--app").join("memory")
    }

    #[test]
    fn gemini_memories_are_the_list_under_their_heading() {
        let text = "# Rules\n- not a memory\n## Gemini Added Memories\n- likes tea\n- uses Rust\n## Other\n- no";
        assert_eq!(
            gemini_memories(text).as_deref(),
            Some("- likes tea\n- uses Rust")
        );
        assert_eq!(gemini_memories("# Rules\n- none"), None);
    }

    #[test]
    fn codex_updates_with_npm_only_when_npm_installed_it() {
        let mut info = Info {
            program: Some(PathBuf::from(r"C:\Users\me\AppData\Roaming\npm\codex.cmd")),
            ..Info::default()
        };
        assert_eq!(
            update_command(AgentKind::Codex, &info).unwrap().join(" "),
            "npm install -g @openai/codex@latest"
        );
        info.program = Some(PathBuf::from(r"C:\Programs\OpenAI\Codex\bin\codex.exe"));
        assert_eq!(update_command(AgentKind::Codex, &info), None);
        assert_eq!(
            update_command(AgentKind::Claude, &info).unwrap().join(" "),
            "claude update"
        );
        info.program = None;
        assert_eq!(update_command(AgentKind::Claude, &info), None);
        // The copy the Claude app keeps updates with the app.
        info.program = Some(PathBuf::from(
            "/Users/me/Library/Application Support/Claude/claude-code/2.1.345/abc/claude.app/Contents/MacOS/claude",
        ));
        assert_eq!(update_command(AgentKind::Claude, &info), None);
    }
}
