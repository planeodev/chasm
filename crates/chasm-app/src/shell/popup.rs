//! The shell popup: toggling it over the selected worktree, keeping it in
//! step with its terminal and drawing it.
//!
//! `terminal.popup_scope` says which popup shell ⌃F p shows: the selected
//! worktree's own, or, when `global`, the shown profile's one popup shell,
//! the same over every worktree and project. Changing the scope ends no
//! shell: the worktrees' popups keep running, unshown while the scope is
//! `global`, and the global one while it is `worktree`.

use chasm_config::PopupScope;
use chasm_terminal_view::START_GRACE;

use super::*;

/// The dark ring and drop shadow under a floating popup card.
fn popup_shadows() -> Vec<gpui::BoxShadow> {
    vec![
        chasm_ui::shadow(style::shadows::popup_ring().into(), 0., 0., 1.),
        chasm_ui::shadow(style::shadows::popup_shadow().into(), 24., 64., 0.),
    ]
}

impl Shell {
    /// The popup shell ⌃F p shows over `worktree`, the selected one, as
    /// `terminal.popup_scope` says; `None` for the worktree's own when
    /// there is no worktree.
    pub(super) fn scoped_popup(&self, worktree: Option<WorktreeRef>) -> Option<PopupOf> {
        match self.interaction.popup_shell_scope {
            PopupScope::Worktree => worktree.map(PopupOf::Worktree),
            PopupScope::Global => Some(PopupOf::Global(self.profile.clone())),
        }
    }

    /// The popup shell terminal `id` is, of any profile.
    pub(super) fn popup_of(&self, id: TerminalId) -> Option<PopupOf> {
        if let Some(popup) = self.all.popups.iter().find(|p| p.id == id) {
            return Some(PopupOf::Worktree(popup.worktree.clone()));
        }
        let profile = self.all.global_popup_of(id)?;
        Some(PopupOf::Global(Some(profile.to_owned())))
    }

    /// The shell of popup `of`, live or the last one that ended.
    pub(super) fn popup_row(&self, of: &PopupOf) -> Option<&ShellRow> {
        match of {
            PopupOf::Worktree(worktree) => self.model.popup(worktree),
            PopupOf::Global(profile) => self.model.global_popup(profile.as_deref()),
        }
    }

    /// Shows the popup shell `terminal.popup_scope` names, starting one if
    /// there is none, or hides the popup.
    pub(super) fn toggle_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if self.popup.is_some() {
            self.hide_popup(cx);
            return;
        }
        // A sheet or the chooser keeps the keys until it is done.
        if self.keys_taken() {
            return;
        }
        let Some(of) = self.scoped_popup(self.selected_worktree()) else {
            self.notice = Some(Notice::Failed(
                "A popup shell opens in a worktree, and this selection has none.".into(),
            ));
            cx.notify();
            return;
        };
        self.show_popup(of, window, cx);
    }

    /// Shows popup shell `of`, starting one if there is none.
    pub(super) fn show_popup(&mut self, of: PopupOf, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.popup_row(&of);
        let ensuring = self.ensuring.get(&of).copied();
        let after = match (ensuring, row) {
            (Some(e), _) => e.after,
            (None, Some(row)) if self.popup_live(row, cx) => None,
            (None, row) => {
                if !self.hub.read(cx).state().can_act() {
                    self.notice = Some(Notice::Failed(
                        "A new popup shell waits until chasmd is back.".to_owned(),
                    ));
                    cx.notify();
                    return;
                }
                // A blocked run may recover and be the popup chasmd names.
                let after = row
                    .filter(|r| !matches!(r.lifecycle, TerminalLifecycle::Blocked { .. }))
                    .map(|r| (r.id, r.run));
                let action = match &of {
                    PopupOf::Worktree(worktree) => Action::EnsurePopup {
                        worktree: worktree.clone(),
                    },
                    PopupOf::Global(profile) => Action::EnsureGlobalPopup {
                        profile: profile.clone(),
                    },
                };
                let action = self.hub.update(cx, |hub, _| hub.act(action));
                self.ensuring.insert(of.clone(), Ensuring { action, after });
                after
            }
        };
        let restore = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.notice = None;
        self.popup = Some(Popup {
            of,
            restore,
            over: self.selected(),
            shown: None,
            focus,
            focus_pane: true,
            after,
            command: None,
            start_grace: Some(self.popup_start_grace(cx)),
        });
        cx.notify();
    }

    /// Ends the popup's start grace after [`START_GRACE`], redrawing the
    /// card once so a start still under way says so.
    pub(super) fn popup_start_grace(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_GRACE).await;
            this.update(cx, |shell, cx| {
                if let Some(popup) = &mut shell.popup {
                    popup.start_grace = None;
                    cx.notify();
                }
            })
            .ok();
        })
    }

    /// Hides the popup; its shell keeps running. Focus goes back to where
    /// it was, or to the selection if that changed meanwhile.
    pub(super) fn hide_popup(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = self.popup.take() else {
            return;
        };
        if let Some(command) = &popup.command {
            self.end_command(command, cx);
        }
        let restore = popup.restore.filter(|_| popup.over == self.selected());
        // The armed prefix was armed in the popup: it gives focus back
        // there instead.
        if self.prefix.is_armed() {
            self.prefix.retarget(restore);
        } else {
            match restore {
                Some(handle) => self.refocus = Some(handle),
                None => self.focus_selected = true,
            }
        }
        cx.notify();
    }

    /// Whether `row`'s run is live, as far as the app knows: its view may
    /// have seen it exit before the `Index` says so, and may still reach a
    /// shell chasmd can't.
    pub(super) fn popup_live(&self, row: &ShellRow, cx: &App) -> bool {
        let status = (self.terminals.get(&row.id))
            .filter(|m| m.run == row.run)
            .map(|m| m.pane.read(cx).status());
        match row.lifecycle {
            TerminalLifecycle::Waiting {}
            | TerminalLifecycle::Starting {}
            | TerminalLifecycle::Running {} => !matches!(status, Some(Status::Exited { .. })),
            TerminalLifecycle::Blocked { .. } => matches!(status, Some(Status::Ready(_))),
            TerminalLifecycle::Exited { .. } | TerminalLifecycle::Failed { .. } => false,
        }
    }

    /// Shows the popup's shell once it runs, and ends the popup when it
    /// ends.
    pub(super) fn reconcile_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &self.popup else {
            return;
        };
        if popup.command.is_some() {
            return self.reconcile_command(window, cx);
        }
        let row = self.popup_row(&popup.of).filter(|r| {
            popup
                .after
                .is_none_or(|(id, run)| r.id != id || r.run > run)
        });
        match popup.shown {
            Some((id, run)) => {
                let mounted = self.terminals.get(&id).filter(|m| m.run == run);
                let exited = mounted
                    .is_none_or(|m| matches!(m.pane.read(cx).status(), Status::Exited { .. }));
                let ended = self.index_current(cx)
                    && !row.is_some_and(|r| r.id == id && r.run == run && self.popup_live(r, cx));
                // An exited view stays mounted until the Index catches up,
                // so a stale row isn't shown again.
                if exited || ended {
                    self.hide_popup(cx);
                    return;
                }
            }
            None => match row.map(|r| (r.id, r.run, &r.lifecycle)) {
                Some((id, run, TerminalLifecycle::Running {})) => {
                    if !self.terminals.get(&id).is_some_and(|m| m.run == run) {
                        self.mount(id, run, true, window, cx);
                    }
                    if let Some(popup) = &mut self.popup {
                        popup.shown = Some((id, run));
                        popup.start_grace = None;
                    }
                }
                Some((id, run, TerminalLifecycle::Blocked { .. }))
                    if row.is_some_and(|r| self.popup_live(r, cx)) =>
                {
                    if let Some(popup) = &mut self.popup {
                        popup.shown = Some((id, run));
                        popup.start_grace = None;
                    }
                }
                // chasmd recovers it or replaces it.
                Some((_, _, TerminalLifecycle::Blocked { .. }))
                    if self.ensuring.contains_key(&popup.of) => {}
                // Toggled again, it is replaced.
                Some((_, _, TerminalLifecycle::Blocked { message })) => {
                    let notice = format!("chasmd can't reach the popup shell: {message}");
                    self.hide_popup(cx);
                    self.notice = Some(Notice::Failed(notice));
                    return;
                }
                Some((
                    _,
                    _,
                    TerminalLifecycle::Exited { .. } | TerminalLifecycle::Failed { .. },
                )) => {
                    self.hide_popup(cx);
                    self.notice = Some(Notice::Failed(
                        "The popup shell ended as it started.".to_owned(),
                    ));
                    return;
                }
                // chasmd answered, and the current Index has no run for it:
                // it ended, or was closed, before it ran.
                None if !self.ensuring.contains_key(&popup.of) && self.index_current(cx) => {
                    self.hide_popup(cx);
                    self.notice = Some(Notice::Failed(
                        "The popup shell ended as it started.".to_owned(),
                    ));
                    return;
                }
                _ => {}
            },
        }
        let Some(popup) = &mut self.popup else {
            return;
        };
        if let Some((id, _)) = popup.shown
            && popup.focus_pane
            && let Some(mounted) = self.terminals.get(&id)
        {
            popup.focus_pane = false;
            let pane = mounted.pane.focus_handle(cx);
            if self.prefix.is_armed() {
                self.prefix.retarget(Some(pane));
            } else {
                window.focus(&pane, cx);
            }
        }
    }

    pub(super) fn popup_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let popup = self.popup.as_ref()?;
        let row = self.popup_row(&popup.of);
        let mounted = popup
            .shown
            .and_then(|(id, run)| self.terminals.get(&id).filter(|m| m.run == run));
        let command = popup.command.as_deref();
        let name = match (command, row, mounted) {
            (Some(command), ..) => command.name.clone(),
            (None, Some(row), Some(_)) => row.name().to_owned(),
            _ => "popup shell".to_owned(),
        };
        let path = match command {
            Some(command) => command.dir.clone(),
            // The global popup's row names the home directory it starts
            // in as its worktree's path.
            None => row
                .and_then(|r| r.cwd.clone())
                .or_else(|| row.map(|r| r.worktree.path.clone()))
                .unwrap_or_else(|| match &popup.of {
                    PopupOf::Worktree(worktree) => worktree.path.clone(),
                    PopupOf::Global(_) => "~".to_owned(),
                }),
        };
        let viewport = window.viewport_size();
        let cell = command_popup::cell(window, cx);
        // A configured popup keeps the size it started its command at; the
        // popup shell follows `terminal.popup_size` and the window.
        let size = match command {
            Some(command) => command.size,
            None => self.interaction.popup_shell_size.resolve(
                &self.interaction.popup_sizes,
                command_popup::window_cells(viewport, cell),
            ),
        };
        let chrome = command_popup::card_chrome(window.rem_size());
        let (card_w, card_h) = command_popup::card_size(size, cell, chrome, viewport);
        let failed = command.and_then(|c| c.failed.clone());
        let starting = if command.is_some() {
            "Starting…"
        } else {
            "Starting popup shell…"
        };
        let (tip, cmd) = if command.is_some() {
            ("Close", prefix::Cmd::ClosePane)
        } else {
            ("Hide, the shell keeps running", prefix::Cmd::TogglePopup)
        };
        let hide = cx.listener(|this, _: &ClickEvent, _, cx| this.hide_popup(cx));
        let header = div()
            .flex_none()
            .h(style::r(32.))
            .pl(style::r(12.))
            .pr(style::r(6.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(style::border())
            .bg(style::panel())
            .whitespace_nowrap()
            .child(icon(Icon::Terminal, style::icon::I13).text_color(style::muted()))
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CODE)
                    .text_color(style::strong())
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(style::faint())
                    .child(SharedString::from(crate::paths::tilde(&path)))
                    .beside(style::ty::CAPTION.mono(), style::ty::CODE),
            )
            .child(split::pane_button("popup-hide".into(), Icon::X, tip, cmd, true).on_click(hide));
        let body = match mounted {
            Some(mounted) => div()
                .flex_1()
                .min_h_0()
                // The pane paints its own padding: see `terminal_padding`.
                // A cached view: output in another pane doesn't repaint this one.
                .child(
                    mounted
                        .pane
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                // A command that ended isn't starting.
                .when(popup.start_grace.is_none() && failed.is_none(), |body| {
                    body.child(placeholder(starting))
                }),
        };
        Some(
            div()
                .id("popup-backdrop")
                .occlude()
                .child(chasm_ui::float::mark())
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(style::popup_scrim())
                // It covers the window's own handler.
                .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.cancel_prefix(window, cx)
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| this.hide_popup(cx)),
                )
                .child(
                    div()
                        .id("popup")
                        .track_focus(&popup.focus)
                        .w(card_w)
                        .h(card_h)
                        .flex()
                        .flex_col()
                        .bg(style::terminal_bg())
                        .border_1()
                        .border_color(style::edge())
                        .rounded(style::radius::R10)
                        .overflow_hidden()
                        .shadow(popup_shadows())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // A command that failed stays until a key.
                        .when(failed.is_some(), |card| {
                            card.on_key_down(cx.listener(|this, _: &KeyDownEvent, _, cx| {
                                this.hide_popup(cx);
                                cx.stop_propagation();
                            }))
                        })
                        .child(header)
                        .child(body)
                        .children(failed.map(|message| {
                            div()
                                .flex_none()
                                .px(style::r(12.))
                                .py(style::r(6.))
                                .border_t_1()
                                .border_color(style::border())
                                .bg(style::panel())
                                .ty(style::ty::CAPTION)
                                .text_color(style::fail())
                                .child(SharedString::from(format!(
                                    "{message}. Press any key to close."
                                )))
                        })),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::layout::{LayoutRev, WorkspaceSelection};
    use chasm_protocol::{DaemonRow, TerminalRow};
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::{index_events, mount};
    use super::super::tests::{ack, acted, id, workspace_events_for_profile};
    use super::*;
    use crate::sidebar::model::tests::{of, profile_row, project, worktree};

    fn wt(project: &str, path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        }
    }

    /// Shows the `work` profile with `selected` selected, at `rev`, with
    /// popups of `scope`.
    fn select(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        selected: WorktreeRef,
        rev: u64,
        scope: PopupScope,
    ) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let selection = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(rev),
            worktree: Some(selected),
        });
        let seq = hub.read_with(cx, |hub, _| {
            hub.state()
                .snapshots(hub.handle(&Topic::Workspace {}).unwrap())
        });
        let events = workspace_events_for_profile(cx, seq, vec![selection], Some("work".into()));
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked();
        // The snapshot has no config, which is the default's.
        shell.update(cx, |shell, _| shell.interaction.popup_shell_scope = scope);
    }

    fn toggle(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| shell.toggle_popup(window, cx));
        cx.run_until_parked();
    }

    fn ensures(cx: &mut VisualTestContext) -> Vec<(ActionId, Action)> {
        (acted(cx).into_iter())
            .filter(|(_, a)| {
                matches!(
                    a,
                    Action::EnsurePopup { .. } | Action::EnsureGlobalPopup { .. }
                )
            })
            .collect()
    }

    /// What the popup over the window shows, and the terminal it has.
    fn shown(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<(PopupOf, TerminalId)> {
        shell.read_with(cx, |shell, _| {
            let popup = shell.popup.as_ref()?;
            let row = shell.popup_row(&popup.of)?;
            Some((popup.of.clone(), row.id))
        })
    }

    /// In global scope ⌃F p shows one shell over every worktree and
    /// project, asked of chasmd once; in worktree scope each worktree has
    /// its own again.
    #[gpui::test]
    fn the_global_popup_is_one_shell_over_every_worktree(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let rows = vec![
            Row::Daemon(DaemonRow {
                profiles: vec![profile_row("work", "Work")],
                phase: DaemonPhase::Ready {},
                harnesses: vec![],
                usage: vec![],
                plugin_problem: None,
            }),
            of("work", project("p", "Repo", "/repo")),
            worktree("p", "/repo", Some("main"), true),
            worktree("p", "/repo-b", Some("b"), false),
            of("work", project("q", "Other", "/other")),
            worktree("q", "/other", Some("main"), true),
        ];
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, true, 0, rows), cx);
        });
        let global_scope = PopupScope::Global;
        select(&shell, cx, wt("p", "/repo"), 1, global_scope);

        toggle(&shell, cx);
        let [(action, sent)] = &ensures(cx)[..] else {
            panic!("{:?}", ensures(cx));
        };
        let global = PopupOf::Global(Some("work".into()));
        assert_eq!(
            *sent,
            Action::EnsureGlobalPopup {
                profile: Some("work".into())
            }
        );
        let terminal: TerminalId = id(40);
        // chasmd sends its row before the `Ack`.
        let row = TerminalRow {
            id: terminal,
            worktree: wt("", "/Users/me"),
            kind: chasm_protocol::TerminalKind::GlobalPopup,
            profile: Some("work".into()),
            run: RunSeq(1),
            lifecycle: TerminalLifecycle::Starting {},
            title: None,
            cwd: None,
            foreground: None,
            created_ms: 1,
            last_activity_ms: 1,
            bell_seq: 0,
            last_command: None,
            command: None,
        };
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, false, 1, vec![Row::Terminal(row)]), cx);
        });
        cx.run_until_parked();
        ack(
            cx,
            *action,
            ActResult::Done {
                created: Some(Created::Terminal { terminal }),
                draft_rev: None,
            },
        );
        assert_eq!(shown(&shell, cx), Some((global.clone(), terminal)));

        // Another worktree selected leaves it shown; shown again there, or
        // in another project, it is the same shell.
        select(&shell, cx, wt("p", "/repo-b"), 2, global_scope);
        assert_eq!(shown(&shell, cx), Some((global.clone(), terminal)));
        toggle(&shell, cx);
        assert_eq!(shown(&shell, cx), None);
        toggle(&shell, cx);
        assert_eq!(shown(&shell, cx), Some((global.clone(), terminal)));
        toggle(&shell, cx);
        select(&shell, cx, wt("q", "/other"), 3, global_scope);
        toggle(&shell, cx);
        assert_eq!(shown(&shell, cx), Some((global.clone(), terminal)));
        assert_eq!(ensures(cx).len(), 1);
        // Hidden, it keeps running.
        toggle(&shell, cx);

        // In worktree scope the worktree's own is asked for.
        shell.update(cx, |shell, _| {
            shell.interaction.popup_shell_scope = PopupScope::Worktree;
        });
        toggle(&shell, cx);
        assert_eq!(
            ensures(cx).last().map(|(_, a)| a.clone()),
            Some(Action::EnsurePopup {
                worktree: wt("q", "/other")
            })
        );
        let own = PopupOf::Worktree(wt("q", "/other"));
        assert_eq!(
            shell.read_with(cx, |shell, _| shell.popup.as_ref().map(|p| p.of.clone())),
            Some(own)
        );
    }

    /// What an open command popup has: the run it shows, mounted, and how
    /// it says the command failed.
    type CommandShown = (Option<(TerminalId, RunSeq)>, Option<String>);

    /// Opens a command popup over `/repo` whose terminal, 41, the Index
    /// first names as already exited with `status` or `signal`.
    /// Returns what the popup then shows, or `None` when it closed.
    fn command_exiting_at_once(
        cx: &mut TestAppContext,
        status: Option<i32>,
        signal: Option<i32>,
    ) -> Option<CommandShown> {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let rows = vec![
            Row::Daemon(DaemonRow {
                profiles: vec![profile_row("work", "Work")],
                phase: DaemonPhase::Ready {},
                harnesses: vec![],
                usage: vec![],
                plugin_problem: None,
            }),
            of("work", project("p", "Repo", "/repo")),
            worktree("p", "/repo", Some("main"), true),
        ];
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, true, 0, rows), cx);
        });
        select(&shell, cx, wt("p", "/repo"), 1, PopupScope::Worktree);
        shell.update_in(cx, |shell, window, cx| {
            let run = command_popup::PopupCommand {
                name: "missing".into(),
                command: "nosuchcommand-xyz".into(),
                dir: None,
                env: Vec::new(),
                size: chasm_config::SizeSpec::Preset("medium".into()),
                paste: chasm_config::Paste::Paste,
                recheck: false,
            };
            shell.open_command_popup(wt("p", "/repo"), run, window, cx);
        });
        cx.run_until_parked();
        let [(action, _)] = (acted(cx).into_iter())
            .filter(|(_, a)| matches!(a, Action::RunPopup { .. }))
            .collect::<Vec<_>>()[..]
        else {
            panic!("{:?}", acted(cx));
        };
        let terminal: TerminalId = id(41);
        // The first the Index says of it is that it exited; chasmd sends
        // its row before the `Ack`.
        let row = TerminalRow {
            id: terminal,
            worktree: wt("p", "/repo"),
            kind: chasm_protocol::TerminalKind::CommandPopup,
            profile: Some("work".into()),
            run: RunSeq(1),
            lifecycle: TerminalLifecycle::Exited { status, signal },
            title: None,
            cwd: None,
            foreground: None,
            created_ms: 1,
            last_activity_ms: 1,
            bell_seq: 0,
            last_command: None,
            command: None,
        };
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, false, 1, vec![Row::Terminal(row)]), cx);
        });
        cx.run_until_parked();
        ack(
            cx,
            action,
            ActResult::Done {
                created: Some(Created::Terminal { terminal }),
                draft_rev: None,
            },
        );
        shell.read_with(cx, |shell, _| {
            let popup = shell.popup.as_ref()?;
            let failed = popup.command.as_ref().and_then(|c| c.failed.clone());
            let mounted = popup
                .shown
                .filter(|(id, run)| shell.terminals.get(id).is_some_and(|m| m.run == *run));
            Some((mounted, failed))
        })
    }

    /// A command that failed before the popup showed it is shown anyway,
    /// its view reading the screen it left, beside how it ended.
    #[gpui::test]
    fn a_command_failing_at_once_shows_its_screen(cx: &mut TestAppContext) {
        assert_eq!(
            command_exiting_at_once(cx, Some(127), None),
            Some((
                Some((id(41), RunSeq(1))),
                Some("missing exited with status 127".into())
            ))
        );
    }

    #[gpui::test]
    fn a_command_succeeding_at_once_closes(cx: &mut TestAppContext) {
        assert_eq!(command_exiting_at_once(cx, Some(0), None), None);
    }

    #[gpui::test]
    fn a_command_cancelled_at_once_closes(cx: &mut TestAppContext) {
        assert_eq!(command_exiting_at_once(cx, Some(130), None), None);
    }

    /// Whether the card says the shell is starting: only with nothing
    /// shown once the start grace has passed.
    fn says_starting(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |shell, _| {
            let popup = shell.popup.as_ref().unwrap();
            popup.shown.is_none() && popup.start_grace.is_none()
        })
    }

    /// Opens the popup shell over `/repo`, waiting on chasmd.
    fn open_popup(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext, ActionId) {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let rows = vec![
            Row::Daemon(DaemonRow {
                profiles: vec![profile_row("work", "Work")],
                phase: DaemonPhase::Ready {},
                harnesses: vec![],
                usage: vec![],
                plugin_problem: None,
            }),
            of("work", project("p", "Repo", "/repo")),
            worktree("p", "/repo", Some("main"), true),
        ];
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, true, 0, rows), cx);
        });
        select(&shell, cx, wt("p", "/repo"), 1, PopupScope::Worktree);
        toggle(&shell, cx);
        let [(action, _)] = ensures(cx)[..] else {
            panic!("{:?}", ensures(cx));
        };
        (shell, cx, action)
    }

    /// A popup still starting after the grace period says so; before it,
    /// the card is blank.
    #[gpui::test]
    fn a_slow_popup_says_starting_only_after_the_grace_period(cx: &mut TestAppContext) {
        let (shell, cx, _) = open_popup(cx);
        assert!(!says_starting(&shell, cx));
        cx.executor()
            .advance_clock(START_GRACE - std::time::Duration::from_millis(1));
        cx.run_until_parked();
        assert!(!says_starting(&shell, cx));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1));
        cx.run_until_parked();
        assert!(says_starting(&shell, cx));
    }

    /// A shell running within the grace period is shown without the card
    /// ever saying it is starting.
    #[gpui::test]
    fn a_quick_popup_never_says_starting(cx: &mut TestAppContext) {
        let (shell, cx, action) = open_popup(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let terminal: TerminalId = id(40);
        let row = TerminalRow {
            id: terminal,
            worktree: wt("p", "/repo"),
            kind: chasm_protocol::TerminalKind::Popup,
            profile: Some("work".into()),
            run: RunSeq(1),
            lifecycle: TerminalLifecycle::Running {},
            title: None,
            cwd: None,
            foreground: None,
            created_ms: 1,
            last_activity_ms: 1,
            bell_seq: 0,
            last_command: None,
            command: None,
        };
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(index, false, 1, vec![Row::Terminal(row)]), cx);
        });
        cx.run_until_parked();
        ack(
            cx,
            action,
            ActResult::Done {
                created: Some(Created::Terminal { terminal }),
                draft_rev: None,
            },
        );
        let shown = shell.read_with(cx, |shell, _| {
            let popup = shell.popup.as_ref().unwrap();
            (popup.shown, popup.start_grace.is_some())
        });
        assert_eq!(shown, (Some((terminal, RunSeq(1))), false));
        cx.executor().advance_clock(START_GRACE * 2);
        cx.run_until_parked();
        assert!(!says_starting(&shell, cx));
    }
}
