//! A lead's workers under its line, a compact row each along a guide:
//! the worker's branch, with the tail that tells it from its siblings
//! bright, its diff and its time. A
//! disclosure beside the lead's line folds them, and while folded a badge
//! counts them, or names how many wait on the user and goes to the most
//! pressing: on the worktree's line when the card has one lead, else on
//! the lead's own line.

use super::*;
use chasm_ui::fade::Hover;
use focus::{Worker, Workers};

/// The gap between the parts of a worker's row.
const ROW_GAP: f32 = 7.;

/// What a worker's row holds besides its branch, its stats and its end, in
/// design px: the insets of the sidebar, the card and the row, the guide's
/// indent, the number, two glyphs and every gap.
const ROW_CHROME: f32 = 145.;

/// How many characters of its telling part a branch keeps before the mark
/// for uncommitted changes, or the buttons' room beside a merge's tag,
/// takes room.
const LEAST_KEPT: usize = 7;

/// A caption character's width in a time or a tag, on average.
const END_CHAR: f32 = 6.5;

/// The room a folded lead's badge takes from its worktree's line.
pub(super) const BADGE_ROOM: f32 = 84.;

/// A lead's line with its workers under it while they show; folded, the
/// badge counting them beside the line when `badge`.
pub(super) fn lead_group(
    l: &Line,
    w: &Workers,
    worktree: &WorktreeRef,
    badge: bool,
    cx: &Ctx,
) -> Div {
    let lead =
        lead_line(l, w, worktree, cx).when(badge && w.folded, |d| d.child(folded_badge(w, cx)));
    line_stack()
        .child(lead)
        .when(!w.folded, |d| d.child(rows(w, cx)))
}

/// The lead's line, behind the disclosure that folds its workers.
fn lead_line(l: &Line, w: &Workers, worktree: &WorktreeRef, cx: &Ctx) -> Div {
    let hides = w.folded && w.holds(cx.props.worktree, cx.props.selected);
    let tip = match w.folded {
        true => "Show workers",
        false => "Fold workers",
    };
    let toggle = disclosure(
        SharedString::from(format!("workers-fold-{}", w.lead)),
        !w.folded,
        hides,
        tip,
    );
    let on_toggle = cx.on_event.clone();
    let lead = w.lead;
    div()
        .flex()
        .items_center()
        .child(toggle.on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(SidebarEvent::ToggleWorkers(lead), window, cx)
        }))
        .child(line_styled(l, cx, |d| {
            tab_drag_source(
                d.flex_1().min_w_0().ml(px(0.)).pl(style::r(3.)),
                l,
                worktree,
                cx,
            )
        }))
}

/// A chevron that folds or unfolds, filled while it hides the selection.
fn disclosure(id: SharedString, open: bool, hides: bool, tip: &'static str) -> Stateful<Div> {
    let group = SharedString::from(format!("{id}-hover"));
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .w(style::r(20.))
        .h(style::r(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .cursor_pointer()
        .when(hides, |d| d.bg(style::sel()))
        .when(!hides, |d| d.hover(|s| s.bg(style::hover())))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
        .child(
            icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                style::icon::I12,
            )
            .text_color(if hides {
                style::accent()
            } else {
                style::faint()
            })
            .group_hover(group, |s| s.text_color(style::strong())),
        )
}

/// What a folded lead says of its workers, beside its worktree's or its
/// own line rather than in it, clear of that line's hover strip: how many
/// need the user, in the glyph and colour of the most pressing cause, and
/// going to it; else how many there are, unfolding them.
pub(super) fn folded_badge(w: &Workers, cx: &Ctx) -> Stateful<Div> {
    let waiting = w.waiting();
    let on_event = cx.on_event.clone();
    let badge = div()
        .id(SharedString::from(format!("workers-badge-{}", w.lead)))
        .flex_none()
        .mr(style::r(4.))
        .flex()
        .items_center()
        .gap(style::r(4.))
        .h(style::r(20.))
        .px(style::r(6.))
        .rounded(style::radius::R5)
        .ty(style::ty::CAPTION)
        .whitespace_nowrap()
        .cursor_pointer()
        // Before the worktree's line, which acts on the press.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    let Some(first) = waiting.first() else {
        let lead = w.lead;
        return badge
            .bg(style::alpha(style::text(), 0.055))
            .text_color(style::text2())
            .hover(|s| s.bg(style::edge()))
            .tooltip_beside(|_, cx| crate::tooltip::text("Show workers", cx))
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_event(SidebarEvent::ShowWorkers(lead), window, cx)
            })
            .child(SharedString::from(crate::fmt::plural(
                w.rows.len(),
                "worker",
                "workers",
            )));
    };
    let target = first.id;
    let (glyph, color) = agent_glyph(Some(first));
    let questions = waiting.iter().all(|a| {
        (a.effective.as_ref()).is_some_and(|e| {
            matches!(
                e.reason,
                AttentionReason::Secret {} | AttentionReason::Question {}
            )
        })
    });
    let (count, why) = match (questions, waiting.len()) {
        (true, _) => ("waiting", "waiting for your answer"),
        (false, 1) => ("needs you", "which needs you"),
        (false, _) => ("need you", "which needs you"),
    };
    let lead = w.lead;
    let tip = SharedString::from(format!("Go to {}, {why}", first.title));
    badge
        .bg(style::alpha(color, 0.125))
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .hover(move |s| s.bg(style::alpha(color, 0.21)))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            // Unfolded first: the selection may not move, which is what
            // otherwise unfolds a worker's lead.
            on_event(SidebarEvent::ShowWorkers(lead), window, cx);
            on_event(SidebarEvent::Select(Selection::Agent(target)), window, cx)
        })
        .child(status_icon(glyph, style::icon::I12, color))
        .child(SharedString::from(format!("{} {count}", waiting.len())))
}

/// The rows of `w`, along a guide from the lead's line.
fn rows(w: &Workers, cx: &Ctx) -> Div {
    let n = w.rows.len();
    div()
        .flex()
        .flex_col()
        .ml(style::r(10.))
        .children((w.rows.iter().enumerate()).map(|(k, r)| guided(r, k == 0, k + 1 == n, cx)))
}

/// A worker's row with its piece of the guide: an elbow to it, and the
/// rail on to the next. Two pixels part adjacent rows, which the rail
/// spans.
fn guided(w: &Worker, first: bool, last: bool, cx: &Ctx) -> Div {
    let elbow = div()
        .absolute()
        .left_0()
        .top(style::r(if first { -5. } else { 0. }))
        .h(style::r(if first { 18. } else { 13. }))
        .w(style::r(7.))
        .border_l_1()
        .border_b_1()
        .border_color(style::border())
        .rounded_bl(style::radius::R5);
    let rail = (!last).then(|| {
        div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .border_l_1()
            .border_color(style::border())
    });
    div()
        .relative()
        .pl(style::r(8.))
        .when(!last, |d| d.pb(px(2.)))
        .children(rail)
        .child(elbow)
        .child(compact_row(w, cx))
}

/// The colour of a worker's branch after its common part: `attention`'s
/// when it needs the user, bright when it is a tail its siblings share a
/// part before, else an agent title's.
fn branch_color(tail: bool, attention: Option<Rgba>, selected: bool) -> Rgba {
    match attention {
        Some(color) => color,
        None if tail => style::strong(),
        None if selected => style::text(),
        None => style::muted(),
    }
}

/// Where the part of `w`'s branch that stays longest starts, in bytes: the
/// tail that tells it from its siblings, else its last word.
fn kept_from(w: &Worker) -> usize {
    let label = &w.group.label;
    match w.tail {
        0 => (label.rfind(['-', '_', '/', '.']))
            .map(|i| i + 1)
            .filter(|i| *i < label.len())
            .unwrap_or(0),
        tail => tail.min(label.len()),
    }
}

/// How many characters of `w`'s branch its row keeps before numbers take
/// room, and before the mark for them does: its telling tail, with a hint
/// of what comes before.
fn name_kept(w: &Worker) -> (usize, usize) {
    let from = kept_from(w);
    let tail = w.group.label[from..].chars().count();
    let telling = match from {
        0 => tail,
        _ => tail + 2,
    };
    (telling.min(stats::NAME_KEPT), tail.min(LEAST_KEPT))
}

/// The room `w`'s row has for its stats in a sidebar `width` px wide, with
/// an end `end` px wide.
fn stats_room(w: &Worker, width: f32, end: f32) -> stats::Room {
    let (numbers, mark) = name_kept(w);
    let room = width - ROW_CHROME - end;
    stats::Room {
        numbers: room - numbers as f32 * stats::CHAR,
        mark: room - mark as f32 * stats::CHAR,
    }
}

/// A worker's row, which stands for an agent and its worktree: its number
/// and status, its branch with the tail that tells it from its siblings
/// bright, its diff, and its time at the end. Its title shows in its hover
/// card. Hovered, a session line's buttons cover the end, which always has
/// their room, so nothing before it moves. What a merge or a setup says
/// there can be clicked, so the buttons' room is before that.
fn compact_row(w: &Worker, cx: &Ctx) -> AnyElement {
    let l = &w.line;
    let LineKind::Agent(a) = &l.kind else {
        return line(l, cx);
    };
    let row = a.row;
    let selected = cx.props.selected.is_some_and(|s| l.shows(s));
    let (glyph, color) = agent_glyph(row);
    let needs = row.is_some_and(|r| r.needs_attention() && r.needs_you);
    let shrinks = |mut d: Div, by: f32| {
        d.style().flex_shrink = Some(by);
        d
    };
    let label = &w.group.label;
    let (start, tail) = label.split_at(kept_from(w));
    let tail_color = branch_color(w.tail > 0, needs.then_some(color), selected);
    // A name told apart whole is one colour.
    let start_color = match w.tail {
        0 => tail_color,
        _ => style::text2(),
    };
    let branch = div()
        .debug_selector(|| format!("worker-branch-{}", a.id))
        .flex()
        .ty(style::ty::CAPTION.mono())
        // The start gives way first, then the tail.
        .child(shrinks(
            div()
                .min_w_0()
                .truncate()
                .text_color(start_color)
                .child(SharedString::from(start.to_owned())),
            1000.,
        ))
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .truncate()
                .text_color(tail_color)
                .child(SharedString::from(tail.to_owned())),
        );
    // What the agent asks of the user goes before how its merge ended.
    let op = (cx.props.ops.get(&w.worktree))
        .filter(|op| !needs || (op.merge.as_ref()).is_none_or(|m| m.row.active()));
    let merge = op.and_then(|op| op.merge.as_ref());
    // Its glyph moves only while the merge does.
    let lead = (merge.filter(|_| !needs))
        .and_then(|m| m.glyph(style::icon::I14))
        .unwrap_or_else(|| status_icon(glyph, style::icon::I14, color));
    // The branch takes the title's place, so spell out an open question,
    // unless there are stats to make room for: the card has its words.
    let changed = stats::tooltip(w.group).is_some();
    let asks = glyph == Icon::StatusAsk && needs && !changed;
    let time = row.filter(|_| op.is_none()).and_then(|r| match asks {
        true => {
            let label = match r.status {
                SessionStatus::Working {} => "Question",
                _ => "Waiting",
            };
            Some((label.to_owned(), color))
        }
        // No tooltip: the card says it in full.
        false => clock::slot(r, cx.now_ms).map(|slot| (slot.text, slot.color)),
    });
    let group = SharedString::from(format!("ag-{}", a.id));
    let highlighted = selected || cx.props.chosen.contains(&a.id);
    let strip = strip_room(row);
    let actions = |fades| session_actions(a, &group, highlighted, fades, cx);
    let end = |d: Div| d.debug_selector(|| format!("worker-end-{}", a.id));
    let l1 = l1()
        .gap(style::r(ROW_GAP))
        .child(shortcut(l.shortcut, selected, style::ty::CAPTION.mono()))
        .child(tic(lead))
        .child(tic(match &w.group.pr {
            Some(pr) => icon(Icon::Pr, style::icon::I13).text_color(pr_color(pr)),
            None => icon(Icon::Branch, style::icon::I13).text_color(style::muted()),
        }));
    let l1 = match op {
        Some(op) => {
            let tag = op_tag(op, &w.worktree, cx);
            // The card tells of a merge; anything else has a tooltip.
            let tag = match merge {
                Some(_) => tag,
                None => peek::quiets(tag, cx.props.peek),
            };
            // The buttons have room of their own, as far as the name has
            // some left; where it hasn't, they cover its end.
            let text = op_text(op, cx.now_ms).0.chars().count() as f32 * END_CHAR;
            let left = cx.props.width - ROW_CHROME - text;
            let room = (left - name_kept(w).1 as f32 * stats::CHAR).clamp(0., strip);
            l1.child(branch.flex_initial().min_w_0())
                .child(
                    div()
                        .flex_none()
                        .relative()
                        .ml_auto()
                        .h_full()
                        .w(style::r(room))
                        .children(actions(room < strip)),
                )
                .child(end(div().flex_none().flex().child(tag)))
        }
        None => {
            let text = (time.as_ref()).map_or(0., |(t, _)| t.chars().count() as f32 * END_CHAR);
            let room = stats_room(w, cx.props.width, strip.max(text));
            let carded: stats::Carded = {
                let (carded, id) = (cx.props.peek.worker_carded.clone(), a.id);
                Rc::new(move |cx| carded(id, cx))
            };
            let time = time.map(|(text, color)| {
                let base = style::ty::CAPTION.mono();
                or_archiving(time_label(text, color, base), a, base, cx)
            });
            l1.child(branch.flex_initial().min_w_0())
                .children(stats::view(w.group, &w.worktree, room, carded, cx))
                .child(covered(
                    end(div()
                        .flex_none()
                        .ml_auto()
                        .flex()
                        .justify_end()
                        .min_w(style::r(strip))
                        .children(time)),
                    a,
                    &group,
                    cx,
                ))
                .children(actions(false))
        }
    };
    let selection = l.selection();
    let on_event = cx.on_event.clone();
    let frame = line_frame(SharedString::from(format!("agent-{}", a.id)), highlighted)
        .pl(style::r(3.))
        .on_click(move |event: &ClickEvent, window, cx| {
            on_event(clicked(selection, event, cx), window, cx)
        });
    let frame = match row {
        Some(_) => on_right_click(frame, a.id, cx),
        None => frame,
    };
    peek::hook_worker(frame, a, cx.props)
        .group(group.clone())
        .child(Hover::probe(group))
        .child(l1)
        // Its glyph sits a gap narrower than an agent line's.
        .children(row.and_then(|r| subagent_rows(r, GUIDE - 1., cx)))
        .children(reveal_mark(|s| l.shows(s), cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_shared_tail_is_bright() {
        let red = style::ask();
        assert_eq!(branch_color(true, None, false), style::strong());
        assert_eq!(branch_color(true, None, true), style::strong());
        // A branch told apart whole reads as an agent title does.
        assert_eq!(branch_color(false, None, false), style::muted());
        assert_eq!(branch_color(false, None, true), style::text());
        // What needs the user keeps its colour either way.
        assert_eq!(branch_color(true, Some(red), false), red);
        assert_eq!(branch_color(false, Some(red), true), red);
    }
    /// What the row of a worker on `label`, told apart from `tail` on,
    /// shows of its stats with an end `end` px wide in a sidebar of `width`.
    fn fit(label: &str, tail: usize, width: f32, end: f32) -> Option<stats::Fit> {
        let stat = |added, deleted| {
            Some(chasm_protocol::DiffStat {
                files: 2,
                added,
                deleted,
            })
        };
        let mut rows = vec![model::tests::worktree("p", "/w", Some(label), false)];
        if let chasm_protocol::Row::Worktree(w) = &mut rows[0] {
            w.uncommitted = stat(12, 4);
            w.diff = stat(178, 42);
        }
        rows.insert(0, model::tests::project("p", "Repo", "/repo"));
        let model = SidebarModel::build(&rows);
        let group = &model.projects[0].worktrees[0];
        let w = Worker {
            worktree: WorktreeRef {
                project: ProjectId("p".into()),
                path: "/w".into(),
            },
            group,
            line: Line {
                shortcut: None,
                kind: LineKind::Agent(AgentLine {
                    id: model::tests::id(1),
                    row: None,
                    detached: false,
                    window: None,
                    beside: Vec::new(),
                }),
            },
            tail,
        };
        stats::plan(group, stats_room(&w, width, end)).map(|p| p.fit)
    }

    #[test]
    fn a_tight_row_drops_the_committed_stat_then_the_numbers() {
        use stats::Fit;
        // An idle agent's row always has room for its two buttons.
        let fits = |width, end| fit("git-tool-history", 9, width, end);
        assert_eq!(fits(WIDTH, 44.), Some(Fit::Uncommitted));
        assert_eq!(fits(250., 44.), Some(Fit::Mark));
        assert_eq!(fits(240., 44.), None);
        // A working one has a single button, and its time is short.
        assert_eq!(fits(WIDTH, 25.), Some(Fit::Both));
        // A name told apart whole keeps its last word.
        assert_eq!(fit("git-tool-history", 0, WIDTH, 25.), Some(Fit::Both));
        assert_eq!(fit("reconciliation", 0, WIDTH, 25.), Some(Fit::Uncommitted));
    }
}
