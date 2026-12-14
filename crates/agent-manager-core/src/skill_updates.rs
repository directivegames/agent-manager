//! Skills installed with the `skills` command-line tool (`npx skills add`),
//! whether they have an update, and updating them.
//!
//! The tool records what it installed in a lock file: `skills-lock.json` in
//! a project, `~/.agents/.skill-lock.json` for the user's own skills. The
//! check and the update run the tool itself, which asks GitHub: both need
//! Node.js and the network, and take a while, so run them off the UI thread.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result};

use crate::agent_info::{find_program, run_in};
use crate::shared::follow;

/// How long a check may take. It fetches each source the skills came from.
const CHECK_TIME: Duration = Duration::from_secs(300);
/// How long an update may take.
const UPDATE_TIME: Duration = Duration::from_secs(600);

/// A lock file of installed skills, and the folder the tool runs in for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    /// The lock file.
    pub file: PathBuf,
    /// Where the tool runs: the project's folder, or the home folder.
    pub root: PathBuf,
    /// Whether these are the user's own skills (`-g`) rather than a
    /// project's (`-p`).
    pub global: bool,
    /// Where each installed skill came from, such as `owner/repo`, by name.
    pub sources: BTreeMap<String, String>,
}

/// What a check found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Check {
    /// Skills with a newer version at their source.
    pub updates: BTreeSet<String>,
    /// Skills changed here since they were installed. Updating one replaces
    /// the changes.
    pub edited: BTreeSet<String>,
    /// Sources that could not be checked, such as a repo that is gone.
    pub failed: BTreeSet<String>,
}

/// The lock file that lists the skills in `dir`, when the tool installed
/// any there. `dir` may be a link, such as `.claude/skills` pointing to
/// `.agents/skills`.
pub fn lock_for(dir: &Path) -> Option<Lock> {
    lock_in(dir, &dirs::home_dir()?)
}

pub(crate) fn lock_in(dir: &Path, home: &Path) -> Option<Lock> {
    let real = follow(dir);
    let real = real.canonicalize().unwrap_or(real);
    let agents = home.join(".agents");
    let agents = agents.canonicalize().unwrap_or(agents);
    if real.file_name()? != "skills" {
        return None;
    }
    let parent = real.parent()?;
    let (file, root, global) = if parent == agents {
        // The tool keeps it elsewhere when XDG_STATE_HOME is set.
        let file = match std::env::var_os("XDG_STATE_HOME") {
            Some(state) => PathBuf::from(state).join("skills").join(".skill-lock.json"),
            None => home.join(".agents").join(".skill-lock.json"),
        };
        (file, home.to_path_buf(), true)
    } else if parent.file_name()? == ".agents" {
        let root = parent.parent()?.to_path_buf();
        (root.join("skills-lock.json"), root, false)
    } else {
        return None;
    };
    let text = std::fs::read_to_string(&file).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let sources: BTreeMap<String, String> = json["skills"]
        .as_object()?
        .iter()
        .map(|(name, entry)| {
            let source = entry["source"].as_str().unwrap_or_default().to_string();
            (name.clone(), source)
        })
        .collect();
    (!sources.is_empty()).then_some(Lock {
        file,
        root,
        global,
        sources,
    })
}

/// The command that checks for updates, as it would be typed.
pub fn check_command(lock: &Lock) -> Vec<String> {
    command(lock, "check", &[])
}

/// The command that updates the named skills, as it would be typed.
pub fn update_command(lock: &Lock, names: &[String]) -> Vec<String> {
    command(lock, "update", names)
}

fn command(lock: &Lock, verb: &str, names: &[String]) -> Vec<String> {
    let scope = if lock.global { "-g" } else { "-p" };
    let mut command: Vec<String> = ["npx", "-y", "skills", verb, scope]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if verb == "update" {
        command.push("-y".into());
    }
    command.extend(names.iter().cloned());
    command
}

/// Asks the tool which skills have an update. Takes up to a few minutes.
pub fn check(lock: &Lock) -> Result<Check> {
    let (_, text) = run_tool(lock, &check_command(lock), CHECK_TIME)?;
    Ok(parse_check(&text))
}

/// Updates the named skills, and returns whether it worked and what the
/// tool wrote. Takes up to a few minutes.
pub fn update(lock: &Lock, names: &[String]) -> Result<(bool, String)> {
    run_tool(lock, &update_command(lock, names), UPDATE_TIME)
}

fn run_tool(lock: &Lock, command: &[String], timeout: Duration) -> Result<(bool, String)> {
    let npx = find_program("npx")
        .context("npx is not on the PATH. Install Node.js to check and update skills")?;
    let args: Vec<&str> = command[1..].iter().map(String::as_str).collect();
    let env = [("DO_NOT_TRACK", "1"), ("NO_COLOR", "1")];
    let (ok, text) = run_in(&npx, &args, &lock.root, &env, timeout)
        .with_context(|| format!("running {} in {}", command.join(" "), lock.root.display()))?;
    Ok((ok, plain(&text)))
}

/// Reads what `skills check` wrote: a line for each skill with an update,
/// each skill changed here, and each source it could not reach.
fn parse_check(text: &str) -> Check {
    let mut check = Check::default();
    for line in plain(text).lines() {
        let line = line.trim();
        if let Some(name) = line
            .strip_prefix("↑ ")
            .and_then(|l| l.strip_suffix(" has an update"))
        {
            check.updates.insert(name.to_string());
        } else if let Some(name) = line
            .strip_prefix("✎ ")
            .and_then(|l| l.strip_suffix(" has local changes"))
        {
            check.edited.insert(name.to_string());
        } else if let Some(source) = line.strip_prefix("✗ Failed to check skills from ") {
            let source = source.split(": ").next().unwrap_or(source);
            check.failed.insert(source.trim().to_string());
        }
    }
    check
}

/// The text without terminal colour codes.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // ESC [ ... a letter
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    const LOCK: &str = r#"{"version": 1, "skills": {
        "archify": {"source": "tt-a1i/archify", "sourceType": "github"},
        "grill-me": {"source": "mattpocock/skills", "sourceType": "github"}
    }}"#;

    #[test]
    fn a_project_lock_lists_where_each_skill_came_from() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("work").join("game");
        std::fs::create_dir_all(project.join(".agents").join("skills")).unwrap();
        write(&project.join("skills-lock.json"), LOCK);

        let lock = lock_in(&project.join(".agents").join("skills"), home.path()).unwrap();
        assert!(!lock.global);
        assert_eq!(
            lock.root.canonicalize().unwrap(),
            project.canonicalize().unwrap()
        );
        assert_eq!(lock.sources["archify"], "tt-a1i/archify");
        assert_eq!(lock.sources.len(), 2);
    }

    #[test]
    fn the_users_own_skills_use_the_lock_in_agents() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".agents").join("skills")).unwrap();
        write(&home.path().join(".agents").join(".skill-lock.json"), LOCK);

        let lock = lock_in(&home.path().join(".agents").join("skills"), home.path());
        if std::env::var_os("XDG_STATE_HOME").is_none() {
            let lock = lock.unwrap();
            assert!(lock.global);
            assert_eq!(lock.root, home.path());
        }
    }

    #[test]
    fn a_folder_without_a_lock_has_none() {
        let home = tempfile::tempdir().unwrap();
        let skills = home.path().join("game").join(".agents").join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        assert_eq!(lock_in(&skills, home.path()), None);
        let other = home.path().join("game").join("skills");
        std::fs::create_dir_all(&other).unwrap();
        write(&home.path().join("skills-lock.json"), LOCK);
        assert_eq!(lock_in(&other, home.path()), None);
    }

    #[test]
    fn a_check_reads_updates_edits_and_failures() {
        let text = "Checking for skill updates…\n\n\
            \u{1b}[38;5;145m↑ archify has an update\u{1b}[0m\n\
            ↑ grill-me has an update\n  Repository changes: https://github.com/x/y/compare/a..b\n\
            ✎ archify has local changes\n\
            \u{1b}[38;5;102m  ✗ Failed to check skills from gone/repo\u{1b}[0m\n\
            1 new skill available from tt-a1i/archify: archify-pr\n";
        let check = parse_check(text);
        assert_eq!(
            check.updates,
            ["archify", "grill-me"].map(String::from).into()
        );
        assert_eq!(check.edited, ["archify"].map(String::from).into());
        assert_eq!(check.failed, ["gone/repo"].map(String::from).into());
    }

    #[test]
    fn commands_name_the_scope_and_the_skills() {
        let lock = Lock {
            file: PathBuf::from("skills-lock.json"),
            root: PathBuf::from("."),
            global: false,
            sources: BTreeMap::new(),
        };
        assert_eq!(check_command(&lock).join(" "), "npx -y skills check -p");
        assert_eq!(
            update_command(&lock, &["a".into(), "b".into()]).join(" "),
            "npx -y skills update -p -y a b"
        );
    }
}
