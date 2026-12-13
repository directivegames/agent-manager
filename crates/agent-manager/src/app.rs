//! The main window: the session tree at the left (agent, folder, session,
//! child sessions) with a search box, the selected session's transcript at
//! the right, and the status bar (dg-ui's, the same in every app): the
//! update offer at the left, the session count, and the theme button at the
//! right. The tree is driven from the keyboard as well as the mouse; Ctrl
//! (Cmd) and Shift pick several sessions to delete at once. The open
//! transcript reads itself again when its file changes.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use agent_manager_core::agent_info::{self, Info, Project, Skill};
use agent_manager_core::clipboard;
use agent_manager_core::image::{self as picture, Unshown};
use agent_manager_core::sessions::{
    self, AgentKind, ChildKind, Entry, EntryKind, Role, SessionInfo,
};
use agent_manager_core::settings::{Settings, WindowPlace};
use agent_manager_core::trash;
use agent_manager_core::tree::{self, Move, NodeId, Row, RowKind, Tree};
use agent_manager_core::usage::{self, Usage};
use dg_ui::status_bar::StatusBar;
use dg_ui::theme_button::ThemeButton;
use dg_ui::update::UpdateStatus;
use dg_ui::zoom::upx;
use gpui_kit::assets::IconName;
use gpui_kit::base::{SelectableText, TextSelectionHandle};
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenu, ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::confirm::{Question, confirm};

/// Height of one row in the session tree.
const ROW_HEIGHT: f32 = 28.;
/// How far each level of the tree is indented.
const INDENT: f32 = 16.;
/// How long the selection must rest on a session before its transcript is
/// read, so holding an arrow key does not read every file on the way.
const OPEN_DELAY: Duration = Duration::from_millis(120);
/// The largest a picture in the transcript is drawn at 100% zoom; larger
/// ones are scaled down to fit.
const PICTURE_MAX: (f32, f32) = (720., 540.);
/// The key contexts of the tree and of the transcript, for their keys.
const TREE: &str = "SessionTree";
const TRANSCRIPT: &str = "Transcript";
/// How far Up and Down scroll the transcript.
const LINE: f32 = 48.;
/// The most skills or memory places an agent's panel lists.
const MAX_LISTED: usize = 200;
/// How often the open session's file is checked for changes.
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// The menu item that shows a file or folder in the system's file manager.
const REVEAL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in Explorer"
};

actions!(
    session_tree,
    [
        Up,
        Down,
        First,
        Last,
        Left,
        Right,
        Parent,
        Toggle,
        FocusSearch,
        SwitchPane,
        PageUp,
        PageDown,
        LineUp,
        LineDown,
        Top,
        Bottom,
        DeleteSessions,
    ]
);

/// The keys of the tree and the transcript. Called once at start.
pub fn bind_keys(cx: &mut App) {
    let tree = Some(TREE);
    let transcript = Some(TRANSCRIPT);
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    cx.bind_keys([
        KeyBinding::new("up", Up, tree),
        KeyBinding::new("down", Down, tree),
        KeyBinding::new("home", First, tree),
        KeyBinding::new("end", Last, tree),
        KeyBinding::new("left", Left, tree),
        KeyBinding::new("right", Right, tree),
        KeyBinding::new("backspace", Parent, tree),
        KeyBinding::new("enter", Toggle, tree),
        KeyBinding::new("space", Toggle, tree),
        KeyBinding::new("/", FocusSearch, tree),
        KeyBinding::new("tab", SwitchPane, tree),
        // Page keys scroll the transcript from the tree too.
        KeyBinding::new("pageup", PageUp, tree),
        KeyBinding::new("pagedown", PageDown, tree),
        KeyBinding::new("delete", DeleteSessions, tree),
        KeyBinding::new("cmd-backspace", DeleteSessions, tree),
        KeyBinding::new("up", LineUp, transcript),
        KeyBinding::new("down", LineDown, transcript),
        KeyBinding::new("pageup", PageUp, transcript),
        KeyBinding::new("pagedown", PageDown, transcript),
        KeyBinding::new("space", PageDown, transcript),
        KeyBinding::new("shift-space", PageUp, transcript),
        KeyBinding::new("home", Top, transcript),
        KeyBinding::new("end", Bottom, transcript),
        KeyBinding::new("tab", SwitchPane, transcript),
        KeyBinding::new("escape", SwitchPane, transcript),
        KeyBinding::new("/", FocusSearch, transcript),
        KeyBinding::new(find, FocusSearch, None),
    ]);
}

pub struct MainView {
    settings: Settings,
    updater: Entity<UpdateStatus>,
    /// Shows the saved theme, follows the system, and saves a pick.
    themes: Entity<ThemeButton>,
    search: Entity<InputState>,
    /// What the tree was last built for.
    query: String,
    /// Every session found, newest first.
    sessions: Vec<SessionInfo>,
    /// Session id to index in `sessions`.
    by_id: HashMap<String, usize>,
    tree: Tree,
    /// The rows on screen.
    rows: Vec<Row>,
    /// Unfolded rows while browsing, and while searching (where everything
    /// that matches starts unfolded).
    expanded: HashSet<NodeId>,
    search_expanded: HashSet<NodeId>,
    selected: Option<NodeId>,
    tree_focus: FocusHandle,
    transcript_focus: FocusHandle,
    tree_scroll: UniformListScrollHandle,
    /// The session whose transcript is shown, by id.
    opened: Option<String>,
    /// The open transcript. Shared with the list's row renderer.
    transcript: Rc<Vec<Shown>>,
    transcript_list: ListState,
    /// What the app is doing, or what went wrong, for the status bar.
    status: SharedString,
    /// Running scan and load; dropping one cancels it.
    scan_task: Option<Task<()>>,
    load_task: Option<Task<()>>,
    scanned_once: bool,
    /// Give the tree the keys at the next render: the first one, and after
    /// a search hands them back.
    focus_tree: bool,
    /// Sessions picked with Ctrl (Cmd) or Shift, by id. When there are any,
    /// Delete acts on them rather than on the selected row.
    marked: HashSet<String>,
    /// The row a Shift-click picks from.
    anchor: Option<usize>,
    /// The open session's tokens and cost, when its agent records them.
    usage: Option<Usage>,
    /// Tool results shown open, by their place in the transcript.
    unfolded: HashSet<usize>,
    /// Text selected across the transcript's parts, for copying.
    selection: TextSelectionHandle,
    /// The open file's time and size when it was read, to see it change.
    stamp: Option<(SystemTime, u64)>,
    loading: bool,
    _watch_task: Task<()>,
    /// Each agent's setup, read when its row is first selected.
    agents: HashMap<AgentKind, AgentPanel>,
    /// Each project folder's skills and memory, by agent and folder.
    projects: HashMap<(AgentKind, String), ProjectPanel>,
    agent_scroll: ScrollHandle,
}

/// What a project folder's row shows at the right.
#[derive(Default)]
struct ProjectPanel {
    project: Option<Project>,
    _task: Option<Task<()>>,
}

/// What an agent's row shows at the right: its setup, and whether a newer
/// version is out.
#[derive(Default)]
struct AgentPanel {
    info: Option<Info>,
    latest: Latest,
    updating: bool,
    _task: Option<Task<()>>,
}

/// The newest version of an agent, as far as the app knows.
#[derive(Default)]
enum Latest {
    #[default]
    Checking,
    Known(Option<String>),
    Failed(String),
}

impl MainView {
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let themes = cx.new(|cx| ThemeButton::new(window, cx).in_status_bar());
        let updater = cx.new(|cx| UpdateStatus::new(&crate::SPEC, "Agent Manager", cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search sessions  (/)"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.rebuild(cx);
            }
        })
        .detach();
        // Remember where the window was when it closes, for the next start.
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let b = window.bounds();
            let _ = view.update(cx, |this, _| {
                this.settings.window = Some(WindowPlace {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: f32::from(b.size.width),
                    height: f32::from(b.size.height),
                });
                // A failed save only loses the place.
                let _ = this.settings.save(&Settings::default_file());
            });
            true
        });
        let tree_focus = cx.focus_handle();
        let mut this = Self {
            settings,
            updater,
            themes,
            search,
            query: String::new(),
            sessions: Vec::new(),
            by_id: HashMap::new(),
            tree: Tree::default(),
            rows: Vec::new(),
            expanded: HashSet::new(),
            search_expanded: HashSet::new(),
            selected: None,
            tree_focus,
            transcript_focus: cx.focus_handle(),
            tree_scroll: UniformListScrollHandle::new(),
            opened: None,
            transcript: Rc::new(Vec::new()),
            transcript_list: ListState::new(0, ListAlignment::Top, px(800.)),
            status: "Looking for sessions…".into(),
            scan_task: None,
            load_task: None,
            scanned_once: false,
            focus_tree: true,
            marked: HashSet::new(),
            anchor: None,
            usage: None,
            unfolded: HashSet::new(),
            selection: TextSelectionHandle::new(String::new(), cx),
            stamp: None,
            loading: false,
            _watch_task: Task::ready(()),
            agents: HashMap::new(),
            projects: HashMap::new(),
            agent_scroll: ScrollHandle::new(),
        };
        this._watch_task = this.watch(cx);
        this.scan(cx);
        this
    }

    /// Checks the open session's file every few seconds, off the UI thread,
    /// and reads it again when it has changed.
    fn watch(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WATCH_EVERY).await;
                let Ok(path) = this.update(cx, |this, _| {
                    (!this.loading && this.stamp.is_some())
                        .then(|| this.opened_session().map(|s| s.path.clone()))
                        .flatten()
                }) else {
                    return;
                };
                let Some(path) = path else {
                    continue;
                };
                let stamp = cx.background_spawn(async move { stamp_of(&path) }).await;
                let _ = this.update(cx, |this, cx| {
                    if !this.loading && this.stamp.is_some() && this.stamp != stamp {
                        this.reload(cx);
                    }
                });
            }
        })
    }

    fn opened_session(&self) -> Option<&SessionInfo> {
        let &i = self.by_id.get(self.opened.as_ref()?)?;
        self.sessions.get(i)
    }

    /// Finds the sessions again, off the UI thread.
    fn scan(&mut self, cx: &mut Context<Self>) {
        self.status = "Looking for sessions…".into();
        self.scan_task = Some(cx.spawn(async move |this, cx| {
            let (found, errors) = cx.background_spawn(async { sessions::scan_all() }).await;
            let _ = this.update(cx, |this, cx| {
                this.by_id = found
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (s.id.clone(), i))
                    .collect();
                this.sessions = found;
                this.status = if errors.is_empty() {
                    "".into()
                } else {
                    errors.join("; ").into()
                };
                this.rebuild(cx);
                // At the first start, open each agent and its busiest folder.
                if !this.scanned_once {
                    this.scanned_once = true;
                    let all = this.tree.rows(&this.sessions, &HashSet::new(), true);
                    for row in all.iter().filter(|r| r.depth == 0) {
                        this.expanded.insert(row.id.clone());
                    }
                    if let Some(folder) = all.iter().find(|r| r.depth == 1) {
                        this.expanded.insert(folder.id.clone());
                    }
                    this.refresh_rows(cx);
                }
            });
        }));
        cx.notify();
    }

    /// Builds the tree again for the search box's text.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.query = self.search.read(cx).value().trim().to_string();
        self.tree = Tree::build(&self.sessions, &self.query);
        if !self.query.is_empty() {
            self.search_expanded = self
                .tree
                .rows(&self.sessions, &HashSet::new(), true)
                .into_iter()
                .filter(|r| r.expandable)
                .map(|r| r.id)
                .collect();
        }
        self.refresh_rows(cx);
    }

    /// Lays out the rows again after a fold or unfold.
    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let open = if self.query.is_empty() {
            &self.expanded
        } else {
            &self.search_expanded
        };
        self.rows = self.tree.rows(&self.sessions, open, false);
        self.reveal();
        cx.notify();
    }

    fn set_expanded(&mut self, id: NodeId, open: bool, cx: &mut Context<Self>) {
        let set = if self.query.is_empty() {
            &mut self.expanded
        } else {
            &mut self.search_expanded
        };
        if open {
            set.insert(id);
        } else {
            set.remove(&id);
        }
        self.refresh_rows(cx);
    }

    fn selected_row(&self) -> Option<&Row> {
        let id = self.selected.as_ref()?;
        self.rows.iter().find(|r| &r.id == id)
    }

    /// Scrolls the selected row into view.
    fn reveal(&self) {
        if let Some(id) = &self.selected
            && let Some(ix) = self.rows.iter().position(|r| &r.id == id)
        {
            self.tree_scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    /// Selects a row; a session row shows its transcript.
    fn select(&mut self, id: NodeId, cx: &mut Context<Self>) {
        self.selected = Some(id.clone());
        self.reveal();
        match &id {
            NodeId::Session(_, session) => self.open(session.clone(), cx),
            NodeId::Agent(agent) => {
                self.agent_scroll.set_offset(Point::default());
                if !self.agents.contains_key(agent) {
                    self.read_agent(*agent, cx)
                }
            }
            NodeId::Folder(agent, key) if key != tree::SCRATCH => {
                self.agent_scroll.set_offset(Point::default());
                if !self.projects.contains_key(&(*agent, key.clone())) {
                    self.read_project(*agent, key.clone(), cx)
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Reads an agent's setup and asks for its newest version, off the UI
    /// thread.
    fn read_agent(&mut self, agent: AgentKind, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            let info = cx
                .background_spawn(async move { agent_info::read(agent) })
                .await;
            let installed = info.program.is_some();
            let _ = this.update(cx, |this, cx| {
                let panel = this.agents.entry(agent).or_default();
                panel.info = Some(info);
                cx.notify();
            });
            // Only an installed agent can be out of date.
            let latest = if installed {
                match cx
                    .background_spawn(async move { agent_info::latest(agent) })
                    .await
                {
                    Ok(version) => Latest::Known(version),
                    Err(err) => Latest::Failed(format!("{err:#}")),
                }
            } else {
                Latest::Known(None)
            };
            let _ = this.update(cx, |this, cx| {
                this.agents.entry(agent).or_default().latest = latest;
                cx.notify();
            });
        });
        let panel = self.agents.entry(agent).or_default();
        panel.latest = Latest::Checking;
        panel._task = Some(task);
    }

    /// Reads a project folder's skills and memory files, off the UI thread.
    fn read_project(&mut self, agent: AgentKind, folder: String, cx: &mut Context<Self>) {
        // Claude Code's memory sits next to the project's transcripts.
        let memory = (agent == AgentKind::Claude)
            .then(|| {
                self.sessions
                    .iter()
                    .find(|s| s.agent == agent && s.project == folder)
                    .and_then(|s| agent_info::claude_memory_dir(&s.path))
            })
            .flatten();
        let key = (agent, folder.clone());
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let project = cx
                    .background_spawn(async move {
                        agent_info::read_project(agent, Path::new(&folder), memory.as_deref())
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.projects.entry(key).or_default().project = Some(project);
                    cx.notify();
                });
            }
        });
        self.projects.entry(key).or_default()._task = Some(task);
    }

    /// Runs the agent's own update command, then reads its setup again.
    fn update_agent(&mut self, agent: AgentKind, command: Vec<String>, cx: &mut Context<Self>) {
        let panel = self.agents.entry(agent).or_default();
        if panel.updating {
            return;
        }
        panel.updating = true;
        self.status = format!("Running {}…", command.join(" ")).into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let shown = command.join(" ");
            let result = cx
                .background_spawn(async move { agent_info::update(&command) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status = match result {
                    Ok(last) if last.is_empty() => format!("{shown}: done."),
                    Ok(last) => format!("{shown}: {last}"),
                    Err(err) => format!("{err:#}"),
                }
                .into();
                this.agents.entry(agent).or_default().updating = false;
                this.read_agent(agent, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the transcript of the session `id`, off the UI thread and only
    /// once the selection has rested on it for a moment.
    fn open(&mut self, id: String, cx: &mut Context<Self>) {
        if self.opened.as_ref() == Some(&id) {
            return;
        }
        let Some(session) = self.by_id.get(&id).map(|&i| self.sessions[i].clone()) else {
            return;
        };
        self.opened = Some(id);
        self.transcript = Rc::new(Vec::new());
        self.transcript_list.reset(0);
        self.usage = None;
        self.unfolded.clear();
        self.stamp = None;
        self.load(session, false, cx);
    }

    /// Reads the open session again, keeping the place in it.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.opened_session().cloned() {
            self.load(session, true, cx);
        }
    }

    /// Reads a transcript and its usage off the UI thread. A new session
    /// waits for the selection to rest on it; a reload (`keep`) does not.
    fn load(&mut self, session: SessionInfo, keep: bool, cx: &mut Context<Self>) {
        self.loading = true;
        self.load_task = Some(cx.spawn(async move |this, cx| {
            if !keep {
                cx.background_executor().timer(OPEN_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    this.status = format!("Reading {}…", session.title).into();
                    cx.notify();
                });
            }
            let path = session.path.clone();
            let (stamp, result, used) = cx
                .background_spawn(async move {
                    // The time and size before reading, so a change made
                    // while reading is seen next time.
                    let stamp = stamp_of(&session.path);
                    let entries = sessions::load(&session)
                        .map(|entries| entries.into_iter().map(Shown::new).collect::<Vec<_>>());
                    (stamp, entries, usage::of(&session))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(entries) => {
                        this.status = format!("{} parts", entries.len()).into();
                        this.stamp = stamp;
                        this.usage = used;
                        this.show(entries, keep);
                    }
                    Err(err) => {
                        this.status = format!("{}: {err:#}", path.display()).into();
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Puts a transcript on screen. When a reload only added parts, which
    /// is how a running session grows, the place in it stays, and a view
    /// that was at the newest part follows the new ones.
    fn show(&mut self, entries: Vec<Shown>, keep: bool) {
        let (old, new) = (self.transcript.len(), entries.len());
        let newest_first = self.settings.newest_first;
        if keep && old > 0 && new >= old {
            let added = new - old;
            if newest_first {
                self.transcript_list.splice(0..0, added);
                self.transcript_list.remeasure_items(added..added + 1);
            } else {
                let at_end = self.transcript_list.is_scrolled_to_end() == Some(true);
                self.transcript_list.splice(old..old, added);
                self.transcript_list.remeasure_items(old - 1..old);
                if at_end {
                    self.transcript_list.scroll_to_end();
                }
            }
        } else {
            self.transcript_list.reset(new);
            self.unfolded.clear();
        }
        self.transcript = Rc::new(entries);
    }

    /// Shows the transcript oldest first or newest first, and remembers the
    /// choice.
    fn set_order(&mut self, newest_first: bool, cx: &mut Context<Self>) {
        if self.settings.newest_first == newest_first {
            return;
        }
        self.settings.newest_first = newest_first;
        // A failed save only loses the choice.
        let _ = self.settings.save(&Settings::default_file());
        self.transcript_list.reset(self.transcript.len());
        cx.notify();
    }

    /// Opens or closes a tool result, by its place in the transcript.
    fn toggle_result(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.unfolded.remove(&ix) {
            self.unfolded.insert(ix);
        }
        let shown = self.display_index(ix);
        self.transcript_list.remeasure_items(shown..shown + 1);
        cx.notify();
    }

    /// Puts a picture on the clipboard, off the UI thread: as PNG and as a
    /// bitmap on Windows, with GPUI's copy elsewhere.
    fn copy_picture(
        &mut self,
        picture: picture::Picture,
        image: Arc<Image>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let shown = image.clone();
            let result = cx
                .background_spawn(async move {
                    // The view's image holds the picture's only bytes.
                    let picture = picture::Picture {
                        bytes: Arc::from(shown.bytes()),
                        ..picture
                    };
                    clipboard::copy_picture(&picture)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(true) => this.status = "Copied the picture.".into(),
                    Ok(false) => {
                        cx.write_to_clipboard(ClipboardItem::new_image(&image));
                        this.status = "Copied the picture.".into();
                    }
                    Err(err) => this.status = format!("Copying the picture: {err:#}").into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Where the transcript's part `ix` is in the list on screen.
    fn display_index(&self, ix: usize) -> usize {
        if self.settings.newest_first {
            self.transcript.len().saturating_sub(ix + 1)
        } else {
            ix
        }
    }

    /// The sessions Delete acts on: those picked with Ctrl or Shift, or
    /// else the selected session.
    fn delete_targets(&self) -> Vec<SessionInfo> {
        let ids: Vec<&String> = if self.marked.is_empty() {
            match &self.selected {
                Some(NodeId::Session(_, id)) => vec![id],
                _ => Vec::new(),
            }
        } else {
            self.marked.iter().collect()
        };
        ids.into_iter()
            .filter_map(|id| self.by_id.get(id).map(|&i| self.sessions[i].clone()))
            .collect()
    }

    /// Asks, then moves the chosen sessions' files to the Recycle Bin.
    fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.delete_targets();
        let bin = trash::NAME;
        let (title, body) = match targets.as_slice() {
            [] => return,
            [one] => (
                "Delete this session?".to_string(),
                format!(
                    "\u{201c}{}\u{201d} will be moved to the {bin}, with its \
                     subagents' files. You can restore it from there.",
                    one.title
                ),
            ),
            many => (
                format!("Delete {} sessions?", many.len()),
                format!(
                    "These {} sessions will be moved to the {bin}, with their \
                     subagents' files. You can restore them from there.",
                    many.len()
                ),
            ),
        };
        let view = cx.entity().downgrade();
        confirm(
            Question {
                title: title.into(),
                body: body.into(),
                ok: "Delete".into(),
                danger: true,
            },
            window,
            cx,
            move |_, cx| {
                let targets = targets.clone();
                let _ = view.update(cx, |this, cx| this.delete(targets, cx));
            },
        );
    }

    fn delete(&mut self, targets: Vec<SessionInfo>, cx: &mut Context<Self>) {
        let files: Vec<PathBuf> = targets.iter().flat_map(sessions::files).collect();
        let count = targets.len();
        if targets.iter().any(|s| self.opened.as_ref() == Some(&s.id)) {
            self.opened = None;
            self.stamp = None;
            self.transcript = Rc::new(Vec::new());
            self.transcript_list.reset(0);
        }
        self.marked.clear();
        self.status = format!("Deleting {}…", plural(count, "session")).into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { trash::move_to_trash(&files) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.scan(cx);
                this.status = match result {
                    Ok(()) => format!("Moved {} to the {}.", plural(count, "session"), trash::NAME),
                    Err(err) => format!("{err:#}"),
                }
                .into();
                cx.notify();
            });
        })
        .detach();
    }

    /// A key press in the tree.
    fn go(&mut self, mv: Move, window: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        // Up from the first row goes to the search box.
        if mv == Move::Up && self.rows.first().map(|r| &r.id) == self.selected.as_ref() {
            self.focus_search(&FocusSearch, window, cx);
            return;
        }
        let step = tree::step(&self.rows, self.selected.as_ref(), mv);
        if let Some((id, open)) = step.expand {
            self.set_expanded(id, open, cx);
        }
        if let Some(id) = step.select {
            self.select(id, cx);
        }
    }

    /// Keys in the search box, seen before the box itself: Enter and Down
    /// give the keys back to the tree, and Escape clears the search too.
    fn search_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if !matches!(key, "enter" | "down" | "escape") {
            return;
        }
        cx.stop_propagation();
        if key == "escape" {
            self.search
                .update(cx, |search, cx| search.clean(window, cx));
        }
        window.focus(&self.tree_focus, cx);
        if self.selected_row().is_none()
            && let Some(row) = self
                .rows
                .iter()
                .find(|r| matches!(r.kind, RowKind::Session { .. }))
        {
            self.select(row.id.clone(), cx);
        }
        cx.notify();
    }

    /// Tab: the keys go from the tree to the transcript and back.
    fn switch_pane(&mut self, _: &SwitchPane, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.tree_focus.is_focused(window) {
            &self.transcript_focus
        } else {
            &self.tree_focus
        };
        window.focus(to, cx);
        cx.notify();
    }

    /// Scrolls the transcript by `pages` screens and `lines` lines.
    fn scroll_transcript(&mut self, pages: f32, lines: f32, cx: &mut Context<Self>) {
        let page = (self.transcript_list.viewport_bounds().size.height - upx(LINE)).max(upx(LINE));
        self.transcript_list
            .scroll_by(page * pages + upx(LINE * lines));
        cx.notify();
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// A click on a row: select it, and fold or unfold an agent or folder,
    /// or a session that was already selected. Ctrl (Cmd) picks or unpicks
    /// a session, and Shift picks the sessions from the last click to this
    /// one, to delete them together.
    fn click_row(
        &mut self,
        ix: usize,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.tree_focus, cx);
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        let session_id = |row: &Row| match &row.id {
            NodeId::Session(_, id) => Some(id.clone()),
            _ => None,
        };
        if modifiers.shift
            && let Some(anchor) = self.anchor
        {
            let (from, to) = (anchor.min(ix), anchor.max(ix));
            self.marked = self.rows[from..=to.min(self.rows.len() - 1)]
                .iter()
                .filter_map(session_id)
                .collect();
            self.select(row.id.clone(), cx);
            return;
        }
        if modifiers.secondary(cx)
            && let Some(id) = session_id(&row)
        {
            if self.marked.is_empty()
                && let Some(NodeId::Session(_, current)) = &self.selected
            {
                self.marked.insert(current.clone());
            }
            if !self.marked.remove(&id) {
                self.marked.insert(id);
            }
            self.anchor = Some(ix);
            self.select(row.id.clone(), cx);
            return;
        }
        self.marked.clear();
        self.anchor = Some(ix);
        let toggle = row.expandable
            && (!matches!(row.kind, RowKind::Session { .. })
                || self.selected.as_ref() == Some(&row.id));
        self.select(row.id.clone(), cx);
        if toggle {
            self.set_expanded(row.id, !row.expanded, cx);
        }
    }

    /// A right-click on a row selects it first, unless it is one of the
    /// picked sessions, so the menu acts on what was clicked.
    fn right_click_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        let picked = matches!(&row.id, NodeId::Session(_, id) if self.marked.contains(id));
        if !picked {
            self.marked.clear();
            self.anchor = Some(ix);
            self.select(row.id, cx);
        }
    }

    fn render_tree(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let focused = self.tree_focus.is_focused(window);
        v_flex()
            .w(upx(380.))
            .h_full()
            .border_r_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .child(
                        div()
                            .flex_1()
                            .capture_key_down(cx.listener(Self::search_key))
                            .child(Input::new(&self.search).cleanable(true)),
                    )
                    .child(
                        Button::new("collapse")
                            .label("Fold")
                            .ghost()
                            .small()
                            .tooltip("Fold every folder")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.expanded.retain(|id| matches!(id, NodeId::Agent(_)));
                                this.refresh_rows(cx);
                                window.focus(&this.tree_focus, cx);
                            })),
                    )
                    .child(
                        Button::new("refresh")
                            .label("Refresh")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
                    ),
            )
            .child(
                div()
                    .id("tree")
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.tree_focus)
                    .key_context(TREE)
                    .on_action(cx.listener(|this, _: &Up, w, cx| this.go(Move::Up, w, cx)))
                    .on_action(cx.listener(|this, _: &Down, w, cx| this.go(Move::Down, w, cx)))
                    .on_action(cx.listener(|this, _: &First, w, cx| this.go(Move::First, w, cx)))
                    .on_action(cx.listener(|this, _: &Last, w, cx| this.go(Move::Last, w, cx)))
                    .on_action(cx.listener(|this, _: &Left, w, cx| this.go(Move::Left, w, cx)))
                    .on_action(cx.listener(|this, _: &Right, w, cx| this.go(Move::Right, w, cx)))
                    .on_action(cx.listener(|this, _: &Parent, w, cx| this.go(Move::Parent, w, cx)))
                    .on_action(cx.listener(|this, _: &Toggle, w, cx| this.go(Move::Toggle, w, cx)))
                    .on_action(cx.listener(Self::focus_search))
                    .on_action(cx.listener(Self::switch_pane))
                    .on_action(
                        cx.listener(|this, _: &PageUp, _, cx| this.scroll_transcript(-1., 0., cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &PageDown, _, cx| this.scroll_transcript(1., 0., cx)),
                    )
                    .on_action(cx.listener(|this, _: &DeleteSessions, window, cx| {
                        this.ask_delete(window, cx)
                    }))
                    .child(
                        uniform_list(
                            "rows",
                            self.rows.len(),
                            cx.processor(move |this, range: Range<usize>, _, cx| {
                                let now = SystemTime::now();
                                range
                                    .map(|ix| this.render_row(ix, focused, now, cx))
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.tree_scroll)
                        .size_full(),
                    )
                    .relative()
                    .child(scrollbar("tree-scrollbar", &self.tree_scroll)),
            )
            .child(
                div()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .text_xs()
                    .text_color(muted)
                    .child("↑↓ move · ←→ fold · / search · Tab transcript · Ctrl pick"),
            )
    }

    fn render_row(
        &self,
        ix: usize,
        focused: bool,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (active, hover, muted, muted_bg, accent) = (
            theme.list_active,
            theme.list_hover,
            theme.muted_foreground,
            theme.muted,
            theme.primary,
        );
        let row = &self.rows[ix];
        let is_selected = self.selected.as_ref() == Some(&row.id)
            || matches!(&row.id, NodeId::Session(_, id) if self.marked.contains(id));

        let chevron = div().w(upx(14.)).flex_none().when(row.expandable, |d| {
            d.child(
                Icon::new(if row.expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(upx(14.))
                .text_color(muted),
            )
        });

        let (icon, name, meta, badge): (Option<Icon>, String, String, Option<&str>) =
            match &row.kind {
                RowKind::Agent { agent, folders } => (
                    Some(Icon::new(IconName::Sparkles).text_color(accent)),
                    agent.label().to_string(),
                    plural(*folders, "folder"),
                    None,
                ),
                RowKind::Folder {
                    name,
                    scratch,
                    sessions,
                    ..
                } => (
                    Some(if *scratch {
                        Icon::new(IconName::Inbox).text_color(muted)
                    } else {
                        Icon::empty()
                            .path("icons/folder-solid.svg")
                            .text_color(folder_color())
                    }),
                    name.clone(),
                    sessions.to_string(),
                    None,
                ),
                RowKind::Session { index, children } => {
                    let session = &self.sessions[*index];
                    let kind = session.child_kind();
                    let icon = kind.map(|k| {
                        Icon::new(match k {
                            ChildKind::Subagent => IconName::Bot,
                            ChildKind::Fork => IconName::GitFork,
                            ChildKind::Started => IconName::CornerDownRight,
                            ChildKind::Continued => IconName::IterationCw,
                        })
                        .text_color(muted)
                    });
                    let age = sessions::age(session.modified, now);
                    let meta = if *children > 0 {
                        format!("{children} · {age}")
                    } else {
                        age
                    };
                    (
                        icon,
                        session.title.clone(),
                        meta,
                        kind.map(ChildKind::label),
                    )
                }
            };
        let is_top = matches!(row.kind, RowKind::Agent { .. });

        div()
            .id(ix)
            .w_full()
            .h(upx(ROW_HEIGHT))
            .pl(upx(6. + INDENT * row.depth as f32))
            .pr_2()
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .when(is_selected && focused, |d| d.bg(active))
            .when(is_selected && !focused, |d| d.bg(hover))
            .when(!is_selected, |d| d.hover(|s| s.bg(hover)))
            .child(
                chevron
                    .id(("chevron", ix))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.tree_focus, cx);
                        if let Some(row) = this.rows.get(ix).cloned()
                            && row.expandable
                        {
                            this.set_expanded(row.id, !row.expanded, cx);
                        }
                    })),
            )
            .when_some(icon, |d, icon| d.child(icon.size(upx(14.))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_sm()
                    .when(is_top, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(name),
            )
            .when_some(badge, |d, badge| {
                d.child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .rounded_sm()
                        .bg(muted_bg)
                        .text_xs()
                        .text_color(muted)
                        .child(badge),
                )
            })
            .child(div().flex_none().text_xs().text_color(muted).child(meta))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click_row(ix, event.modifiers(), window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| this.right_click_row(ix, cx)),
            )
            .context_menu(self.row_menu(ix, cx))
            .into_any_element()
    }

    /// The right-click menu of row `ix`: show a folder or a session's file
    /// in the file manager, and delete sessions.
    fn row_menu(
        &self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let view = cx.entity().downgrade();
        let row = self.rows[ix].clone();
        let session = match &row.kind {
            RowKind::Session { index, .. } => Some(self.sessions[*index].path.clone()),
            _ => None,
        };
        let folder = match &row.kind {
            RowKind::Folder { path, .. } => Some(PathBuf::from(path)).filter(|p| p.is_dir()),
            _ => None,
        };
        move |mut menu, _, cx| {
            if let Some(folder) = folder.clone() {
                menu = menu.item(
                    PopupMenuItem::new(REVEAL)
                        .on_click(move |_, _, cx| cx.open_with_system(&folder)),
                );
            }
            if let Some(file) = session.clone() {
                menu = menu.item(
                    PopupMenuItem::new(REVEAL).on_click(move |_, _, cx| cx.reveal_path(&file)),
                );
                let count = view
                    .upgrade()
                    .map(|v| v.read(cx).delete_targets().len())
                    .unwrap_or(1);
                let label = if count > 1 {
                    format!("Delete {count} sessions…")
                } else {
                    "Delete…".to_string()
                };
                let view = view.clone();
                menu = menu.separator().item(PopupMenuItem::new(label).on_click(
                    move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.ask_delete(window, cx));
                    },
                ));
            }
            menu
        }
    }

    /// An agent's setup: its version, with an offer to update when a newer
    /// one is out, its user instructions, its skills and its memory.
    fn render_agent(&self, agent: AgentKind, folders: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let panel = self.agents.get(&agent);
        let info = panel.and_then(|p| p.info.as_ref());
        let count = self.sessions.iter().filter(|s| s.agent == agent).count();
        let heading = |text: String| heading(text, muted);

        // The version, and an offer to update.
        let mut version = h_flex().gap_2().text_sm().flex_wrap();
        match info {
            None => version = version.child(div().text_color(muted).child("Reading…")),
            Some(info) => match (&info.program, &info.version) {
                (None, _) if agent == AgentKind::Antigravity => {
                    version = version.child(
                        div()
                            .text_color(muted)
                            .child("Antigravity is an app and updates itself."),
                    )
                }
                (None, _) => {
                    version = version.child(div().text_color(muted).child(format!(
                        "{} is not installed, or not on the PATH.",
                        agent.label()
                    )))
                }
                (Some(_), None) => {
                    version = version.child(
                        div()
                            .text_color(muted)
                            .child("Installed, but it did not say its version."),
                    )
                }
                (Some(_), Some(installed)) => {
                    version = version.child(format!("Version {installed}"));
                    let latest = panel.map(|p| &p.latest);
                    let updating = panel.is_some_and(|p| p.updating);
                    match latest {
                        Some(Latest::Checking) | None => {
                            version = version
                                .child(div().text_color(muted).child("· checking for a newer one…"))
                        }
                        Some(Latest::Known(Some(latest)))
                            if agent_info::is_newer(latest, installed) =>
                        {
                            version = version.child(
                                div()
                                    .text_color(theme.warning)
                                    .child(format!("· {latest} is out")),
                            );
                            match agent_info::update_command(agent, info) {
                                Some(command) => {
                                    let label = if updating { "Updating…" } else { "Update" };
                                    version = version.child(
                                        Button::new("update-agent")
                                            .label(label)
                                            .primary()
                                            .small()
                                            .disabled(updating)
                                            .tooltip(format!("Runs {}", command.join(" ")))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.update_agent(agent, command.clone(), cx)
                                            })),
                                    )
                                }
                                None => {
                                    version = version.child(div().text_color(muted).child(format!(
                                        "· update it from the {} app",
                                        agent.app_name()
                                    )))
                                }
                            }
                        }
                        Some(Latest::Known(Some(_))) => {
                            version = version.child(div().text_color(muted).child("· the newest"))
                        }
                        Some(Latest::Known(None)) => {}
                        Some(Latest::Failed(err)) => {
                            version = version.child(
                                div()
                                    .text_color(muted)
                                    .child(format!("· could not check for a newer one: {err}")),
                            )
                        }
                    }
                }
            },
        }

        let mut body = v_flex().w_full().min_w_0().px_4().pb_4();
        if let Some(info) = info {
            // User instructions.
            body = body.child(heading("User instructions".into()));
            if let Some(why) = info.elsewhere {
                body = body.child(div().text_sm().text_color(muted).child(why));
            }
            for (i, note) in info.instructions.iter().enumerate() {
                let path = note.path.display().to_string();
                body = body.child(
                    reveal_menu(format!("note-{i}").into(), note.path.clone())
                        .pt_1()
                        .text_xs()
                        .text_color(muted)
                        .font_family(theme.mono_font_family.clone())
                        .child(path),
                );
                let text = match &note.text {
                    None => div().text_sm().text_color(muted).child("(not there)"),
                    Some(text) if text.trim().is_empty() => {
                        div().text_sm().text_color(muted).child("(empty)")
                    }
                    Some(text) => div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .bg(theme.muted)
                        .p_2()
                        .rounded_md()
                        .child(
                            SelectableText::with_handle(
                                ("instructions", i),
                                self.selection.clone(),
                                text.trim_end().to_string(),
                            )
                            .document_order(i as u64),
                        ),
                };
                body = body.child(div().pt_1().pb_2().child(text));
            }

            body = body.child(heading(format!("Skills · {}", info.skills.len())));
            if info.skills.is_empty() {
                body = body.child(div().text_sm().text_color(muted).child("No skills."));
            }
            body = body.children(skill_rows(&info.skills, "skill", muted));

            // Memory.
            body = body.child(heading(format!(
                "Memory · {} in {}",
                plural(info.notes(), "note"),
                plural(info.memory.len(), "place")
            )));
            if let Some(why) = info.memory_elsewhere {
                body = body.child(div().text_sm().text_color(muted).child(why));
            } else if info.memory.is_empty() {
                body = body.child(div().text_sm().text_color(muted).child("No memory notes."));
            }
            for (i, place) in info.memory.iter().take(MAX_LISTED).enumerate() {
                body = body.child(
                    reveal_menu(format!("memory-{i}").into(), place.path.clone())
                        .flex()
                        .gap_2()
                        .py(upx(2.))
                        .text_sm()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(place.label.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child(plural(place.notes, "note")),
                        ),
                );
            }
        }

        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                v_flex()
                    .px_4()
                    .py_3()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(agent.label()),
                            )
                            .child(
                                Button::new("read-agent")
                                    .icon(IconName::RefreshCw)
                                    .label("Refresh")
                                    .ghost()
                                    .small()
                                    .tooltip("Read the agent's setup and check its version again")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.read_agent(agent, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} · {}",
                        plural(folders, "folder"),
                        plural(count, "session")
                    )))
                    .child(version),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        v_flex()
                            .id("agent-info")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.agent_scroll)
                            .child(body.flex_none()),
                    )
                    .child(scrollbar("agent-scrollbar", &self.agent_scroll)),
            )
            .into_any_element()
    }

    /// A project folder's own skills and memory files, for one agent.
    fn render_project(
        &self,
        agent: AgentKind,
        name: &str,
        path: &str,
        sessions: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let project = self
            .projects
            .get(&(agent, path.to_string()))
            .and_then(|p| p.project.as_ref());
        let mut body = v_flex().w_full().min_w_0().px_4().pb_4();
        match project {
            None => body = body.child(div().pt_4().text_sm().text_color(muted).child("Reading…")),
            Some(project) => {
                body = body.child(heading(
                    match project.memory_elsewhere {
                        Some(_) => "Memory".to_string(),
                        None => format!("Memory · {}", plural(project.memory.len(), "file")),
                    },
                    muted,
                ));
                if let Some(why) = project.memory_elsewhere {
                    body = body.child(div().text_sm().text_color(muted).child(why));
                } else if project.memory.is_empty() {
                    body = body.child(div().text_sm().text_color(muted).child(
                        match &project.memory_dir {
                            Some(dir) => format!("No memory files in {}.", dir.display()),
                            None => "No memory files.".to_string(),
                        },
                    ));
                } else if let Some(dir) = &project.memory_dir {
                    body = body.child(
                        reveal_menu("memory-dir".into(), dir.clone())
                            .pb_1()
                            .text_xs()
                            .text_color(muted)
                            .font_family(theme.mono_font_family.clone())
                            .child(dir.display().to_string()),
                    );
                }
                for (i, file) in project.memory.iter().take(MAX_LISTED).enumerate() {
                    body = body.child(
                        reveal_menu(format!("memory-file-{i}").into(), file.path.clone())
                            .w_full()
                            .min_w_0()
                            .py_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(file.name.clone()),
                            )
                            .when(!file.description.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .line_clamp(2)
                                        .child(file.description.clone()),
                                )
                            }),
                    );
                }
                if project.memory.len() > MAX_LISTED {
                    body = body.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("and {} more", project.memory.len() - MAX_LISTED)),
                    );
                }

                body = body.child(heading(format!("Skills · {}", project.skills.len()), muted));
                if project.skills.is_empty() {
                    let dirs: Vec<String> = project
                        .skill_dirs
                        .iter()
                        .map(|d| d.display().to_string())
                        .collect();
                    body = body.child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(format!("No skills in {}.", dirs.join(" or "))),
                    );
                }
                body = body.children(skill_rows(&project.skills, "project-skill", muted));
            }
        }
        let folder = path.to_string();
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                v_flex()
                    .px_4()
                    .py_3()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name.to_string()),
                            )
                            .child(
                                Button::new("read-project")
                                    .icon(IconName::RefreshCw)
                                    .label("Refresh")
                                    .ghost()
                                    .small()
                                    .tooltip("Read the project's skills and memory again")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.read_project(agent, folder.clone(), cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} · {path} · {}",
                        agent.label(),
                        plural(sessions, "session")
                    ))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        v_flex()
                            .id("project-info")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.agent_scroll)
                            .child(body.flex_none()),
                    )
                    .child(scrollbar("project-scrollbar", &self.agent_scroll)),
            )
            .into_any_element()
    }

    fn render_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted, link) = (theme.border, theme.muted_foreground, theme.link);
        let empty = |text: String| {
            v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        let Some(row) = self.selected_row() else {
            return empty("Pick a session to read its transcript.".into());
        };
        let session = match &row.kind {
            RowKind::Session { index, .. } => &self.sessions[*index],
            RowKind::Agent { agent, folders } => {
                return self.render_agent(*agent, *folders, cx);
            }
            RowKind::Folder {
                path,
                sessions,
                scratch: false,
                name,
            } => {
                let NodeId::Folder(agent, _) = &row.id else {
                    unreachable!("a folder row has a folder id")
                };
                return self.render_project(*agent, name, path, *sessions, cx);
            }
            RowKind::Folder { path, sessions, .. } => {
                return empty(format!(
                    "{path}: {}. Press → to open.",
                    plural(*sessions, "session")
                ));
            }
        };

        // A child links to the session it came from.
        let parent = session.parent.as_ref().and_then(|(id, kind)| {
            let &i = self.by_id.get(id)?;
            Some((kind.label(), self.sessions[i].title.clone(), id.clone()))
        });
        let agent = session.agent;
        let folder = if session.project.is_empty() {
            String::new()
        } else {
            format!("{} · ", session.project)
        };
        let transcript = self.transcript.clone();
        let newest_first = self.settings.newest_first;
        let stats = self.usage.as_ref().map(describe_usage);
        let parts = EntryParts {
            view: cx.entity().downgrade(),
            selection: self.selection.clone(),
            unfolded: Rc::new(self.unfolded.clone()),
        };
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                v_flex()
                    .px_4()
                    .py_2()
                    .gap_0p5()
                    .border_b_1()
                    .border_color(border)
                    .when_some(parent, |d, (kind, title, id)| {
                        d.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{kind} of"))
                                .child(
                                    div()
                                        .id("parent")
                                        .text_color(link)
                                        .cursor_pointer()
                                        .hover(|s| s.underline())
                                        .child(title)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            window.focus(&this.tree_focus, cx);
                                            this.select(NodeId::Session(agent, id.clone()), cx);
                                        })),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(session.title.clone()),
                            )
                            .child({
                                // Two buttons, the order shown lit: one that
                                // flipped its own label would be unclear.
                                let view = cx.entity().downgrade();
                                ButtonGroup::new("order")
                                    .outline()
                                    .small()
                                    .child(
                                        Button::new("oldest-first")
                                            .icon(IconName::ClockArrowDown)
                                            .label("Oldest first")
                                            .selected(!newest_first),
                                    )
                                    .child(
                                        Button::new("newest-first")
                                            .icon(IconName::ClockArrowUp)
                                            .label("Newest first")
                                            .selected(newest_first),
                                    )
                                    .on_click(move |clicked: &Vec<usize>, _, cx| {
                                        let newest = clicked.first() == Some(&1);
                                        let _ = view.update(cx, |this, cx| this.set_order(newest, cx));
                                    })
                            })
                            .child(
                                Button::new("reload")
                                    .icon(IconName::RefreshCw)
                                    .label("Refresh")
                                    .ghost()
                                    .small()
                                    .tooltip("Read the session again. It also reads itself again when it changes.")
                                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                            ),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} · {folder}{}",
                        agent.label(),
                        session.path.display()
                    )))
                    .when_some(stats, |d, stats| {
                        d.child(div().text_xs().text_color(muted).child(stats))
                    }),
            )
            .child(
                div()
                    .id("transcript")
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.transcript_focus)
                    .key_context(TRANSCRIPT)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.transcript_focus, cx);
                            cx.notify();
                        }),
                    )
                    .on_action(cx.listener(Self::switch_pane))
                    .on_action(cx.listener(Self::focus_search))
                    .on_action(
                        cx.listener(|this, _: &PageUp, _, cx| this.scroll_transcript(-1., 0., cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &PageDown, _, cx| this.scroll_transcript(1., 0., cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &LineUp, _, cx| this.scroll_transcript(0., -1., cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &LineDown, _, cx| this.scroll_transcript(0., 1., cx)),
                    )
                    .on_action(cx.listener(|this, _: &Top, _, cx| {
                        this.transcript_list.scroll_to(ListOffset::default());
                        cx.notify();
                    }))
                    .on_action(cx.listener(|this, _: &Bottom, _, cx| {
                        this.transcript_list.scroll_to_end();
                        cx.notify();
                    }))
                    .child(
                        list(self.transcript_list.clone(), move |shown, _, cx| {
                            let ix = if newest_first {
                                transcript.len() - 1 - shown
                            } else {
                                shown
                            };
                            render_entry(&transcript[ix], ix, shown, &parts, cx)
                        })
                        .size_full()
                        .px_4(),
                    )
                    .relative()
                    .child(scrollbar("transcript-scrollbar", &self.transcript_list)),
            )
            .into_any_element()
    }
}

/// A part of the transcript as the view draws it: a picture's bytes are
/// made into GPUI's image once, when the transcript is read, not at every
/// frame.
struct Shown {
    entry: Entry,
    picture: Option<Arc<Image>>,
}

impl Shown {
    fn new(mut entry: Entry) -> Self {
        let picture = match &mut entry.kind {
            EntryKind::Image { picture, .. } => {
                let format = match picture.format {
                    picture::Format::Png => ImageFormat::Png,
                    picture::Format::Jpeg => ImageFormat::Jpeg,
                    picture::Format::Webp => ImageFormat::Webp,
                    picture::Format::Gif => ImageFormat::Gif,
                };
                // The view keeps the only copy of the bytes.
                let bytes = std::mem::replace(&mut picture.bytes, Arc::from([]));
                Some(Arc::new(Image::from_bytes(format, bytes.to_vec())))
            }
            _ => None,
        };
        Self { entry, picture }
    }
}

/// "1 session", "2 sessions".
fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// What the transcript's rows share: the view, for clicks; the selection
/// that spans the parts, for copying; and the tool results shown open.
struct EntryParts {
    view: WeakEntity<MainView>,
    selection: TextSelectionHandle,
    unfolded: Rc<HashSet<usize>>,
}

/// One part of the transcript: a label line (who, what, when) and its body:
/// text that can be selected and copied, or a picture scaled down to fit,
/// with a menu to copy it. A tool result shows only its label until it is
/// clicked. `ix` is the part's place in the transcript and `shown` its
/// place on screen.
fn render_entry(
    shown: &Shown,
    ix: usize,
    on_screen: usize,
    parts: &EntryParts,
    cx: &App,
) -> AnyElement {
    let entry = &shown.entry;
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let who = |from_tool: bool| match entry.role {
        _ if from_tool => ("Result".to_string(), muted),
        Role::User => ("You".to_string(), theme.primary),
        Role::Assistant => ("Agent".to_string(), theme.success),
        Role::System => ("System".to_string(), muted),
    };
    // Text bodies: plain, in italics (thinking) or as code (tools).
    let text = |body: &str, italic: bool, mono: bool| {
        let empty = body.is_empty();
        let body = if empty {
            "(empty)".to_string()
        } else {
            body.to_string()
        };
        div()
            .text_sm()
            .when(mono, |d| {
                d.font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .bg(theme.muted)
                    .p_2()
                    .rounded_md()
            })
            .when(italic || empty, |d| d.text_color(muted))
            .when(italic, |d| d.italic())
            .child(
                SelectableText::with_handle(("text", ix), parts.selection.clone(), body)
                    .document_order(on_screen as u64),
            )
            .into_any_element()
    };
    let mut folded = None;
    let ((label, accent), body) = match &entry.kind {
        EntryKind::Text(body) => (who(false), Some(text(body, false, false))),
        EntryKind::Thinking(body) => (
            ("Thinking".to_string(), muted),
            Some(text(body, true, false)),
        ),
        EntryKind::ToolUse { name, input } => (
            (format!("Tool · {name}"), theme.info),
            Some(text(input, false, true)),
        ),
        EntryKind::ToolResult { output, is_error } => {
            let open = parts.unfolded.contains(&ix);
            folded = Some(open);
            let lines = output.lines().count().max(1);
            let head = if *is_error {
                (format!("Error · {}", plural(lines, "line")), theme.danger)
            } else {
                (format!("Result · {}", plural(lines, "line")), muted)
            };
            (head, open.then(|| text(output, false, true)))
        }
        EntryKind::Image { picture, from_tool } => {
            let (label, accent) = who(*from_tool);
            let (w, h) = (picture.width as f32, picture.height as f32);
            let scale = (PICTURE_MAX.0 / w).min(PICTURE_MAX.1 / h).min(1.);
            let (w, h) = (w * scale, h * scale);
            let image = shown.picture.clone();
            let view = parts.view.clone();
            let copied = picture.clone();
            // Sized from the file's header, so the row does not change
            // height when the picture has been decoded. A pane narrower
            // than the picture shrinks it, with space above and below.
            let frame = div()
                .id(("picture", ix))
                .w(upx(w + 2.))
                .max_w_full()
                .h(upx(h + 2.))
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .overflow_hidden()
                .when_some(image.clone(), |d, image| {
                    d.child(img(image).size_full().object_fit(ObjectFit::Contain))
                })
                .context_menu(move |menu, _, _| {
                    let Some(image) = image.clone() else {
                        return menu;
                    };
                    let (view, picture) = (view.clone(), copied.clone());
                    menu.item(
                        PopupMenuItem::new("Copy picture").on_click(move |_, _, cx| {
                            let (picture, image) = (picture.clone(), image.clone());
                            let _ =
                                view.update(cx, |this, cx| this.copy_picture(picture, image, cx));
                        }),
                    )
                });
            (
                (
                    format!("{label} · {} × {}", picture.width, picture.height),
                    accent,
                ),
                Some(frame.into_any_element()),
            )
        }
        EntryKind::Unshown { why, from_tool } => {
            let why = match why {
                Unshown::Format(kind) => format!("A picture the app cannot draw ({kind})."),
                Unshown::TooLarge => "A picture too large to show.".to_string(),
                Unshown::Broken => "A picture that could not be read.".to_string(),
            };
            (who(*from_tool), Some(text(&why, true, false)))
        }
    };
    // RFC 3339: the time of day is characters 11 to 19.
    let time = entry.timestamp.get(11..19).unwrap_or("").to_string();
    let head = h_flex()
        .id(("head", ix))
        .gap_1()
        .text_xs()
        .when_some(folded, |d, open| {
            let view = parts.view.clone();
            d.cursor_pointer()
                .hover(|s| s.underline())
                .child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(upx(12.))
                    .text_color(accent),
                )
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| this.toggle_result(ix, cx));
                })
        })
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(label),
        )
        .child(div().pl_1().text_color(muted).child(time));
    v_flex()
        .py_2()
        .gap_1()
        .child(head)
        .when_some(body, |d, body| {
            d.child(
                div()
                    .pl_2()
                    .border_l_2()
                    .border_color(accent.opacity(0.5))
                    .child(body),
            )
        })
        .into_any_element()
}

/// The open session's tokens and cost on one line:
/// `claude-opus-5-5 · 182k in · 9.4k out · 1.2M cache read · ≈ $1.84`.
fn describe_usage(usage: &Usage) -> String {
    let mut parts = vec![usage.models.join(", ")];
    parts.push(format!("{} in", usage::tokens(usage.input)));
    parts.push(format!("{} out", usage::tokens(usage.output)));
    if usage.cache_read > 0 {
        parts.push(format!("{} cache read", usage::tokens(usage.cache_read)));
    }
    if usage.cache_write > 0 {
        parts.push(format!("{} cache write", usage::tokens(usage.cache_write)));
    }
    parts.push(plural(usage.replies, "reply").replace("replys", "replies"));
    if let Some(cost) = usage.cost {
        parts.push(format!("\u{2248} ${cost:.2} at API prices"));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" · ")
}

/// A section's heading in the agent and project panels.
fn heading(text: String, muted: Hsla) -> Div {
    div()
        .pt_4()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(text.to_uppercase())
}

/// An element whose right-click menu shows `path` in the file manager.
fn reveal_menu(id: SharedString, path: PathBuf) -> ContextMenu<Stateful<Div>> {
    div().id(id).context_menu(move |menu, _, _| {
        let path = path.clone();
        menu.item(PopupMenuItem::new(REVEAL).on_click(move |_, _, cx| cx.reveal_path(&path)))
    })
}

/// Skills, each a name and a two-line description. Few enough to draw
/// each, but a cap keeps it so.
fn skill_rows(skills: &[Skill], id: &str, muted: Hsla) -> Vec<AnyElement> {
    let mut rows: Vec<AnyElement> = skills
        .iter()
        .take(MAX_LISTED)
        .enumerate()
        .map(|(i, skill)| {
            reveal_menu(format!("{id}-{i}").into(), skill.path.clone())
                .w_full()
                .min_w_0()
                .py_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(skill.name.clone()),
                )
                .when(!skill.description.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .line_clamp(2)
                            .child(skill.description.clone()),
                    )
                })
                .into_any_element()
        })
        .collect();
    if skills.len() > MAX_LISTED {
        rows.push(
            div()
                .text_xs()
                .text_color(muted)
                .child(format!("and {} more", skills.len() - MAX_LISTED))
                .into_any_element(),
        );
    }
    rows
}

/// A vertical scroll bar over its parent, which must be `relative`. Always
/// shown, so the length of a list and the place in it can be seen.
fn scrollbar<H: ScrollbarHandle + Clone>(id: &'static str, handle: &H) -> Div {
    div().absolute().inset_0().child(
        Scrollbar::vertical(handle)
            .id(id)
            .mode(ScrollbarMode::Always)
            .viewport_from_layout(),
    )
}

/// The time and size of a file or folder, to see it change.
fn stamp_of(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// The folder icon's yellow, as in Explorer and the other apps.
fn folder_color() -> Hsla {
    hsla(42. / 360., 0.92, 0.62, 1.)
}

/// Where the window opens: where it was last time, or in the middle of the
/// main screen.
pub fn window_bounds(settings: &Settings, cx: &App) -> WindowBounds {
    match settings.window {
        Some(p) if p.width >= 200. && p.height >= 150. => WindowBounds::Windowed(Bounds {
            origin: point(px(p.x), px(p.y)),
            size: size(px(p.width), px(p.height)),
        }),
        _ => WindowBounds::centered(None, size(px(1200.), px(760.)), cx),
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_tree) {
            window.focus(&self.tree_focus, cx);
        }
        let theme = cx.theme();
        let (background, foreground, muted) =
            (theme.background, theme.foreground, theme.muted_foreground);
        let count = plural(self.tree.count(), "session");
        v_flex()
            .size_full()
            .bg(background)
            .text_color(foreground)
            .key_context("AgentManager")
            .on_action(cx.listener(Self::focus_search))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_tree(window, cx))
                    .child(self.render_pane(cx)),
            )
            .child(
                StatusBar::new(self.updater.clone())
                    .child(div().text_xs().text_color(muted).child(count))
                    .child(div().text_xs().text_color(muted).child(self.status.clone()))
                    .theme(self.themes.clone()),
            )
    }
}
