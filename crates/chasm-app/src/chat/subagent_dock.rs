//! The agents dock above the composer: the session's subagents that
//! haven't ended, one row each, under a header that counts them and folds
//! the list. A row opens its agent in the pane.

use chasm_model::{OpenRequest, Request, RequestId, SubagentPhase};
use chasm_ui::fade::Hover;
use gpui::{AnyElement, Context, Rgba, SharedString, div, prelude::*};

use super::ChatView;
use super::ui;
use crate::style;
use crate::style::Typed as _;
use crate::subagents::{self, Subagent, TapeForm};

/// The header's counts of `live`, each in its colour: those waiting on
/// the user first, then those at work ("1 needs approval", "2 need
/// approval", "2 working").
pub(super) fn dock_counts(live: &[Subagent]) -> Vec<(String, Rgba)> {
    let asking = (live.iter())
        .filter(|a| a.phase == SubagentPhase::NeedsApproval)
        .count();
    let working = live.len() - asking;
    [
        (asking > 0).then(|| {
            let needs = if asking == 1 { "needs" } else { "need" };
            (format!("{asking} {needs} approval"), style::wait())
        }),
        (working > 0).then(|| (format!("{working} working"), style::working_text())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// What `agent`'s row calls its task: its title, else its brief's first
/// line, else nothing, as for a launch whose input is still being
/// written, whose row then leads with its name.
pub(super) fn row_title(agent: &Subagent) -> Option<String> {
    let title = agent.title.trim();
    if !title.is_empty() {
        return Some(title.to_owned());
    }
    (agent.prompt.as_deref())
        .and_then(|p| p.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(str::to_owned)
}

/// What `agent` is doing this second, as words and, where it waits on a
/// command, that command on one line ([`chasm_model::command_line`]): "Waiting for you to allow",
/// `cargo test`. `asks` is the open request attributed to it.
pub(super) fn doing(agent: &Subagent, asks: Option<&OpenRequest>) -> (String, Option<String>) {
    match agent.phase {
        SubagentPhase::Starting => ("Starting up".into(), None),
        SubagentPhase::NeedsApproval => {
            let command = asks.and_then(|open| match &open.req {
                Request::Approval { tool, input, .. } => Some(
                    (input.get("command").and_then(|c| c.as_str()))
                        .map(chasm_model::command_line)
                        .filter(|c| !c.is_empty())
                        .unwrap_or_else(|| tool.clone()),
                ),
                _ => None,
            });
            match command {
                Some(command) => ("Waiting for you to allow".into(), Some(command)),
                None => ("Waiting for your approval".into(), None),
            }
        }
        _ => (agent.activity.clone().unwrap_or_default(), None),
    }
}

impl ChatView {
    /// The task an approval's asker was given, at the right of the card's
    /// heading; a click opens the agent where it can be opened.
    pub(super) fn asker_link(
        &self,
        request: &RequestId,
        agent: Subagent,
        cx: &Context<Self>,
    ) -> AnyElement {
        let link = super::rows::ellipsis(match row_title(&agent) {
            Some(title) => title,
            None if agent.openable => format!("Open {}", agent.name()),
            None => String::new(),
        })
        .id(SharedString::from(format!("asker-{}", request.provider)))
        .debug_selector(|| "approval-asker".into())
        .max_w(style::r(260.))
        .mt(style::r(3.))
        .ty(style::ty::CAPTION)
        .text_color(style::muted());
        match agent.task.clone().filter(|_| agent.openable) {
            Some(task) => {
                let tip = SharedString::from(format!("Open {}", agent.name()));
                let target = format!("subagent-approval-open-{}", task.0);
                link.relative()
                    .children(crate::dev_control::maybe_target(|| target))
                    .cursor_pointer()
                    .hover(|s| s.text_color(style::text()))
                    .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_subagent(task.clone(), cx)),
                    )
                    .into_any_element()
            }
            None => link.into_any_element(),
        }
    }

    /// The agents dock, while a subagent of the session hasn't ended.
    pub(super) fn subagent_dock(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let mut live = self.session_subagents(cx);
        live.retain(Subagent::is_live);
        if live.is_empty() {
            return None;
        }
        let folded = self.agents_folded();
        // Hover groups go by name, so each chat's are its own.
        let head_group = SharedString::from(format!("agents-dock-header-{}", self.session));
        let header =
            div()
                .id("agents-dock-header")
                .debug_selector(|| "agents-dock-header".into())
                .group(head_group.clone())
                .flex()
                .items_center()
                .gap(style::space::S8)
                .h(style::height::H30)
                .pl(style::space::S12)
                .pr(style::space::S6)
                .cursor_pointer()
                .ty(style::ty::CAPTION)
                .child(div().text_color(style::muted()).child("Agents"))
                .child(div().flex_1())
                .child(div().flex().items_center().gap(style::space::S10).children(
                    dock_counts(&live).into_iter().map(|(text, color)| {
                        div().text_color(color).child(SharedString::from(text))
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px(style::space::S5)
                        .py(style::space::S2)
                        .rounded(style::radius::R5)
                        .text_color(style::faint())
                        .group_hover(head_group, |s| {
                            s.bg(style::hover()).text_color(style::muted())
                        })
                        .child(ui::chevron(!folded, style::icon::I12)),
                )
                .relative()
                .children(crate::dev_control::maybe_target(|| "subagent-dock-fold"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_agents_folded(cx)));
        let requests = self.live_ref(cx).map(|l| &l.state.open_requests[..]);
        let rows = (!folded).then(|| {
            let last = live.len() - 1;
            (live.iter().enumerate())
                .map(|(ix, agent)| {
                    let asks = (requests.into_iter().flatten()).find(|open| {
                        agent.task.is_some() && open.req.subagent() == agent.task.as_ref()
                    });
                    self.subagent_dock_row(agent, asks, ix == last, cx)
                })
                .collect::<Vec<_>>()
        });
        Some(
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .overflow_hidden()
                .child(header)
                .children(rows.into_iter().flatten())
                .into_any_element(),
        )
    }

    /// `agent`'s row; the `last` one rounds its tint into the dock's
    /// corners.
    fn subagent_dock_row(
        &self,
        agent: &Subagent,
        asks: Option<&OpenRequest>,
        last: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        // Keyed by the agent, so what a row keeps stays with it as others
        // come and go.
        let key = match (&agent.task, &agent.launch) {
            (Some(task), _) => task.0.clone(),
            (None, Some(launch)) => launch.to_string(),
            (None, None) => String::new(),
        };
        let group = SharedString::from(format!("agents-dock-row-{}-{key}", self.session));
        let name = agent.name();
        let stop = (agent.task.as_ref())
            .filter(|t| self.can_stop_subagent(t, cx))
            .cloned()
            .map(|task| {
                let tip = SharedString::from(format!("Stop {name}"));
                let stop = div()
                    .id(SharedString::from(format!("agents-dock-stop-{key}")))
                    .debug_selector({
                        let key = key.clone();
                        move || format!("agents-dock-stop-{key}")
                    })
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(style::space::S6)
                    .cursor_pointer()
                    .text_color(style::muted())
                    .hover(|s| s.text_color(style::text()))
                    .child(
                        div()
                            .size(style::r(7.))
                            .rounded(style::radius::R1_5)
                            .bg(style::muted()),
                    )
                    .child("Stop")
                    .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.stop_subagent(&task, cx)
                    }));
                Hover::revealed(stop, &group)
            });
        let stoppable = stop.is_some();
        let (words, command) = doing(agent, asks);
        let title = row_title(agent);
        let titled = title.is_some();
        let name_ty = match titled {
            true => style::ty::CAPTION,
            false => style::ty::LABEL,
        };
        let waits = agent.phase == SubagentPhase::NeedsApproval;
        let opens = agent.task.clone().filter(|_| agent.openable);
        let open = opens.is_some() && self.subagent_open() == agent.task.as_ref();
        // Elapsed, counting up, giving its place to Stop while the pointer
        // is on the row. The slot always paints, so Stop's target is found
        // before Stop shows.
        let elapsed = div()
            .debug_selector({
                let key = key.clone();
                move || format!("agents-dock-elapsed-{key}")
            })
            .flex_none()
            .relative()
            .min_w(style::r(46.))
            .flex()
            .justify_end()
            .ty(style::ty::CAPTION)
            .child(
                div()
                    .when(stoppable, |d| {
                        d.group_hover(group.clone(), |s| s.invisible())
                    })
                    .children(agent.started_ms.map(|since| {
                        super::dock::elapsed(&format!("agent-{}-{key}", self.session), since)
                    })),
            )
            .children(
                crate::dev_control::maybe_target(|| format!("subagent-dock-stop-{key}"))
                    .filter(|_| stoppable),
            )
            .children(stop);
        div()
            .id(group.clone())
            .debug_selector({
                let key = key.clone();
                move || format!("agents-dock-row-{key}")
            })
            .group(group.clone())
            .relative()
            .children(crate::dev_control::maybe_target(|| {
                format!("subagent-dock-row-{key}")
            }))
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::height::H30)
            // Nothing in a row paints over its neighbours.
            .overflow_hidden()
            .pl(style::space::S12)
            .pr(style::space::S10)
            .border_t_1()
            .border_color(style::border())
            .ty(style::ty::LABEL)
            .whitespace_nowrap()
            // Inside the dock's 1px border.
            .when(last, |d| d.rounded_b(style::radius::R7))
            .when(open, |d| d.bg(style::sel()))
            .child(
                div()
                    .flex_none()
                    .size(style::icon::I12)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(subagents::phase_glyph(agent.phase)),
            )
            // The title takes its width up to a third of the row, and what
            // the agent does takes the rest, so a row in a narrow chat
            // still says what its agent is doing. Without a title the
            // name leads the row in its place.
            .children(title.map(|title| {
                div()
                    .debug_selector({
                        let key = key.clone();
                        move || format!("agents-dock-title-{key}")
                    })
                    .min_w(style::r(72.))
                    .max_w(gpui::relative(1. / 3.))
                    .truncate()
                    .text_color(style::text())
                    .child(SharedString::from(title))
            }))
            .child(
                div()
                    .debug_selector({
                        let key = key.clone();
                        move || format!("agents-dock-name-{key}")
                    })
                    // Gives way, with the tape, once what the agent does
                    // is gone, so the clock keeps its place.
                    .min_w_0()
                    .overflow_hidden()
                    .when(titled, |d| d.text_color(style::faint()))
                    .when(!titled, |d| d.text_color(style::text()))
                    .flex()
                    .items_center()
                    .gap(style::space::S6)
                    .child(super::rows::ellipsis(name.clone()).beside(name_ty, style::ty::LABEL))
                    .children(agent.effort.as_deref().map(|effort| {
                        super::settings::effort_mark(effort, &agent.efforts, name_ty, cx)
                            .ty_beside(name_ty, style::ty::LABEL, cx)
                            .when(!titled, |d| d.text_color(style::muted()))
                            .debug_selector({
                                let key = key.clone();
                                move || format!("agents-dock-effort-{key}")
                            })
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(style::space::S4)
                    .pl(style::space::S6)
                    .overflow_hidden()
                    .text_color(if waits { style::wait() } else { style::muted() })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(words))
                            .beside(style::ty::CAPTION, style::ty::LABEL),
                    )
                    .children(command.map(|c| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(style::soft())
                            .child(SharedString::from(c))
                            .beside(style::ty::CAPTION.mono(), style::ty::LABEL)
                    })),
            )
            .child(subagents::step_tape(
                SharedString::from(format!("agents-dock-tape-{key}")),
                &agent.tape,
                TapeForm::Compact,
                cx,
            ))
            .child(elapsed)
            .when(stoppable, |d| d.child(Hover::probe(group.clone())))
            .when_some(opens, |d, task| {
                d.cursor_pointer()
                    .when(!open, |d| d.hover(|s| s.bg(style::hover())))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_subagent(task.clone(), cx)),
                    )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{Harness, ItemBody, Request, SubagentPhase};
    use chasm_protocol::Action;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::ChatView;
    use super::super::find::tests::frames;
    use super::super::subagent_tests::{self, acted};
    use super::super::tests::{facts, session};
    use super::{dock_counts, doing, row_title};
    use crate::subagents::fixtures::{self, Scene, State, launch_id, one, task_id, three};

    /// A mounted chat of session 1 showing `scene`, drawn.
    fn shown<'a>(
        cx: &'a mut TestAppContext,
        scene: &Scene,
    ) -> (Entity<ChatView>, &'a mut VisualTestContext) {
        let (chat, cx) = subagent_tests::shown(cx, scene);
        frames(cx);
        (chat, cx)
    }

    /// The same chat showing `scene` instead, as update `seq` (from 1).
    fn show(scene: &Scene, seq: u64, cx: &mut VisualTestContext) {
        subagent_tests::show_scene(scene, seq, cx);
        frames(cx);
    }

    /// Whether agent `n`'s row is drawn, keyed by its task, or by its
    /// launch while no task is told.
    fn row(n: &str, cx: &mut VisualTestContext) -> bool {
        [task_id(n).0, launch_id(n).to_string()]
            .into_iter()
            .any(|key| {
                cx.debug_bounds(format!("agents-dock-row-{key}").leak())
                    .is_some()
            })
    }

    fn stop(n: &str, cx: &mut VisualTestContext) -> Option<gpui::Bounds<gpui::Pixels>> {
        cx.debug_bounds(format!("agents-dock-stop-{}", task_id(n).0).leak())
    }

    fn counts(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
        chat.read_with(cx, |chat, cx| {
            let mut live = chat.session_subagents(cx);
            live.retain(|a| a.is_live());
            dock_counts(&live).into_iter().map(|(t, _)| t).collect()
        })
    }

    #[gpui::test]
    fn a_row_shows_for_an_agent_starting_working_or_asking(cx: &mut TestAppContext) {
        let (chat, cx) = shown(cx, &one(State::Starting));
        for (seq, state) in (1..).zip([State::Starting, State::Working, State::NeedsApproval]) {
            show(&one(state), seq, cx);
            assert!(cx.debug_bounds("agents-dock-header").is_some(), "{state:?}");
            assert!(row("a", cx), "{state:?}");
            let want = match state {
                State::NeedsApproval => "1 needs approval",
                _ => "1 working",
            };
            assert_eq!(counts(&chat, cx), vec![want], "{state:?}");
        }
        // One that ends leaves the dock, and with the last the dock goes.
        for (seq, state) in (4..).zip([State::Finished, State::Failed, State::Stopped]) {
            show(&one(state), seq, cx);
            assert!(cx.debug_bounds("agents-dock-header").is_none(), "{state:?}");
            assert!(!row("a", cx), "{state:?}");
        }
    }

    #[gpui::test]
    fn three_agents_are_counted_and_fold_under_the_header(cx: &mut TestAppContext) {
        let scene = three();
        let (chat, cx) = shown(cx, &scene);
        assert!(["a", "b", "c"].iter().all(|n| row(n, cx)));
        assert_eq!(counts(&chat, cx), vec!["1 needs approval", "2 working"]);
        let header = cx.debug_bounds("agents-dock-header").unwrap();
        cx.simulate_click(header.center(), gpui::Modifiers::none());
        frames(cx);
        assert!(cx.debug_bounds("agents-dock-header").is_some());
        assert!(!["a", "b", "c"].iter().any(|n| row(n, cx)));
        let header = cx.debug_bounds("agents-dock-header").unwrap();
        cx.simulate_click(header.center(), gpui::Modifiers::none());
        frames(cx);
        assert!(["a", "b", "c"].iter().all(|n| row(n, cx)));
    }

    #[gpui::test]
    fn stop_on_a_row_stops_that_agent(cx: &mut TestAppContext) {
        let (_, cx) = shown(cx, &three());
        let at = stop("b", cx).expect("Claude can stop a subagent");
        cx.simulate_mouse_move(at.center(), None, gpui::Modifiers::none());
        frames(cx);
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        frames(cx);
        assert_eq!(
            acted(cx),
            vec![Action::StopTask {
                session: session(1),
                run: fixtures::RUN,
                task: task_id("b"),
            }]
        );
        // Asked, it isn't offered again.
        assert!(stop("b", cx).is_none());
    }

    #[gpui::test]
    fn no_stop_where_the_harness_cant_stop_a_task(cx: &mut TestAppContext) {
        let (chat, cx) = shown(cx, &one(State::Working));
        chat.update(cx, |chat, cx| {
            chat.facts = Some(facts(Harness::Codex, String::new()));
            cx.notify();
        });
        frames(cx);
        assert!(row("a", cx));
        assert!(stop("a", cx).is_none());
    }

    #[test]
    fn two_asking_need_approval() {
        let mut scene = three();
        scene.live.open_requests.push(fixtures::approval("c"));
        let agents = crate::subagents::subagents(Some(&scene.live), &scene.rows);
        let counts: Vec<String> = dock_counts(&agents).into_iter().map(|(t, _)| t).collect();
        assert_eq!(counts, vec!["2 need approval", "1 working"]);
    }

    #[gpui::test]
    fn a_row_opens_its_agent(cx: &mut TestAppContext) {
        let (chat, cx) = shown(cx, &three());
        let at = cx
            .debug_bounds(format!("agents-dock-row-{}", task_id("c").0).leak())
            .unwrap();
        cx.simulate_click(
            at.left_center() + gpui::point(gpui::px(40.), gpui::px(0.)),
            gpui::Modifiers::none(),
        );
        frames(cx);
        assert_eq!(
            chat.read_with(cx, |chat, _| chat.subagent_open().cloned()),
            Some(task_id("c"))
        );
    }

    #[test]
    fn an_asking_agent_says_what_it_waits_to_run() {
        let scene = one(State::NeedsApproval);
        let agents = crate::subagents::subagents(Some(&scene.live), &scene.rows);
        let asks = scene.live.open_requests.first();
        assert_eq!(
            doing(&agents[0], asks),
            (
                "Waiting for you to allow".into(),
                Some("cargo test -p chasm-app".into())
            )
        );
        assert_eq!(
            doing(&agents[0], None),
            ("Waiting for your approval".into(), None)
        );
        let starting = one(State::Starting);
        let agents = crate::subagents::subagents(Some(&starting.live), &starting.rows);
        assert_eq!(doing(&agents[0], None), ("Starting up".into(), None));
    }

    #[test]
    fn a_multi_line_command_or_title_shows_on_one_line() {
        let mut scene = one(State::NeedsApproval);
        let heredoc = "cd /tmp/aud && python3 -I - <<'E'\nimport json,re\nE";
        let Request::Approval { input, .. } = &mut scene.live.open_requests[0].req else {
            unreachable!()
        };
        *input = serde_json::json!({ "command": heredoc });
        scene.live.tasks[0].description = "Audit the\nlogs".into();
        let agents = crate::subagents::subagents(Some(&scene.live), &scene.rows);
        assert_eq!(
            doing(&agents[0], scene.live.open_requests.first()).1,
            Some("cd /tmp/aud && python3 -I - <<'E' …".into())
        );
        assert_eq!(row_title(&agents[0]).as_deref(), Some("Audit the logs"));
    }

    #[test]
    fn one_at_work_before_its_first_step_is_starting_up() {
        let scene = one(State::Working);
        let agents = crate::subagents::subagents(Some(&scene.live), &scene.rows);
        let settled = |agent: &crate::subagents::Subagent, tells_steps| {
            let mut agent = agent.clone();
            agent.settle_starting(tells_steps);
            agent
        };
        let mut agent = agents[0].clone();
        assert_eq!(settled(&agent, true).phase, SubagentPhase::Working);
        assert_eq!(doing(&agent, None), ("Editing dock.rs".into(), None));
        agent.activity = None;
        agent.steps = None;
        agent.tape = Default::default();
        assert_eq!(settled(&agent, true).phase, SubagentPhase::Starting);
        assert_eq!(
            doing(&settled(&agent, true), None),
            ("Starting up".into(), None)
        );
        agent.activity = Some("  ".into());
        assert_eq!(settled(&agent, true).phase, SubagentPhase::Starting);
        // A harness that tells no steps may be well into its work.
        assert_eq!(settled(&agent, false).phase, SubagentPhase::Working);
        agent.activity = None;
        agent.steps = Some(3);
        assert_eq!(settled(&agent, true).phase, SubagentPhase::Working);
        // Without a task, nothing tells it has steps to take.
        agent.steps = None;
        agent.task = None;
        assert_eq!(settled(&agent, true).phase, SubagentPhase::Working);
    }

    /// Agent `a` starting with its launch's input still unwritten: no
    /// description, no brief.
    fn unwritten() -> Scene {
        let mut scene = one(State::Starting);
        for row in &mut scene.rows {
            if let ItemBody::Subagent {
                description,
                prompt,
                ..
            } = &mut row.item.body
            {
                description.clear();
                prompt.clear();
            }
        }
        scene
    }

    fn titled(cx: &mut VisualTestContext) -> bool {
        (cx.debug_bounds(format!("agents-dock-title-{}", launch_id("a")).leak())).is_some()
    }

    #[test]
    fn a_row_without_a_title_says_its_brief_or_nothing() {
        let agents = |scene: &Scene| crate::subagents::subagents(Some(&scene.live), &scene.rows);
        let starting = one(State::Starting);
        assert_eq!(
            row_title(&agents(&starting)[0]).as_deref(),
            Some("Implement redesigned question cards")
        );
        let mut agent = agents(&unwritten())[0].clone();
        assert_eq!(row_title(&agent), None);
        agent.prompt = Some("\n  Find the flaky test.\nThen fix it.".into());
        assert_eq!(row_title(&agent).as_deref(), Some("Find the flaky test."));
        agent.title = "  ".into();
        assert_eq!(row_title(&agent).as_deref(), Some("Find the flaky test."));
    }

    #[gpui::test]
    fn a_nameless_row_leaves_no_gap_and_takes_its_title_once_told(cx: &mut TestAppContext) {
        let (_, cx) = shown(cx, &unwritten());
        assert!(row("a", cx));
        assert!(!titled(cx));
        // The name follows the glyph where the title would be.
        let lead = |cx: &mut VisualTestContext| {
            let key = launch_id("a");
            let row = cx.debug_bounds(format!("agents-dock-row-{key}").leak());
            let name = cx.debug_bounds(format!("agents-dock-name-{key}").leak());
            name.unwrap().left() - row.unwrap().left()
        };
        assert!(lead(cx) < gpui::px(48.), "{:?}", lead(cx));
        show(&one(State::Starting), 1, cx);
        assert!(row("a", cx));
        assert!(titled(cx));
        assert!(lead(cx) > gpui::px(100.), "{:?}", lead(cx));
    }

    #[gpui::test]
    fn an_approval_names_the_agent_that_asks(cx: &mut TestAppContext) {
        let (_, cx) = shown(cx, &one(State::NeedsApproval));
        assert!(cx.debug_bounds("approval-asker").is_some());
    }

    #[gpui::test]
    fn an_approval_nobody_is_named_for_reads_as_before(cx: &mut TestAppContext) {
        let mut scene = one(State::NeedsApproval);
        for open in &mut scene.live.open_requests {
            if let Request::Approval { subagent, .. } = &mut open.req {
                *subagent = None;
            }
        }
        let (_, cx) = shown(cx, &scene);
        assert!(cx.debug_bounds("approval-review").is_some());
        assert!(cx.debug_bounds("approval-asker").is_none());
    }

    #[gpui::test]
    fn the_placeholder_says_who_keeps_working(cx: &mut TestAppContext) {
        let mut none = one(State::Finished);
        none.rows.clear();
        none.live.tasks.clear();
        let (chat, cx) = shown(cx, &none);
        let placeholder =
            |cx: &mut VisualTestContext| chat.read_with(cx, |chat, cx| chat.idle_placeholder(cx));
        assert_eq!(placeholder(cx), "Message Claude");
        // Its lead keeps the name its agents' cards give it.
        show(&one(State::Finished), 1, cx);
        assert_eq!(placeholder(cx), "Message Fable 5.2");
        show(&one(State::Working), 2, cx);
        assert_eq!(
            placeholder(cx),
            "Message Fable 5.2. Sonnet 5.5 keeps working."
        );
        show(&three(), 3, cx);
        assert_eq!(
            placeholder(cx),
            "Message Fable 5.2. Its agents keep working."
        );
    }
}
