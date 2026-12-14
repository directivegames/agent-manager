//! The main window: the session tree at the left (agent, folder, session,
//! child sessions) with a search box, the selected session's transcript at
//! the right, and the status bar (dg-ui's, the same in every app): the
//! update offer at the left, the session count, and the theme button at the
//! right. The tree is driven from the keyboard as well as the mouse; Ctrl
//! (Cmd) and Shift pick several sessions to delete at once. The open
//! transcript reads itself again when its file changes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use agent_manager_core::agent_info::{self, Info, Memory, Note, Project, SkillDir, SkillSource};
use agent_manager_core::clipboard;
use agent_manager_core::image::{self as picture, Unshown};
use agent_manager_core::sessions::{
    self, Account, AgentKind, ChildKind, Entry, EntryKind, KnownFrom, Role, SessionInfo,
};
use agent_manager_core::settings::Settings;
use agent_manager_core::shared;
use agent_manager_core::tokens;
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
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cleanup::{CleanupEvent, CleanupView};
use crate::confirm::{Question, confirm};

mod markdown;
mod shared_panel;
mod skill_updates;
use markdown::RawFile;
use shared_panel::SharedPanel;
use skill_updates::{ACTION_W, SOURCE_W, SkillCheck};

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
const PANEL: &str = "Panel";
/// How far Up and Down scroll the transcript.
const LINE: f32 = 48.;
/// The most skills or memory places an agent's panel lists.
const MAX_LISTED: usize = 200;
/// How often the open session's file is checked for changes.
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// How long Copy path says it copied.
const COPIED_FOR: Duration = Duration::from_secs(2);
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
    let panel = Some(PANEL);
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
        KeyBinding::new("enter", Toggle, transcript),
        KeyBinding::new("right", Right, transcript),
        KeyBinding::new("left", Left, transcript),
        KeyBinding::new("up", Up, panel),
        KeyBinding::new("down", Down, panel),
        KeyBinding::new("home", First, panel),
        KeyBinding::new("end", Last, panel),
        KeyBinding::new("left", Left, panel),
        KeyBinding::new("right", Right, panel),
        KeyBinding::new("enter", Toggle, panel),
        KeyBinding::new("space", Toggle, panel),
        KeyBinding::new("pageup", PageUp, panel),
        KeyBinding::new("pagedown", PageDown, panel),
        KeyBinding::new("tab", SwitchPane, panel),
        KeyBinding::new("escape", SwitchPane, panel),
        KeyBinding::new("/", FocusSearch, panel),
        KeyBinding::new(find, FocusSearch, None),
    ]);
    markdown::bind_raw_keys(cx);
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
    /// Each organization's colour on its sessions' tags, by its id.
    account_colors: HashMap<String, Hsla>,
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
    /// The agent or project panel, when it shows.
    panel_focus: FocusHandle,
    /// The panel stop the keys are on, by its key.
    panel_cursor: Option<String>,
    /// The panel's stops as last drawn, for the keys to move through.
    panel_items: RefCell<Vec<PanelItem>>,
    /// Whether the panel had the keys when last drawn.
    panel_focused: Cell<bool>,
    /// Scroll the cursor's stop to the top at the next frame, once it has
    /// opened, so what it opened shows.
    /// Counts the frames left: the first is laid out with the panel's old
    /// height, which keeps the scroll short of the top.
    panel_reveal: Cell<u8>,
    /// The transcript part the keys are on, by its place on screen.
    entry_cursor: Option<usize>,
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
    /// The open sections and memory notes of the agent and project panels.
    panel_open: HashSet<String>,
    /// Text selected across the transcript's parts, for copying.
    selection: TextSelectionHandle,
    /// The open file's time and size when it was read, to see it change.
    stamp: Option<(SystemTime, u64)>,
    loading: bool,
    _watch_task: Task<()>,
    /// Each agent's setup, read when its row is first selected.
    agents: HashMap<AgentKind, AgentPanel>,
    /// Each project folder's skills and memory, by agent and folder.
    /// By agent, profile and folder: each profile keeps its own memory.
    projects: HashMap<(AgentKind, Option<String>, String), ProjectPanel>,
    /// The shared agent setup in `~/.agents`, read at the start and each
    /// time its row is selected.
    shared: SharedPanel,
    /// The folder path just copied, while its button says so, and the
    /// timer that puts the button back.
    copied: Option<(String, Task<()>)>,
    /// Markdown files shown raw, or edited and not saved, by path.
    raw: HashMap<PathBuf, RawFile>,
    /// Token counts of the texts the panels show, by a hash of the text.
    /// None while one is worked out.
    token_counts: RefCell<HashMap<u64, Option<usize>>>,
    /// The update checks of skills put in with the `skills` tool, by lock
    /// file.
    skill_checks: RefCell<HashMap<PathBuf, SkillCheck>>,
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
        // Where the window is, kept for the next start.
        dg_ui::window::keep(window_file(), window, cx);
        let tree_focus = cx.focus_handle();
        let mut this = Self {
            settings,
            updater,
            themes,
            search,
            query: String::new(),
            sessions: Vec::new(),
            account_colors: HashMap::new(),
            by_id: HashMap::new(),
            tree: Tree::default(),
            rows: Vec::new(),
            expanded: HashSet::new(),
            search_expanded: HashSet::new(),
            selected: None,
            tree_focus,
            transcript_focus: cx.focus_handle(),
            panel_focus: cx.focus_handle(),
            panel_cursor: None,
            panel_items: RefCell::new(Vec::new()),
            panel_focused: Cell::new(false),
            panel_reveal: Cell::new(0),
            entry_cursor: None,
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
            panel_open: HashSet::new(),
            selection: TextSelectionHandle::new(String::new(), cx),
            stamp: None,
            loading: false,
            _watch_task: Task::ready(()),
            agents: HashMap::new(),
            projects: HashMap::new(),
            shared: SharedPanel::default(),
            copied: None,
            raw: HashMap::new(),
            token_counts: RefCell::default(),
            skill_checks: RefCell::default(),
            agent_scroll: ScrollHandle::new(),
        };
        this._watch_task = this.watch(cx);
        this.scan(cx);
        this.read_shared(cx);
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
                this.account_colors = account_colors(&found);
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
                    // The first folder, and the profile above it if any.
                    if let Some(folder) = all
                        .iter()
                        .find(|r| matches!(r.kind, RowKind::Folder { .. }))
                    {
                        this.expanded.insert(folder.id.clone());
                        if let Some(parent @ NodeId::Profile(..)) = &folder.parent {
                            this.expanded.insert(parent.clone());
                        }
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
        self.tree = Tree::build(&self.sessions, &self.query, self.shared.setup.is_some());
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
            NodeId::Shared => {
                self.panel_cursor = None;
                self.agent_scroll.set_offset(Point::default());
                // Read again each time: links and the repo change.
                self.read_shared(cx)
            }
            NodeId::Agent(agent) => {
                self.panel_cursor = None;
                self.agent_scroll.set_offset(Point::default());
                if !self.agents.contains_key(agent) {
                    self.read_agent(*agent, cx)
                }
            }
            NodeId::Folder(agent, profile, key) if key != tree::SCRATCH => {
                self.panel_cursor = None;
                self.agent_scroll.set_offset(Point::default());
                // Read again each time: skills and notes change, and the
                // last result stays on screen until the new one is in.
                self.read_project(*agent, profile.clone(), key.clone(), cx)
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
    fn read_project(
        &mut self,
        agent: AgentKind,
        profile: Option<String>,
        folder: String,
        cx: &mut Context<Self>,
    ) {
        // Claude Code's memory sits next to the project's transcripts, in
        // the profile's own folder.
        let memory = (agent == AgentKind::Claude)
            .then(|| {
                self.sessions
                    .iter()
                    .find(|s| s.agent == agent && s.profile == profile && s.project == folder)
                    .and_then(|s| agent_info::claude_memory_dir(&s.path))
            })
            .flatten();
        let key = (agent, profile, folder.clone());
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
        self.entry_cursor = None;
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

    /// Opens the clean-up dialog for the sessions under the tree row
    /// `scope`, or for every agent's.
    fn open_cleanup(&mut self, scope: Option<NodeId>, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = self.sessions.clone();
        let age = self.settings.cleanup_age;
        let view = cx.new(|cx| CleanupView::new(sessions, scope, age, window, cx));
        cx.subscribe(&view, |this, _, event: &CleanupEvent, cx| match event {
            CleanupEvent::Started { ids, age } => {
                if this.settings.cleanup_age != *age {
                    this.settings.cleanup_age = *age;
                    // A failed save only loses the choice.
                    let _ = this.settings.save(&Settings::default_file());
                }
                if this.opened.as_ref().is_some_and(|id| ids.contains(id)) {
                    this.opened = None;
                    this.stamp = None;
                    this.transcript = Rc::new(Vec::new());
                    this.transcript_list.reset(0);
                }
                this.marked.clear();
                this.status = "Cleaning up…".into();
                cx.notify();
            }
            CleanupEvent::Finished { summary } => {
                this.scan(cx);
                this.status = summary.clone().into();
                cx.notify();
            }
        })
        .detach();
        // While sessions move, the dialog stays open: Stop ends it early.
        window.open_dialog(cx, move |dialog, _, cx| {
            let view_state = view.read(cx);
            let busy = view_state.busy();
            dialog
                .title("Clean up old sessions")
                .w(view_state.width())
                .keyboard(!busy)
                .overlay_closable(!busy)
                .close_button(!busy)
                .child(view.clone())
        });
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
    /// Tab: from the tree to the pane at the right (the transcript, or the
    /// agent or project panel), and back.
    fn switch_pane(&mut self, _: &SwitchPane, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tree_focus.is_focused(window) {
            window.focus(&self.tree_focus, cx);
        } else if self.shows_panel() {
            window.focus(&self.panel_focus, cx);
            if self.panel_cursor.is_none() {
                self.panel_step(0, cx);
            }
        } else {
            window.focus(&self.transcript_focus, cx);
        }
        cx.notify();
    }

    /// Whether the right shows an agent or project panel.
    fn shows_panel(&self) -> bool {
        matches!(
            self.selected_row().map(|r| &r.kind),
            Some(RowKind::Shared | RowKind::Agent { .. } | RowKind::Folder { scratch: false, .. })
        )
    }

    /// ↑ and ↓ in the transcript: move to the part before or after, but
    /// first scroll through a part taller than the screen.
    fn step_entry(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.transcript_list.item_count();
        if count == 0 {
            return;
        }
        let view = self.transcript_list.viewport_bounds();
        let seen = |ix: usize| {
            self.transcript_list
                .bounds_for_item(ix)
                .filter(|b| b.bottom() > view.top() && b.top() < view.bottom())
        };
        let Some((current, bounds)) = self
            .entry_cursor
            .filter(|&ix| ix < count)
            .and_then(|ix| Some((ix, seen(ix)?)))
        else {
            // The cursor is off screen: start from the top part on screen.
            self.entry_cursor = Some(self.transcript_list.logical_scroll_top().item_ix);
            cx.notify();
            return;
        };
        if down && bounds.bottom() > view.bottom() + px(1.) {
            return self.scroll_transcript(0., 1., cx);
        }
        if !down && bounds.top() < view.top() - px(1.) {
            return self.scroll_transcript(0., -1., cx);
        }
        let next = if down {
            (current + 1).min(count - 1)
        } else {
            current.saturating_sub(1)
        };
        self.entry_cursor = Some(next);
        self.transcript_list.scroll_to_reveal_item(next);
        cx.notify();
    }

    /// Enter, → and ← in the transcript: open or fold the tool result the
    /// cursor is on.
    fn fold_entry(&mut self, open: Option<bool>, cx: &mut Context<Self>) {
        let Some(shown) = self.entry_cursor else {
            return;
        };
        let len = self.transcript.len();
        if shown >= len {
            return;
        }
        let ix = if self.settings.newest_first {
            len - 1 - shown
        } else {
            shown
        };
        if !matches!(self.transcript[ix].entry.kind, EntryKind::ToolResult { .. }) {
            return;
        }
        if open.is_none_or(|open| open != self.unfolded.contains(&ix)) {
            self.toggle_result(ix, cx);
        }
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
                                this.expanded.retain(|id| {
                                    matches!(id, NodeId::Agent(_) | NodeId::Profile(..))
                                });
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
                    )
                    .child(
                        Button::new("cleanup")
                            .icon(IconName::BrushCleaning)
                            .ghost()
                            .small()
                            .tooltip("Clean up old sessions")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_cleanup(None, window, cx)
                            })),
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
                    .child("↑↓ move · ←→ fold · / search · Tab right pane · Ctrl pick"),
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
        let (hover, muted, muted_bg) = (theme.list_hover, theme.muted_foreground, theme.muted);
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

        // A tag's text, and its colour if it has one of its own.
        type Tag = Option<(SharedString, Option<Hsla>)>;
        let (icon, name, meta, badge): (Option<Icon>, String, String, Tag) = match &row.kind {
            RowKind::Shared => {
                let problems = self.shared.setup.as_ref().map_or(0, |s| s.problems());
                let (color, meta) = if problems > 0 {
                    (theme.warning, format!("{problems} to fix"))
                } else {
                    (theme.link, "~/.agents".into())
                };
                (
                    Some(Icon::new(IconName::Link).text_color(color)),
                    "Shared setup".into(),
                    meta,
                    None,
                )
            }
            RowKind::Agent { agent, folders } => (
                None,
                agent.label().to_string(),
                plural(*folders, "folder"),
                None,
            ),
            RowKind::Profile { name, folders, .. } => (
                Some(Icon::new(IconName::User).text_color(muted)),
                name.clone(),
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
                // A child shows how it came from its parent; a Claude
                // Code session shows the account it ran as.
                let tag = match kind {
                    Some(k) => Some((SharedString::from(k.label()), None)),
                    None => account_tag(session, &self.account_colors),
                };
                (icon, session.title.clone(), meta, tag)
            }
        };
        let is_top = matches!(row.kind, RowKind::Agent { .. } | RowKind::Shared);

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
            .when(is_selected, |d| d.bg(cursor_bg(cx, focused)))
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
            .when_some(
                match &row.kind {
                    RowKind::Agent { agent, .. } => Some(*agent),
                    _ => None,
                },
                |d, agent| d.child(agent_mark(agent, 16., cx)),
            )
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
            .when_some(badge, |d, (badge, color)| {
                d.child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .rounded_sm()
                        .bg(color.map_or(muted_bg, |c| c.opacity(0.14)))
                        .text_xs()
                        .text_color(color.unwrap_or(muted))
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
            RowKind::Session { index, .. } => Some(&self.sessions[*index]),
            _ => None,
        };
        let resume = session.cloned();
        let session = session.map(|s| s.path.clone());
        let cleanup = match &row.id {
            id @ (NodeId::Agent(_) | NodeId::Profile(..) | NodeId::Folder(..)) => Some(id.clone()),
            _ => None,
        };
        let folder = match &row.kind {
            RowKind::Folder { path, .. } => Some(PathBuf::from(path)).filter(|p| p.is_dir()),
            RowKind::Shared => self.shared.setup.as_ref().map(|s| s.root.clone()),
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
                if let Some(info) = resume.clone() {
                    menu = menu.item(PopupMenuItem::new("Copy resume prompt").on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(info.resume_prompt()))
                        },
                    ));
                }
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
            if let Some(scope) = cleanup.clone() {
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new("Clean up old sessions…").on_click(
                    move |_, window, cx| {
                        let scope = scope.clone();
                        let _ =
                            view.update(cx, |this, cx| this.open_cleanup(Some(scope), window, cx));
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

        let mut body = PanelBody::default();
        if let Some(info) = info {
            // User instructions, folded until opened: each file's path,
            // and when opened its text, each file a stop for the keys.
            let success = theme.success;
            let is_shared = |note: &Note| {
                note.link.as_deref().is_some_and(|to| {
                    self.shared
                        .setup
                        .as_ref()
                        .is_some_and(|s| shared::same(to, &s.instructions))
                })
            };
            let section = format!("{}/instructions", agent.label());
            let open = self.panel_open.contains(&section);
            let mut badges = vec![badge(plural(info.instructions.len(), "file"), muted)];
            if info.instructions.iter().any(is_shared) {
                badges.push(badge("shared", success));
            }
            let counts: Option<usize> = info
                .instructions
                .iter()
                .filter_map(|n| n.text.as_deref())
                .map(|text| self.token_count(text, cx))
                .sum();
            if let Some(n) = counts {
                badges.push(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{} tokens", tokens::format(n))),
                );
            }
            let button = info
                .instructions
                .first()
                .map(|n| n.path.clone())
                .filter(|p| p.exists())
                .map(|p| reveal_button("reveal-instructions".into(), p, false).into_any_element());
            let head = self.section_head(
                section.clone(),
                title_row("User instructions", badges),
                button,
                false,
                cx,
            );
            body.add_item(section.clone(), None, true, head);
            // A copy, so the files below can borrow `cx` again.
            let theme = cx.theme().clone();
            if let Some(why) = info.elsewhere {
                body.add(div().pl_6().text_sm().text_color(muted).child(why));
            }
            for (i, note) in info.instructions.iter().enumerate() {
                let path = match &note.link {
                    Some(to) => format!("{} → {}", note.path.display(), to.display()),
                    None => note.path.display().to_string(),
                };
                if !open {
                    body.add(
                        div()
                            .pl_6()
                            .text_xs()
                            .text_color(muted)
                            .font_family(theme.mono_font_family.clone())
                            .truncate()
                            .child(path),
                    );
                    continue;
                }
                let key = format!("{}/note/{}", agent.label(), note.path.display());
                let shared = is_shared(note);
                let text = match &note.text {
                    None => div().text_sm().text_color(muted).child("(not there)"),
                    Some(text) => self.markdown_view(
                        &key,
                        NoteFile {
                            path: &note.path,
                            text,
                            link: note.link.as_deref(),
                            tokens: None,
                        },
                        shared,
                        cx,
                    ),
                };
                let lit = self.cursor_frame(&key, cx);
                let row = div()
                    .w_full()
                    .min_w_0()
                    .child(
                        reveal_menu(format!("note-{i}").into(), note.path.clone())
                            .px_1()
                            .py(upx(2.))
                            .rounded_md()
                            .when_some(lit, |d, bg| d.bg(bg))
                            .text_xs()
                            .text_color(muted)
                            .font_family(theme.mono_font_family.clone())
                            .child(path),
                    )
                    .when(shared, |d| {
                        d.child(
                            h_flex()
                                .px_1()
                                .gap_1()
                                .text_xs()
                                .text_color(muted)
                                .child("A link to the instructions every agent shares. Editing it edits them for all.")
                                .child(
                                    div()
                                        .id(SharedString::from(format!("open-shared-{i}")))
                                        .text_color(theme.link)
                                        .cursor_pointer()
                                        .hover(|s| s.underline())
                                        .child("Shared setup")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            window.focus(&this.tree_focus, cx);
                                            this.select(NodeId::Shared, cx);
                                        })),
                                ),
                        )
                    })
                    .child(div().pt_1().pb_2().child(text));
                body.add_item(key, Some(section.clone()), false, row.pl_5());
            }

            let key = agent.label().to_string();
            self.skills_section(&mut body, &key, &info.skills, cx);
            if let Some(memory) = &info.memory {
                self.memory_section(&mut body, &key, memory, cx);
            }
        }

        let header = v_flex()
            .px_4()
            .py_3()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .child(agent_mark(agent, 20., cx))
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
            .child(version);
        self.panel_frame("agent-info", header, body, cx)
    }

    /// A project folder's own skills and memory notes, for one agent.
    fn render_project(
        &self,
        agent: AgentKind,
        profile: Option<String>,
        name: &str,
        path: &str,
        sessions: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let project = self
            .projects
            .get(&(agent, profile.clone(), path.to_string()))
            .and_then(|p| p.project.as_ref());
        let mut body = PanelBody::default();
        match project {
            None => body.add(div().pt_4().text_sm().text_color(muted).child("Reading…")),
            Some(project) if project.skills.is_empty() && project.memory.is_none() => body.add(
                div()
                    .pt_4()
                    .text_sm()
                    .text_color(muted)
                    .child("These sessions have no folder recorded, so there are no project skills or memory to show."),
            ),
            Some(project) => {
                let key = format!("{}:{path}", agent.label());
                if let Some(memory) = &project.memory {
                    self.memory_section(&mut body, &key, memory, cx);
                }
                self.skills_section(&mut body, &key, &project.skills, cx);
            }
        }
        let folder = path.to_string();
        let project_profile = profile.clone();
        // Sessions with no folder recorded sit under a name, not a path.
        let has_path = Path::new(path).is_absolute();
        // Until the folder is read, take it to be there.
        let found = project.is_none_or(|p| p.found);
        let copied = self.copied.as_ref().is_some_and(|(p, _)| p == path);
        let (to_copy, to_open) = (path.to_string(), PathBuf::from(path));
        let header = v_flex()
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
                    .when(has_path, |row| {
                        row.child(
                            Button::new("copy-folder-path")
                                .icon(if copied {
                                    IconName::CopyCheck
                                } else {
                                    IconName::Copy
                                })
                                .label(if copied { "Copied" } else { "Copy path" })
                                .ghost()
                                .small()
                                .tooltip(format!("Copies {path}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_path(to_copy.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new("open-folder")
                                .icon(IconName::FolderOpen)
                                .label(REVEAL)
                                .ghost()
                                .small()
                                .disabled(!found)
                                .tooltip(if found {
                                    format!("Opens {path}")
                                } else {
                                    "The folder is not there any more".into()
                                })
                                .on_click(move |_, _, cx| cx.open_with_system(&to_open)),
                        )
                    })
                    .child(
                        Button::new("read-project")
                            .icon(IconName::RefreshCw)
                            .label("Refresh")
                            .ghost()
                            .small()
                            .tooltip("Read the project's skills and memory again")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.read_project(agent, profile.clone(), folder.clone(), cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(div().text_xs().text_color(muted).child(format!(
                "{}{} · {path} · {}",
                agent.label(),
                project_profile.map_or(String::new(), |p| format!(" ({p})")),
                plural(sessions, "session")
            )));
        self.panel_frame("project-info", header, body, cx)
    }

    /// Puts a folder's path on the clipboard, and says so on its button
    /// for a moment.
    fn copy_path(&mut self, path: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
        let reset = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        });
        self.copied = Some((path, reset));
        cx.notify();
    }

    /// The agent or project panel around its header and body: it takes the
    /// keys, scrolls, and remembers its stops for the keys to move through.
    fn panel_frame(
        &self,
        id: &'static str,
        header: impl IntoElement,
        body: PanelBody,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reveal = self.panel_reveal.get();
        if reveal > 0
            && let Some(key) = &self.panel_cursor
            && let Some(item) = body.items.iter().find(|i| &i.key == key)
        {
            self.agent_scroll.scroll_to_top_of_item(item.child);
            self.panel_reveal.set(reveal - 1);
            if reveal > 1 {
                cx.notify();
            }
        }
        *self.panel_items.borrow_mut() = body.items;
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .track_focus(&self.panel_focus)
            .key_context(PANEL)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.panel_focus, cx);
                    cx.notify();
                }),
            )
            .on_action(cx.listener(Self::switch_pane))
            .on_action(cx.listener(Self::focus_search))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.panel_step(-1, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.panel_step(1, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.panel_go(0, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| {
                let last = this.panel_items.borrow().len().saturating_sub(1);
                this.panel_go(last, cx)
            }))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.panel_open(true, cx)))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.panel_open(false, cx)))
            .on_action(cx.listener(|this, _: &Toggle, _, cx| this.panel_toggle(cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.panel_page(-1., cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.panel_page(1., cx)))
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        v_flex()
                            .id(id)
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.agent_scroll)
                            .px_4()
                            .pb_4()
                            .children(body.children),
                    )
                    .child(scrollbar("panel-scrollbar", &self.agent_scroll)),
            )
            .into_any_element()
    }

    /// The panel's stop under the cursor, by its place in the panel.
    fn panel_index(&self) -> Option<usize> {
        let key = self.panel_cursor.as_ref()?;
        self.panel_items.borrow().iter().position(|i| &i.key == key)
    }

    /// Puts the panel's cursor on a stop and scrolls it into view.
    fn panel_go(&mut self, ix: usize, cx: &mut Context<Self>) {
        let item = self.panel_items.borrow().get(ix).cloned();
        if let Some(item) = item {
            self.panel_cursor = Some(item.key);
            self.agent_scroll.scroll_to_item(item.child);
            cx.notify();
        }
    }

    fn panel_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.panel_items.borrow().len();
        if count == 0 {
            return;
        }
        let ix = match self.panel_index() {
            Some(ix) => (ix as isize + by).clamp(0, count as isize - 1) as usize,
            None => 0,
        };
        self.panel_go(ix, cx);
    }

    /// → opens the stop, or goes into it when it is open; ← closes it, or
    /// goes back to the section it is in.
    fn panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.panel_index() else {
            return self.panel_step(0, cx);
        };
        let items = self.panel_items.borrow().clone();
        let item = &items[ix];
        let is_open = self.panel_open.contains(&item.key);
        if open {
            if item.opens && !is_open {
                self.toggle_opened(&item.key.clone(), cx);
            } else if items.get(ix + 1).and_then(|i| i.parent.as_ref()) == Some(&item.key) {
                self.panel_go(ix + 1, cx);
            }
        } else if item.opens && is_open {
            self.toggle_opened(&item.key.clone(), cx);
        } else if let Some(parent) = &item.parent
            && let Some(up) = items.iter().position(|i| &i.key == parent)
        {
            self.panel_go(up, cx);
        }
    }

    fn panel_toggle(&mut self, cx: &mut Context<Self>) {
        let item = self
            .panel_index()
            .and_then(|ix| self.panel_items.borrow().get(ix).cloned());
        match item {
            Some(item) if item.opens => self.toggle_opened(&item.key, cx),
            Some(_) => {}
            None => self.panel_step(0, cx),
        }
    }

    /// Scrolls the panel by `pages` screens.
    fn panel_page(&mut self, pages: f32, cx: &mut Context<Self>) {
        let page = (self.agent_scroll.bounds().size.height - upx(LINE)).max(upx(LINE));
        let max = self.agent_scroll.max_offset().y;
        let mut offset = self.agent_scroll.offset();
        offset.y = (offset.y - page * pages).clamp(-max, px(0.));
        self.agent_scroll.set_offset(offset);
        cx.notify();
    }

    /// The background of a panel stop: lit when the cursor is on it.
    fn cursor_frame(&self, key: &str, cx: &App) -> Option<Hsla> {
        (self.panel_cursor.as_deref() == Some(key)).then(|| cursor_bg(cx, self.panel_focused.get()))
    }

    /// Opens or closes a panel section, skill or memory note, and puts
    /// the panel's cursor on it.
    fn toggle_opened(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.panel_open.remove(key) {
            self.panel_open.insert(key.to_string());
            self.panel_reveal.set(2);
        }
        self.panel_cursor = Some(key.to_string());
        cx.notify();
    }

    /// A section heading that opens and closes the section, with an
    /// optional button at the right. `rule` draws a line above it, to
    /// part it from the section before.
    fn section_head(
        &self,
        key: String,
        title: Div,
        button: Option<AnyElement>,
        rule: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.panel_open.contains(&key);
        let (muted, border) = (cx.theme().muted_foreground, cx.theme().border);
        let lit = self.cursor_frame(&key, cx);
        section_rule(rule, border).child(
            h_flex()
                .px_1()
                .rounded_md()
                .when_some(lit, |d, bg| d.bg(bg))
                .py_1()
                .gap_2()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("head-{key}")))
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .cursor_pointer()
                        .child(chevron(open, muted))
                        .child(title)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.panel_focus, cx);
                            this.toggle_opened(&key, cx)
                        })),
                )
                .children(button),
        )
    }

    /// A skill or memory note: its name, and when opened, its Markdown.
    fn note_row(
        &self,
        key: String,
        number: Option<usize>,
        name: &str,
        file: NoteFile,
        source: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let NoteFile {
            path, link, tokens, ..
        } = file;
        let width = skill_row_width(source.is_some());
        let open = self.panel_open.contains(&key);
        let edited = self.is_edited(path, cx);
        let preview = open.then(|| {
            div()
                .ml_5()
                .mt_1()
                .mb_2()
                .pl_3()
                .border_l_2()
                .border_color(cx.theme().border)
                .child(self.markdown_view(&key, file, false, cx))
        });
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let lit = self.cursor_frame(&key, cx);
        div().w_full().min_w_0().child(
            reveal_menu(format!("row-{key}").into(), path.to_path_buf())
                .w_full()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("rowhead-{key}")))
                        .px_1()
                        .rounded_md()
                        .when_some(lit, |d, bg| d.bg(bg))
                        .py_1()
                        .gap_1()
                        .cursor_pointer()
                        .child(chevron(open, muted))
                        .when_some(number, |d, n| {
                            d.child(
                                div()
                                    .flex_none()
                                    .min_w(upx(36.))
                                    .text_sm()
                                    .text_color(muted)
                                    .child(n.to_string()),
                            )
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .when(tokens.is_some(), |d| d.max_w(upx(width)))
                                .child(div().min_w_0().text_sm().truncate().child(name.to_string()))
                                .when(edited, |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .size(px(7.))
                                            .rounded_full()
                                            .bg(theme.warning),
                                    )
                                })
                                .when_some(link, |d, to| {
                                    d.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(format!("→ {}", to.display())),
                                    )
                                })
                                .when_some(tokens, |d, (header, body)| {
                                    d.child(div().flex_1())
                                        .child(token_column(tokens::format(header), muted))
                                        .child(token_column(tokens::format(body), muted))
                                })
                                .children(source),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.panel_focus, cx);
                            this.toggle_opened(&key, cx)
                        })),
                )
                .children(preview),
        )
    }

    /// Skills, folded until opened: numbered, under the folder each came
    /// from, with a button to open the folder.
    fn skills_section(
        &self,
        body: &mut PanelBody,
        key: &str,
        dirs: &[SkillDir],
        cx: &mut Context<Self>,
    ) {
        let key = format!("{key}/skills");
        let total = agent_info::skill_count(dirs);
        let muted = cx.theme().muted_foreground;
        let (header, body_tokens) = agent_info::skill_tokens(dirs);
        let mut badges = vec![badge(total.to_string(), muted)];
        if let Some(n) = self.update_count(dirs).filter(|n| *n > 0) {
            badges.push(badge(plural(n, "update"), cx.theme().link));
        }
        badges.push(div().text_xs().text_color(muted).child(format!(
            "{} header · {} body tokens",
            tokens::format(header),
            tokens::format(body_tokens)
        )));
        let title = title_row("Skills", badges);
        let head = self.section_head(key.clone(), title, None, !body.is_empty(), cx);
        body.add_item(key.clone(), None, true, head);
        if !self.panel_open.contains(&key) {
            return;
        }
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        if total == 0 {
            let names: Vec<String> = dirs.iter().map(|d| d.path.display().to_string()).collect();
            let errors = dirs
                .iter()
                .filter_map(|d| Some(format!("{}: {}", d.path.display(), d.error.as_ref()?)));
            body.add(
                v_flex()
                    .pl_6()
                    .text_sm()
                    .text_color(muted)
                    .child(format!("No skills in {}.", names.join(" or ")))
                    .children(errors.map(|e| div().text_color(cx.theme().danger).child(e))),
            );
            return;
        }
        let mut number = 0;
        for (d, dir) in dirs
            .iter()
            .enumerate()
            .filter(|(_, d)| !d.skills.is_empty())
        {
            let mut label = match &dir.link {
                Some(to) => format!(
                    "{} → {} · {}",
                    dir.path.display(),
                    to.display(),
                    dir.skills.len()
                ),
                None => format!("{} · {}", dir.path.display(), dir.skills.len()),
            };
            match &dir.source {
                SkillSource::Own => {}
                SkillSource::Shared => label.push_str(" · shared by agents"),
                SkillSource::BuiltIn => label.push_str(" · built in"),
                SkillSource::Plugin(name) => label.push_str(&format!(" · plugin {name}")),
                SkillSource::App => label.push_str(" · the Claude app's, for its sessions"),
            }
            body.add(
                h_flex()
                    .pl_6()
                    .pt_2()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .font_family(mono.clone())
                            .child(label),
                    )
                    .child(reveal_button(
                        format!("reveal-skills-{d}").into(),
                        dir.path.clone(),
                        true,
                    )),
            );
            if let Some(lock) = &dir.lock {
                self.ensure_check(lock, cx);
            }
            let width = skill_row_width(dir.lock.is_some());
            let summary = match &dir.lock {
                Some(lock) => self.skills_summary(lock, dir, cx),
                None => div().flex_1(),
            };
            // Laid out like a skill's row (its indent, then the row's own
            // padding) so the names sit over the counts.
            body.add(
                div().pl_5().child(
                    h_flex()
                        .px_1()
                        .gap_1()
                        .child(div().invisible().child(chevron(false, muted)))
                        .child(div().flex_none().min_w(upx(36.)))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .max_w(upx(width))
                                .gap_1()
                                .child(summary)
                                .child(column_name(
                                    format!("header-{d}"),
                                    "header",
                                    HEADER_TIP,
                                    muted,
                                ))
                                .child(column_name(format!("body-{d}"), "body", BODY_TIP, muted))
                                // One child, as a skill's source cell is:
                                // two would add a gap and pull the token
                                // columns out of line with the counts.
                                .when(dir.lock.is_some(), |d| {
                                    d.child(
                                        h_flex()
                                            .flex_none()
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(upx(SOURCE_W))
                                                    .pl_3()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child("installed from"),
                                            )
                                            .child(div().flex_none().w(upx(ACTION_W))),
                                    )
                                }),
                        ),
                ),
            );
            if let Some(output) = dir.lock.as_ref().and_then(|l| self.update_output(l, cx)) {
                body.add(output);
            }
            for skill in dir.skills.iter().take(MAX_LISTED) {
                number += 1;
                let item = format!("{key}/{}", skill.path.display());
                let source = dir
                    .lock
                    .as_ref()
                    .map(|lock| self.source_cell(lock, &skill.name, cx));
                let row = self.note_row(
                    item.clone(),
                    Some(number),
                    &skill.name,
                    NoteFile {
                        path: &skill.path,
                        text: &skill.text,
                        link: skill.link.as_deref(),
                        tokens: Some((skill.header_tokens, skill.body_tokens)),
                    },
                    source,
                    cx,
                );
                body.add_item(item, Some(key.clone()), true, row.pl_5());
            }
            if dir.skills.len() > MAX_LISTED {
                number += dir.skills.len() - MAX_LISTED;
                body.add(
                    div()
                        .pl_6()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("and {} more", dir.skills.len() - MAX_LISTED)),
                );
            }
        }
    }

    /// Memory notes, folded until opened. Each note opens on its own to
    /// show its Markdown.
    fn memory_section(
        &self,
        body: &mut PanelBody,
        key: &str,
        memory: &Memory,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{key}/memory");
        let button = reveal_button(
            "reveal-memory".into(),
            memory.path.clone(),
            memory.path.is_dir(),
        );
        let muted = cx.theme().muted_foreground;
        let title = title_row("Memory", [badge(plural(memory.files.len(), "note"), muted)]);
        let head = self.section_head(
            key.clone(),
            title,
            Some(button.into_any_element()),
            !body.is_empty(),
            cx,
        );
        body.add_item(key.clone(), None, true, head);
        if !self.panel_open.contains(&key) {
            return;
        }
        for file in memory.files.iter().take(MAX_LISTED) {
            let item = format!("{key}/{}", file.path.display());
            let row = self.note_row(
                item.clone(),
                None,
                &file.name,
                NoteFile::plain(&file.path, &file.text),
                None,
                cx,
            );
            body.add_item(item, Some(key.clone()), true, row.pl_5());
        }
        if memory.files.len() > MAX_LISTED {
            let muted = cx.theme().muted_foreground;
            body.add(
                div()
                    .pl_6()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("and {} more", memory.files.len() - MAX_LISTED)),
            );
        }
    }

    fn render_pane(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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
            RowKind::Shared => return self.render_shared(cx),
            RowKind::Agent { agent, folders } => {
                return self.render_agent(*agent, *folders, cx);
            }
            RowKind::Folder {
                path,
                sessions,
                scratch: false,
                name,
            } => {
                let NodeId::Folder(agent, profile, _) = &row.id else {
                    unreachable!("a folder row has a folder id")
                };
                return self.render_project(*agent, profile.clone(), name, path, *sessions, cx);
            }
            RowKind::Profile {
                name,
                folders,
                sessions,
            } => {
                return empty(format!(
                    "{name}: {} in {}. Press → to open.",
                    plural(*sessions, "session"),
                    plural(*folders, "folder")
                ));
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
            cursor: self.entry_cursor,
            focused: self.transcript_focus.is_focused(window),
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
                        "{}{}{} · {folder}{}",
                        agent.label(),
                        session
                            .profile
                            .as_ref()
                            .map_or(String::new(), |p| format!(" ({p})")),
                        match &session.account {
                            Some(a) if sessions::SHOW_ACCOUNTS && a.is_known() => format!(
                                " · {} (account {}, {})",
                                a.label(),
                                sessions::short_id(&a.account_id),
                                if a.known_from == KnownFrom::DesktopApp {
                                    "from the desktop app"
                                } else {
                                    "from Remote Control"
                                }
                            ),
                            _ => String::new(),
                        },
                        session.path.display()
                    )))
                    .when_some(unknown_account(session), |d, text| {
                        d.child(div().text_xs().text_color(muted).child(text))
                    })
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
                    .on_action(cx.listener(|this, _: &LineUp, _, cx| this.step_entry(false, cx)))
                    .on_action(cx.listener(|this, _: &LineDown, _, cx| this.step_entry(true, cx)))
                    .on_action(cx.listener(|this, _: &Toggle, _, cx| this.fold_entry(None, cx)))
                    .on_action(cx.listener(|this, _: &Right, _, cx| this.fold_entry(Some(true), cx)))
                    .on_action(cx.listener(|this, _: &Left, _, cx| this.fold_entry(Some(false), cx)))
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
    /// The part the keys are on, by its place on screen.
    cursor: Option<usize>,
    /// Whether the transcript has the keys.
    focused: bool,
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
    let here = parts.cursor == Some(on_screen);
    let view = parts.view.clone();
    v_flex()
        .id(("entry", ix))
        .py_2()
        .px_2()
        .gap_1()
        .rounded_md()
        .when(here, |d| d.bg(cursor_bg(cx, parts.focused)))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = view.update(cx, |this, cx| {
                this.entry_cursor = Some(on_screen);
                cx.notify();
            });
        })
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

/// What the agent and project panels list, and which of those are stops
/// for the keys.
#[derive(Default)]
struct PanelBody {
    children: Vec<AnyElement>,
    items: Vec<PanelItem>,
}

/// The file a skill or memory note shows: where it is, its text, and
/// where its folder points when that is a link.
struct NoteFile<'a> {
    path: &'a Path,
    text: &'a str,
    link: Option<&'a Path>,
    /// A skill's header and body tokens, shown in columns at the right of
    /// its row.
    tokens: Option<(usize, usize)>,
}

impl<'a> NoteFile<'a> {
    fn plain(path: &'a Path, text: &'a str) -> Self {
        Self {
            path,
            text,
            link: None,
            tokens: None,
        }
    }
}

/// A stop for the keys in a panel.
#[derive(Clone)]
struct PanelItem {
    key: String,
    /// The section the stop is in.
    parent: Option<String>,
    /// Whether it opens and closes.
    opens: bool,
    /// Its place among the panel's children, to scroll to it.
    child: usize,
}

impl PanelBody {
    fn is_empty(&self) -> bool {
        self.children.is_empty()
    }

    fn add(&mut self, element: impl IntoElement) {
        self.children.push(
            div()
                .flex_none()
                .w_full()
                .min_w_0()
                .child(element)
                .into_any_element(),
        );
    }

    fn add_item(
        &mut self,
        key: String,
        parent: Option<String>,
        opens: bool,
        element: impl IntoElement,
    ) {
        self.items.push(PanelItem {
            key,
            parent,
            opens,
            child: self.children.len(),
        });
        self.add(element);
    }
}

/// The background of the row or part the keys are on: strong while its
/// list has the keys, faint when it does not.
/// It is the theme's text-selection color, which stays a clear tint in
/// light and dark themes alike.
fn cursor_bg(cx: &App, focused: bool) -> Hsla {
    Hsla {
        a: if focused { 0.35 } else { 0.15 },
        ..cx.theme().selection
    }
}

/// ▸ or ▾, for something that opens.
fn chevron(open: bool, color: Hsla) -> Icon {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .small()
    .text_color(color)
}

/// A section's title in a panel: a step larger than the text under it,
/// so the sections stand apart.
fn section_title(text: &str) -> Div {
    div()
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.to_string())
}

/// The space above a section, with a line when it follows another one.
fn section_rule(rule: bool, border: Hsla) -> Div {
    div()
        .w_full()
        .min_w_0()
        .mt_3()
        .when(rule, |d| d.pt_3().border_t_1().border_color(border))
}

/// The tag a Claude Code session's row shows: its organization, in a
/// colour of its own, or "Unknown" when that can't be worked out.
fn account_tag(
    session: &SessionInfo,
    colors: &HashMap<String, Hsla>,
) -> Option<(SharedString, Option<Hsla>)> {
    if !sessions::SHOW_ACCOUNTS || session.agent != AgentKind::Claude {
        return None;
    }
    Some(match &session.account {
        Some(a) if a.is_known() => (a.label().into(), colors.get(&a.organization_id).copied()),
        _ => ("Unknown".into(), None),
    })
}

/// A colour for each organization the sessions ran as, in the order of
/// their ids, so each keeps its colour from one start to the next and the
/// first six differ.
fn account_colors(sessions: &[SessionInfo]) -> HashMap<String, Hsla> {
    // Violet, teal, orange, blue, green, pink.
    const HUES: [f32; 6] = [0.73, 0.47, 0.07, 0.58, 0.3, 0.93];
    let mut ids: Vec<&str> = sessions
        .iter()
        .filter_map(|s| s.account.as_ref().filter(|a| a.is_known()))
        .map(|a| a.organization_id.as_str())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter()
        .enumerate()
        .map(|(i, id)| (id.to_string(), hsla(HUES[i % HUES.len()], 0.55, 0.45, 1.)))
        .collect()
}

/// What the transcript header says of a Claude Code session whose account
/// can't be worked out, with who its profile is signed in to now.
fn unknown_account(session: &SessionInfo) -> Option<String> {
    if !sessions::SHOW_ACCOUNTS
        || session.agent != AgentKind::Claude
        || session.account.as_ref().is_some_and(Account::is_known)
    {
        return None;
    }
    let mut text = "Unknown account: the desktop app has no record of this session, and the transcript doesn't say.".to_string();
    if let Some(now) = &session.account {
        let profile = session.profile.as_deref().unwrap_or("~/.claude");
        text.push_str(&format!(" {profile} is signed in to {} now.", now.label()));
    }
    Some(text)
}

/// A small pill after a section's title: a count, or how the section
/// stands, in that colour.
fn badge(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .px_2()
        .rounded_full()
        .text_xs()
        .text_color(color)
        .bg(color.opacity(0.12))
        .child(text.into())
}

/// A section's title followed by its badges.
fn title_row(text: &str, badges: impl IntoIterator<Item = Div>) -> Div {
    h_flex()
        .min_w_0()
        .gap_2()
        .child(section_title(text))
        .children(badges)
}

/// How wide a skill's name and its token columns are at most, so the
/// counts stay near the name on a wide panel.
const SKILL_ROW: f32 = 520.;

/// The space `gap_1` puts between the token columns and the source cell.
const ROW_GAP: f32 = 4.;

/// How wide a skill's row is at most, and its column names' row: the same
/// for both, and with the source cell's width and the gap before it, so
/// the token columns sit at the same place in every folder of skills.
fn skill_row_width(with_source: bool) -> f32 {
    if with_source {
        SKILL_ROW + ROW_GAP + SOURCE_W + ACTION_W
    } else {
        SKILL_ROW
    }
}

/// What the skill columns count, said when the pointer is on their names.
const HEADER_TIP: &str =
    "Header tokens: the skill's name and description, which every session loads";
const BODY_TIP: &str =
    "Body tokens: the rest of SKILL.md after its front matter, loaded when the skill is used";

/// A right-aligned column of a skill's row, the same width in every row so
/// the counts line up.
fn token_column(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .w(upx(64.))
        .text_right()
        .text_xs()
        .text_color(color)
        .child(text.into())
}

/// A column's name over the skill counts, with a tooltip saying what it counts.
fn column_name(id: String, name: &'static str, tip: &'static str, color: Hsla) -> Stateful<Div> {
    token_column(name, color)
        .id(SharedString::from(id))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
        })
}

/// A button that shows a file in the file manager, or opens a folder.
fn reveal_button(id: SharedString, path: PathBuf, open: bool) -> Button {
    Button::new(id)
        .icon(IconName::FolderOpen)
        .label(REVEAL)
        .ghost()
        .xsmall()
        .tooltip(path.display().to_string())
        .on_click(move |_, _, cx| {
            if open {
                cx.open_with_system(&path)
            } else {
                cx.reveal_path(&path)
            }
        })
}

/// An element whose right-click menu shows `path` in the file manager.
fn reveal_menu(id: SharedString, path: PathBuf) -> ContextMenu<Stateful<Div>> {
    div().id(id).context_menu(move |menu, _, _| {
        let path = path.clone();
        menu.item(PopupMenuItem::new(REVEAL).on_click(move |_, _, cx| cx.reveal_path(&path)))
    })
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

/// The file dg-ui keeps the window's place in.
pub fn window_file() -> std::path::PathBuf {
    agent_manager_core::data_dir().join(dg_ui::window::FILE)
}

/// Where the window opens: where it was last time, maximized if it was, or
/// in the middle of the main screen. Agent Manager 0.3 kept the place in
/// settings.json; it is carried over once.
pub fn window_bounds(settings: &Settings, cx: &App) -> WindowBounds {
    let legacy = settings.window.map(|p| dg_ui::window::Place {
        x: p.x,
        y: p.y,
        width: p.width,
        height: p.height,
        maximized: false,
    });
    dg_ui::window::bounds(&window_file(), size(px(1200.), px(760.)), || legacy, cx)
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_tree) {
            window.focus(&self.tree_focus, cx);
        }
        self.panel_focused.set(self.panel_focus.is_focused(window));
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
                    .child(self.render_pane(window, cx)),
            )
            .child(
                StatusBar::new(self.updater.clone())
                    .child(div().text_xs().text_color(muted).child(count))
                    .child(div().text_xs().text_color(muted).child(self.status.clone()))
                    .theme(self.themes.clone()),
            )
    }
}

/// The agent's own mark, `size` pixels square. Codex's (OpenAI's knot) and
/// Cursor's are one colour, drawn in the text colour so they show on light
/// and dark themes.
fn agent_mark(agent: AgentKind, size: f32, cx: &App) -> AnyElement {
    let path = match agent {
        AgentKind::Claude => "agents/claude.svg",
        AgentKind::Codex => "agents/codex.svg",
        AgentKind::Cursor => "agents/cursor.svg",
        AgentKind::Gemini => "agents/gemini.svg",
        AgentKind::Antigravity => "agents/antigravity.svg",
    };
    if matches!(agent, AgentKind::Codex | AgentKind::Cursor) {
        Icon::empty()
            .path(path)
            .size(upx(size))
            .text_color(cx.theme().foreground)
            .into_any_element()
    } else {
        img(path).flex_none().size(upx(size)).into_any_element()
    }
}
