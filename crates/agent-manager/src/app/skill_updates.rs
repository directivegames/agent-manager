//! Skills put in with the `skills` tool: where each came from, the check
//! for updates, and Update / Update all. The check starts when a Skills
//! section with such skills is opened, and again after an update.

use std::collections::BTreeSet;

use agent_manager_core::skill_updates::{self as updates, Check, Lock};
use gpui_kit::component::spinner::Spinner;

use super::*;

/// The width of the "installed from" column.
pub(super) const SOURCE_W: f32 = 210.;
/// The width of the Update button after it.
pub(super) const ACTION_W: f32 = 84.;
/// The most lines of an update's output shown.
const OUTPUT_LINES: usize = 40;

/// What is known about the skills of one lock file.
#[derive(Default)]
pub(super) struct SkillCheck {
    state: CheckState,
    /// The skills being updated now.
    updating: BTreeSet<String>,
    /// Whether the last update worked, and what it wrote.
    output: Option<(bool, String)>,
    show_output: bool,
    _check: Option<Task<()>>,
    _update: Option<Task<()>>,
}

#[derive(Default)]
enum CheckState {
    #[default]
    Checking,
    Done(Check),
    Failed(String),
}

impl MainView {
    /// Starts a check for the lock's skills unless one has run or is
    /// running.
    pub(super) fn ensure_check(&self, lock: &Lock, cx: &mut Context<Self>) {
        if !self.skill_checks.borrow().contains_key(&lock.file) {
            self.start_check(lock.clone(), cx);
        }
    }

    fn start_check(&self, lock: Lock, cx: &mut Context<Self>) {
        let file = lock.file.clone();
        let task = cx.spawn({
            let file = file.clone();
            async move |this, cx| {
                let result = cx
                    .background_spawn(async move { updates::check(&lock) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(entry) = this.skill_checks.borrow_mut().get_mut(&file) {
                        entry.state = match result {
                            Ok(check) => CheckState::Done(check),
                            Err(err) => CheckState::Failed(format!("{err:#}")),
                        };
                    }
                    cx.notify();
                });
            }
        });
        let mut checks = self.skill_checks.borrow_mut();
        let entry = checks.entry(file).or_default();
        entry.state = CheckState::Checking;
        entry._check = Some(task);
    }

    /// Updates the named skills, asking first when some were changed here,
    /// since updating replaces the changes.
    fn ask_update(
        &mut self,
        lock: Lock,
        names: Vec<String>,
        edited: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edited == 0 {
            self.update_skills(lock, names, cx);
            return;
        }
        let (title, body) = match names.as_slice() {
            [one] => (
                format!("Update {one}?"),
                format!(
                    "{one} was changed here since it was installed. Updating it replaces those changes."
                ),
            ),
            many => (
                format!("Update {} skills?", many.len()),
                format!(
                    "{edited} of them were changed here since they were installed. Updating replaces those changes."
                ),
            ),
        };
        let view = cx.entity().downgrade();
        confirm(
            Question {
                title: title.into(),
                body: body.into(),
                ok: "Update".into(),
                danger: true,
            },
            window,
            cx,
            move |_, cx| {
                let (lock, names) = (lock.clone(), names.clone());
                let _ = view.update(cx, |this, cx| this.update_skills(lock, names, cx));
            },
        );
    }

    fn update_skills(&mut self, lock: Lock, names: Vec<String>, cx: &mut Context<Self>) {
        let file = lock.file.clone();
        let updating: BTreeSet<String> = names.iter().cloned().collect();
        let task = cx.spawn({
            let file = file.clone();
            async move |this, cx| {
                let (run_lock, run_names) = (lock.clone(), names);
                let result = cx
                    .background_spawn(async move { updates::update(&run_lock, &run_names) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let (ok, text) = result.unwrap_or_else(|err| (false, format!("{err:#}")));
                    if let Some(entry) = this.skill_checks.borrow_mut().get_mut(&file) {
                        entry.updating.clear();
                        entry.show_output = !ok;
                        entry.output = Some((ok, text));
                    }
                    // Read the skills again, then check again.
                    this.reread_setup(cx);
                    this.start_check(lock, cx);
                    cx.notify();
                });
            }
        });
        let mut checks = self.skill_checks.borrow_mut();
        let entry = checks.entry(file).or_default();
        entry.updating = updating;
        entry.output = None;
        entry._update = Some(task);
        cx.notify();
    }

    /// How many of the skills have an update, across the folders, each
    /// lock counted once. None until a check has finished.
    pub(super) fn update_count(&self, dirs: &[SkillDir]) -> Option<usize> {
        let checks = self.skill_checks.borrow();
        let mut seen = BTreeSet::new();
        let mut found = None;
        for dir in dirs {
            let Some(lock) = &dir.lock else { continue };
            let Some(SkillCheck {
                state: CheckState::Done(check),
                ..
            }) = checks.get(&lock.file)
            else {
                continue;
            };
            let names = dir.skills.iter().map(|s| &s.name);
            let count = names
                .filter(|n| check.updates.contains(*n) && seen.insert((*n).clone()))
                .count();
            found = Some(found.unwrap_or(0) + count);
        }
        found
    }

    /// The "installed from" cell of a skill and its Update button, in a
    /// folder the `skills` tool installed into. Empty for the user's own
    /// skills, so the columns still line up.
    pub(super) fn source_cell(
        &self,
        lock: &Lock,
        name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (muted, link, success, warning) = (
            theme.muted_foreground,
            theme.link,
            theme.success,
            theme.warning,
        );
        let cell = h_flex()
            .flex_none()
            .w(upx(SOURCE_W))
            .pl_3()
            .gap_1()
            .text_xs();
        let action = h_flex().flex_none().w(upx(ACTION_W)).justify_end();
        let Some(source) = lock.sources.get(name) else {
            return h_flex().child(cell).child(action).into_any_element();
        };
        let checks = self.skill_checks.borrow();
        let entry = checks.get(&lock.file);
        let check = match entry.map(|e| &e.state) {
            Some(CheckState::Done(check)) => Some(check),
            _ => None,
        };
        let checking = matches!(entry.map(|e| &e.state), None | Some(CheckState::Checking));
        let updating = entry.is_some_and(|e| e.updating.contains(name));
        let edited = check.is_some_and(|c| c.edited.contains(name));
        let (mark, color, tip) = match check {
            None if checking => (
                "",
                muted,
                format!("Installed from {source}. Checking for an update…"),
            ),
            None => ("·", muted, format!("Installed from {source}")),
            Some(c) if c.failed.contains(source) => (
                "·",
                muted,
                format!("Installed from {source}, which could not be checked"),
            ),
            Some(c) if c.updates.contains(name) => (
                "↑",
                link,
                format!("Installed from {source}: a newer version is out"),
            ),
            Some(_) if edited => (
                "✎",
                warning,
                format!(
                    "Installed from {source}, and changed here since. Updating it would replace the changes."
                ),
            ),
            Some(_) => ("✓", success, format!("Installed from {source}, up to date")),
        };
        let text_color = if matches!(mark, "✓" | "·" | "") {
            muted
        } else {
            color
        };
        let has_update = check.is_some_and(|c| c.updates.contains(name));
        let cell = cell
            .id(SharedString::from(format!("source-{name}")))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .child(if checking {
                Spinner::new().xsmall().color(muted).into_any_element()
            } else {
                div()
                    .flex_none()
                    .text_color(color)
                    .child(mark)
                    .into_any_element()
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(text_color)
                    .child(source.clone()),
            );
        let action = if updating {
            action.child(div().text_xs().text_color(muted).child("Updating…"))
        } else if has_update {
            let (lock, name) = (lock.clone(), name.to_string());
            action.child(
                Button::new(SharedString::from(format!("update-{name}")))
                    .label(if edited { "Update…" } else { "Update" })
                    .primary()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let edited = usize::from(edited);
                        this.ask_update(lock.clone(), vec![name.clone()], edited, window, cx)
                    })),
            )
        } else {
            action
        };
        h_flex().child(cell).child(action).into_any_element()
    }

    /// The left of a skills folder's column names: how many skills are
    /// installed, what the check found, and Check again and Update all.
    pub(super) fn skills_summary(
        &self,
        lock: &Lock,
        dir: &SkillDir,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let (muted, link, success, warning, danger) = (
            theme.muted_foreground,
            theme.link,
            theme.success,
            theme.warning,
            theme.danger,
        );
        let installed = dir
            .skills
            .iter()
            .filter(|s| lock.sources.contains_key(&s.name))
            .count();
        let checks = self.skill_checks.borrow();
        let entry = checks.get(&lock.file);
        let id = lock.file.display().to_string();
        let mut line = h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .text_xs()
            .text_color(muted)
            .child(div().flex_none().child(format!("{installed} installed")));
        let check_again = {
            let lock = lock.clone();
            Button::new(SharedString::from(format!("check-{id}")))
                .label("Check again")
                .outline()
                .xsmall()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.start_check(lock.clone(), cx);
                    cx.notify();
                }))
        };
        if let Some(e) = entry.filter(|e| !e.updating.is_empty()) {
            return line.child(format!("· updating {}…", plural(e.updating.len(), "skill")));
        }
        match entry.map(|e| &e.state) {
            None | Some(CheckState::Checking) => {
                line = line.child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .id(SharedString::from(format!("checking-{id}")))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "Asking each skill's source for a newer version. This can take a minute.",
                            )
                            .build(window, cx)
                        })
                        .child("·")
                        .child(Spinner::new().xsmall().color(muted))
                        .child(format!(
                            "checking {} for updates…",
                            plural(installed, "skill")
                        )),
                );
            }
            Some(CheckState::Failed(err)) => {
                line = line
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(danger)
                            .child(format!("· couldn't check: {err}")),
                    )
                    .child(check_again);
            }
            Some(CheckState::Done(check)) => {
                let here = |set: &BTreeSet<String>| -> Vec<String> {
                    dir.skills
                        .iter()
                        .map(|s| s.name.clone())
                        .filter(|n| set.contains(n))
                        .collect()
                };
                let with_update = here(&check.updates);
                let edited = here(&check.edited);
                line = line.child(if with_update.is_empty() {
                    div().flex_none().child("· up to date")
                } else {
                    div()
                        .flex_none()
                        .text_color(link)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("· {}", plural(with_update.len(), "update")))
                });
                if !edited.is_empty() {
                    line = line.child(
                        div()
                            .flex_none()
                            .text_color(warning)
                            .child(format!("· {} edited", edited.len())),
                    );
                }
                if !check.failed.is_empty() {
                    line = line.child(div().flex_none().text_color(danger).child(format!(
                        "· couldn't check {}",
                        plural(check.failed.len(), "source")
                    )));
                }
                line = line.child(check_again);
                if !with_update.is_empty() {
                    let overwrites = with_update.iter().filter(|n| edited.contains(n)).count();
                    let lock = lock.clone();
                    let count = with_update.len();
                    line = line.child(
                        Button::new(SharedString::from(format!("update-all-{id}")))
                            .label(format!("Update all ({count})"))
                            .primary()
                            .xsmall()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.ask_update(
                                    lock.clone(),
                                    with_update.clone(),
                                    overwrites,
                                    window,
                                    cx,
                                )
                            })),
                    );
                }
            }
        }
        if let Some((ok, _)) = entry.and_then(|e| e.output.as_ref()) {
            let shown = entry.is_some_and(|e| e.show_output);
            let file = lock.file.clone();
            line = line
                .child(
                    div()
                        .flex_none()
                        .text_color(if *ok { success } else { danger })
                        .child(if *ok {
                            "· ✓ updated"
                        } else {
                            "· the update failed"
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("output-{id}")))
                        .label(if shown { "Hide output" } else { "Show output" })
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(e) = this.skill_checks.borrow_mut().get_mut(&file) {
                                e.show_output = !e.show_output;
                            }
                            cx.notify();
                        })),
                );
        }
        line
    }

    /// What the last update wrote, when it is shown.
    pub(super) fn update_output(&self, lock: &Lock, cx: &App) -> Option<Div> {
        let checks = self.skill_checks.borrow();
        let entry = checks.get(&lock.file).filter(|e| e.show_output)?;
        let (_, text) = entry.output.as_ref()?;
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let shown = lines[lines.len().saturating_sub(OUTPUT_LINES)..].join("\n");
        let theme = cx.theme();
        let command = updates::update_command(lock, &[]).join(" ");
        Some(
            div()
                .ml(upx(68.))
                .my_1()
                .p_2()
                .rounded_md()
                .bg(theme.muted)
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .child(format!("> {command} …\n{shown}")),
        )
    }
}
