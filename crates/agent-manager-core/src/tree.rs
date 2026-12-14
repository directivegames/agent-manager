//! The session list as a tree: agent, then the folder the agent worked in,
//! then sessions, with each child session (subagent, fork, started,
//! continued) under the session it came from, even when it worked in
//! another folder. An agent with sessions from more than one profile (Claude
//! Code's `~/.claude` and `~/.claude-<name>`) has a level for each profile
//! above its folders. Also the rows the tree shows and how the keys move
//! through them, so the UI only draws.

use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use crate::sessions::{AgentKind, SessionInfo, matches};

/// A row of the tree, stable across scans so selection and folding stay.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeId {
    /// The shared agent setup in `~/.agents`.
    Shared,
    Agent(AgentKind),
    /// The agent and the profile's name, `None` for the agent's own folder.
    Profile(AgentKind, Option<String>),
    /// The agent, the profile, and the folder's key: its path, or
    /// [`SCRATCH`].
    Folder(AgentKind, Option<String>, String),
    /// The agent and the session's id.
    Session(AgentKind, String),
}

/// The key of the folder that holds every one-off folder an agent's app
/// (Claude, Codex) makes for a single session.
pub const SCRATCH: &str = "scratch";

/// What a row shows.
#[derive(Debug, Clone, PartialEq)]
pub enum RowKind {
    /// The shared agent setup, above the agents.
    Shared,
    Agent {
        agent: AgentKind,
        folders: usize,
    },
    /// One of an agent's profiles, when it has more than one.
    Profile {
        name: String,
        folders: usize,
        sessions: usize,
    },
    Folder {
        name: String,
        path: String,
        scratch: bool,
        sessions: usize,
    },
    /// `index` points into the sessions the tree was built from.
    Session {
        index: usize,
        children: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub depth: usize,
    pub kind: RowKind,
    pub expandable: bool,
    pub expanded: bool,
}

#[derive(Debug, Default)]
pub struct Tree {
    /// Whether the shared setup's row is shown.
    shared: bool,
    agents: Vec<AgentNode>,
}

/// What the shared setup's row matches in a search.
const SHARED_WORDS: &str = "shared setup ~/.agents";

#[derive(Debug)]
struct AgentNode {
    agent: AgentKind,
    /// The default profile first. Its rows show only when there is more
    /// than one.
    profiles: Vec<ProfileNode>,
    /// Whether the agent has sessions from more than one profile, so each
    /// profile gets a row.
    split: bool,
}

#[derive(Debug)]
struct ProfileNode {
    profile: Option<String>,
    folders: Vec<FolderNode>,
}

impl AgentNode {
    fn folders(&self) -> impl Iterator<Item = &FolderNode> {
        self.profiles.iter().flat_map(|p| &p.folders)
    }
}

/// What a profile's row says: its name, or `~/.claude` for the agent's own
/// folder.
pub fn profile_label(agent: AgentKind, profile: Option<&str>) -> String {
    match (profile, agent) {
        (Some(name), _) => name.to_string(),
        (None, AgentKind::Claude) => "~/.claude".into(),
        (None, _) => "Default".into(),
    }
}

#[derive(Debug)]
struct FolderNode {
    key: String,
    name: String,
    path: String,
    sessions: Vec<SessionNode>,
    count: usize,
    latest: SystemTime,
}

#[derive(Debug)]
struct SessionNode {
    index: usize,
    children: Vec<SessionNode>,
}

impl SessionNode {
    fn count(&self) -> usize {
        1 + self.children.iter().map(SessionNode::count).sum::<usize>()
    }

    fn latest(&self, sessions: &[SessionInfo]) -> SystemTime {
        self.children
            .iter()
            .map(|c| c.latest(sessions))
            .fold(sessions[self.index].modified, SystemTime::max)
    }
}

/// Whether `path` is a folder an agent's app made for one session: the
/// Claude app's scratch workspaces, or the dated folders the Codex app makes
/// in `Documents/Codex`.
pub fn is_scratch(path: &str) -> bool {
    let path = path.replace('\\', "/").to_lowercase();
    if path.contains("/claude/scratch-workspaces/") {
        return true;
    }
    path.split_once("/documents/codex/")
        .and_then(|(_, rest)| rest.split('/').next())
        .is_some_and(|day| {
            day.len() == 10
                && day.bytes().enumerate().all(|(i, b)| {
                    if i == 4 || i == 7 {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                })
        })
}

/// The key of the folder row a session with this project goes under: the
/// path, or [`SCRATCH`] for a folder an agent's app made for one session.
pub fn folder_key(project: &str) -> String {
    if is_scratch(project) {
        SCRATCH.to_string()
    } else {
        project.to_string()
    }
}

/// The last part of a path, for a folder's name.
pub fn folder_name(path: &str) -> &str {
    path.rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

impl Tree {
    /// The tree of `sessions` (newest first), keeping only the sessions
    /// that match `query` and the ones above them. `shared` puts the shared
    /// setup's row on top, when the search matches it too.
    pub fn build(sessions: &[SessionInfo], query: &str, shared: bool) -> Self {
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

        let mut seen = HashSet::new();
        let mut nodes: Vec<SessionNode> = Vec::new();
        for &root in &roots {
            if let Some(node) = grow(root, sessions, &children, query, &mut seen) {
                nodes.push(node);
            }
        }
        // Sessions in a loop of parents have no root: show them at the top.
        for i in 0..sessions.len() {
            if !seen.contains(&i)
                && let Some(node) = grow(i, sessions, &children, query, &mut seen)
            {
                nodes.push(node);
            }
        }

        // Decided from every session, not only the ones a search keeps, so
        // the tree keeps its shape while searching.
        let mut profiles: HashMap<AgentKind, HashSet<Option<&str>>> = HashMap::new();
        for s in sessions {
            profiles
                .entry(s.agent)
                .or_default()
                .insert(s.profile.as_deref());
        }

        let mut agents: Vec<AgentNode> = Vec::new();
        for node in nodes {
            let session = &sessions[node.index];
            let agent = match agents.iter().position(|a| a.agent == session.agent) {
                Some(a) => &mut agents[a],
                None => {
                    agents.push(AgentNode {
                        agent: session.agent,
                        profiles: Vec::new(),
                        split: profiles.get(&session.agent).is_some_and(|p| p.len() > 1),
                    });
                    agents.last_mut().unwrap()
                }
            };
            let profile = match agent
                .profiles
                .iter()
                .position(|p| p.profile == session.profile)
            {
                Some(p) => &mut agent.profiles[p],
                None => {
                    agent.profiles.push(ProfileNode {
                        profile: session.profile.clone(),
                        folders: Vec::new(),
                    });
                    agent.profiles.last_mut().unwrap()
                }
            };
            let scratch = is_scratch(&session.project);
            let key = folder_key(&session.project);
            let folder = match profile.folders.iter().position(|f| f.key == key) {
                Some(f) => &mut profile.folders[f],
                None => {
                    profile.folders.push(FolderNode {
                        name: if scratch {
                            "Scratch folders".into()
                        } else {
                            folder_name(&session.project).to_string()
                        },
                        path: if scratch {
                            format!(
                                "Folders the {} app made for one session",
                                session.agent.app_name()
                            )
                        } else {
                            session.project.clone()
                        },
                        key,
                        sessions: Vec::new(),
                        count: 0,
                        latest: SystemTime::UNIX_EPOCH,
                    });
                    profile.folders.last_mut().unwrap()
                }
            };
            folder.count += node.count();
            folder.latest = folder.latest.max(node.latest(sessions));
            folder.sessions.push(node);
        }
        // The default profile first, then by name. In each, scratch
        // folders first, then the folder used last.
        for agent in &mut agents {
            agent.profiles.sort_by(|a, b| {
                (a.profile.is_some(), &a.profile).cmp(&(b.profile.is_some(), &b.profile))
            });
            for profile in &mut agent.profiles {
                profile
                    .folders
                    .sort_by_key(|f| (f.key != SCRATCH, std::cmp::Reverse(f.latest)));
            }
        }
        agents.sort_by_key(|a| a.agent as u8);
        let shared = shared && SHARED_WORDS.contains(&query.to_lowercase());
        Self { shared, agents }
    }

    /// How many sessions the tree holds, children included.
    pub fn count(&self) -> usize {
        self.agents
            .iter()
            .flat_map(AgentNode::folders)
            .map(|f| f.count)
            .sum()
    }

    /// The rows on screen: everything under an expanded row, or under every
    /// row when `all` (while searching).
    pub fn rows(
        &self,
        sessions: &[SessionInfo],
        expanded: &HashSet<NodeId>,
        all: bool,
    ) -> Vec<Row> {
        let open = |id: &NodeId| all || expanded.contains(id);
        let mut rows = Vec::new();
        if self.shared {
            rows.push(Row {
                id: NodeId::Shared,
                parent: None,
                depth: 0,
                kind: RowKind::Shared,
                expandable: false,
                expanded: false,
            });
        }
        for agent in &self.agents {
            let id = NodeId::Agent(agent.agent);
            let is_open = open(&id);
            rows.push(Row {
                id: id.clone(),
                parent: None,
                depth: 0,
                kind: RowKind::Agent {
                    agent: agent.agent,
                    folders: agent.folders().count(),
                },
                expandable: true,
                expanded: is_open,
            });
            if !is_open {
                continue;
            }
            for profile in &agent.profiles {
                // With one profile, its folders sit right under the agent.
                let (parent, depth) = if agent.split {
                    let pid = NodeId::Profile(agent.agent, profile.profile.clone());
                    let p_open = open(&pid);
                    rows.push(Row {
                        id: pid.clone(),
                        parent: Some(id.clone()),
                        depth: 1,
                        kind: RowKind::Profile {
                            name: profile_label(agent.agent, profile.profile.as_deref()),
                            folders: profile.folders.len(),
                            sessions: profile.folders.iter().map(|f| f.count).sum(),
                        },
                        expandable: true,
                        expanded: p_open,
                    });
                    if !p_open {
                        continue;
                    }
                    (pid, 2)
                } else {
                    (id.clone(), 1)
                };
                for folder in &profile.folders {
                    let fid =
                        NodeId::Folder(agent.agent, profile.profile.clone(), folder.key.clone());
                    folder_rows(folder, sessions, fid, &parent, depth, &open, &mut rows);
                }
            }
        }
        rows
    }
}

/// A folder's row and, when it is open, its sessions'.
fn folder_rows(
    folder: &FolderNode,
    sessions: &[SessionInfo],
    id: NodeId,
    parent: &NodeId,
    depth: usize,
    open: &dyn Fn(&NodeId) -> bool,
    rows: &mut Vec<Row>,
) {
    let is_open = open(&id);
    rows.push(Row {
        id: id.clone(),
        parent: Some(parent.clone()),
        depth,
        kind: RowKind::Folder {
            name: folder.name.clone(),
            path: folder.path.clone(),
            scratch: folder.key == SCRATCH,
            sessions: folder.count,
        },
        expandable: true,
        expanded: is_open,
    });
    if is_open {
        for node in &folder.sessions {
            session_rows(node, sessions, &id, depth + 1, open, rows);
        }
    }
}

/// The node for `i` and the children that match, or `None` when neither it
/// nor any child matches `query`.
fn grow(
    i: usize,
    sessions: &[SessionInfo],
    children: &HashMap<usize, Vec<usize>>,
    query: &str,
    seen: &mut HashSet<usize>,
) -> Option<SessionNode> {
    if !seen.insert(i) {
        return None;
    }
    let kids: Vec<SessionNode> = children
        .get(&i)
        .into_iter()
        .flatten()
        .filter_map(|&c| grow(c, sessions, children, query, seen))
        .collect();
    (matches(&sessions[i], query) || !kids.is_empty()).then_some(SessionNode {
        index: i,
        children: kids,
    })
}

fn session_rows(
    node: &SessionNode,
    sessions: &[SessionInfo],
    parent: &NodeId,
    depth: usize,
    open: &dyn Fn(&NodeId) -> bool,
    rows: &mut Vec<Row>,
) {
    let session = &sessions[node.index];
    let id = NodeId::Session(session.agent, session.id.clone());
    let expandable = !node.children.is_empty();
    let is_open = expandable && open(&id);
    rows.push(Row {
        id: id.clone(),
        parent: Some(parent.clone()),
        depth,
        kind: RowKind::Session {
            index: node.index,
            children: node.children.len(),
        },
        expandable,
        expanded: is_open,
    });
    if is_open {
        for child in &node.children {
            session_rows(child, sessions, &id, depth + 1, open, rows);
        }
    }
}

/// A key press in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    First,
    Last,
    /// Fold the row, or go to its parent.
    Left,
    /// Unfold the row, or go into it.
    Right,
    Parent,
    Toggle,
}

/// What a key press does: the row to select, and a row to fold or unfold.
#[derive(Debug, Default, PartialEq)]
pub struct Step {
    pub select: Option<NodeId>,
    pub expand: Option<(NodeId, bool)>,
}

/// What `mv` does with `selected` among `rows`. With nothing selected, any
/// move selects the first row.
pub fn step(rows: &[Row], selected: Option<&NodeId>, mv: Move) -> Step {
    let Some(i) = selected.and_then(|id| rows.iter().position(|r| &r.id == id)) else {
        return Step {
            select: rows.first().map(|r| r.id.clone()),
            expand: None,
        };
    };
    let row = &rows[i];
    let select = |j: usize| Step {
        select: rows.get(j).map(|r| r.id.clone()),
        expand: None,
    };
    let fold = |open: bool| Step {
        select: None,
        expand: Some((row.id.clone(), open)),
    };
    let to_parent = || Step {
        select: row.parent.clone(),
        expand: None,
    };
    match mv {
        Move::Up => select(i.saturating_sub(1)),
        Move::Down => select((i + 1).min(rows.len() - 1)),
        Move::First => select(0),
        Move::Last => select(rows.len() - 1),
        Move::Left if row.expandable && row.expanded => fold(false),
        Move::Left | Move::Parent => to_parent(),
        Move::Right if row.expandable && !row.expanded => fold(true),
        Move::Right if row.expandable => select(i + 1),
        Move::Right => Step::default(),
        Move::Toggle if row.expandable => fold(!row.expanded),
        Move::Toggle => Step::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::ChildKind;
    use std::path::PathBuf;
    use std::time::Duration;

    fn session(
        id: &str,
        project: &str,
        age: u64,
        parent: Option<(&str, ChildKind)>,
    ) -> SessionInfo {
        SessionInfo {
            agent: AgentKind::Claude,
            id: id.into(),
            path: PathBuf::from(format!("{id}.jsonl")),
            project: project.into(),
            title: format!("Title {id}"),
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age),
            size: 0,
            parent: parent.map(|(p, k)| (p.to_string(), k)),
            profile: None,
            account: None,
        }
    }

    /// Newest first, as a scan returns them.
    fn sample() -> Vec<SessionInfo> {
        vec![
            session(
                "sub",
                r"D:\work\grit",
                1,
                Some(("main", ChildKind::Subagent)),
            ),
            session("main", r"D:\work\grit", 2, None),
            session(
                "review",
                r"D:\work\review-wt",
                3,
                Some(("tpl", ChildKind::Started)),
            ),
            session("ci", r"D:\work\grit", 4, None),
            session(
                "scratch",
                r"C:\Users\me\AppData\Roaming\Claude\scratch-workspaces\a\b\scratch-1",
                5,
                None,
            ),
            session("tpl", r"D:\work\develop", 6, None),
            session(
                "orphan",
                r"D:\work\develop",
                7,
                Some(("gone", ChildKind::Fork)),
            ),
        ]
    }

    fn everything(tree: &Tree, sessions: &[SessionInfo]) -> Vec<String> {
        tree.rows(sessions, &HashSet::new(), true)
            .into_iter()
            .map(|r| {
                let name = match r.kind {
                    RowKind::Shared => "Shared setup".to_string(),
                    RowKind::Agent { agent, .. } => agent.label().to_string(),
                    RowKind::Profile { name, sessions, .. } => format!("{name} ({sessions})"),
                    RowKind::Folder { name, sessions, .. } => format!("{name} ({sessions})"),
                    RowKind::Session { index, .. } => sessions[index].id.clone(),
                };
                format!("{}{name}", "  ".repeat(r.depth))
            })
            .collect()
    }

    #[test]
    fn sessions_group_by_agent_and_folder_with_children_under_their_parent() {
        let sessions = sample();
        let tree = Tree::build(&sessions, "", false);
        assert_eq!(
            everything(&tree, &sessions),
            [
                "Claude Code",
                "  Scratch folders (1)",
                "    scratch",
                "  grit (3)",
                "    main",
                "      sub",
                "    ci",
                "  develop (3)",
                "    tpl",
                "      review",
                "    orphan",
            ]
        );
        assert_eq!(tree.count(), 7);
    }

    #[test]
    fn scratch_folders_come_first_even_when_used_least_recently() {
        let sessions = sample();
        let tree = Tree::build(&sessions, "", false);
        let keys: Vec<&str> = tree.agents[0].profiles[0]
            .folders
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(keys, [SCRATCH, r"D:\work\grit", r"D:\work\develop"]);
    }

    #[test]
    fn a_search_keeps_the_sessions_above_a_match() {
        let sessions = sample();
        let tree = Tree::build(&sessions, "review", true);
        assert_eq!(
            everything(&tree, &sessions),
            ["Claude Code", "  develop (2)", "    tpl", "      review"]
        );
    }

    #[test]
    fn the_shared_setup_row_comes_first_and_drops_out_of_unrelated_searches() {
        let sessions = sample();
        let rows = |query: &str| everything(&Tree::build(&sessions, query, true), &sessions);
        assert_eq!(rows("")[..2], ["Shared setup", "Claude Code"]);
        assert_eq!(rows("Shared")[0], "Shared setup");
        assert_eq!(rows("grit")[0], "Claude Code");
        let tree = Tree::build(&sessions, "", true);
        let all = tree.rows(&sessions, &HashSet::new(), false);
        assert_eq!(
            step(&all, Some(&NodeId::Shared), Move::Down).select,
            Some(NodeId::Agent(AgentKind::Claude))
        );
    }

    #[test]
    fn a_second_profile_puts_a_level_under_the_agent_that_a_search_keeps() {
        let mut sessions = sample();
        let mut other = session("sb1", r"D:\work\grit", 0, None);
        other.profile = Some("~/.claude-sb".into());
        sessions.insert(0, other);
        let tree = Tree::build(&sessions, "", false);
        assert_eq!(
            everything(&tree, &sessions)[..5],
            [
                "Claude Code",
                "  ~/.claude (7)",
                "    Scratch folders (1)",
                "      scratch",
                "    grit (3)",
            ]
        );
        assert_eq!(
            everything(&tree, &sessions)[12..],
            ["  ~/.claude-sb (1)", "    grit (1)", "      sb1"]
        );
        // The same folder under each profile is a row of its own.
        let ids: HashSet<NodeId> = tree
            .rows(&sessions, &HashSet::new(), true)
            .into_iter()
            .map(|r| r.id)
            .collect();
        let grit = |p: Option<&str>| {
            NodeId::Folder(
                AgentKind::Claude,
                p.map(String::from),
                r"D:\work\grit".into(),
            )
        };
        assert!(ids.contains(&grit(None)) && ids.contains(&grit(Some("~/.claude-sb"))));
        // A search that finds one profile's sessions keeps both levels.
        let found = Tree::build(&sessions, "sb1", false);
        assert_eq!(
            everything(&found, &sessions),
            [
                "Claude Code",
                "  ~/.claude-sb (1)",
                "    grit (1)",
                "      sb1"
            ]
        );
    }

    #[test]
    fn a_loop_of_parents_still_shows_every_session() {
        let sessions = vec![
            session("a", "p", 1, Some(("b", ChildKind::Fork))),
            session("b", "p", 2, Some(("a", ChildKind::Fork))),
        ];
        assert_eq!(Tree::build(&sessions, "", false).count(), 2);
    }

    #[test]
    fn folded_rows_hide_what_is_under_them() {
        let sessions = sample();
        let tree = Tree::build(&sessions, "", false);
        let open: HashSet<NodeId> = [
            NodeId::Agent(AgentKind::Claude),
            NodeId::Folder(AgentKind::Claude, None, r"D:\work\grit".into()),
        ]
        .into();
        let ids: Vec<NodeId> = tree
            .rows(&sessions, &open, false)
            .into_iter()
            .map(|r| r.id)
            .collect();
        let s = |id: &str| NodeId::Session(AgentKind::Claude, id.into());
        let f = |key: &str| NodeId::Folder(AgentKind::Claude, None, key.into());
        assert_eq!(
            ids,
            [
                NodeId::Agent(AgentKind::Claude),
                f(SCRATCH),
                f(r"D:\work\grit"),
                s("main"),
                s("ci"),
                f(r"D:\work\develop"),
            ]
        );
    }

    #[test]
    fn the_keys_move_fold_and_climb() {
        let sessions = sample();
        let tree = Tree::build(&sessions, "", false);
        let agent = NodeId::Agent(AgentKind::Claude);
        let grit = NodeId::Folder(AgentKind::Claude, None, r"D:\work\grit".into());
        let main = NodeId::Session(AgentKind::Claude, "main".into());
        let scratch = NodeId::Folder(AgentKind::Claude, None, SCRATCH.into());
        let open: HashSet<NodeId> = [agent.clone(), grit.clone()].into();
        let rows = tree.rows(&sessions, &open, false);
        let go = |from: &NodeId, mv| step(&rows, Some(from), mv);
        let select = |id: &NodeId| Step {
            select: Some(id.clone()),
            expand: None,
        };

        assert_eq!(step(&rows, None, Move::Down), select(&agent));
        assert_eq!(go(&grit, Move::Down), select(&main));
        assert_eq!(go(&grit, Move::Up), select(&scratch));
        assert_eq!(go(&scratch, Move::Up), select(&agent));
        assert_eq!(go(&agent, Move::Up), select(&agent));
        // main has a folded child: Right unfolds it, Left climbs out.
        assert_eq!(
            go(&main, Move::Right),
            Step {
                select: None,
                expand: Some((main.clone(), true))
            }
        );
        assert_eq!(go(&main, Move::Left), select(&grit));
        // grit is open: Left folds it, Right goes into it.
        assert_eq!(
            go(&grit, Move::Left),
            Step {
                select: None,
                expand: Some((grit.clone(), false))
            }
        );
        assert_eq!(go(&grit, Move::Right), select(&main));
        assert_eq!(go(&main, Move::Parent), select(&grit));
        assert_eq!(go(&main, Move::Last), select(&rows.last().unwrap().id));
    }

    #[test]
    fn scratch_folders_are_recognised_on_any_platform() {
        assert!(is_scratch(
            r"C:\Users\me\AppData\Roaming\Claude\scratch-workspaces\x"
        ));
        assert!(is_scratch(
            "/Users/me/Library/Application Support/Claude/scratch-workspaces/x"
        ));
        assert!(is_scratch(
            r"C:\Users\me\Documents\Codex\2026-09-15\find-x20"
        ));
        assert!(!is_scratch(r"C:\Users\me\Documents\Codex\notes"));
        assert!(!is_scratch(r"D:\work\grit"));
        assert_eq!(folder_name(r"D:\work\grit\"), "grit");
    }
}
