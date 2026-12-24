//! The agent's goal, for a harness that takes one
//! ([`HarnessCaps::goals`](chasm_model::HarnessCaps)): an objective it
//! works towards turn after turn, starting each next turn itself, until
//! it reports the objective met.
//!
//! `/goal <objective>` in the composer sets one, and `/goal pause`,
//! `/goal resume` and `/goal clear` change it, as Codex's own `/goal`
//! does: Chasm makes the change itself rather than sending the text. The
//! goal shows above the composer, after orca's goal banner, with what it
//! has spent and the changes it takes, until it is met.

use chasm_model::{AgentCommand, CommandKind, Goal, GoalChange, GoalStatus, Harness, LiveState};
use chasm_protocol::{ActResult, Action};
use chasm_ui::tip::Beside as _;
use gpui::{AnyElement, Context, FontWeight, Rgba, SharedString, div, prelude::*};

use super::ChatView;
use super::dock::duration;
use super::ui::text_button;
use crate::actions::Busy;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::tooltip::text as tip;

/// What starts a goal command in the draft.
const TOKEN: &str = "/goal";

/// What the command takes.
const USAGE: &str = "<objective> | pause | resume | clear";

/// The most characters an objective holds, as Codex takes it.
const MAX_OBJECTIVE: usize = 4000;

/// A goal change sent from the draft, and the draft's text then, which
/// comes back if chasmd refuses it.
pub(super) struct Sent {
    id: chasm_model::ActionId,
    text: String,
}

/// Whether `typed` is the goal command, for a harness that takes goals.
pub(super) fn is_command(typed: &str, harness: Harness) -> bool {
    typed == TOKEN && harness.caps().goals
}

/// Only an objective can start the agent.
pub(super) fn needs_run(draft: &str, harness: Harness) -> bool {
    harness.caps().goals
        && matches!(
            typed(draft),
            Some(Some(
                GoalChange::Pause {} | GoalChange::Resume {} | GoalChange::Clear {}
            ))
        )
}

/// What the composer says while a goal command waits for a run.
pub(super) fn idle_hint(harness: Harness) -> String {
    format!(
        "{} isn't running. Set a goal with /goal <objective>",
        crate::harness::short_name(harness)
    )
}

/// What the Send button says of `draft` if it is a goal command, which
/// Chasm carries out rather than sends.
pub(super) fn send_label(draft: &str) -> Option<&'static str> {
    Some(match typed(draft)? {
        Some(GoalChange::Set { .. }) => "Set goal",
        _ => "Run",
    })
}

/// The command the completion menu lists besides the agent's, while
/// `draft` is a lone `/word`, for a harness that takes goals.
pub(super) fn command(harness: Harness, draft: &str) -> Option<AgentCommand> {
    let lone = draft.starts_with('/') && !draft.contains(char::is_whitespace);
    (lone && harness.caps().goals).then(|| AgentCommand {
        kind: CommandKind::Command,
        name: TOKEN.trim_start_matches('/').to_owned(),
        description: Some(format!(
            "Set a goal {} works on until it is done",
            crate::harness::short_name(harness)
        )),
        argument_hint: Some(USAGE.into()),
        source: None,
    })
}

/// The goal command `draft` is, if it is one: the change it asks for, or
/// `None` for the command alone, which asks for nothing.
fn typed(draft: &str) -> Option<Option<GoalChange>> {
    let rest = draft.trim().strip_prefix(TOKEN)?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some(match rest.trim() {
        "" => None,
        "pause" => Some(GoalChange::Pause {}),
        "resume" => Some(GoalChange::Resume {}),
        "clear" => Some(GoalChange::Clear {}),
        objective => Some(GoalChange::Set {
            objective: objective.to_owned(),
        }),
    })
}

/// Why `change` can't be made to `goal` now, in words.
fn refusal(change: &GoalChange, goal: Option<&Goal>) -> Option<&'static str> {
    let status = goal.map(|g| g.status);
    match change {
        GoalChange::Set { objective } if objective.chars().count() > MAX_OBJECTIVE => {
            Some("A goal holds at most 4,000 characters")
        }
        GoalChange::Set { .. } => None,
        _ if goal.is_none() => Some("There is no goal; set one with /goal <objective>"),
        GoalChange::Pause {} if status != Some(GoalStatus::Active) => {
            Some("The goal isn't being worked on")
        }
        GoalChange::Resume {} if !status.is_some_and(GoalStatus::resumable) => {
            Some("The goal can't be resumed")
        }
        _ => None,
    }
}

/// What the strip and the transcript call a goal at `status`, `working`
/// on it in a turn now.
pub(super) fn label(status: GoalStatus, working: bool) -> &'static str {
    match status {
        GoalStatus::Active if working => "Pursuing goal",
        GoalStatus::Active => "Goal set",
        GoalStatus::Paused => "Goal paused",
        GoalStatus::Blocked => "Goal blocked",
        GoalStatus::UsageLimited => "Goal hit a usage limit",
        GoalStatus::BudgetLimited => "Goal reached its token budget",
        GoalStatus::Complete => "Goal complete",
    }
}

/// The color a goal at `status` shows in.
pub(super) fn tint(status: GoalStatus) -> Rgba {
    match status {
        GoalStatus::Active => style::accent(),
        GoalStatus::Complete => style::run(),
        GoalStatus::Paused => style::muted(),
        GoalStatus::Blocked | GoalStatus::UsageLimited | GoalStatus::BudgetLimited => style::wait(),
    }
}

/// The first nonempty line, with an ellipsis if any content is hidden.
fn preview(objective: &str) -> String {
    const SHOWN: usize = 80;
    let objective = objective.trim();
    let first = objective
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .next()
        .unwrap_or_default();
    let shown: String = first.chars().take(SHOWN).collect();
    if shown.len() < objective.len() {
        format!("{}…", shown.trim_end())
    } else {
        shown
    }
}

/// What the transcript's divider says of a goal now at `status`, or
/// cleared, and in what color.
pub(super) fn notice_text(objective: &str, status: Option<GoalStatus>) -> (String, Rgba) {
    let objective = preview(objective);
    match status {
        Some(status) => (
            format!("{} · {objective}", label(status, false)),
            match status {
                GoalStatus::Active | GoalStatus::Paused => style::faint(),
                status => tint(status),
            },
        ),
        None => (format!("Goal cleared · {objective}"), style::faint()),
    }
}

/// What the goal has spent: its time, and its tokens against its budget
/// if it has one.
fn spent(goal: &Goal) -> Option<String> {
    let tokens = |n: u64| match n {
        n if n >= 1000 => format!("{}k", (n + 500) / 1000),
        n => n.to_string(),
    };
    let mut parts = Vec::new();
    if goal.time_used_secs > 0 {
        parts.push(duration(goal.time_used_secs as i64));
    }
    match goal.token_budget {
        Some(budget) => parts.push(format!(
            "{} / {} tokens",
            tokens(goal.tokens_used),
            tokens(budget)
        )),
        None if goal.tokens_used > 0 => parts.push(format!("{} tokens", tokens(goal.tokens_used))),
        None => {}
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl ChatView {
    /// Makes the change the draft asks of the session's goal if it is a
    /// goal command, clearing the draft. One Chasm can't make now keeps
    /// the draft and says why. Whether the draft was one.
    pub(super) fn send_goal(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.harness().caps().goals {
            return false;
        }
        let text = self.draft_text(cx);
        let Some(change) = typed(&text) else {
            return false;
        };
        let session = self.session;
        let goal = self.live_ref(cx).and_then(|l| l.state.goal.clone());
        let refused = match &change {
            None => Some(format!("Usage: {TOKEN} {USAGE}")),
            Some(_) if !self.draft_attachments(cx).is_empty() => {
                Some("A goal can't take attachments".to_owned())
            }
            Some(change) => refusal(change, goal.as_ref())
                .map(str::to_owned)
                .or_else(|| {
                    (!self.run_alive(cx) && needs_run(&text, self.harness()))
                        .then(|| idle_hint(self.harness()))
                }),
        };
        let (Some(change), None) = (change, &refused) else {
            if let Some(message) = refused {
                self.actions
                    .update(cx, |a, cx| a.set_notice(session, message, cx));
            }
            return true;
        };
        if let Some(id) = self.change_goal(change, cx) {
            self.goal_sent = Some(Sent { id, text });
            // The draft first, or the editor would be set back to it.
            self.actions.update(cx, |a, cx| a.edited(session, "", cx));
            self.editor.update(cx, |e, cx| e.set_text("", cx));
        }
        true
    }

    fn change_goal(
        &mut self,
        change: GoalChange,
        cx: &mut Context<Self>,
    ) -> Option<chasm_model::ActionId> {
        let session = self.session;
        self.actions.update(cx, |a, cx| {
            a.act(Busy::Goal(session), Action::SetGoal { session, change }, cx)
        })
    }

    /// Puts a goal command back in the draft if chasmd refused it, unless
    /// the draft has text again; its reason shows as the session's notice.
    pub(super) fn goal_acked(&mut self, acked: &crate::sync::Acked, cx: &mut Context<Self>) {
        let Some(sent) = self.goal_sent.take_if(|s| s.id == acked.id) else {
            return;
        };
        if !matches!(acked.result, ActResult::Rejected { .. })
            || !self.draft_text(cx).trim().is_empty()
        {
            return;
        }
        let session = self.session;
        self.actions
            .update(cx, |a, cx| a.edited(session, &sent.text, cx));
        self.editor.update(cx, |e, cx| {
            e.set_text(&sent.text, cx);
            e.select_range(sent.text.len()..sent.text.len(), cx);
        });
    }

    /// The goal over the composer, while there is one not yet met: what
    /// it stands at, its objective and what it has spent, then Pause or
    /// Resume and Clear.
    pub(super) fn goal_strip(&self, state: &LiveState, cx: &Context<Self>) -> Option<AnyElement> {
        let goal = state
            .goal
            .as_ref()
            .filter(|g| g.status != GoalStatus::Complete)?;
        let working = matches!(state.turn, chasm_model::TurnState::Running { .. });
        let session = self.session;
        let actions = self.actions.read(cx);
        let can_act = self.hub.read(cx).state().can_act();
        let busy = actions.is_busy(&Busy::Goal(session));
        let enabled = can_act && !busy && self.run_alive(cx);
        let objective = SharedString::from(goal.objective.clone());
        let button = |id: &'static str, label: &'static str, change: GoalChange| {
            text_button(id, label, enabled).when(enabled, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.change_goal(change.clone(), cx);
                }))
            })
        };
        let toggle = match goal.status {
            GoalStatus::Active => Some(button("goal-pause", "Pause", GoalChange::Pause {})),
            status if status.resumable() => {
                Some(button("goal-resume", "Resume", GoalChange::Resume {}))
            }
            _ => None,
        };
        let clear = button("goal-clear", "Clear", GoalChange::Clear {});
        let tint = tint(goal.status);
        let body = div()
            .id("goal")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap_2()
            .pl(style::space::S10)
            .pr(style::space::S4)
            .tooltip_beside({
                let objective = objective.clone();
                move |_, cx| tip(objective.clone(), cx)
            })
            .child(icon(Icon::Target, style::icon::I12).text_color(tint))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::text())
                    .child(label(goal.status, working)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(style::muted())
                    .child(preview(&objective)),
            )
            .children(spent(goal).map(|spent| {
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child(spent)
                    .beside(style::ty::CAPTION, style::ty::LABEL)
            }));
        Some(
            div()
                .flex()
                .items_center()
                .h(style::height::H28)
                .pr(style::space::S4)
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .overflow_hidden()
                .ty(style::ty::LABEL)
                .child(body)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .children(toggle)
                        .child(clear),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(status: GoalStatus) -> Goal {
        Goal {
            objective: "ship it".into(),
            status,
            tokens_used: 63_876,
            token_budget: None,
            time_used_secs: 0,
        }
    }

    #[test]
    fn goal_preview_keeps_one_line_and_marks_omitted_content() {
        assert_eq!(
            preview(" \r\n  Verify the build  \r\n\r\n- Test\n- Report"),
            "Verify the build…"
        );
        assert_eq!(preview("  Verify the build \n  "), "Verify the build");
        assert_eq!(preview("a\u{2028}b"), "a…");
        assert_eq!(preview(&"界".repeat(80)), "界".repeat(80));
        assert_eq!(preview(&"界".repeat(81)), format!("{}…", "界".repeat(80)));
    }

    #[test]
    fn a_goal_command_asks_for_a_change_or_nothing() {
        let set = |o: &str| {
            Some(Some(GoalChange::Set {
                objective: o.into(),
            }))
        };
        assert_eq!(typed("/goal"), Some(None));
        assert_eq!(typed("  /goal  \n"), Some(None));
        assert_eq!(typed("/goal pause"), Some(Some(GoalChange::Pause {})));
        assert_eq!(typed("/goal resume"), Some(Some(GoalChange::Resume {})));
        assert_eq!(typed("/goal clear"), Some(Some(GoalChange::Clear {})));
        assert_eq!(
            typed("/goal make the tests pass"),
            set("make the tests pass")
        );
        assert_eq!(
            typed("/goal pause the queue\nthen"),
            set("pause the queue\nthen")
        );
        assert_eq!(typed("/goals"), None);
        assert_eq!(typed("set a /goal"), None);
    }

    #[test]
    fn only_a_new_objective_can_start_a_run() {
        assert!(!needs_run("/goal ship it", Harness::Codex));
        assert_eq!(send_label("/goal ship it"), Some("Set goal"));
        assert!(needs_run("/goal resume", Harness::Codex));
        assert!(needs_run("/goal clear", Harness::Codex));
        assert!(needs_run("/goal pause", Harness::Codex));
        assert!(!needs_run("/goal", Harness::Codex));
        assert!(!needs_run("/goal ship it", Harness::Claude));
        assert!(is_command("/goal", Harness::Codex));
        assert!(!is_command("/goal", Harness::Claude));
    }

    #[test]
    fn a_change_the_goal_can_t_take_is_refused_before_it_goes() {
        let active = goal(GoalStatus::Active);
        let paused = goal(GoalStatus::Paused);
        let long = GoalChange::Set {
            objective: "x".repeat(MAX_OBJECTIVE + 1),
        };
        assert!(refusal(&long, None).is_some());
        let set = GoalChange::Set {
            objective: "x".into(),
        };
        assert_eq!(refusal(&set, Some(&active)), None);
        assert!(refusal(&GoalChange::Clear {}, None).is_some());
        assert_eq!(refusal(&GoalChange::Clear {}, Some(&paused)), None);
        assert!(refusal(&GoalChange::Pause {}, Some(&paused)).is_some());
        assert_eq!(refusal(&GoalChange::Pause {}, Some(&active)), None);
        assert!(refusal(&GoalChange::Resume {}, Some(&active)).is_some());
        assert_eq!(refusal(&GoalChange::Resume {}, Some(&paused)), None);
        let spent_goal = goal(GoalStatus::BudgetLimited);
        assert!(refusal(&GoalChange::Resume {}, Some(&spent_goal)).is_some());
    }
}
