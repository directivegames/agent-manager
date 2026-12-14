//! The shared setup's panel: the links from each agent to `~/.agents`,
//! the shared skills and where they came from, each Claude Code profile,
//! the notes that stay on this computer, and where the folder's git repo
//! stands. Its Run setup button runs the setup's own script, which puts
//! broken links back.

use agent_manager_core::shared::{self, GitState, Link, LinkState, Setup};

use super::*;

/// What the shared setup's row shows at the right.
#[derive(Default)]
pub(super) struct SharedPanel {
    /// Whether it has been read at least once.
    pub read: bool,
    /// `None` when there is no `~/.agents`.
    pub setup: Option<Setup>,
    pub running: bool,
    /// What the setup script wrote the last time it ran, or why it failed.
    pub output: Option<Result<String, String>>,
    pub _task: Option<Task<()>>,
}

/// The height of a row in the link map, which the bracket beside it
/// lines up with.
const LINK_ROW: f32 = 28.;

impl MainView {
    /// Reads the shared setup off the UI thread: first what is on disk,
    /// then where its git repo stands against the remote.
    pub(super) fn read_shared(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            for fetch in [false, true] {
                let setup = cx
                    .background_spawn(async move { shared::read(fetch) })
                    .await;
                let Ok(()) = this.update(cx, |this, cx| {
                    let was = this.shared.setup.is_some();
                    this.shared.read = true;
                    this.shared.setup = setup;
                    if was != this.shared.setup.is_some() {
                        this.rebuild(cx);
                    }
                    cx.notify();
                }) else {
                    return;
                };
            }
        });
        self.shared._task = Some(task);
    }

    /// Runs the setup script, then reads the setup and the agents' panels
    /// again.
    fn run_setup(&mut self, command: Vec<String>, cx: &mut Context<Self>) {
        if self.shared.running {
            return;
        }
        self.shared.running = true;
        self.status = format!("Running {}…", command.join(" ")).into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { shared::run_setup(&command) })
                .await
                .map_err(|err| format!("{err:#}"));
            let _ = this.update(cx, |this, cx| {
                this.status = match &result {
                    Ok(_) => "The setup script ran. Its links are read again.".into(),
                    Err(err) => err.clone().into(),
                };
                this.shared.running = false;
                this.shared.output = Some(result);
                this.read_shared(cx);
                let read: Vec<AgentKind> = this.agents.keys().copied().collect();
                for agent in read {
                    this.read_agent(agent, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The shared setup's panel.
    pub(super) fn render_shared(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let setup = self.shared.setup.as_ref();
        let problems = setup.map_or(0, Setup::problems);
        let command = setup
            .and_then(|s| s.script.as_deref())
            .map(shared::setup_command);

        let status: AnyElement = match setup {
            None if !self.shared.read => div().text_color(muted).child("Reading…").into_any(),
            None => div()
                .text_color(muted)
                .child("There is no ~/.agents on this computer.")
                .into_any(),
            Some(setup) => {
                let total = setup.links.len()
                    + 1
                    + setup.profiles.iter().map(|p| p.skills.len()).sum::<usize>();
                let (color, text) = if problems == 0 {
                    (theme.success, format!("All {total} links in place"))
                } else {
                    (
                        theme.warning,
                        format!("{} to fix", plural(problems, "link")),
                    )
                };
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(div().size(upx(8.)).rounded_full().bg(color))
                    .child(text)
                    .child(div().text_color(muted).child(sync_summary(&setup.git)))
                    .into_any()
            }
        };

        let run = command.clone().map(|command| {
            let tooltip = format!(
                "Runs {}. It puts each link back, and backs up a file it replaces.",
                command.join(" ")
            );
            Button::new("run-setup")
                .icon(IconName::Wrench)
                .label(if self.shared.running {
                    "Running…"
                } else {
                    "Run setup"
                })
                .small()
                .when(problems > 0, |b| b.primary())
                .when(problems == 0, |b| b.ghost())
                .disabled(self.shared.running)
                .tooltip(tooltip)
                .on_click(cx.listener(move |this, _, _, cx| this.run_setup(command.clone(), cx)))
        });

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
                        Icon::new(IconName::Link)
                            .size(upx(20.))
                            .text_color(theme.link),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Shared setup"),
                    )
                    .children(run)
                    .when_some(setup.map(|s| s.root.clone()), |row, root| {
                        row.child(reveal_button("reveal-shared".into(), root, true))
                    })
                    .child(
                        Button::new("read-shared")
                            .icon(IconName::RefreshCw)
                            .label("Refresh")
                            .ghost()
                            .small()
                            .tooltip("Read the links again and ask the remote for news")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.read_shared(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(div().text_xs().text_color(muted).child(
                "One set of instructions and skills for every agent on this computer, in ~/.agents",
            ))
            .child(div().text_sm().child(status));

        let mut body = PanelBody::default();
        match setup {
            Some(setup) => self.shared_body(&mut body, setup, cx),
            None if self.shared.read => body.add(
                div().pt_4().text_sm().text_color(muted).child(
                    "The shared-agent-setup skill sets it up: one AGENTS.md and one folder of skills that every coding agent reads through links.",
                ),
            ),
            None => {}
        }
        self.panel_frame("shared-info", header, body, cx)
    }

    fn shared_body(&self, body: &mut PanelBody, setup: &Setup, cx: &mut Context<Self>) {
        // A copy, so the notes below can borrow `cx` again.
        let theme = cx.theme().clone();
        let (muted, mono, line) = (
            theme.muted_foreground,
            theme.mono_font_family.clone(),
            theme.link.opacity(0.6),
        );
        // A section's title, with a line above all but the first.
        let heading = |title: Div, rule: bool| section_rule(rule, theme.border).pb_1().child(title);
        let count = |n: usize| badge(n.to_string(), muted);

        // The instructions: every agent's file joins the shared one.
        let linked = setup.links.iter().filter(|l| l.state.is_ok()).count();
        let all = setup.links.len();
        body.add(heading(
            title_row(
                "Instructions",
                [badge(
                    format!("{linked} of {all} linked"),
                    if linked == all {
                        theme.success
                    } else {
                        theme.warning
                    },
                )],
            ),
            false,
        ));
        let rows = v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .children(setup.links.iter().map(|l| link_row(l, setup, cx)));
        let bracket = div().w(upx(20.)).flex_none().py(upx(LINK_ROW / 2.)).child(
            div()
                .size_full()
                .border_t_1()
                .border_r_1()
                .border_b_1()
                .border_color(line)
                .rounded_r(upx(6.)),
        );
        let lines = setup.text.as_deref().map_or(0, |t| t.lines().count());
        let target = h_flex()
            .flex_none()
            .w(upx(240.))
            .child(div().w(upx(10.)).h(px(1.)).bg(line))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .p_2()
                    .gap_0p5()
                    .rounded_md()
                    .bg(theme.link.opacity(0.12))
                    .child(
                        div()
                            .text_xs()
                            .font_family(mono.clone())
                            .truncate()
                            .child(setup.short(&setup.instructions)),
                    )
                    .child(div().text_xs().text_color(muted).child(match &setup.text {
                        Some(_) => plural(lines, "line"),
                        None => "missing".into(),
                    })),
            );
        body.add(
            h_flex()
                .items_stretch()
                .py_1()
                .child(rows)
                .child(bracket)
                .child(target),
        );
        for link in setup.links.iter().filter(|l| !l.state.is_ok()) {
            body.add(problem(link, setup, "these instructions", cx));
        }
        if let Some(text) = &setup.text {
            let key = "shared/agents-md".to_string();
            let name = format!("The text of {}", setup.short(&setup.instructions));
            let row = self.note_row(
                key.clone(),
                None,
                &name,
                NoteFile::plain(&setup.instructions, text),
                None,
                cx,
            );
            body.add_item(key, None, true, row);
        }

        // The shared skills, and every agent each one reaches.
        let title = title_row(
            "Skills",
            [badge(format!("{} shared", setup.skills.len()), muted)],
        );
        body.add(heading(
            h_flex().gap_2().child(title.flex_1()).child(reveal_button(
                "reveal-shared-skills".into(),
                setup.root.join("skills"),
                true,
            )),
            true,
        ));
        let profiles = setup.profiles.len();
        for skill in &setup.skills {
            let in_profiles = setup
                .profiles
                .iter()
                .filter(|p| {
                    p.skills
                        .iter()
                        .any(|l| l.who == skill.name && l.state.is_ok())
                })
                .count();
            let from = match &skill.installed {
                Some(i) => match &i.commit {
                    Some(commit) => {
                        format!("from {} at {commit}, installed with npx skills", i.source)
                    }
                    None => format!("from {}, installed with npx skills", i.source),
                },
                None => "made in ~/.agents".into(),
            };
            let antigravity = if setup.skills_link.state.is_ok() {
                "Antigravity through its folder link"
            } else {
                "not Antigravity: its folder link is not in place"
            };
            body.add(
                v_flex()
                    .py_1()
                    .px_1()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(skill.name.clone()))
                            .child(div().text_xs().text_color(muted).truncate().child(from)),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "Reaches Codex, Cursor, Gemini CLI and opencode, which read the folder; {antigravity}; and Claude Code through a link in {in_profiles} of {}.",
                        plural(profiles, "profile")
                    ))),
            );
        }
        if setup.skills.is_empty() {
            body.add(
                div()
                    .px_1()
                    .text_sm()
                    .text_color(muted)
                    .child("No shared skills yet."),
            );
        }
        body.add(
            h_flex()
                .pt_1()
                .gap_2()
                .text_xs()
                .child(div().text_color(muted).child("Antigravity's skills folder"))
                .child(
                    div()
                        .font_family(mono.clone())
                        .child(setup.short(&setup.skills_link.path)),
                )
                .child(state_chip(&setup.skills_link.state, true, cx)),
        );
        if !setup.skills_link.state.is_ok() {
            body.add(problem(&setup.skills_link, setup, "the shared skills", cx));
        }

        // Each Claude Code profile: Claude Code reads only its own folder.
        body.add(heading(
            title_row("Claude Code profiles", [count(setup.profiles.len())]),
            true,
        ));
        for profile in &setup.profiles {
            let file = setup
                .links
                .iter()
                .find(|l| l.path == profile.dir.join("CLAUDE.md"));
            let ok = profile.skills.iter().filter(|l| l.state.is_ok()).count();
            let mut card = v_flex()
                .p_2()
                .gap_1()
                .rounded_md()
                .bg(theme.muted)
                .child(
                    div()
                        .text_sm()
                        .font_family(mono.clone())
                        .child(setup.short(&profile.dir)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .text_xs()
                        .child("CLAUDE.md")
                        .when_some(file, |d, f| d.child(state_chip(&f.state, false, cx)))
                        .child(
                            div()
                                .text_color(muted)
                                .child(format!("· skills: {ok} of {} linked", setup.skills.len())),
                        ),
                );
            for link in profile.skills.iter().filter(|l| !l.state.is_ok()) {
                card = card.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .font_family(mono.clone())
                                .child(format!("skills/{}", link.who)),
                        )
                        .child(state_chip(&link.state, true, cx))
                        .child(div().text_color(muted).truncate().child(match &link.state {
                            LinkState::Broken(to) => {
                                format!("points to {}, which is gone", setup.short(to))
                            }
                            LinkState::Elsewhere(to) => format!("points to {}", setup.short(to)),
                            _ => String::new(),
                        })),
                );
            }
            body.add(div().pb_1().child(card));
        }

        // What stays on this computer.
        body.add(heading(title_row("This computer only", []), true));
        match &setup.local {
            Some((path, text)) => {
                let key = "shared/local-md".to_string();
                let name = format!("{} · never leaves this computer", setup.short(path));
                let row = self.note_row(key.clone(), None, &name, NoteFile::plain(path, text), None, cx);
                body.add_item(key, None, true, row);
            }
            None => body.add(
                div()
                    .px_1()
                    .text_sm()
                    .text_color(muted)
                    .child("No LOCAL.md. Facts true only on this computer, such as where the repos are, go there."),
            ),
        }

        // Where the repo stands, so other computers get the changes.
        body.add(heading(
            title_row("Sync", [sync_badge(&setup.git, cx)]),
            true,
        ));
        body.add(sync_detail(&setup.git, cx));

        if let Some(output) = &self.shared.output {
            body.add(heading(title_row("The setup script's last run", []), true));
            let block = v_flex()
                .p_3()
                .rounded_md()
                .bg(theme.muted)
                .text_xs()
                .font_family(mono);
            body.add(match output {
                Ok(text) if text.is_empty() => block.text_color(muted).child("It wrote nothing."),
                Ok(text) => block.children(text.lines().map(|l| div().child(l.to_string()))),
                Err(err) => block.text_color(theme.danger).child(err.clone()),
            });
        }
    }
}

/// An agent's file in the link map: who, where, and what is there.
fn link_row(link: &Link, setup: &Setup, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .h(upx(LINK_ROW))
        .px_2()
        .gap_2()
        .rounded_md()
        .bg(theme.muted)
        .child(
            div()
                .w(upx(160.))
                .flex_none()
                .text_sm()
                .truncate()
                .child(link.who.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.muted_foreground)
                .child(setup.short(&link.path)),
        )
        .child(state_chip(&link.state, false, cx))
}

/// What is at a link's place, in a word or two, coloured by whether it
/// needs fixing. Plain text, so a column of them stays quiet.
fn state_chip(state: &LinkState, folder: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let (text, color) = match state {
        LinkState::Linked => ("link", theme.success),
        LinkState::Elsewhere(_) => ("links elsewhere", theme.warning),
        LinkState::Broken(_) => ("broken link", theme.danger),
        LinkState::Copy if folder => ("a real folder, not a link", theme.warning),
        LinkState::Copy => ("a real file, not a link", theme.warning),
        LinkState::Missing => ("missing", theme.warning),
    };
    div().flex_none().text_xs().text_color(color).child(text)
}

/// What is wrong with a link, and what Run setup does about it.
fn problem(link: &Link, setup: &Setup, what: &str, cx: &App) -> Div {
    let path = setup.short(&link.path);
    let who = &link.who;
    let text = match &link.state {
        LinkState::Linked => String::new(),
        LinkState::Copy => format!(
            "{who}: {path} is a real file, so {who} no longer shares {what}. Run setup moves it to ~/.agents/backup and puts the link back."
        ),
        LinkState::Elsewhere(to) => format!(
            "{who}: {path} links to {}. Run setup points it at {what}.",
            setup.short(to)
        ),
        LinkState::Broken(to) => format!(
            "{who}: {path} links to {}, which is gone. Run setup points it at {what}.",
            setup.short(to)
        ),
        LinkState::Missing => format!(
            "{who}: there is no {path}. Run setup makes the link, ready for when {who} is installed."
        ),
    };
    div()
        .px_1()
        .pt_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

/// Where the repo stands, in one line for the header.
fn sync_summary(git: &GitState) -> String {
    match git {
        GitState::NotARepo => "· not a git repo".into(),
        GitState::Failed(_) => "· could not read its git state".into(),
        GitState::Repo(g) => {
            let mut parts = Vec::new();
            if !g.changed.is_empty() {
                parts.push(format!(
                    "{} not committed",
                    plural(g.changed.len(), "change")
                ));
            }
            if g.ahead > 0 {
                parts.push(format!("{} to push", plural(g.ahead as usize, "commit")));
            }
            if g.behind > 0 {
                parts.push(format!("{} to pull", plural(g.behind as usize, "commit")));
            }
            if parts.is_empty() {
                match &g.upstream {
                    Some(up) => format!("· in step with {up}"),
                    None => "· no remote branch".into(),
                }
            } else {
                format!("· {}", parts.join(", "))
            }
        }
    }
}

/// Where the repo stands, in a word or two, coloured by whether it needs
/// doing something about.
fn sync_badge(git: &GitState, cx: &App) -> Div {
    let theme = cx.theme();
    match git {
        GitState::NotARepo => badge("not a git repo", theme.muted_foreground),
        GitState::Failed(_) => badge("could not read", theme.danger),
        GitState::Repo(g) if !g.changed.is_empty() || g.ahead > 0 || g.behind > 0 => {
            badge("out of step", theme.warning)
        }
        GitState::Repo(g) if g.upstream.is_none() => badge("no remote", theme.warning),
        GitState::Repo(_) => badge("in step", theme.success),
    }
}

/// Where the repo stands: its branch, what is not committed, pushed or
/// pulled, and its last commit.
fn sync_detail(git: &GitState, cx: &App) -> Div {
    let theme = cx.theme();
    let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
    let block = v_flex()
        .p_3()
        .gap_1()
        .rounded_md()
        .bg(theme.muted)
        .text_sm();
    let g = match git {
        GitState::NotARepo => {
            return block.text_color(muted).child(
                "~/.agents is not a git repo, so your other computers don't get its changes.",
            );
        }
        GitState::Failed(err) => return block.text_color(theme.danger).child(err.clone()),
        GitState::Repo(g) => g,
    };
    let mut lines = Vec::new();
    if !g.changed.is_empty() {
        lines.push(format!(
            "{} not committed",
            plural(g.changed.len(), "changed file")
        ));
    }
    if g.ahead > 0 {
        lines.push(format!(
            "{} not pushed, so your other computers don't have them",
            plural(g.ahead as usize, "commit")
        ));
    }
    if g.behind > 0 {
        lines.push(format!(
            "{} on the remote not pulled",
            plural(g.behind as usize, "commit")
        ));
    }
    let clean = lines.is_empty();
    let branch = match (&g.branch, &g.upstream) {
        (Some(b), Some(up)) => format!("{b} → {up}"),
        (Some(b), None) => format!("{b}, with no remote branch"),
        _ => "no branch".into(),
    };
    block
        .child(
            h_flex()
                .gap_2()
                .child(
                    Icon::new(IconName::GitBranch)
                        .size(upx(14.))
                        .text_color(muted),
                )
                .child(div().font_family(mono.clone()).text_xs().child(branch)),
        )
        .when(clean, |d| d.child("Nothing to commit, push or pull."))
        .children(
            lines
                .into_iter()
                .map(|l| div().text_color(theme.warning).child(l)),
        )
        .children(g.changed.iter().take(10).map(|c| {
            div()
                .pl_4()
                .text_xs()
                .font_family(mono.clone())
                .text_color(muted)
                .child(c.clone())
        }))
        .when(!clean, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Ask an agent to sync ~/.agents: it pulls, commits and pushes."),
            )
        })
        .when_some(g.last.clone(), |d, last| {
            d.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("Last commit: {last}")),
            )
        })
        .when_some(g.fetch_error.clone(), |d, err| {
            d.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("Could not ask the remote for news: {err}")),
            )
        })
}
