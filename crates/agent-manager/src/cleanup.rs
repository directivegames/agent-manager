//! The clean-up dialog: pick how old a session must be, see the sessions
//! that are, untick any to keep, and move the rest to the Recycle Bin. The
//! dialog stays open while they move, one session and its children at a
//! time, and shows how far it has got and what could not be moved. The grip
//! at its bottom-right corner makes it wider and the list taller.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::time::SystemTime;

use agent_manager_core::cleanup::{self, AgeUnit, Family, MinAge};
use agent_manager_core::sessions::{self, SessionInfo};
use agent_manager_core::trash;
use agent_manager_core::tree::{self, NodeId, SCRATCH};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Height of one row of the list.
const ROW_HEIGHT: f32 = 28.;
/// The dialog's width when it opens, and the least it can be.
const WIDTH: f32 = 620.;
const MIN_WIDTH: f32 = 480.;
/// How many rows the list shows when it opens, and the fewest.
const ROWS: f32 = 8.;
const MIN_ROWS: f32 = 4.;
/// Room the dialog needs around the list: its title, the boxes above the
/// list and the buttons below it.
const AROUND_LIST: f32 = 360.;

/// What is dragged while the grip resizes the dialog.
struct Resize;

impl Render for Resize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// What the dialog tells its owner.
pub enum CleanupEvent {
    /// These sessions, by id, are about to be moved to the Recycle Bin.
    /// `age` is the age picked, to offer again next time.
    Started { ids: Vec<String>, age: MinAge },
    /// Moving ended, done or stopped. `summary` says what happened.
    Finished { summary: String },
}

/// Where the clean-up stands.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// Picking the age and the sessions.
    Choosing,
    /// Moving them; `stopping` once Stop was pressed, to stop after the
    /// session being moved.
    Moving { stopping: bool },
    /// Done, or stopped part way.
    Done { stopped: bool },
}

pub struct CleanupView {
    /// The sessions when the dialog opened.
    sessions: Vec<SessionInfo>,
    scope: Option<NodeId>,
    count: Entity<InputState>,
    unit: AgeUnit,
    /// The old sessions, oldest first.
    found: Vec<Family>,
    /// The families the user unticked, by their root.
    kept: HashSet<usize>,
    /// Whether the count box holds a number above 0.
    valid: bool,
    focus_count: bool,
    list_scroll: UniformListScrollHandle,
    width: Pixels,
    list_height: Pixels,
    /// Where a drag of the grip started, and the size then.
    resize_from: Option<(Point<Pixels>, Pixels, Pixels)>,
    stage: Stage,
    /// How many families are being moved.
    total: usize,
    /// The family being moved, by its root.
    current: Option<usize>,
    /// What happened to each family moved, by its root: moved, or why not.
    outcome: HashMap<usize, Result<(), String>>,
    /// The moving; dropping it stops it.
    _task: Option<Task<()>>,
}

impl EventEmitter<CleanupEvent> for CleanupView {}

impl CleanupView {
    pub fn new(
        sessions: Vec<SessionInfo>,
        scope: Option<NodeId>,
        age: MinAge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let count = cx.new(|cx| InputState::new(window, cx).default_value(age.count.to_string()));
        cx.subscribe(&count, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refresh(cx);
            }
        })
        .detach();
        let mut this = Self {
            sessions,
            scope,
            count,
            unit: age.unit,
            found: Vec::new(),
            kept: HashSet::new(),
            valid: true,
            focus_count: true,
            list_scroll: UniformListScrollHandle::new(),
            width: px(WIDTH),
            list_height: px(ROW_HEIGHT * ROWS),
            resize_from: None,
            stage: Stage::Choosing,
            total: 0,
            current: None,
            outcome: HashMap::new(),
            _task: None,
        };
        this.refresh(cx);
        this
    }

    /// The dialog's width, which the grip changes.
    pub fn width(&self) -> Pixels {
        self.width
    }

    /// Whether sessions are being moved. The dialog cannot be closed then.
    pub fn busy(&self) -> bool {
        matches!(self.stage, Stage::Moving { .. })
    }

    /// Follows the mouse while the grip is dragged. The dialog stays
    /// centred, so its width changes by twice what the mouse moved.
    fn resize(&mut self, to: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, width, height)) = self.resize_from else {
            return;
        };
        let room = window.viewport_size();
        let moved = to - from;
        self.width = (width + moved.x * 2.)
            .min(room.width - px(32.))
            .max(px(MIN_WIDTH));
        self.list_height = (height + moved.y)
            .min(room.height - px(AROUND_LIST))
            .max(px(ROW_HEIGHT * MIN_ROWS));
        cx.notify();
        // The dialog around the view takes its width at the next frame.
        window.refresh();
    }

    /// The age in the boxes, if the count is a number above 0.
    fn age(&self, cx: &App) -> Option<MinAge> {
        let count: u32 = self.count.read(cx).value().trim().parse().ok()?;
        (count > 0).then_some(MinAge::new(count, self.unit))
    }

    /// Finds the old sessions again, after the age changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Choosing {
            return;
        }
        let age = self.age(cx);
        self.valid = age.is_some();
        self.found = match age {
            Some(age) => cleanup::find(
                &self.sessions,
                self.scope.as_ref(),
                age.duration(),
                SystemTime::now(),
            ),
            None => Vec::new(),
        };
        self.kept.clear();
        cx.notify();
    }

    fn set_age(&mut self, age: MinAge, window: &mut Window, cx: &mut Context<Self>) {
        if self.stage != Stage::Choosing {
            return;
        }
        self.unit = age.unit;
        self.count
            .update(cx, |c, cx| c.set_value(age.count.to_string(), window, cx));
        self.refresh(cx);
    }

    fn chosen(&self) -> impl Iterator<Item = &Family> {
        self.found.iter().filter(|f| !self.kept.contains(&f.root))
    }

    /// Moves the ticked sessions to the Recycle Bin, one family at a time
    /// so the dialog can show how far it has got.
    fn remove(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Choosing {
            return;
        }
        let Some(age) = self.age(cx) else { return };
        let plan: Vec<(usize, Vec<PathBuf>)> = self
            .chosen()
            .map(|f| {
                let files = f
                    .members()
                    .flat_map(|i| sessions::files(&self.sessions[i]))
                    .collect();
                (f.root, files)
            })
            .collect();
        if plan.is_empty() {
            return;
        }
        let ids = self
            .chosen()
            .flat_map(Family::members)
            .map(|i| self.sessions[i].id.clone())
            .collect();
        self.stage = Stage::Moving { stopping: false };
        self.total = plan.len();
        self.outcome.clear();
        cx.emit(CleanupEvent::Started { ids, age });
        self._task = Some(cx.spawn(async move |this, cx| {
            for (root, files) in plan {
                let go_on = this.update(cx, |this, cx| {
                    this.current = Some(root);
                    cx.notify();
                    this.stage == Stage::Moving { stopping: false }
                });
                if !matches!(go_on, Ok(true)) {
                    break;
                }
                let result = cx
                    .background_spawn(async move { trash::move_to_trash(&files) })
                    .await;
                let _ = this.update(cx, |this, _| {
                    this.outcome
                        .insert(root, result.map_err(|err| format!("{err:#}")));
                });
            }
            let _ = this.update(cx, |this, cx| this.finish(cx));
        }));
        cx.notify();
    }

    /// Stops after the session being moved.
    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.stage == (Stage::Moving { stopping: false }) {
            self.stage = Stage::Moving { stopping: true };
            cx.notify();
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        let stopped = self.stage == Stage::Moving { stopping: true };
        self.stage = Stage::Done { stopped };
        self.current = None;
        cx.emit(CleanupEvent::Finished {
            summary: self.result_line(),
        });
        cx.notify();
    }

    fn moved(&self) -> usize {
        self.outcome.values().filter(|r| r.is_ok()).count()
    }

    /// What the clean-up did, in a sentence or two.
    fn result_line(&self) -> String {
        let failed = self.outcome.len() - self.moved();
        let mut line = format!(
            "Moved {} to the {}.",
            plural(self.moved(), "session"),
            trash::NAME
        );
        if failed > 0 {
            line.push_str(&format!(
                " {} could not be moved.",
                plural(failed, "session")
            ));
        }
        if self.stage == (Stage::Done { stopped: true }) {
            let left = self.total - self.outcome.len();
            line.push_str(&format!(" Stopped with {left} left."));
        }
        line
    }

    /// Why the sessions that failed could not be moved, a line each.
    fn failures(&self) -> Vec<String> {
        self.found
            .iter()
            .filter_map(|f| match self.outcome.get(&f.root) {
                Some(Err(err)) => Some(format!("{}: {err}", self.sessions[f.root].title)),
                _ => None,
            })
            .collect()
    }

    /// Where the dialog looks, in words.
    fn scope_label(&self) -> String {
        match &self.scope {
            None | Some(NodeId::Shared | NodeId::Session(..)) => "All agents".into(),
            Some(NodeId::Agent(agent)) => agent.label().into(),
            Some(NodeId::Profile(agent, profile)) => format!(
                "{} · {}",
                agent.label(),
                tree::profile_label(*agent, profile.as_deref())
            ),
            Some(NodeId::Folder(agent, _, key)) if key == SCRATCH => {
                format!("{} · Scratch folders", agent.label())
            }
            Some(NodeId::Folder(agent, _, key)) => format!("{} · {key}", agent.label()),
        }
    }

    fn render_row(&self, ix: usize, now: SystemTime, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, tag_bg) = (theme.muted_foreground, theme.border, theme.muted);
        let family = &self.found[ix];
        let session = &self.sessions[family.root];
        let root = family.root;
        let ticked = !self.kept.contains(&root);
        let folder = if tree::is_scratch(&session.project) {
            "scratch".to_string()
        } else {
            tree::folder_name(&session.project).to_string()
        };
        let mut place = format!("{} · {folder}", session.agent.label());
        if !family.children.is_empty() {
            place.push_str(&format!(" · +{}", family.children.len()));
        }
        let toggle = cx.listener(move |this, _: &bool, _, cx| {
            if this.stage != Stage::Choosing {
                return;
            }
            if !this.kept.remove(&root) {
                this.kept.insert(root);
            }
            cx.notify();
        });
        let mark = match (self.stage, ticked) {
            (Stage::Choosing, _) => Checkbox::new(("keep", ix))
                .checked(ticked)
                .on_click(toggle)
                .into_any_element(),
            (_, false) => div().size_4().into_any_element(),
            _ => match self.outcome.get(&root) {
                Some(Ok(())) => Icon::new(IconName::Check)
                    .small()
                    .text_color(cx.theme().success)
                    .into_any_element(),
                Some(Err(_)) => Icon::new(IconName::CircleX)
                    .small()
                    .text_color(cx.theme().danger)
                    .into_any_element(),
                None if self.current == Some(root) => {
                    Spinner::new().small().color(muted).into_any_element()
                }
                None => div().size_4().into_any_element(),
            },
        };
        h_flex()
            .id(("old", ix))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(border)
            .text_sm()
            .child(div().flex_none().w_4().flex().justify_center().child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(!ticked, |d| d.text_color(muted).line_through())
                    .child(session.title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(180.))
                    .truncate()
                    .px_1()
                    .rounded_sm()
                    .bg(tag_bg)
                    .text_xs()
                    .text_color(muted)
                    .child(place),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .text_right()
                    .text_xs()
                    .text_color(muted)
                    .child(sessions::age(family.last_change, now)),
            )
            .into_any_element()
    }
}

impl Render for CleanupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_count) {
            self.count.update(cx, |c, cx| c.focus(window, cx));
        }
        let theme = cx.theme();
        let (muted, border, danger) = (theme.muted_foreground, theme.border, theme.danger);
        let age = self.age(cx);
        let (count, children, bytes) = self.chosen().fold((0, 0, 0), |(n, c, b), f| {
            (n + 1, c + f.children.len(), b + f.size)
        });
        let kept = self.found.len() - count;
        let count = if self.stage == Stage::Choosing {
            count
        } else {
            0
        };
        let mut summary = plural(count, "session");
        if children > 0 {
            summary.push_str(&format!(" and {}", plural(children, "child session")));
        }
        if count > 0 {
            summary.push_str(&format!(", {}", sessions::size(bytes)));
        }
        if kept > 0 {
            summary.push_str(&format!(" ({kept} kept)"));
        }
        let label = |text: &'static str| {
            div()
                .w(px(88.))
                .flex_none()
                .text_sm()
                .text_color(muted)
                .child(text)
        };
        let view = cx.entity().downgrade();
        let units = AgeUnit::ALL;
        let unit = self.unit;
        let choosing = self.stage == Stage::Choosing;
        let progress = (!choosing).then(|| {
            let done = self.outcome.len();
            let line = match self.stage {
                Stage::Moving { stopping: false } => {
                    format!("Moving {} of {}…", (done + 1).min(self.total), self.total)
                }
                Stage::Moving { stopping: true } => "Stopping after this session…".to_string(),
                _ => self.result_line(),
            };
            let failures = self.failures();
            v_flex()
                .gap_1()
                .child(div().text_sm().child(line))
                .child(
                    Progress::new("cleanup-progress")
                        .value(done as f32 * 100. / self.total.max(1) as f32),
                )
                .children(
                    failures
                        .into_iter()
                        .take(3)
                        .map(|f| div().text_xs().text_color(danger).truncate().child(f)),
                )
        });

        v_flex()
            .gap_3()
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<Resize>, window, cx| {
                this.resize(e.event.position, window, cx)
            }))
            .child(div().text_sm().text_color(muted).child(format!(
                "Sessions not changed for longer than this go to the {}, with \
                 their subagents and other child sessions. You can restore them \
                 from there.",
                trash::NAME
            )))
            .child(
                h_flex()
                    .gap_2()
                    .child(label("Sessions in"))
                    .child(div().text_sm().truncate().child(self.scope_label())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(label("Older than"))
                    .child(
                        div()
                            .w(px(72.))
                            .child(Input::new(&self.count).small().disabled(!choosing)),
                    )
                    .child(
                        ButtonGroup::new("unit")
                            .outline()
                            .small()
                            .children(units.iter().enumerate().map(|(i, u)| {
                                Button::new(("unit", i))
                                    .label(u.label())
                                    .selected(*u == unit)
                                    .disabled(!choosing)
                            }))
                            .on_click(move |clicked: &Vec<usize>, _, cx| {
                                if let Some(&i) = clicked.first() {
                                    let _ = view.update(cx, |this, cx| {
                                        this.unit = units[i];
                                        this.refresh(cx);
                                    });
                                }
                            }),
                    )
                    .when(!self.valid, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(danger)
                                .child("Enter a number above 0"),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .pl(px(96.))
                    .children(MinAge::PRESETS.iter().enumerate().map(|(i, preset)| {
                        let preset = *preset;
                        Button::new(("preset", i))
                            .label(preset.label())
                            .ghost()
                            .xsmall()
                            .selected(age == Some(preset))
                            .disabled(!choosing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_age(preset, window, cx)
                            }))
                    })),
            )
            .child(
                h_flex()
                    .justify_between()
                    .text_sm()
                    .child(div().child(summary))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Age is the time since the last change"),
                    ),
            )
            .children(progress)
            .child(
                div()
                    .h(self.list_height)
                    .border_1()
                    .border_color(border)
                    .rounded_md()
                    .overflow_hidden()
                    .map(|list| {
                        if self.found.is_empty() {
                            list.flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .text_color(muted)
                                .child(if self.valid {
                                    "No sessions are that old."
                                } else {
                                    "Enter an age to see the old sessions."
                                })
                        } else {
                            list.child(
                                uniform_list(
                                    "old-sessions",
                                    self.found.len(),
                                    cx.processor(|this, range: Range<usize>, _, cx| {
                                        let now = SystemTime::now();
                                        range.map(|ix| this.render_row(ix, now, cx)).collect()
                                    }),
                                )
                                .track_scroll(&self.list_scroll)
                                .size_full(),
                            )
                        }
                    }),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .map(|row| match self.stage {
                        Stage::Choosing => row
                            .child(
                                Button::new("cleanup-cancel")
                                    .label("Cancel")
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("cleanup-ok")
                                    .label(if count > 0 {
                                        format!(
                                            "Move {} to the {}",
                                            plural(count, "session"),
                                            trash::NAME
                                        )
                                    } else {
                                        "Nothing to move".to_string()
                                    })
                                    .with_variant(ButtonVariant::Danger)
                                    .disabled(count == 0)
                                    .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
                            ),
                        Stage::Moving { stopping } => row.child(
                            Button::new("cleanup-stop")
                                .label("Stop")
                                .disabled(stopping)
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                        ),
                        Stage::Done { .. } => row.child(
                            Button::new("cleanup-close")
                                .label("Close")
                                .with_variant(ButtonVariant::Primary)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                    })
                    .child(
                        div()
                            .id("cleanup-resize")
                            .self_end()
                            .cursor(CursorStyle::ResizeUpLeftDownRight)
                            .text_color(muted)
                            .child(Icon::new(IconName::ResizeCorner).xsmall())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.resize_from =
                                        Some((e.position, this.width, this.list_height));
                                }),
                            )
                            .on_drag(Resize, |_, _, _, cx| cx.new(|_| Resize)),
                    ),
            )
    }
}

fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}
