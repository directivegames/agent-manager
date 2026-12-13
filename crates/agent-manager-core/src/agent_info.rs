//! What an agent row shows: the agent's own setup on this computer. Its
//! user-wide instructions, its skills, its memory, and its version, with a
//! check for a newer one and the agent's own command to update. And what a
//! project folder's row shows: the project's own skills and memory files.
//!
//! Each agent keeps these in its own place: Claude Code in `~/.claude`,
//! Codex in `~/.codex` (and skills in `~/.agents`), Gemini CLI and
//! Antigravity in `~/.gemini`, Cursor in `~/.cursor`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};

use crate::sessions::AgentKind;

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
    pub skills: Vec<Skill>,
    /// User-wide memory: places that hold notes, most notes first.
    pub memory: Vec<Place>,
    /// Where the agent keeps memory when it is not user-wide.
    pub memory_elsewhere: Option<&'static str>,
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
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// The skill's `SKILL.md`.
    pub path: PathBuf,
}

/// A place that holds memory notes.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub notes: usize,
}

impl Info {
    pub fn notes(&self) -> usize {
        self.memory.iter().map(|p| p.notes).sum()
    }
}

/// Reads an agent's setup: files, and the version its program reports.
/// Runs a program: call it off the UI thread.
pub fn read(agent: AgentKind) -> Info {
    let Some(home) = dirs::home_dir() else {
        return Info::default();
    };
    let mut info = read_files(agent, &home);
    info.program = program_name(agent).and_then(find_program);
    info.version = info.program.as_deref().and_then(|program| {
        let out = run(program, &["--version"], Duration::from_secs(20)).ok()?;
        parse_version(&out)
    });
    info
}

/// The files part of [`read`], below `home`.
pub fn read_files(agent: AgentKind, home: &Path) -> Info {
    let mut info = Info::default();
    match agent {
        AgentKind::Claude => {
            let claude = home.join(".claude");
            info.instructions = with_imports(&claude.join("CLAUDE.md"), home);
            info.skills = skills(&[claude.join("skills")]);
            info.memory_elsewhere =
                Some("Claude Code keeps memory per project: pick a folder to see it.");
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
            info.skills = skills(&[codex.join("skills"), home.join(".agents").join("skills")]);
            let memories = codex.join("memories");
            let notes = count_files(&memories, "md", 2);
            if notes > 0 {
                info.memory.push(Place {
                    label: "Memories".into(),
                    path: memories,
                    notes,
                });
            }
        }
        AgentKind::Gemini => {
            let gemini = home.join(".gemini");
            let file = gemini.join("GEMINI.md");
            let note = note(&file);
            let notes = note.text.as_deref().map(gemini_memories).unwrap_or(0);
            if notes > 0 {
                info.memory.push(Place {
                    label: "Saved in GEMINI.md".into(),
                    path: file,
                    notes,
                });
            }
            info.instructions = vec![note];
            info.skills = skills(&[gemini.join("skills"), home.join(".agents").join("skills")]);
        }
        AgentKind::Antigravity => {
            let gemini = home.join(".gemini");
            info.instructions = vec![note(&gemini.join("GEMINI.md"))];
            let antigravity = gemini.join("antigravity");
            info.skills = skills(&[antigravity.join("skills")]);
            let knowledge = antigravity.join("knowledge");
            let notes = count_dirs(&knowledge);
            if notes > 0 {
                info.memory.push(Place {
                    label: "Knowledge items".into(),
                    path: knowledge,
                    notes,
                });
            }
        }
        AgentKind::Cursor => {
            info.elsewhere =
                Some("Cursor keeps its user rules and memories in its settings, not in files.");
            info.skills = skills(&[home.join(".cursor").join("skills")]);
        }
    }
    info
}

/// A project folder's own setup for one agent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Project {
    pub skills: Vec<Skill>,
    /// The folders the skills were looked for in.
    pub skill_dirs: Vec<PathBuf>,
    pub memory: Vec<MemoryFile>,
    /// Where the memory files are, for agents that keep memory per project.
    pub memory_dir: Option<PathBuf>,
    /// Where the agent keeps memory when it is not per project.
    pub memory_elsewhere: Option<&'static str>,
}

/// A memory note: one fact, with a name and a line on what it is.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryFile {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Reads a project's skills, and its memory files from `memory_dir` (for
/// Claude Code, the project's folder in `~/.claude/projects`, from
/// [`claude_memory_dir`]).
pub fn read_project(agent: AgentKind, folder: &Path, memory_dir: Option<&Path>) -> Project {
    let dirs: Vec<PathBuf> = match agent {
        AgentKind::Claude => vec![folder.join(".claude").join("skills")],
        AgentKind::Codex => vec![
            folder.join(".agents").join("skills"),
            folder.join(".codex").join("skills"),
        ],
        AgentKind::Gemini => vec![
            folder.join(".gemini").join("skills"),
            folder.join(".agents").join("skills"),
        ],
        AgentKind::Cursor => vec![folder.join(".cursor").join("skills")],
        AgentKind::Antigravity => vec![folder.join(".agent").join("skills")],
    };
    let mut project = Project {
        skills: skills(&dirs),
        skill_dirs: dirs,
        ..Project::default()
    };
    match (agent, memory_dir) {
        (AgentKind::Claude, Some(dir)) => {
            project.memory = memory_files(dir);
            project.memory_dir = Some(dir.to_path_buf());
        }
        (AgentKind::Claude, None) => {}
        (AgentKind::Codex, _) => {
            project.memory_elsewhere = Some("Codex keeps its memories for all projects together.")
        }
        (AgentKind::Gemini, _) => {
            project.memory_elsewhere = Some("Gemini CLI saves memories in ~/.gemini/GEMINI.md.")
        }
        (AgentKind::Antigravity, _) => {
            project.memory_elsewhere =
                Some("Antigravity keeps its knowledge items for all projects together.")
        }
        (AgentKind::Cursor, _) => {
            project.memory_elsewhere = Some("Cursor keeps its memories in its settings.")
        }
    }
    project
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

/// The notes in a memory folder, without its index (`MEMORY.md`), by name.
fn memory_files(dir: &Path) -> Vec<MemoryFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<MemoryFile> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|path| {
            path.extension().is_some_and(|x| x == "md")
                && !path
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("MEMORY.md"))
        })
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let (name, description) = front_matter(&text);
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            MemoryFile {
                name: name.unwrap_or(stem),
                description: description.unwrap_or_default(),
                path,
            }
        })
        .collect();
    files.sort_by_key(|f| f.name.to_lowercase());
    files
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
    let text = std::fs::read_to_string(path).ok().map(|mut text| {
        if text.len() > MAX_TEXT {
            let mut end = MAX_TEXT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("\n…");
        }
        text
    });
    Note {
        path: path.to_path_buf(),
        text,
    }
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

/// The skills in these folders: each `SKILL.md`, named by its front matter
/// or else by its folder.
fn skills(roots: &[PathBuf]) -> Vec<Skill> {
    let mut found = Vec::new();
    for root in roots {
        find_skills(root, SKILL_DEPTH, &mut found);
    }
    found.sort_by_key(|s: &Skill| s.name.to_lowercase());
    // The same skill can be there twice, such as two synced copies, which
    // may differ by a version.
    found.dedup_by(|a, b| a.name == b.name);
    found
}

fn find_skills(dir: &Path, depth: usize, found: &mut Vec<Skill>) {
    let file = dir.join("SKILL.md");
    if let Ok(text) = std::fs::read_to_string(&file) {
        let (name, description) = front_matter(&text);
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        found.push(Skill {
            name: name.unwrap_or(folder),
            description: description.unwrap_or_default(),
            path: file,
        });
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for dir in dirs {
        find_skills(&dir, depth - 1, found);
    }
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

/// The facts Gemini CLI saved with its memory tool: the list under
/// `## Gemini Added Memories`.
fn gemini_memories(text: &str) -> usize {
    let mut inside = false;
    let mut count = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            inside = line.trim_start_matches('#').trim() == "Gemini Added Memories";
        } else if inside && line.starts_with("- ") {
            count += 1;
        }
    }
    count
}

fn count_files(dir: &Path, extension: &str, depth: usize) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            let path = e.path();
            if path.is_dir() {
                if depth > 0 {
                    count_files(&path, extension, depth - 1)
                } else {
                    0
                }
            } else {
                usize::from(path.extension().is_some_and(|x| x == extension))
            }
        })
        .sum()
}

fn count_dirs(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .count()
        })
        .unwrap_or(0)
}

/// A program on the PATH. On Windows npm installs `.cmd` files, so those
/// count too.
fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|x| format!("{name}.{x}"))
            .collect()
    } else {
        vec![name.to_string()]
    };
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

/// Runs a program with no window and no input, and returns what it wrote.
/// Gives up after `timeout`, leaving the program to finish on its own.
fn run(program: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    let mut command = os::command(program);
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
    if !output.status.success() {
        let last = text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        bail!("{} failed: {}", program.display(), last.trim());
    }
    Ok(text)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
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
    fn claude_setup_follows_imports_and_counts_memory_notes() {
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
        let info = read_files(AgentKind::Claude, home);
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
        let names: Vec<_> = info.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["deep", "graphify"]);
        // Claude Code's memory is per project, not in the agent's panel.
        assert!(info.memory.is_empty());
        assert!(info.memory_elsewhere.is_some());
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
        let skills: Vec<_> = project.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(skills, ["release"]);
        let notes: Vec<_> = project
            .memory
            .iter()
            .map(|m| (m.name.as_str(), m.description.as_str()))
            .collect();
        assert_eq!(notes, [("likes-tea", "The user likes tea"), ("plain", "")]);

        let codex = read_project(AgentKind::Codex, &folder, None);
        assert!(codex.memory.is_empty());
        assert!(codex.memory_elsewhere.is_some());
    }

    #[test]
    fn gemini_memories_are_the_list_under_their_heading() {
        let text = "# Rules\n- not a memory\n## Gemini Added Memories\n- likes tea\n- uses Rust\n## Other\n- no";
        assert_eq!(gemini_memories(text), 2);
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
    }
}
