//! The shared agent setup: one `AGENTS.md` and one folder of skills in
//! `~/.agents`, which every agent reads through links made by the setup's
//! own script (`setup.ps1` on Windows, `setup.sh` on macOS). What its
//! panel shows: whether each link the script makes is in place, where each
//! shared skill came from, and whether the folder's git repo is in step
//! with its remote. Also runs the script, which puts broken links back.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::agent_info::{find_program, run};

/// The instruction files the script links to `AGENTS.md`, below the home
/// folder, besides each Claude Code profile's `CLAUDE.md`.
const INSTRUCTION_LINKS: [(&str, &str); 4] = [
    ("Codex", ".codex/AGENTS.md"),
    ("Gemini CLI, Antigravity", ".gemini/GEMINI.md"),
    ("opencode", ".config/opencode/AGENTS.md"),
    ("Cursor", ".cursor/rules/shared-agents.mdc"),
];

/// Antigravity's skills folder, which the script links to the shared one.
const ANTIGRAVITY_SKILLS: &str = ".gemini/config/skills";

/// The shared setup as it is on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    /// `~/.agents`.
    pub root: PathBuf,
    pub home: PathBuf,
    /// `AGENTS.md`, and its text when it is there.
    pub instructions: PathBuf,
    pub text: Option<String>,
    /// Each agent's instruction file: the Claude Code profiles first.
    pub links: Vec<Link>,
    /// Antigravity's skills folder.
    pub skills_link: Link,
    pub skills: Vec<SharedSkill>,
    pub profiles: Vec<Profile>,
    /// `LOCAL.md`, the notes that stay on this computer, with its text.
    pub local: Option<(PathBuf, String)>,
    /// The script that makes the links, when it is there.
    pub script: Option<PathBuf>,
    pub git: GitState,
}

/// A place the script puts a link, and what is there now.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// Whose it is: an agent, or a skill's name.
    pub who: String,
    pub path: PathBuf,
    pub state: LinkState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    /// A link to the shared file or folder.
    Linked,
    /// A link to somewhere else.
    Elsewhere(PathBuf),
    /// A link to something that is gone.
    Broken(PathBuf),
    /// A real file or folder, so this agent no longer shares the setup.
    Copy,
    /// Nothing there.
    Missing,
}

impl LinkState {
    pub fn is_ok(&self) -> bool {
        *self == LinkState::Linked
    }
}

/// A Claude Code profile: Claude Code reads only its own skills folder, so
/// the script links each shared skill into it.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub dir: PathBuf,
    /// A link per shared skill, then any link to a shared skill that is gone.
    pub skills: Vec<Link>,
}

/// A skill in `~/.agents/skills`.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedSkill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    /// Where `npx skills` installed it from, when it did.
    pub installed: Option<Installed>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    /// Such as `owner/repo`.
    pub source: String,
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GitState {
    NotARepo,
    Failed(String),
    Repo(Git),
}

/// Where the git repo stands against its remote.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Git {
    pub branch: Option<String>,
    /// The branch it follows on the remote, such as `origin/main`.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Changed files that are not committed, as `git status --short` shows
    /// them.
    pub changed: Vec<String>,
    /// The last commit: its short hash and summary.
    pub last: Option<String>,
    /// Why asking the remote for news failed, when it did.
    pub fetch_error: Option<String>,
}

impl Setup {
    /// How many links are not in place.
    pub fn problems(&self) -> usize {
        let links = self.links.iter().chain([&self.skills_link]);
        let skills = self.profiles.iter().flat_map(|p| &p.skills);
        links.chain(skills).filter(|l| !l.state.is_ok()).count()
    }

    /// `path` from the home folder, as `~/.claude/CLAUDE.md`.
    pub fn short(&self, path: &Path) -> String {
        short(path, &self.home)
    }
}

/// `path` from `home`, as `~/.claude/CLAUDE.md`, else the whole path.
pub fn short(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => {
            let rest = rest.to_string_lossy().replace('\\', "/");
            if rest.is_empty() {
                "~".into()
            } else {
                format!("~/{rest}")
            }
        }
        Err(_) => path.display().to_string(),
    }
}

/// Reads the shared setup. With `fetch`, it first asks the remote for
/// news, which uses the network. Runs git: call it off the UI thread.
/// `None` when there is no `~/.agents`.
pub fn read(fetch: bool) -> Option<Setup> {
    let home = dirs::home_dir()?;
    let mut setup = read_files(&home)?;
    setup.git = git_state(&setup.root, fetch);
    Some(setup)
}

/// The files part of [`read`], below `home`, without git.
pub fn read_files(home: &Path) -> Option<Setup> {
    let root = home.join(".agents");
    if !root.is_dir() {
        return None;
    }
    let instructions = root.join("AGENTS.md");
    let skills_dir = root.join("skills");
    let skills = shared_skills(&root);

    let profiles: Vec<Profile> = claude_profiles(home)
        .into_iter()
        .map(|dir| {
            let mut links: Vec<Link> = skills
                .iter()
                .map(|s| {
                    let path = dir.join("skills").join(&s.name);
                    let state = link_state(&path, &s.path);
                    Link {
                        who: s.name.clone(),
                        path,
                        state,
                    }
                })
                .collect();
            links.extend(gone_skills(&dir.join("skills"), &skills_dir));
            Profile { dir, skills: links }
        })
        .collect();

    let mut links: Vec<Link> = profiles
        .iter()
        .map(|p| {
            let path = p.dir.join("CLAUDE.md");
            let name = p.dir.file_name().unwrap_or_default().to_string_lossy();
            let who = match name.strip_prefix(".claude-") {
                Some(profile) => format!("Claude Code ({profile})"),
                None => "Claude Code".into(),
            };
            let state = link_state(&path, &instructions);
            Link { who, path, state }
        })
        .collect();
    links.extend(INSTRUCTION_LINKS.iter().map(|(who, rel)| {
        let path = home.join(rel);
        let state = link_state(&path, &instructions);
        Link {
            who: (*who).into(),
            path,
            state,
        }
    }));
    let path = home.join(ANTIGRAVITY_SKILLS);
    let skills_link = Link {
        who: "Antigravity".into(),
        state: link_state(&path, &skills_dir),
        path,
    };

    let local = root.join("LOCAL.md");
    let local = std::fs::read_to_string(&local).ok().map(|t| (local, t));
    let script = Some(root.join(os::SCRIPT)).filter(|p| p.is_file());
    Some(Setup {
        text: std::fs::read_to_string(&instructions).ok(),
        root,
        home: home.to_path_buf(),
        instructions,
        links,
        skills_link,
        skills,
        profiles,
        local,
        script,
        git: GitState::NotARepo,
    })
}

/// What is at `path`, where a link to `target` belongs.
pub fn link_state(path: &Path, target: &Path) -> LinkState {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return LinkState::Missing;
    };
    if !meta.file_type().is_symlink() {
        return LinkState::Copy;
    }
    let to = link_target(path).unwrap_or_default();
    let (real, wanted) = (follow(path), follow(target));
    if !real.exists() {
        LinkState::Broken(to)
    } else if same(&real, &wanted) {
        LinkState::Linked
    } else {
        LinkState::Elsewhere(to)
    }
}

/// Whether two paths name the same place, ignoring case on Windows and
/// `.` and `..` parts, without asking the system to follow links.
pub fn same(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

/// Where the link at `path` points, when it is a link (a symlink, or a
/// junction on Windows). A relative target is taken from the link's
/// folder.
pub fn link_target(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    let to = std::fs::read_link(path).ok()?;
    let to = path.parent().map_or(to.clone(), |dir| dir.join(&to));
    Some(plain(&to))
}

/// Where a link finally points, followed here rather than by the system:
/// on Windows a process can be barred from following links made without
/// administrator rights ("untrusted mount point", os error 448), which is
/// how the shared setup's links are made. A path that is not a link comes
/// back as it is.
pub fn follow(path: &Path) -> PathBuf {
    let mut path = path.to_path_buf();
    for _ in 0..8 {
        match link_target(&path) {
            Some(to) => path = to,
            None => break,
        }
    }
    path
}

/// A path without Windows' `\\?\` prefix, which junctions report, and with
/// `.` and `..` worked out, as Windows does, so a relative link's target
/// reads as `D:\app\.agents\skills`, not `D:\app\.claude\..\.agents\skills`.
fn plain(path: &Path) -> PathBuf {
    use std::path::Component;
    let text = path.to_string_lossy();
    let path = text.strip_prefix(r"\\?\").map_or(path, Path::new);
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(part);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether `path` is inside `dir`, ignoring case on Windows.
fn is_inside(path: &Path, dir: &Path) -> bool {
    norm(path).starts_with(&(norm(dir) + "/"))
}

/// A path as text to compare: `/` between parts, `.` and `..` worked out,
/// and in lower case on Windows.
fn norm(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop();
            }
            other => parts.push(other.as_os_str().to_string_lossy().replace('\\', "")),
        }
    }
    let text = parts.join("/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// `~/.claude`, and every `~/.claude-<name>` that a Claude Code profile
/// uses (it has a `.claude.json`): where the script links `CLAUDE.md` and
/// the skills.
fn claude_profiles(home: &Path) -> Vec<PathBuf> {
    let mut found = vec![home.join(".claude")];
    let Ok(entries) = std::fs::read_dir(home) else {
        return found;
    };
    let mut more: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".claude-"))
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join(".claude.json").is_file())
        .collect();
    more.sort();
    found.extend(more);
    found
}

/// The skills in `~/.agents/skills`: each folder with a `SKILL.md`, as the
/// script finds them, with where `npx skills` installed each from.
fn shared_skills(root: &Path) -> Vec<SharedSkill> {
    let lock = std::fs::read_to_string(root.join(".skill-lock.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let Ok(entries) = std::fs::read_dir(root.join("skills")) else {
        return Vec::new();
    };
    let mut skills: Vec<SharedSkill> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .filter(|p| p.join("SKILL.md").is_file())
        .map(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let text = std::fs::read_to_string(path.join("SKILL.md")).unwrap_or_default();
            let entry = lock.as_ref().and_then(|l| l.get("skills")?.get(&*name));
            let installed = entry.and_then(|e| {
                Some(Installed {
                    source: e.get("source")?.as_str()?.to_string(),
                    commit: e
                        .get("commit")
                        .and_then(|c| c.as_str())
                        .map(|c| c.chars().take(7).collect()),
                })
            });
            SharedSkill {
                name: name.into_owned(),
                description: crate::agent_info::front_matter(&text).1.unwrap_or_default(),
                path,
                installed,
            }
        })
        .collect();
    skills.sort_by_key(|s| s.name.to_lowercase());
    skills
}

/// Links in a profile's skills folder to shared skills that are gone. The
/// script removes them.
fn gone_skills(dir: &Path, shared: &Path) -> Vec<Link> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut gone: Vec<Link> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let to = link_target(&path)?;
            (is_inside(&to, shared) && !to.exists()).then(|| Link {
                who: e.file_name().to_string_lossy().into_owned(),
                path,
                state: LinkState::Broken(to),
            })
        })
        .collect();
    gone.sort_by(|a, b| a.who.cmp(&b.who));
    gone
}

/// Where `root`'s git repo stands. With `fetch`, it first asks the remote
/// for news, so ahead and behind are current.
pub fn git_state(root: &Path, fetch: bool) -> GitState {
    if !root.join(".git").exists() {
        return GitState::NotARepo;
    }
    let Some(git) = find_program("git") else {
        return GitState::Failed("git is not on the PATH".into());
    };
    let dir = root.to_string_lossy().into_owned();
    let fetch_error = fetch
        .then(|| {
            // Never wait for a password: there is no one to type it.
            let args = [
                "-c",
                "credential.interactive=never",
                "-C",
                &dir,
                "fetch",
                "--quiet",
            ];
            run(&git, &args, Duration::from_secs(30))
                .err()
                .map(|e| format!("{e:#}"))
        })
        .flatten();
    let status = match run(
        &git,
        &["-C", &dir, "status", "--porcelain=v1", "--branch"],
        Duration::from_secs(20),
    ) {
        Ok(text) => text,
        Err(err) => return GitState::Failed(format!("{err:#}")),
    };
    let mut state = parse_status(&status);
    state.last = run(
        &git,
        &["-C", &dir, "log", "-1", "--format=%h %s"],
        Duration::from_secs(20),
    )
    .ok()
    .map(|t| t.trim().to_string())
    .filter(|t| !t.is_empty());
    state.fetch_error = fetch_error;
    GitState::Repo(state)
}

/// The branch line and changed files of `git status --porcelain=v1
/// --branch`.
fn parse_status(text: &str) -> Git {
    let mut git = Git::default();
    for line in text.lines() {
        let Some(head) = line.strip_prefix("## ") else {
            if !line.trim().is_empty() {
                git.changed.push(line.to_string());
            }
            continue;
        };
        if let Some(name) = head.strip_prefix("No commits yet on ") {
            git.branch = Some(name.trim().to_string());
            continue;
        }
        let (names, counts) = match head.split_once(" [") {
            Some((names, counts)) => (names, counts.trim_end_matches(']')),
            None => (head, ""),
        };
        match names.split_once("...") {
            Some((branch, upstream)) => {
                git.branch = Some(branch.to_string());
                git.upstream = Some(upstream.to_string());
            }
            None => git.branch = Some(names.trim().to_string()),
        }
        for part in counts.split(", ") {
            if let Some(n) = part.strip_prefix("ahead ") {
                git.ahead = n.parse().unwrap_or(0);
            } else if let Some(n) = part.strip_prefix("behind ") {
                git.behind = n.parse().unwrap_or(0);
            }
        }
    }
    git
}

/// The command that runs the setup script, as it would be typed.
pub fn setup_command(script: &Path) -> Vec<String> {
    os::command(script)
}

/// Runs the setup script and returns what it wrote. Changes links in each
/// agent's folder: call it only when the user asks, off the UI thread.
pub fn run_setup(command: &[String]) -> Result<String> {
    let (name, args) = command.split_first().context("no setup command")?;
    let program = find_program(name).with_context(|| format!("finding {name} on the PATH"))?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run(&program, &args, Duration::from_secs(120))
        .with_context(|| format!("running {}", command.join(" ")))?;
    Ok(out.trim().to_string())
}

#[cfg(windows)]
mod os {
    use std::path::Path;

    pub const SCRIPT: &str = "setup.ps1";

    pub fn command(script: &Path) -> Vec<String> {
        [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([script.display().to_string()])
        .collect()
    }
}

#[cfg(not(windows))]
mod os {
    use std::path::Path;

    pub const SCRIPT: &str = "setup.sh";

    pub fn command(script: &Path) -> Vec<String> {
        vec!["bash".into(), script.display().to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(windows)]
    fn link(target: &Path, path: &Path) {
        if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, path).unwrap();
        } else {
            std::os::windows::fs::symlink_file(target, path).unwrap();
        }
    }

    #[cfg(unix)]
    fn link(target: &Path, path: &Path) {
        std::os::unix::fs::symlink(target, path).unwrap();
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A home with `~/.agents`, one shared skill, and an extra Claude
    /// profile.
    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        write(&h.join(".agents/AGENTS.md"), "# Shared\n");
        write(
            &h.join(".agents/skills/backlog/SKILL.md"),
            "---\nname: backlog\ndescription: 'My backlog'\n---\n",
        );
        write(
            &h.join(".agents/.skill-lock.json"),
            r#"{"skills":{"backlog":{"source":"me/backlog","commit":"4800c65751624b"}}}"#,
        );
        write(&h.join(".claude-sb/.claude.json"), "{}");
        fs::create_dir_all(h.join(".claude/skills")).unwrap();
        fs::create_dir_all(h.join(".claude-sb/skills")).unwrap();
        fs::create_dir_all(h.join(".claude-old")).unwrap();
        home
    }

    #[test]
    fn no_agents_folder_means_no_shared_setup() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read_files(home.path()), None);
    }

    #[test]
    fn each_place_the_script_links_is_checked() {
        let home = home();
        let h = home.path();
        let shared = h.join(".agents/AGENTS.md");
        fs::create_dir_all(h.join(".codex")).unwrap();
        link(&shared, &h.join(".codex/AGENTS.md"));
        write(&h.join(".claude/CLAUDE.md"), "my own copy");
        write(&h.join("other.md"), "elsewhere");
        fs::create_dir_all(h.join(".gemini")).unwrap();
        link(&h.join("other.md"), &h.join(".gemini/GEMINI.md"));

        let setup = read_files(h).unwrap();
        let states: Vec<(&str, &LinkState)> = setup
            .links
            .iter()
            .map(|l| (l.who.as_str(), &l.state))
            .collect();
        assert_eq!(states[0], ("Claude Code", &LinkState::Copy));
        assert_eq!(states[1], ("Claude Code (sb)", &LinkState::Missing));
        assert_eq!(states[2], ("Codex", &LinkState::Linked));
        assert!(matches!(states[3].1, LinkState::Elsewhere(p) if p.ends_with("other.md")));
        assert_eq!(
            setup.links.len(),
            6,
            "the profile without .claude.json is left out"
        );
        assert_eq!(setup.short(&setup.links[2].path), "~/.codex/AGENTS.md");
    }

    #[test]
    fn shared_skills_say_where_they_were_installed_from() {
        let home = home();
        let setup = read_files(home.path()).unwrap();
        assert_eq!(setup.skills.len(), 1);
        let skill = &setup.skills[0];
        assert_eq!(skill.name, "backlog");
        assert_eq!(skill.description, "My backlog");
        assert_eq!(
            skill.installed,
            Some(Installed {
                source: "me/backlog".into(),
                commit: Some("4800c65".into())
            })
        );
    }

    #[test]
    fn profile_skill_links_and_links_to_gone_skills_are_found() {
        let home = home();
        let h = home.path();
        let skill = h.join(".agents/skills/backlog");
        link(&skill, &h.join(".claude/skills/backlog"));
        fs::create_dir_all(h.join(".agents/skills/old")).unwrap();
        link(
            &h.join(".agents/skills/old"),
            &h.join(".claude-sb/skills/old"),
        );
        fs::remove_dir(h.join(".agents/skills/old")).unwrap();

        let setup = read_files(h).unwrap();
        let main = &setup.profiles[0];
        assert_eq!(main.skills.len(), 1);
        assert_eq!(main.skills[0].state, LinkState::Linked);
        let sb = &setup.profiles[1];
        let names: Vec<&str> = sb.skills.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(names, ["backlog", "old"]);
        assert_eq!(sb.skills[0].state, LinkState::Missing);
        assert!(matches!(&sb.skills[1].state, LinkState::Broken(p) if p.ends_with("old")));
        // No instruction links and no Antigravity folder yet, and two
        // wrong skill links in the second profile.
        assert_eq!(setup.problems(), 6 + 1 + 2);
    }

    #[test]
    fn a_relative_link_is_taken_from_its_folder() {
        let home = home();
        let h = home.path();
        fs::create_dir_all(h.join(".codex")).unwrap();
        link(
            Path::new("../.agents/AGENTS.md"),
            &h.join(".codex/AGENTS.md"),
        );
        let setup = read_files(h).unwrap();
        assert_eq!(setup.links[2].state, LinkState::Linked);
    }

    #[test]
    fn git_status_lines_give_the_branch_and_how_far_apart() {
        let git = parse_status("## main...origin/main [ahead 1, behind 2]\n M AGENTS.md\n?? x\n");
        assert_eq!(git.branch.as_deref(), Some("main"));
        assert_eq!(git.upstream.as_deref(), Some("origin/main"));
        assert_eq!((git.ahead, git.behind), (1, 2));
        assert_eq!(git.changed, [" M AGENTS.md", "?? x"]);
        let git = parse_status("## main\n");
        assert_eq!(git.upstream, None);
        let git = parse_status("## No commits yet on main\n");
        assert_eq!(git.branch.as_deref(), Some("main"));
    }

    #[test]
    fn paths_below_home_are_shortened() {
        let home = Path::new("/home/me");
        assert_eq!(short(Path::new("/home/me/.agents"), home), "~/.agents");
        assert_eq!(short(Path::new("/elsewhere/x"), home), "/elsewhere/x");
    }
}
