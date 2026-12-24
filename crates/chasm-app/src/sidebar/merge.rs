//! A merge on its worktree's line, on its target's and in the hover
//! cards. The line's end says the stage and its glyph moves only while
//! the merge does; the branch it lands on counts what landed; the card
//! tells the rest: what it waits for, the hook running and its latest
//! line, why the try before failed. Nothing here estimates how far along
//! a merge is, as chasmd can't know.

use chasm_protocol::{MergeFailed, MergeFailure, MergeState, WorktreeMergeRow};

use super::*;

/// How long the count of landed merges takes to fade before its time is up.
const FADE_MS: i64 = 600;
/// How often it is drawn meanwhile.
const FADE_STEP_MS: i64 = 40;
/// How many branches or files a card names.
const NAMED: usize = 4;

/// What the agent that asked for a failed merge does about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    /// Its turn runs on.
    Working,
    /// It waits on the user.
    Asks,
    /// The turn that asked for the merge ended, or the agent is gone.
    Stopped,
}

impl Follow {
    pub fn of(row: &WorktreeMergeRow, agent: Option<&AgentRow>) -> Self {
        match agent {
            // What it does since may have nothing to do with the merge.
            _ if matches!(&row.state, MergeState::Failed(f) if f.turn_over) => Self::Stopped,
            Some(a) if a.needs_you => Self::Asks,
            Some(a) => match a.status {
                SessionStatus::Working {} => Self::Working,
                SessionStatus::Blocked {} => Self::Asks,
                _ => Self::Stopped,
            },
            None => Self::Stopped,
        }
    }
}

/// A merge as the sidebar shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Merge {
    pub row: WorktreeMergeRow,
    pub follow: Follow,
}

/// The merges a branch's line counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LandedCount {
    /// The branches that landed, in the order they were asked to.
    pub branches: Vec<String>,
    /// When the count goes, once nothing else merges there.
    pub until_ms: Option<i64>,
}

impl LandedCount {
    /// How visible it is at `now_ms`, from 0 to 1; it goes at once with
    /// reduced motion.
    fn opacity(&self, now_ms: i64, still: bool) -> f32 {
        let Some(until) = self.until_ms else {
            return 1.;
        };
        let left = until - now_ms;
        match left {
            _ if left <= 0 => 0.,
            _ if still => 1.,
            _ => (left as f32 / FADE_MS as f32).min(1.),
        }
    }

    /// When it next looks different after `now_ms`.
    pub fn next_change(&self, now_ms: i64, still: bool) -> Option<i64> {
        let until = self.until_ms.filter(|u| *u > now_ms)?;
        Some(match until - FADE_MS {
            _ if still => until,
            fades if fades > now_ms => fades,
            _ => (now_ms + FADE_STEP_MS).min(until),
        })
    }
}

/// The landed merges to count on each branch's line, by its worktree.
pub fn landed(model: &SidebarModel) -> std::collections::HashMap<WorktreeRef, LandedCount> {
    let mut merges: Vec<_> = model.merges.values().collect();
    merges.sort_by_key(|m| (m.asked_ms, m.id));
    let mut counts: std::collections::HashMap<WorktreeRef, LandedCount> = Default::default();
    for m in merges {
        let MergeState::Landed { until_ms, .. } = m.state else {
            continue;
        };
        let target = (model.projects.iter().find(|p| p.id == m.worktree.project)).and_then(|p| {
            p.worktrees
                .iter()
                .find(|w| !w.detached && w.label == m.into)
        });
        let Some(target) = target else { continue };
        let count = counts
            .entry(WorktreeRef {
                project: m.worktree.project.clone(),
                path: target.path.clone(),
            })
            .or_default();
        count.branches.push(m.branch.clone());
        count.until_ms = until_ms;
    }
    counts
}

/// `0:36`, `12:05` or `1:02:00`: a time that ticks each second.
fn clock(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, m, s) => format!("{m}:{s:02}"),
        (h, m, s) => format!("{h}:{m:02}:{s:02}"),
    }
}

/// How long something over took; a glance can't tell parts of a second.
fn took(ms: i64) -> String {
    if ms < 1000 {
        "<1s".to_owned()
    } else {
        clock(ms)
    }
}

/// The first [`NAMED`] of `names`, then `3 more` if there are.
fn listed(names: &[String]) -> Vec<String> {
    let mut lines: Vec<_> = names.iter().take(NAMED).cloned().collect();
    if names.len() > NAMED {
        lines.push(format!("{} more", names.len() - NAMED));
    }
    lines
}

/// `a, b` or, past [`NAMED`], `a, b, c, d and 3 more`, joined by `sep`.
fn named(names: &[String], sep: &str) -> String {
    if names.len() <= NAMED {
        return names.join(sep);
    }
    format!(
        "{} and {} more",
        names[..NAMED].join(sep),
        names.len() - NAMED
    )
}

/// `n commits`.
fn commits(n: u64) -> String {
    crate::fmt::plural(n as usize, "commit", "commits")
}

impl Merge {
    /// When its line or card next reads differently after `now_ms`.
    pub fn next_change(&self, now_ms: i64) -> Option<i64> {
        // The line counts the checks, its card the hook at work.
        let since = match &self.row.state {
            MergeState::Queued { .. } => [Some(self.row.asked_ms), None],
            MergeState::Running {
                started_ms,
                checks_ms,
                hook,
                ..
            } => match hook {
                Some(hook) => [*checks_ms, Some(hook.started_ms)],
                None => [Some(*started_ms), None],
            },
            MergeState::Failed(_) | MergeState::Landed { .. } => return None,
        };
        (since.into_iter().flatten())
            .map(|since| now_ms + 1000 - (now_ms - since).rem_euclid(1000))
            .min()
    }

    /// What its line's end says, and in what colour.
    pub(super) fn tag(&self, now_ms: i64) -> (String, Rgba) {
        match &self.row.state {
            MergeState::Queued { ahead } => (
                match ahead.len() {
                    0 | 1 => "next".to_owned(),
                    n => format!("{n} ahead"),
                },
                style::muted(),
            ),
            MergeState::Running {
                checks_ms, hook, ..
            } => {
                let text = match (self.row.attempt, hook, checks_ms) {
                    (n @ 2.., Some(_), Some(since)) => {
                        format!("try {n} {}", clock(now_ms - since))
                    }
                    (_, Some(_), Some(since)) => format!("checks {}", clock(now_ms - since)),
                    _ => "merging…".to_owned(),
                };
                (text, style::muted())
            }
            MergeState::Landed { .. } => ("landed".to_owned(), style::merged()),
            MergeState::Failed(_) if self.follow == Follow::Stopped => {
                ("not merged".to_owned(), style::fail())
            }
            MergeState::Failed(f) => match f.why {
                MergeFailed::Hook { .. } => ("checks failed".to_owned(), style::muted()),
                MergeFailed::Conflict { .. } => ("conflict".to_owned(), style::wait()),
                MergeFailed::Refused { .. } => ("merge refused".to_owned(), style::wait()),
            },
        }
    }

    /// Its line's name for dev control: what stage which branch is at.
    pub(super) fn target(&self) -> String {
        let stage = match &self.row.state {
            MergeState::Queued { ahead } => format!("queued{}", ahead.len()),
            MergeState::Running { hook: None, .. } => "merging".to_owned(),
            MergeState::Running { .. } => "checks".to_owned(),
            MergeState::Landed { .. } => "landed".to_owned(),
            MergeState::Failed(_) if self.follow == Follow::Stopped => "stopped".to_owned(),
            MergeState::Failed(_) => "failed".to_owned(),
        };
        format!("merge-{stage}-{}", self.row.branch)
    }

    /// The glyph for its line, while a merge rather than its agent's turn
    /// is what the line is about.
    pub(super) fn glyph(&self, size: gpui::Rems) -> Option<AnyElement> {
        let still = |glyph, color| {
            icon(glyph, size)
                .flex_none()
                .text_color(color)
                .into_any_element()
        };
        match self.row.state {
            MergeState::Queued { .. } => Some(still(Icon::Clock, style::faint())),
            MergeState::Running { .. } => {
                Some(status_icon(Icon::StatusRunning, size, style::working()))
            }
            MergeState::Landed { .. } => Some(still(Icon::StatusDone, style::merged())),
            MergeState::Failed(_) => None,
        }
    }

    /// What a card says of it: what it waits for, does or came to.
    pub fn section(&self, now_ms: i64) -> Div {
        let row = &self.row;
        let name = |text: &str, shrinks: bool| {
            div()
                .when(!shrinks, |d| d.flex_none())
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(style::strong())
                .child(SharedString::from(text.to_owned()))
                .beside(style::ty::CAPTION.mono(), style::ty::LABEL)
        };
        let head = div()
            .flex()
            .items_center()
            .gap(style::r(6.))
            .child(name(&row.branch, true))
            .child(div().flex_none().text_color(style::faint()).child("into"))
            .child(name(&row.into, false));
        let mut c = div()
            .relative()
            .flex()
            .flex_col()
            .gap(style::r(5.))
            .ty(style::ty::LABEL)
            .children(crate::dev_control::maybe_target(|| {
                format!("merge-card-{}", row.branch)
            }))
            .child(head);
        if let Some(last) = &row.last {
            let what = format!("Try {}. {}", row.attempt - 1, reason(last));
            c = c.child(failed_step(last, what));
        }
        match &row.state {
            MergeState::Queued { ahead } => c.child(step(
                lead(Icon::Clock, style::muted()),
                format!("Waiting for {}", named(ahead, ", then ")),
                Some(clock(now_ms - row.asked_ms)),
            )),
            MergeState::Running {
                started_ms,
                rebased,
                hook,
                usual_ms,
                ..
            } => {
                if *rebased {
                    c = c.child(step(
                        lead(Icon::StatusDone, style::faint()),
                        format!("Rebased onto {}", row.into),
                        None,
                    ));
                }
                let spinner = || status_icon(Icon::StatusRunning, SMALL, style::working());
                c = match hook {
                    Some(hook) => {
                        let of = match hook.count {
                            0 | 1 => String::new(),
                            n => format!(" · hook {} of {n}", hook.index),
                        };
                        c.child(step(
                            spinner(),
                            format!("{}{of}", hook.command),
                            Some(clock(now_ms - hook.started_ms)),
                        ))
                        .children(hook.line.as_ref().map(|l| output([l.clone()])))
                    }
                    None => c.child(step(
                        spinner(),
                        "Merging".to_owned(),
                        Some(clock(now_ms - started_ms)),
                    )),
                };
                c.children(usual_ms.map(|ms| {
                    inset()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(SharedString::from(format!(
                            "Merges into {} usually take {}",
                            row.into,
                            took(ms)
                        )))
                }))
            }
            MergeState::Failed(f) => {
                c = c.child(failed_step(f, reason(f)));
                c = match &f.why {
                    MergeFailed::Hook { output: lines, .. } if lines.is_empty() => c,
                    MergeFailed::Hook { output: lines, .. } => c.child(output(lines.clone())),
                    MergeFailed::Conflict { files } if files.is_empty() => c,
                    MergeFailed::Conflict { files } => c.child(output(listed(files))),
                    MergeFailed::Refused { message } => c.child(output([message.clone()])),
                };
                c.child(match self.follow {
                    Follow::Working => step(
                        status_icon(Icon::StatusRunning, SMALL, style::working()),
                        "The agent is still working".to_owned(),
                        None,
                    ),
                    Follow::Asks => step(
                        lead(Icon::StatusAsk, style::ask()),
                        "The agent waits for you".to_owned(),
                        None,
                    ),
                    Follow::Stopped => step(
                        lead(Icon::StatusIdle, style::fail()),
                        "The agent's turn ended without merging".to_owned(),
                        None,
                    ),
                })
            }
            MergeState::Landed { commits: n, .. } => c.child(step(
                lead(Icon::StatusDone, style::merged()),
                match n {
                    Some(n) => format!("Landed on {}, {}", row.into, commits(*n)),
                    None => format!("Landed on {}", row.into),
                },
                None,
            )),
        }
    }
}

/// Why a try failed, in a line.
fn reason(f: &MergeFailure) -> String {
    match &f.why {
        MergeFailed::Hook {
            command,
            exit_code,
            timed_out,
            ..
        } => {
            let how = match exit_code {
                _ if *timed_out => ", out of time".to_owned(),
                Some(code) => format!(", exit status {code}"),
                None => String::new(),
            };
            format!("Checks failed: {command}{how}")
        }
        MergeFailed::Conflict { files } => format!(
            "Conflicts in {}",
            crate::fmt::plural(files.len(), "file", "files")
        ),
        MergeFailed::Refused { .. } => "Merge refused".to_owned(),
    }
}

const SMALL: gpui::Rems = style::icon::I13;

fn lead(glyph: Icon, color: Rgba) -> AnyElement {
    icon(glyph, SMALL)
        .flex_none()
        .text_color(color)
        .into_any_element()
}

/// A line of a card: a glyph, what it says, and its time at the end.
fn step(glyph: AnyElement, text: String, time: Option<String>) -> Div {
    div()
        .flex()
        .gap(style::r(8.))
        .text_color(style::text2())
        .child(
            div()
                .flex_none()
                .h(style::r(18.))
                .flex()
                .items_center()
                .child(glyph),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .line_clamp(4)
                .child(SharedString::from(text)),
        )
        .children(time.map(|t| time_label(t, style::faint(), style::ty::LABEL)))
}

fn failed_step(f: &MergeFailure, text: String) -> Div {
    let glyph = match f.why {
        MergeFailed::Hook { .. } => lead(Icon::StatusFailed, style::fail()),
        MergeFailed::Conflict { .. } | MergeFailed::Refused { .. } => {
            lead(Icon::Warn, style::wait())
        }
    };
    step(glyph, text, Some(took(f.ran_ms)))
}

/// What belongs to the step above it, level with its text.
fn inset() -> Div {
    div().ml(style::r(21.))
}

/// Lines as they were printed.
fn output(lines: impl IntoIterator<Item = String>) -> Div {
    inset()
        .px(style::r(8.))
        .py(style::r(5.))
        .rounded(style::radius::R6)
        .bg(style::panel())
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .children(
            (lines.into_iter()).map(|l| div().min_w_0().line_clamp(4).child(SharedString::from(l))),
        )
}

/// How many merges landed on a branch, after its name, clear of the buttons
/// the pointer reveals at the end of its line.
pub(super) fn landed_tag(count: &LandedCount, path: &str, cx: &Ctx) -> Option<Div> {
    let opacity = count.opacity(cx.now_ms, cx.props.still);
    if opacity <= 0. {
        return None;
    }
    let tip = SharedString::from(format!("Landed: {}", named(&count.branches, ", ")));
    let id = format!("landed-{path}");
    let tag = div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .relative()
        .flex()
        .items_center()
        .gap(style::r(4.))
        .opacity(opacity)
        .whitespace_nowrap()
        .text_color(style::muted())
        .child(icon(Icon::StatusDone, style::icon::I12).text_color(style::merged()))
        .child(
            div()
                .child(SharedString::from(format!(
                    "{} landed",
                    count.branches.len()
                )))
                .beside(style::ty::CAPTION, style::ty::CAPTION.mono()),
        )
        .children(crate::dev_control::maybe_target(|| {
            format!(
                "landed-{}-{}",
                count.branches.len(),
                crate::paths::basename(path)
            )
        }))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx));
    // Its tooltip, not the heading's card.
    Some(worktree_hover::controls(
        div().flex_none().child(tag),
        &cx.props.peek.worktree,
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn merge(state: MergeState) -> Merge {
        Merge {
            row: WorktreeMergeRow {
                id: chasm_client::new_action_id(),
                worktree: WorktreeRef {
                    project: ProjectId("p".into()),
                    path: "/w/1".into(),
                },
                branch: "branch-001".into(),
                into: "main".into(),
                from: None,
                asked_ms: 0,
                attempt: 1,
                state,
                last: None,
            },
            follow: Follow::Working,
        }
    }

    fn running(hook: bool) -> MergeState {
        MergeState::Running {
            started_ms: 1_000,
            rebased: false,
            checks_ms: hook.then_some(1_000),
            hook: hook.then(|| chasm_protocol::MergeHook {
                command: "check".into(),
                index: 1,
                count: 1,
                started_ms: 1_000,
                line: None,
            }),
            usual_ms: None,
        }
    }

    fn failed(why: MergeFailed) -> MergeState {
        MergeState::Failed(MergeFailure {
            at_ms: 0,
            ran_ms: 1,
            turn_over: false,
            why,
        })
    }

    #[test]
    fn a_line_says_the_stage() {
        let says = |m: &Merge| m.tag(37_400).0;
        let queued = |n: usize| {
            merge(MergeState::Queued {
                ahead: vec!["x".into(); n],
            })
        };
        assert_eq!(says(&queued(1)), "next");
        assert_eq!(says(&queued(2)), "2 ahead");
        assert_eq!(says(&merge(running(false))), "merging…");
        let mut checks = merge(running(true));
        assert_eq!(says(&checks), "checks 0:36");
        checks.row.attempt = 2;
        assert_eq!(says(&checks), "try 2 0:36");
        assert_eq!(checks.next_change(37_400), Some(38_000));
        // A rebase before them isn't theirs, nor an earlier hook the last's.
        if let MergeState::Running {
            checks_ms,
            hook: Some(hook),
            ..
        } = &mut checks.row.state
        {
            *checks_ms = Some(21_000);
            hook.started_ms = 30_700;
        }
        assert_eq!(says(&checks), "try 2 0:16");
        assert_eq!(checks.next_change(37_400), Some(37_700));
    }

    #[test]
    fn a_failure_is_red_only_once_its_agent_stopped() {
        let conflict = MergeFailed::Conflict {
            files: vec!["a".into()],
        };
        let hook = MergeFailed::Hook {
            command: "check".into(),
            exit_code: Some(1),
            timed_out: false,
            output: Vec::new(),
        };
        for (why, text, color) in [
            (hook, "checks failed", style::muted()),
            (conflict, "conflict", style::wait()),
        ] {
            let mut m = merge(failed(why));
            assert_eq!(m.tag(0), (text.to_owned(), color));
            m.follow = Follow::Stopped;
            assert_eq!(m.tag(0), ("not merged".to_owned(), style::fail()));
        }
    }

    #[test]
    fn a_count_stays_until_its_time_then_fades() {
        let mut count = LandedCount::default();
        assert_eq!(count.opacity(i64::MAX, false), 1.);
        assert_eq!(count.next_change(0, false), None);
        count.until_ms = Some(30_000);
        assert_eq!(count.opacity(20_000, false), 1.);
        assert_eq!(count.next_change(20_000, false), Some(29_400));
        assert_eq!(count.opacity(29_700, false), 0.5);
        assert_eq!(count.next_change(29_700, false), Some(29_740));
        assert_eq!(count.opacity(30_000, false), 0.);
        assert_eq!(count.next_change(30_000, false), None);
        // With reduced motion it is there, then not.
        assert_eq!(count.opacity(29_700, true), 1.);
        assert_eq!(count.next_change(29_700, true), Some(30_000));
    }

    #[test]
    fn long_lists_are_cut() {
        let names = |n: usize| (1..=n).map(|i| format!("b{i}")).collect::<Vec<_>>();
        assert_eq!(named(&names(2), ", then "), "b1, then b2");
        assert_eq!(named(&names(6), ", "), "b1, b2, b3, b4 and 2 more");
        assert_eq!(listed(&names(2)), ["b1", "b2"]);
        assert_eq!(listed(&names(6)), ["b1", "b2", "b3", "b4", "2 more"]);
        assert_eq!((clock(65_000), took(400)), ("1:05".into(), "<1s".into()));
    }
}
