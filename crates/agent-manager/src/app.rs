//! The main window: the session tree at the left (agent, folder, session,
//! child sessions) with a search box, the selected session's transcript at
//! the right, and the status bar (dg-ui's, the same in every app): the
//! update offer at the left, the session count, and the theme button at the
//! right. The tree is driven from the keyboard as well as the mouse.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use agent_manager_core::image::{self as picture, Unshown};
use agent_manager_core::sessions::{self, ChildKind, Entry, EntryKind, Role, SessionInfo};
use agent_manager_core::settings::{Settings, WindowPlace};
use agent_manager_core::tree::{self, Move, NodeId, Row, RowKind, Tree};
use dg_ui::status_bar::StatusBar;
use dg_ui::theme_button::ThemeButton;
use dg_ui::update::UpdateStatus;
use dg_ui::zoom::upx;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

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
        };
        this.scan(cx);
        this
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
        if let NodeId::Session(_, session) = &id {
            self.open(session.clone(), cx);
        }
        cx.notify();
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
        self.load_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPEN_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.status = format!("Reading {}…", session.title).into();
                cx.notify();
            });
            let path = session.path.clone();
            let result = cx
                .background_spawn(async move {
                    sessions::load(&session)
                        .map(|entries| entries.into_iter().map(Shown::new).collect::<Vec<_>>())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(entries) => {
                        this.status = format!("{} parts", entries.len()).into();
                        this.transcript_list.reset(entries.len());
                        this.transcript = Rc::new(entries);
                    }
                    Err(err) => {
                        this.status = format!("{}: {err:#}", path.display()).into();
                    }
                }
                cx.notify();
            });
        }));
    }

    /// A key press in the tree.
    fn go(&mut self, mv: Move, window: &mut Window, cx: &mut Context<Self>) {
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
    /// or a session that was already selected.
    fn click_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.tree_focus, cx);
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        let toggle = row.expandable
            && (!matches!(row.kind, RowKind::Session { .. })
                || self.selected.as_ref() == Some(&row.id));
        self.select(row.id.clone(), cx);
        if toggle {
            self.set_expanded(row.id, !row.expanded, cx);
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
                    ),
            )
            .child(
                div()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .text_xs()
                    .text_color(muted)
                    .child("↑↓ move · ←→ fold · ⌫ parent · / search · Tab transcript"),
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
        let is_selected = self.selected.as_ref() == Some(&row.id);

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

        let (icon, name, meta, badge): (Option<IconName>, String, String, Option<&str>) =
            match &row.kind {
                RowKind::Agent { agent, folders } => (
                    Some(IconName::Sparkles),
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
                        IconName::Inbox
                    } else if row.expanded {
                        IconName::FolderOpen
                    } else {
                        IconName::Folder
                    }),
                    name.clone(),
                    sessions.to_string(),
                    None,
                ),
                RowKind::Session { index, children } => {
                    let session = &self.sessions[*index];
                    let kind = session.child_kind();
                    let icon = kind.map(|k| match k {
                        ChildKind::Subagent => IconName::Bot,
                        ChildKind::Fork => IconName::GitFork,
                        ChildKind::Started => IconName::CornerDownRight,
                        ChildKind::Continued => IconName::IterationCw,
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
            .when_some(icon, |d, icon| {
                d.child(Icon::new(icon).size(upx(14.)).text_color(if is_top {
                    accent
                } else {
                    muted
                }))
            })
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
            .on_click(cx.listener(move |this, _, window, cx| this.click_row(ix, window, cx)))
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
                return empty(format!(
                    "{}: {}. Press → to open, ← to fold.",
                    agent.label(),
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
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(session.title.clone()),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} · {folder}{}",
                        agent.label(),
                        session.path.display()
                    ))),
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
                        list(self.transcript_list.clone(), move |ix, _, cx| {
                            render_entry(&transcript[ix], cx).into_any_element()
                        })
                        .size_full()
                        .px_4(),
                    ),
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

/// One part of the transcript: a label line (who, what, when) and its body:
/// text, or a picture scaled down to fit.
fn render_entry(shown: &Shown, cx: &App) -> AnyElement {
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
            .child(if empty {
                "(empty)".to_string()
            } else {
                body.to_string()
            })
            .into_any_element()
    };
    let ((label, accent), body) = match &entry.kind {
        EntryKind::Text(body) => (who(false), text(body, false, false)),
        EntryKind::Thinking(body) => (("Thinking".to_string(), muted), text(body, true, false)),
        EntryKind::ToolUse { name, input } => (
            (format!("Tool · {name}"), theme.info),
            text(input, false, true),
        ),
        EntryKind::ToolResult { output, is_error } => {
            let head = if *is_error {
                ("Error".to_string(), theme.danger)
            } else {
                ("Result".to_string(), muted)
            };
            (head, text(output, false, true))
        }
        EntryKind::Image { picture, from_tool } => {
            let (label, accent) = who(*from_tool);
            let (w, h) = (picture.width as f32, picture.height as f32);
            let scale = (PICTURE_MAX.0 / w).min(PICTURE_MAX.1 / h).min(1.);
            let (w, h) = (w * scale, h * scale);
            // Sized from the file's header, so the row does not change
            // height when the picture has been decoded.
            let frame = div()
                .w(upx(w + 2.))
                .h(upx(h + 2.))
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .overflow_hidden()
                .when_some(shown.picture.clone(), |d, image| {
                    d.child(
                        img(image)
                            .w(upx(w))
                            .h(upx(h))
                            .object_fit(ObjectFit::Contain),
                    )
                });
            (
                (
                    format!("{label} · {} × {}", picture.width, picture.height),
                    accent,
                ),
                frame.into_any_element(),
            )
        }
        EntryKind::Unshown { why, from_tool } => {
            let why = match why {
                Unshown::Format(kind) => format!("A picture the app cannot draw ({kind})."),
                Unshown::TooLarge => "A picture too large to show.".to_string(),
                Unshown::Broken => "A picture that could not be read.".to_string(),
            };
            (who(*from_tool), text(&why, true, false))
        }
    };
    // RFC 3339: the time of day is characters 11 to 19.
    let time = entry.timestamp.get(11..19).unwrap_or("").to_string();
    v_flex()
        .py_2()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(accent)
                        .child(label),
                )
                .child(div().text_color(muted).child(time)),
        )
        .child(
            div()
                .pl_2()
                .border_l_2()
                .border_color(accent.opacity(0.5))
                .child(body),
        )
        .into_any_element()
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
