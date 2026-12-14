//! Markdown files in the panels: a Preview / Raw switch, a token count,
//! and in Raw an editor that saves back to the file.

use agent_manager_core::edit::{self, Saved};
use agent_manager_core::tokens;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::theme::Theme;

use super::*;

/// The key context around a raw editor.
const RAW: &str = "RawMarkdown";
/// The most lines a raw editor shows before it scrolls.
const RAW_LINES: usize = 28;

actions!(markdown, [SaveRaw, ShowPreview]);

/// The raw editor's keys. The panel's own keys that type text or move the
/// caret are turned off around it, so they reach the editor.
pub(super) fn bind_raw_keys(cx: &mut App) {
    let raw = Some(RAW);
    let mut bindings = vec![
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-s"
            } else {
                "ctrl-s"
            },
            SaveRaw,
            raw,
        ),
        KeyBinding::new("escape", ShowPreview, raw),
    ];
    for key in [
        "space", "enter", "up", "down", "left", "right", "home", "end", "pageup", "pagedown",
        "tab", "/",
    ] {
        bindings.push(KeyBinding::new(key, NoAction {}, raw));
    }
    cx.bind_keys(bindings);
}

/// A Markdown file shown raw, or edited and not yet saved.
pub(super) struct RawFile {
    /// Shown raw. False when back in Preview with an edit kept.
    show: bool,
    /// None while the file is read.
    editor: Option<Entity<EditorState>>,
    /// The file's text when read or last saved, to tell a change made
    /// elsewhere from our own.
    disk: String,
    /// The text as the editor first held it, to tell whether it is edited.
    saved: String,
    notice: Option<Notice>,
    saving: bool,
    _task: Option<Task<()>>,
    _changes: Option<Subscription>,
}

enum Notice {
    /// The file changed on disk since it was read. What it holds now.
    Changed(String),
    Failed(String),
}

/// The most token counts kept before they are dropped and worked out again.
const MAX_COUNTS: usize = 2000;

impl MainView {
    /// How many tokens the text takes, or None while that is worked out
    /// off the UI thread: the tokenizer takes a moment to load.
    pub(super) fn token_count(&self, text: &str, cx: &mut Context<Self>) -> Option<usize> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        let key = hasher.finish();
        let mut counts = self.token_counts.borrow_mut();
        if let Some(count) = counts.get(&key) {
            return *count;
        }
        if counts.len() > MAX_COUNTS {
            counts.clear();
        }
        counts.insert(key, None);
        let text = text.to_string();
        cx.spawn(async move |this, cx| {
            let count = cx
                .background_spawn(async move { tokens::count(&text) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.token_counts.borrow_mut().insert(key, Some(count));
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// Whether the file has an edit that is not saved.
    pub(super) fn is_edited(&self, path: &Path, cx: &App) -> bool {
        self.raw
            .get(path)
            .and_then(|f| Some(f.editor.as_ref()?.read(cx).value().as_ref() != f.saved))
            .unwrap_or(false)
    }

    /// Shows a file raw, reading it whole off the UI thread the first time.
    fn show_raw(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.raw.get_mut(&path) {
            file.show = true;
            cx.notify();
            return;
        }
        let read = path.clone();
        let task = cx.spawn_in(window, {
            let path = path.clone();
            async move |this, cx| {
                let result = cx.background_spawn(async move { edit::read(&read) }).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let Some(file) = this.raw.get_mut(&path) else {
                        return;
                    };
                    match result {
                        Ok(text) => {
                            let editor = cx.new(|cx| {
                                EditorState::new(window, cx)
                                    .language("markdown")
                                    .default_value(text.clone())
                            });
                            file._changes =
                                Some(cx.subscribe(&editor, |_, _, event: &InputEvent, cx| {
                                    if matches!(event, InputEvent::Change) {
                                        cx.notify();
                                    }
                                }));
                            file.saved = editor.read(cx).value().to_string();
                            file.disk = text;
                            file.editor = Some(editor);
                        }
                        Err(err) => file.notice = Some(Notice::Failed(format!("{err:#}"))),
                    }
                    cx.notify();
                });
            }
        });
        self.raw.insert(
            path,
            RawFile {
                show: true,
                editor: None,
                disk: String::new(),
                saved: String::new(),
                notice: None,
                saving: false,
                _task: Some(task),
                _changes: None,
            },
        );
        cx.notify();
    }

    /// Back to Preview. An edit that is not saved is kept for later.
    fn show_preview(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.is_edited(path, cx) {
            if let Some(file) = self.raw.get_mut(path) {
                file.show = false;
            }
        } else {
            self.raw.remove(path);
        }
        cx.notify();
    }

    /// Puts the editor back to the file's text.
    fn revert_raw(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.raw.get_mut(path) else {
            return;
        };
        file.notice = None;
        if let Some(editor) = &file.editor {
            let text = file.disk.clone();
            editor.update(cx, |e, cx| e.set_value(text, window, cx));
            file.saved = editor.read(cx).value().to_string();
        }
        cx.notify();
    }

    /// Takes the file as it is on disk now, dropping the edit.
    fn load_theirs(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.raw.get_mut(path) else {
            return;
        };
        if let Some(Notice::Changed(now)) = file.notice.take() {
            file.disk = now;
        }
        self.revert_raw(path, window, cx);
    }

    /// Saves the edit off the UI thread. Unless `force` is set, a file
    /// changed elsewhere since it was read is left alone, and the panel
    /// asks which to keep.
    fn save_raw(&mut self, path: PathBuf, force: bool, cx: &mut Context<Self>) {
        let Some(file) = self.raw.get_mut(&path) else {
            return;
        };
        let Some(editor) = &file.editor else {
            return;
        };
        if file.saving {
            return;
        }
        let text = editor.read(cx).value().to_string();
        let read = file.disk.clone();
        file.saving = true;
        file.notice = None;
        let at = path.clone();
        file._task = Some(cx.spawn(async move |this, cx| {
            let written = text.clone();
            let result = cx
                .background_spawn(async move { edit::save(&at, &written, &read, force) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(file) = this.raw.get_mut(&path) else {
                    return;
                };
                file.saving = false;
                match result {
                    Ok(Saved::Written) => {
                        file.disk = text.clone();
                        file.saved = text;
                        this.status = format!("Saved {}", path.display()).into();
                        this.reread_setup(cx);
                    }
                    Ok(Saved::Changed(now)) => file.notice = Some(Notice::Changed(now)),
                    Err(err) => file.notice = Some(Notice::Failed(format!("{err:#}"))),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Reads the shared setup, the agents' setups and the folders already
    /// shown again, so a saved file shows its new text everywhere.
    pub(super) fn reread_setup(&mut self, cx: &mut Context<Self>) {
        self.read_shared(cx);
        let agents: Vec<AgentKind> = self.agents.keys().copied().collect();
        for agent in agents {
            let task = cx.spawn(async move |this, cx| {
                let info = cx
                    .background_spawn(async move { agent_info::read(agent) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.agents.entry(agent).or_default().info = Some(info);
                    cx.notify();
                });
            });
            self.agents.entry(agent).or_default()._task = Some(task);
        }
        let projects: Vec<_> = self.projects.keys().cloned().collect();
        for (agent, profile, folder) in projects {
            self.read_project(agent, profile, folder, cx);
        }
    }

    /// A Markdown file: a line with its name, its token count and the
    /// Preview / Raw switch, then its text, or in Raw an editor.
    /// `text` is what was read with the panel; `shared` says the file is
    /// the instructions every agent shares.
    pub(super) fn markdown_view(
        &self,
        key: &str,
        file: NoteFile,
        shared: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let NoteFile {
            path, text, link, ..
        } = file;
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let raw = self.raw.get(path);
        let showing_raw = raw.is_some_and(|f| f.show);
        let editor = raw.and_then(|f| f.editor.clone());
        let current = editor
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_else(|| text.to_string());
        let count = self.token_count(&current, cx);
        let edited = self.is_edited(path, cx);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        let view = cx.entity();
        let at = path.to_path_buf();
        let switch = ButtonGroup::new(SharedString::from(format!("mode-{key}")))
            .outline()
            .xsmall()
            .child(
                Button::new(SharedString::from(format!("preview-{key}")))
                    .label("Preview")
                    .selected(!showing_raw),
            )
            .child(
                Button::new(SharedString::from(format!("raw-{key}")))
                    .label("Raw")
                    .selected(showing_raw),
            )
            .on_click(move |clicked: &Vec<usize>, window, cx| {
                let raw = clicked.first() == Some(&1);
                let at = at.clone();
                view.update(cx, |this, cx| {
                    if raw {
                        this.show_raw(at, window, cx)
                    } else {
                        this.show_preview(&at, cx)
                    }
                });
            });
        let bar = h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .font_family(theme.mono_font_family.clone())
                    .child(name),
            )
            .child(div().text_xs().text_color(muted).child(match count {
                Some(n) => format!("{} tokens", tokens::format(n)),
                None => "counting tokens…".into(),
            }))
            .when(edited, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.warning)
                        .child("· edited, not saved"),
                )
            })
            .child(div().flex_1())
            .child(switch);

        let body = match (showing_raw, editor) {
            (false, _) => preview(key, &current, &theme),
            (true, None) => match raw.and_then(|f| f.notice.as_ref()) {
                Some(Notice::Failed(err)) => notice(err.clone(), theme.danger),
                _ => div().text_sm().text_color(muted).child("Reading…"),
            },
            (true, Some(editor)) => {
                let file = raw.expect("an editor belongs to a raw file");
                self.raw_editor(key, path, link, shared, file, &editor, edited, cx)
            }
        };
        v_flex().gap_2().child(bar).child(body)
    }

    /// The editor, what saving would do, and the buttons that do it.
    #[allow(clippy::too_many_arguments)]
    fn raw_editor(
        &self,
        key: &str,
        path: &Path,
        link: Option<&Path>,
        shared: bool,
        file: &RawFile,
        editor: &Entity<EditorState>,
        edited: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme().clone();
        let lines = editor.read(cx).value().lines().count();
        let height = (lines.clamp(4, RAW_LINES) as f32) * 20. + 16.;
        let mut out = v_flex().gap_2();
        if edited && let Some(to) = link {
            let who = if shared {
                ", which every agent shares"
            } else {
                ""
            };
            out = out.child(notice(
                format!(
                    "Saving writes {}{who}. The link stays as it is.",
                    to.display()
                ),
                theme.warning,
            ));
        }
        match &file.notice {
            Some(Notice::Changed(_)) => {
                let (theirs, mine) = (path.to_path_buf(), path.to_path_buf());
                out = out.child(
                    v_flex()
                        .gap_1()
                        .child(notice(
                            format!(
                                "{} changed on disk since you opened it. Saving would overwrite that change.",
                                path.display()
                            ),
                            theme.warning,
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(
                                    Button::new(SharedString::from(format!("theirs-{key}")))
                                        .label("Load theirs")
                                        .ghost()
                                        .small()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.load_theirs(&theirs, window, cx)
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("mine-{key}")))
                                        .label("Save mine")
                                        .primary()
                                        .small()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.save_raw(mine.clone(), true, cx)
                                        })),
                                ),
                        ),
                );
            }
            Some(Notice::Failed(err)) => out = out.child(notice(err.clone(), theme.danger)),
            None => {}
        }
        let (save_at, revert_at) = (path.to_path_buf(), path.to_path_buf());
        let (key_save, key_preview) = (path.to_path_buf(), path.to_path_buf());
        out.child(
            div()
                .key_context(RAW)
                .on_action(cx.listener(move |this, _: &SaveRaw, _, cx| {
                    this.save_raw(key_save.clone(), false, cx)
                }))
                .on_action(cx.listener(move |this, _: &ShowPreview, window, cx| {
                    window.focus(&this.panel_focus, cx);
                    this.show_preview(&key_preview, cx)
                }))
                // Keep the click in the editor: the panel takes the focus
                // on a click anywhere else in it.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Editor::new(editor).h(px(height))),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if cfg!(target_os = "macos") {
                            "⌘S saves · Esc goes back to Preview, keeping the edit"
                        } else {
                            "Ctrl+S saves · Esc goes back to Preview, keeping the edit"
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("revert-{key}")))
                        .label("Revert")
                        .ghost()
                        .small()
                        .disabled(!edited || file.saving)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.revert_raw(&revert_at, window, cx)
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("save-{key}")))
                        .label(if file.saving { "Saving…" } else { "Save" })
                        .primary()
                        .small()
                        .disabled(!edited || file.saving)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_raw(save_at.clone(), false, cx)
                        })),
                ),
        )
    }
}

/// The file as Markdown, without its front matter. A description in the
/// front matter shows above it, as it is what the agent reads first.
fn preview(key: &str, text: &str, theme: &Theme) -> Div {
    let (_, description) = agent_info::front_matter(text);
    let body = agent_info::body(text).trim();
    let body = if body.is_empty() { "(empty)" } else { body };
    v_flex()
        .gap_2()
        .when_some(description, |d, description| {
            d.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.muted)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(description),
            )
        })
        .child(
            div().text_sm().child(
                TextView::markdown(SharedString::from(format!("md-{key}")), body.to_string())
                    .selectable(true),
            ),
        )
}

/// A line that says something about the file, in a colour.
fn notice(text: String, color: Hsla) -> Div {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(color.opacity(0.12))
        .text_sm()
        .text_color(color)
        .child(text)
}
