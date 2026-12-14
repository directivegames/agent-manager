//! Finding old sessions to clean up: those not changed for longer than an
//! age the user picks, in one agent, profile or folder of the tree, or in
//! all of them. A child session (subagent, fork, started, continued) is
//! never offered on its own: it goes with the session it came from, and the
//! whole family counts as old only when none of it changed lately.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::sessions::{AgentKind, SessionInfo};
use crate::tree::{NodeId, folder_key};

/// What the age is counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgeUnit {
    Days,
    Weeks,
    /// 30 days.
    Months,
}

impl AgeUnit {
    pub const ALL: [AgeUnit; 3] = [AgeUnit::Days, AgeUnit::Weeks, AgeUnit::Months];

    fn days(self) -> u64 {
        match self {
            AgeUnit::Days => 1,
            AgeUnit::Weeks => 7,
            AgeUnit::Months => 30,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AgeUnit::Days => "days",
            AgeUnit::Weeks => "weeks",
            AgeUnit::Months => "months",
        }
    }
}

/// How long a session must have gone unchanged to be cleaned up. Kept in
/// the settings, so the dialog opens with the age used last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinAge {
    pub count: u32,
    pub unit: AgeUnit,
}

impl Default for MinAge {
    fn default() -> Self {
        Self {
            count: 30,
            unit: AgeUnit::Days,
        }
    }
}

impl MinAge {
    /// The ages offered with one click.
    pub const PRESETS: [MinAge; 4] = [
        MinAge::new(1, AgeUnit::Weeks),
        MinAge::new(30, AgeUnit::Days),
        MinAge::new(3, AgeUnit::Months),
        MinAge::new(12, AgeUnit::Months),
    ];

    pub const fn new(count: u32, unit: AgeUnit) -> Self {
        Self { count, unit }
    }

    pub fn duration(self) -> Duration {
        Duration::from_secs(u64::from(self.count) * self.unit.days() * 86_400)
    }

    /// The age in words, singular when it is one: "1 week", "30 days".
    pub fn label(self) -> String {
        let unit = self.unit.label();
        if self.count == 1 {
            format!("1 {}", &unit[..unit.len() - 1])
        } else {
            format!("{} {unit}", self.count)
        }
    }
}

/// A session found old enough, with every session that came from it.
#[derive(Debug, Clone, PartialEq)]
pub struct Family {
    /// The top session, as an index into the sessions searched.
    pub root: usize,
    /// The root's children, their children and so on: removed with it.
    pub children: Vec<usize>,
    /// The latest change to any session of the family.
    pub last_change: SystemTime,
    /// The size of the family's transcripts, in bytes.
    pub size: u64,
}

impl Family {
    /// The root first, then its children.
    pub fn members(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(self.root).chain(self.children.iter().copied())
    }
}

/// The families in `scope` that have not changed for `min_age` by `now`,
/// oldest first. `scope` is a row of the tree: an agent, a profile or a
/// folder; `None` is every agent. Sessions in a loop of parents have no top
/// session and are never offered.
pub fn find(
    sessions: &[SessionInfo],
    scope: Option<&NodeId>,
    min_age: Duration,
    now: SystemTime,
) -> Vec<Family> {
    let index: HashMap<(AgentKind, &str), usize> = sessions
        .iter()
        .enumerate()
        .map(|(i, s)| ((s.agent, s.id.as_str()), i))
        .collect();
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for (i, s) in sessions.iter().enumerate() {
        match s
            .parent
            .as_ref()
            .and_then(|(id, _)| index.get(&(s.agent, id.as_str())))
        {
            Some(&p) if p != i => children.entry(p).or_default().push(i),
            _ => roots.push(i),
        }
    }

    let mut found: Vec<Family> = roots
        .into_iter()
        .filter(|&root| in_scope(&sessions[root], scope))
        .map(|root| {
            let mut seen = HashSet::from([root]);
            let mut family = Vec::new();
            let mut todo = vec![root];
            while let Some(i) = todo.pop() {
                for &child in children.get(&i).into_iter().flatten() {
                    if seen.insert(child) {
                        family.push(child);
                        todo.push(child);
                    }
                }
            }
            let members = || std::iter::once(root).chain(family.iter().copied());
            Family {
                root,
                last_change: members()
                    .map(|i| sessions[i].modified)
                    .max()
                    .unwrap_or(SystemTime::UNIX_EPOCH),
                size: members().map(|i| sessions[i].size).sum(),
                children: family,
            }
        })
        .filter(|f| now.duration_since(f.last_change).unwrap_or_default() >= min_age)
        .collect();
    found.sort_by_key(|f| f.last_change);
    found
}

/// Whether a top session sits under the tree row `scope`.
fn in_scope(session: &SessionInfo, scope: Option<&NodeId>) -> bool {
    match scope {
        None => true,
        Some(NodeId::Agent(agent)) => session.agent == *agent,
        Some(NodeId::Profile(agent, profile)) => {
            session.agent == *agent && session.profile == *profile
        }
        Some(NodeId::Folder(agent, profile, key)) => {
            session.agent == *agent
                && session.profile == *profile
                && folder_key(&session.project) == *key
        }
        Some(NodeId::Session(..) | NodeId::Shared) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::ChildKind;
    use crate::tree::SCRATCH;
    use std::path::PathBuf;

    const DAY: u64 = 86_400;

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 * DAY)
    }

    fn session(id: &str, project: &str, days_old: u64, parent: Option<&str>) -> SessionInfo {
        SessionInfo {
            agent: AgentKind::Claude,
            id: id.into(),
            path: PathBuf::from(format!("{id}.jsonl")),
            project: project.into(),
            title: format!("Title {id}"),
            modified: now() - Duration::from_secs(days_old * DAY),
            size: 100,
            parent: parent.map(|p| (p.to_string(), ChildKind::Subagent)),
            profile: None,
            account: None,
        }
    }

    fn ids(sessions: &[SessionInfo], found: &[Family]) -> Vec<String> {
        found.iter().map(|f| sessions[f.root].id.clone()).collect()
    }

    fn days(n: u64) -> Duration {
        Duration::from_secs(n * DAY)
    }

    #[test]
    fn only_sessions_older_than_the_age_are_found_oldest_first() {
        let sessions = vec![
            session("new", r"D:\a", 2, None),
            session("old", r"D:\a", 40, None),
            session("older", r"D:\a", 90, None),
        ];
        let found = find(&sessions, None, days(30), now());
        assert_eq!(ids(&sessions, &found), ["older", "old"]);
    }

    #[test]
    fn a_child_goes_with_its_parent_and_a_recent_child_keeps_it() {
        let sessions = vec![
            session("fresh-child", r"D:\a", 1, Some("busy")),
            session("busy", r"D:\a", 60, None),
            session("old-child", r"D:\b", 50, Some("idle")),
            session("idle", r"D:\a", 70, None),
        ];
        let found = find(&sessions, None, days(30), now());
        assert_eq!(ids(&sessions, &found), ["idle"]);
        assert_eq!(found[0].children, [2]);
        assert_eq!(found[0].size, 200);
        assert_eq!(found[0].last_change, sessions[2].modified);
    }

    #[test]
    fn the_scope_keeps_to_one_agent_profile_or_folder() {
        let scratch = r"C:\Users\me\AppData\Roaming\Claude\scratch-workspaces\x\y";
        let mut sessions = vec![
            session("a", r"D:\a", 40, None),
            session("b", r"D:\b", 40, None),
            session("s", scratch, 40, None),
            session("p", r"D:\a", 40, None),
            session("codex", r"D:\a", 40, None),
        ];
        sessions[3].profile = Some("work".into());
        sessions[4].agent = AgentKind::Codex;
        let pick = |scope: NodeId| ids(&sessions, &find(&sessions, Some(&scope), days(30), now()));
        let claude = AgentKind::Claude;
        assert_eq!(pick(NodeId::Agent(claude)), ["a", "b", "s", "p"]);
        assert_eq!(pick(NodeId::Profile(claude, None)), ["a", "b", "s"]);
        assert_eq!(pick(NodeId::Folder(claude, None, r"D:\a".into())), ["a"]);
        assert_eq!(pick(NodeId::Folder(claude, None, SCRATCH.into())), ["s"]);
        assert_eq!(find(&sessions, None, days(30), now()).len(), 5);
    }

    #[test]
    fn sessions_in_a_loop_of_parents_are_never_offered() {
        let sessions = vec![
            session("x", r"D:\a", 40, Some("y")),
            session("y", r"D:\a", 40, Some("x")),
        ];
        assert!(find(&sessions, None, days(30), now()).is_empty());
    }

    #[test]
    fn ages_turn_into_days_and_read_as_words() {
        assert_eq!(MinAge::new(2, AgeUnit::Weeks).duration(), days(14));
        assert_eq!(MinAge::new(3, AgeUnit::Months).duration(), days(90));
        assert_eq!(MinAge::new(1, AgeUnit::Weeks).label(), "1 week");
        assert_eq!(MinAge::default().label(), "30 days");
    }
}
