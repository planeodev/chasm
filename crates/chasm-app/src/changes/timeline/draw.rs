//! The timeline as drawn: the list over the files, the row that stands for
//! it closed, and the stopped rebase over both.
//!
//! Only the rows in view are laid out. Every row's height is known, so
//! where each is, and where the ones held at the list's ends are, follows
//! from the scroll alone.

use chasm_protocol::DiffStat;
use gpui::{Div, MouseMoveEvent, MouseUpEvent, Stateful, point};

use super::*;
use crate::icons::{Icon, icon, status_icon};
use crate::style::Pressable;

/// The rail's middle, from the row's left.
const RAIL: f32 = 18.;
/// Where the arrow that folds a list starts, its middle on the rail, in
/// every row that has one.
pub(in crate::changes) const ARROW: f32 = RAIL - 5.5;
/// Where a row's text starts, and under a turn's heading.
const TEXT: f32 = 34.;
const TEXT_IN_TURN: f32 = 56.;
/// How far from the middle of a hollow node its rail stops.
const RING: f32 = 5.;
const SPINNER: f32 = 7.;

/// How a row stands on the rail. Each half is drawn if some, and lit if
/// true; it stops short of the middle by the node's radius.
#[derive(Clone, Copy, Default)]
struct Rail {
    up: Option<bool>,
    down: Option<bool>,
    gap: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Node {
    Filled,
    Hollow,
    Stopped,
}

fn text_row(id: impl Into<SharedString>, height: f32) -> Stateful<Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .relative()
        .w_full()
        .h(style::r(height))
        .flex()
        .items_center()
        .gap(style::space::S8)
        .pl(style::r(TEXT))
        .pr(style::space::S12)
        .ty(style::ty::UI)
        .text_color(style::text())
        .whitespace_nowrap()
}

/// The text of a row that gives way to what is beside it.
fn subject(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .child(text.into())
}

/// `name`, and after it dimmed `more`.
fn named(name: impl Into<SharedString>, more: Option<String>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(style::space::S6)
        .child(subject(name).flex_none().max_w_full())
        .children(more.map(|more| subject(more).text_color(style::faint())))
}

fn small(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .min_w(style::r(28.))
        .text_right()
        .ty_beside(style::ty::CAPTION, style::ty::UI, cx)
        .text_color(style::faint())
        .child(text.into())
}

fn stat(stat: &DiffStat) -> Div {
    counts((stat.added, stat.deleted), style::ty::UI).flex_none()
}

impl Rail {
    fn draw(self) -> impl Iterator<Item = Div> {
        let half = |lit: bool| {
            div()
                .absolute()
                .left(style::r(RAIL - 1.))
                .w(style::r(2.))
                .bg(match lit {
                    true => style::mix(style::accent(), 0.55, style::bg()),
                    false => style::edge(),
                })
        };
        // The two halves meet in the middle of the row.
        let gap = style::r(self.gap);
        let up = (self.up).map(|lit| half(lit).top_0().bottom(relative(0.5)).mb(gap));
        let down = (self.down).map(|lit| half(lit).top(relative(0.5)).mt(gap).bottom_0());
        up.into_iter().chain(down)
    }
}

impl Node {
    fn draw(self, lit: bool) -> Div {
        let color = match (self, lit) {
            (Node::Stopped, _) => style::wait(),
            (_, true) => style::accent(),
            (_, false) => style::faint(),
        };
        let size = if self == Node::Hollow { 10. } else { 8. };
        div()
            .absolute()
            .left(style::r(RAIL - size / 2.))
            .top(relative(0.5))
            .mt(style::r(-size / 2.))
            .size(style::r(size))
            .rounded_full()
            .map(|d| match self {
                Node::Hollow => d.border(px(1.5)).border_color(color),
                _ => d.bg(color),
            })
    }
}

/// The names of the files at `paths`, or how many there are.
pub(in crate::changes) fn files_named(paths: &[String], total: usize) -> String {
    match paths {
        [one] if total <= 1 => basename(one).to_owned(),
        _ => plural(total.max(paths.len()), "file", "files"),
    }
}

/// An icon button of a bar. Its box is as far from the bar's lines as
/// from the panel's edge, in a bar padded by 6.
pub(in crate::changes) fn bar_button(
    id: &'static str,
    glyph: Icon,
    size: gpui::Rems,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(style::height::H26)
        .h(style::height::H22)
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .child(icon(glyph, size).text_color(style::muted()))
        .children(crate::dev_control::maybe_target(|| id))
}

impl ChangesView {
    /// The commits, or while the list is closed the row in its place,
    /// which over the tabs is the diff's bar instead when that shows.
    pub(in crate::changes) fn history_area(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.timeline_open() {
            return Some(self.timeline_list(window, cx));
        }
        (!(self.wide() && !self.files().is_empty())).then(|| self.closed_row(cx))
    }

    fn timeline_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rem = window.rem_size();
        let design = |d: f32| style::r(d).to_pixels(rem);
        let Some(shown) = self.shown() else {
            let note = match &self.timeline.failed {
                Some(why) => message(&format!("The commits can't be read: {why}")),
                None => loading("changes-history-loading", "Reading the commits…"),
            };
            return div()
                .flex_none()
                .border_b_1()
                .border_color(style::border())
                .child(note)
                .into_any_element();
        };
        let rows = shown.rows();
        let mut tops = Vec::with_capacity(rows.len());
        let mut content = 0.;
        for row in &rows {
            tops.push(content);
            content += row.height();
        }
        let chosen = shown.cursor(self.begun_at(&shown));
        let panel = self.panel_size.get().height;
        let most = match panel > px(0.) {
            true => (panel * self.timeline_share()).max(design(TOP + BASE)),
            // Its height is told at the first frame.
            false => design(200.),
        };
        let height = design(self.timeline.held.unwrap_or(content)).min(most);
        let end = (design(content) - height).max(px(0.));
        let mut scroll = (-self.timeline.scroll.offset().y).clamp(px(0.), end);
        let base = rows.iter().position(|row| *row == Row::Base);
        let first = rows.first() == Some(&Row::All);
        if std::mem::take(&mut self.timeline.reveal)
            && let Some(at) = chosen.and_then(|c| rows.iter().position(|row| *row == c))
        {
            let above = design(if first && at > 0 { TOP } else { 0. });
            let below = design(if base.is_some_and(|b| at < b) {
                BASE
            } else {
                0.
            });
            let (top, bottom) = (design(tops[at]), design(tops[at] + rows[at].height()));
            scroll = scroll
                .min(top - above)
                .max(bottom + below - height)
                .clamp(px(0.), end);
        }
        if let Some(to) = self.timeline.split.scroll_to.take() {
            scroll = design(to).clamp(px(0.), end);
        }
        self.timeline.scroll.set_offset(point(px(0.), -scroll));

        let near = design(80.);
        let seen = |at: usize| {
            let (top, bottom) = (design(tops[at]), design(tops[at] + rows[at].height()));
            bottom > scroll - near && top < scroll + height + near
        };
        let mut list = div().relative().w_full().h(style::r(content));
        for at in (0..rows.len()).filter(|at| seen(*at)) {
            if rows[at] == Row::All || rows[at] == Row::Base {
                continue;
            }
            list = list.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(style::r(tops[at]))
                    .child(self.timeline_row(&rows, at, cx)),
            );
        }
        let held = |top: Pixels, row: AnyElement| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(top)
                .bg(style::bg())
                .block_mouse_except_scroll()
                .child(row)
        };
        // The base is always in view, at the list's foot until its own
        // place is.
        let foot = base.map(|at| {
            let top = (design(tops[at]) - scroll).min(height - design(BASE));
            held(top, self.base_row(cx))
        });
        let top = first.then(|| held(px(0.), self.all_row(cx)));
        div()
            .relative()
            .flex_none()
            .w_full()
            // The line under the list is not its own height's.
            .h(height + px(1.))
            .border_b_1()
            .border_color(style::border())
            .debug_selector(|| "changes-history".into())
            .on_children_prepainted(self.note_list())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.timeline.ranging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.timeline.ranging = false),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("changes-history-list")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.timeline.scroll)
                            .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| cx.notify()))
                            .child(list),
                    )
                    .child(chasm_ui::scroll_edges::scroll_edges(
                        "changes-history-edges",
                        &self.timeline.scroll,
                    ))
                    .children(foot)
                    .children(top),
            )
            .child(self.timeline_line(cx))
            .into_any_element()
    }

    /// The mark of the row the keys are on.
    fn key_ring(&self, row: Row) -> Option<Div> {
        let here = self.timeline.keyed && self.timeline.area == Area::List;
        (here && self.cursor() == Some(row)).then(key_ring)
    }

    /// `d`, chosen by a press, with more by a drag or a shift-press, and
    /// referred to in the chat by a press with the platform's key.
    fn choosable(&self, d: Stateful<Div>, row: Row, cx: &mut Context<Self>) -> Stateful<Div> {
        d.cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.press_row(row, event, window, cx)
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let pressed = event.pressed_button == Some(MouseButton::Left);
                if !pressed {
                    this.timeline.ranging = false;
                }
                if this.timeline.ranging
                    && this.cursor() != Some(row)
                    && this.shown().is_some_and(|s| s.place_of(row).is_some())
                {
                    this.choose(row, true, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_commit_menu(row, event.position, cx);
                }),
            )
    }

    fn press_row(
        &mut self,
        row: Row,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.timeline.keyed = false;
        self.timeline.area = Area::List;
        if event.modifiers.secondary(cx) {
            // The composer takes the keys, not this panel.
            window.prevent_default();
            cx.stop_propagation();
            return self.refer_row(row, window, cx);
        }
        self.timeline.ranging = self.shown().is_some_and(|s| s.place_of(row).is_some());
        self.choose(row, event.modifiers.shift, cx);
    }

    /// The row at `at` of `rows`, but for the two held at the list's ends.
    fn timeline_row(&self, rows: &[Row], at: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(shown) = self.shown() else {
            return div().into_any_element();
        };
        let row = rows[at];
        let chosen = shown.chosen();
        let all = chosen == Chosen::All;
        let on = |d: Stateful<Div>, on: bool| {
            d.when(on, |d| d.bg(style::sel()).text_color(style::strong()))
                .when(!on, |d| d.hover(|d| d.bg(style::hover())))
        };
        let quiet = |id: &'static str| {
            text_row(id, row.height())
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
        };
        let target = |id: String| crate::dev_control::maybe_target(|| id);
        let own = shown.own().len();
        // Whether the rail goes on over the row and under it.
        let begins = shown.rebase().is_some() && at == usize::from(rows[0] == Row::All);
        let ends = shown.history.base.is_none()
            && !shown.history.earlier_more
            && rows.get(at + 1).is_none();
        match row {
            Row::All | Row::Base => div().into_any_element(),
            Row::Last => {
                let Some(turn) = &shown.history.last_turn else {
                    return div().into_any_element();
                };
                let title = turn.title.clone();
                let changed = shown.last_changed();
                let is = chosen == Chosen::Last;
                let row_ = text_row("history-last", row.height())
                    .text_color(style::text2())
                    .tooltip_beside(move |_, cx| {
                        crate::tooltip::keyed(title.clone(), Some("L"), cx)
                    });
                match changed {
                    true => self
                        .choosable(on(row_, is), row, cx)
                        .child(named("Last turn", Some(turn.title.clone())))
                        .children(turn.changed.as_ref().map(stat))
                        .children(self.key_ring(row))
                        .children(target("history-last".into()))
                        .into_any_element(),
                    false => row_
                        .text_color(style::faint())
                        .child(named("Last turn changed nothing", None))
                        .into_any_element(),
                }
            }
            Row::Work => {
                let working = self.recipient.as_ref().is_some_and(|r| r.working);
                let dirty = shown.dirty();
                let lit = dirty && shown.lit(0);
                let rail = Rail {
                    down: (own > 0).then(|| lit && shown.lit(1)),
                    gap: if working { SPINNER } else { RING },
                    ..Rail::default()
                };
                let node = match working {
                    true => div()
                        .absolute()
                        .left(style::r(RAIL - 7.))
                        .top(style::r((row.height() - 14.) / 2.))
                        .size(style::r(14.))
                        .child(status_icon(
                            Icon::StatusRunning,
                            style::icon::I14,
                            style::accent(),
                        )),
                    false => Node::Hollow.draw(lit),
                };
                let work = text_row("history-uncommitted", row.height())
                    .children(rail.draw())
                    .child(node);
                let Some(stats) = shown.history.uncommitted.as_ref().filter(|_| dirty) else {
                    let say = match (working, shown.history.uncommitted) {
                        (true, _) => self.working_note(),
                        (false, Some(_)) => "Nothing uncommitted".to_owned(),
                        (false, None) => "What is uncommitted can't be read".to_owned(),
                    };
                    return work
                        .text_color(style::faint())
                        .child(named(say, None))
                        .into_any_element();
                };
                let files = plural(stats.files as usize, "file", "files");
                self.choosable(on(work, lit && !all), row, cx)
                    .child(named("Uncommitted", Some(files)))
                    .child(stat(stats))
                    .children(self.key_ring(row))
                    .children(target("history-uncommitted".into()))
                    .into_any_element()
            }
            Row::Turn(turn, from) => {
                let place = from + 1;
                let through =
                    shown.lit(place) && shown.lit(place - 1) && (from > 0 || shown.dirty());
                let rail = Rail {
                    up: (!begins).then_some(through),
                    down: (!begins).then_some(through),
                    gap: 0.,
                };
                let heading = text_row(format!("history-heading-{from}"), row.height())
                    .gap(style::space::S6)
                    .children(rail.draw());
                let Some(index) = turn else {
                    return heading
                        .text_color(style::muted())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(subject("Outside any turn"))
                        .into_any_element();
                };
                let made = &shown.history.turns[index as usize];
                let title = match made.title.is_empty() {
                    true => "Agent's turn".to_owned(),
                    false => made.title.clone(),
                };
                self.choosable(on(heading, chosen == Chosen::Turn(index)), row, cx)
                    .child(crate::harness::mark(
                        made.agent,
                        style::r(14.),
                        style::muted(),
                        1.,
                    ))
                    .child(
                        subject(title)
                            .flex_1()
                            .font_weight(gpui::FontWeight::MEDIUM),
                    )
                    .child(small(
                        crate::sidebar::ago(made.at_ms, crate::sidebar::now_ms()),
                        cx,
                    ))
                    .children(self.key_ring(row))
                    .children(target(format!("history-turn-{index}")))
                    .into_any_element()
            }
            Row::Commit(_) | Row::Todo(_) | Row::Stopped => {
                let place = shown.place_of(row);
                let lit = match place {
                    Some(place) => shown.lit(place),
                    None => all || chosen == Chosen::Other(row),
                };
                let is = lit && !all;
                let rail = Rail {
                    up: (!begins).then(|| {
                        place.is_some_and(|p| {
                            lit && shown.lit(p - 1)
                                && (p > 1 || shown.dirty() || all && shown.rebase().is_some())
                        }) || (place.is_none() && all)
                    }),
                    down: (!ends).then(|| match place {
                        Some(p) if p == own => all,
                        Some(p) => lit && shown.lit(p + 1),
                        None => all,
                    }),
                    gap: if matches!(row, Row::Todo(_)) {
                        RING
                    } else {
                        0.
                    },
                };
                let node = match row {
                    Row::Todo(_) => Node::Hollow.draw(is),
                    Row::Stopped => Node::Stopped.draw(false),
                    _ => Node::Filled.draw(lit),
                };
                let in_turn = shown.by_turn && shown.has_turns();
                let commit = shown.commit_of(row);
                let text = match commit {
                    Some(commit) => commit.subject.clone(),
                    None => "Between two commits".to_owned(),
                };
                let id = match row {
                    Row::Todo(at) => format!("history-todo-{at}"),
                    Row::Stopped => "history-stopped".to_owned(),
                    Row::Commit(at) => format!("history-commit-{at}"),
                    _ => String::new(),
                };
                let dim = !is && (!all || in_turn);
                let end = match row {
                    Row::Todo(_) => small("to do", cx),
                    Row::Stopped => {
                        let conflicts = shown.rebase().is_some_and(|r| {
                            r.conflicts_total as usize > r.conflicts.len()
                                || r.conflicts.iter().any(|c| !c.resolved)
                        });
                        small(if conflicts { "conflict" } else { "stopped" }, cx)
                            .text_color(style::wait())
                    }
                    _ => small(
                        commit.map_or(String::new(), |c| {
                            crate::sidebar::ago(c.authored_ms, crate::sidebar::now_ms())
                        }),
                        cx,
                    ),
                };
                let maker = match row {
                    Row::Commit(at) if !in_turn && shown.makers().len() > 1 => {
                        self.maker_mark(shown.maker(at), at)
                    }
                    _ => None,
                };
                let row_ = text_row(id.clone(), row.height())
                    .when(in_turn && matches!(row, Row::Commit(_)), |d| {
                        d.pl(style::r(TEXT_IN_TURN))
                    })
                    .children(rail.draw())
                    .child(node);
                self.choosable(on(row_, is), row, cx)
                    .child(
                        subject(text)
                            .flex_1()
                            .when(dim, |d| d.text_color(style::text2())),
                    )
                    .children(maker)
                    .child(end.when(is && place.is_some(), |d| d.text_color(style::muted())))
                    .children(self.key_ring(row))
                    .children(target(id))
                    .into_any_element()
            }
            Row::Unlisted(n) => {
                let rail = Rail {
                    up: Some(all),
                    down: Some(all),
                    gap: 0.,
                };
                quiet("history-unlisted")
                    .children(rail.draw())
                    .child(format!(
                        "{} not listed",
                        plural(n as usize, "older commit", "older commits")
                    ))
                    .into_any_element()
            }
            Row::NewUnlisted(n) => quiet("history-new-unlisted")
                .child(format!(
                    "{} not listed",
                    plural(n as usize, "more commit", "more commits")
                ))
                .into_any_element(),
            Row::Before => quiet("history-before")
                .child(subject(match &shown.history.branch {
                    Some(branch) => format!("Before {branch} started"),
                    None => "Before the branch started".to_owned(),
                }))
                .into_any_element(),
            Row::New(n) | Row::Earlier(n) => {
                let new = matches!(row, Row::New(_));
                let Some(commit) = shown.commit_of(row) else {
                    return div().into_any_element();
                };
                let is = chosen == Chosen::Other(row);
                let id = match new {
                    true => format!("history-new-{n}"),
                    false => format!("history-earlier-{n}"),
                };
                let node = if new { Node::Hollow } else { Node::Filled };
                let row_ = text_row(id.clone(), row.height()).child(node.draw(is));
                self.choosable(on(row_, is), row, cx)
                    .child(
                        subject(commit.subject.clone())
                            .flex_1()
                            .when(!is, |d| d.text_color(style::text2())),
                    )
                    .child(small(
                        crate::sidebar::ago(commit.authored_ms, crate::sidebar::now_ms()),
                        cx,
                    ))
                    .children(self.key_ring(row))
                    .children(target(id))
                    .into_any_element()
            }
        }
    }

    /// That the agent works, by its name.
    fn working_note(&self) -> String {
        let name = (self.recipient.as_ref())
            .and_then(|r| r.harness)
            .map_or("The agent", crate::harness::short_name);
        format!("{name} is working")
    }

    /// Who made a commit, where several did: nothing for Claude.
    fn maker_mark(&self, maker: Option<chasm_model::Harness>, at: usize) -> Option<AnyElement> {
        let (mark, tip) = match maker {
            Some(chasm_model::Harness::Claude) => return None,
            Some(agent) => (
                crate::harness::mark(agent, style::icon::I13, style::muted(), 1.),
                agent.display_name(),
            ),
            None => (
                icon(Icon::Pencil, style::icon::I11)
                    .text_color(style::muted())
                    .into_any_element(),
                "Not from an agent's turn",
            ),
        };
        Some(
            div()
                .id(("history-maker", at))
                .flex_none()
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
                .child(mark)
                .into_any_element(),
        )
    }

    /// The first row: everything since the base. Chosen already, a press
    /// closes the list, as its arrow always does.
    fn all_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(shown) = self.shown() else {
            return div().into_any_element();
        };
        let is = shown.chosen() == Chosen::All;
        let commits = own_commits(&shown);
        text_row("history-all", TOP)
            .pl_0()
            .gap_0()
            // The closed list's row has a line there: with it, what both
            // show is as high in each.
            .pb(px(1.))
            .cursor_pointer()
            .text_color(style::text2())
            .when(is, |d| d.bg(style::sel()).text_color(style::strong()))
            .when(!is, |d| d.hover(|d| d.bg(style::hover())))
            .when(is, |d| {
                d.tooltip_beside(|_, cx| crate::tooltip::keyed("Hide the commits", Some("H"), cx))
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.timeline.keyed = false;
                this.timeline.area = Area::List;
                let is = this.shown().is_some_and(|s| s.chosen() == Chosen::All);
                match is && this.viewing.is_none() {
                    true => this.toggle_timeline(cx),
                    false => this.choose(Row::All, false, cx),
                }
            }))
            .child(
                div()
                    .id("changes-history-close")
                    .relative()
                    .flex_none()
                    .w(style::r(TEXT))
                    .h_full()
                    .pl(style::space::S2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_timeline(cx);
                    }))
                    .tooltip_beside(|_, cx| {
                        crate::tooltip::keyed("Hide the commits", Some("H"), cx)
                    })
                    .child(icon(Icon::ChevronDown, style::icon::I11).text_color(style::faint()))
                    .children(crate::dev_control::maybe_target(
                        || "changes-history-toggle",
                    )),
            )
            .child(named(
                match detached(shown.history) {
                    true => "Everything here".to_owned(),
                    false => self.everything_named(false),
                },
                (commits > 0).then(|| plural(commits, "commit", "commits")),
            ))
            .children((shown.history.everything.as_ref()).map(|s| stat(s).ml(style::space::S8)))
            .children(self.key_ring(Row::All))
            .children(crate::dev_control::maybe_target(|| "history-all"))
            .into_any_element()
    }

    /// What the whole branch's changes are called.
    pub(super) fn everything_named(&self, short: bool) -> String {
        let base = self.timeline.history().map(|h| h.base.as_ref());
        match (base, short) {
            (Some(Some(base)), true) => format!("Since {}", base.name),
            (Some(Some(base)), false) => format!("Everything since {}", base.name),
            (Some(None), _) => match self.timeline.history().is_some_and(dirty) {
                true => "Uncommitted".to_owned(),
                false => "Nothing uncommitted".to_owned(),
            },
            (None, _) => "Everything".to_owned(),
        }
    }

    /// The row of the branch the commits go to, which opens to what it has.
    fn base_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((shown, base)) = (self.shown()).and_then(|s| Some((s, s.history.base.as_ref()?)))
        else {
            return div().into_any_element();
        };
        let own = own_commits(&shown);
        let off = detached(shown.history);
        let rail = Rail {
            up: (own > 0).then(|| shown.chosen() == Chosen::All),
            ..Rail::default()
        };
        let row = text_row("history-base", BASE)
            .gap(style::space::S6)
            .pr(style::space::S8)
            .border_t_1()
            .border_color(style::border())
            .text_color(style::text2())
            .children(rail.draw())
            .child(
                icon(Icon::Diamond, style::icon::I12)
                    .absolute()
                    .left(style::r(RAIL - 6.))
                    .top(style::r((BASE - 13.) / 2.))
                    .text_color(if off { style::wait() } else { style::muted() }),
            )
            .children(crate::dev_control::maybe_target(|| "history-base"));
        if off {
            let what = match own {
                0 => "On no branch".to_owned(),
                1 => "This commit is on no branch".to_owned(),
                n => format!("These {} are on no branch", plural(n, "commit", "commits")),
            };
            let what = subject(what).flex_1().text_color(style::wait());
            return row
                .children(self.branch_maker(what.into_any_element(), cx))
                .into_any_element();
        }
        let open = self.base_open(shown.history);
        let name = base.name.clone();
        let new = base.new_total as usize;
        let conflicts = (base.conflicts.as_ref())
            .filter(|files| !files.is_empty() && shown.rebase().is_none())
            .map(|files| files_named(files, base.conflicts_total as usize));
        let width = match self.wide() {
            true => px(NAV),
            false => self.panel_width(),
        };
        let has = match (new, &conflicts) {
            (0, _) if own == 0 && self.has_landed() => "has everything".to_owned(),
            (0, _) => "has nothing new".to_owned(),
            (n, Some(_)) if width < px(380.) => format!("{n} new"),
            (n, Some(_)) if width < px(TIGHT) => format!("has {n} new"),
            (n, _) => format!("has {}", plural(n, "new commit", "new commits")),
        };
        let tip = match open {
            true => format!("Hide the commits on {name}"),
            false => format!("Show the latest on {name}"),
        };
        row.children(crate::dev_control::maybe_target(|| {
            format!("changes-base-has-{new}")
        }))
        .cursor_pointer()
        .hover(|d| d.bg(style::mix(style::hover(), 0.6, style::bg())))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(cx.listener(|this, _, _, cx| {
            this.timeline.keyed = false;
            this.toggle_base(cx)
        }))
        .child(
            subject(base.name.clone())
                .flex_none()
                .max_w(relative(0.4))
                .ty_beside(style::ty::LABEL.mono(), style::ty::UI, cx)
                .text_color(style::text()),
        )
        .child(match self.base_busy() {
            Some(busy) => busy,
            None => div()
                .min_w_0()
                .flex()
                .overflow_hidden()
                .child(div().flex_none().child(match &conflicts {
                    Some(_) => format!("{has},"),
                    None => has,
                }))
                .children(conflicts.map(|files| {
                    subject(format!("conflicts in {files}"))
                        .ml(style::space::S4)
                        .text_color(style::wait())
                }))
                .into_any_element(),
        })
        .child(
            icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                style::icon::I10,
            )
            .flex_none()
            .text_color(style::faint()),
        )
        .child(div().flex_1())
        .children(self.base_actions(cx))
        .into_any_element()
    }

    /// The arrow that opens the list, and what the diff shows.
    pub(in crate::changes) fn opener(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let shown = self.shown();
        let all = *self.scope_picked() == ChangeScope::Branch {};
        let of = shown.as_ref().and_then(|s| {
            let width = self.panel_width();
            match s.single() {
                Some(at) => Some(format!("{} of {}", s.number(at), own_commits(s))),
                None if all && !s.dirty() && own_commits(s) > 0 && width >= px(420.) => {
                    Some(plural(own_commits(s), "commit", "commits"))
                }
                None => None,
            }
            .filter(|_| s.rebase().is_none())
        });
        let title = match all && self.tight() {
            true => self.everything_named(true),
            false => self.scope_title(),
        };
        div()
            .id("changes-history-open")
            .relative()
            .min_w_0()
            .mr_auto()
            .h(style::height::H22)
            .pl(style::r(ARROW - 6.))
            .pr(style::space::S6)
            .flex()
            .items_center()
            // Its text starts where the open list's does.
            .gap(style::r(TEXT - ARROW - 11.))
            .rounded(style::radius::R6)
            .ty(style::ty::UI)
            .text_color(style::strong())
            .whitespace_nowrap()
            .cursor_pointer()
            .tinted()
            .tooltip_beside(|_, cx| crate::tooltip::keyed("Show the commits", Some("H"), cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if event.modifiers.secondary(cx) {
                        window.prevent_default();
                        this.refer_chosen(window, cx);
                    }
                }),
            )
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                if !event.modifiers().secondary(cx) {
                    this.toggle_timeline(cx)
                }
            }))
            .child(icon(Icon::ChevronRight, style::icon::I11).text_color(style::faint()))
            .child(subject(title))
            .children(of.map(|of| div().flex_none().text_color(style::faint()).child(of)))
            .children(crate::dev_control::maybe_target(
                || "changes-history-toggle",
            ))
    }

    /// The row that stands for the closed list: what the diff shows, what
    /// is uncommitted, what the base has that the branch lacks, and the
    /// steps to the commits around it.
    fn closed_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.shown();
        let tight = self.tight();
        let link = |id: &'static str, text: String| {
            div()
                .id(id)
                .relative()
                .flex_none()
                .h(style::height::H22)
                .px(style::space::S7)
                .flex()
                .items_center()
                .rounded(style::radius::R6)
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .whitespace_nowrap()
                .cursor_pointer()
                .tinted_to(style::text())
                .child(text)
                .children(crate::dev_control::maybe_target(|| id))
        };
        let work = (shown.as_ref())
            .filter(|s| s.chosen() == Chosen::All && !s.own().is_empty())
            .and_then(|s| s.history.uncommitted.filter(|u| u.files > 0))
            .map(|u| {
                link(
                    "changes-only-uncommitted",
                    format!("{} uncommitted", u.files),
                )
                .tooltip_beside(|_, cx| {
                    crate::tooltip::keyed("Show only what is uncommitted", Some("U"), cx)
                })
                .on_click(cx.listener(|this, _, _, cx| this.choose(Row::Work, false, cx)))
            });
        let news = (shown.as_ref())
            .filter(|s| s.rebase().is_none() && !detached(s.history))
            .and_then(|s| s.history.base.as_ref())
            .filter(|base| base.new_total > 0)
            .map(|base| {
                let conflicts = base.conflicts.as_deref().filter(|c| !c.is_empty());
                let mut text = match conflicts {
                    Some(_) => "conflicts".to_owned(),
                    None => format!("{} new", base.new_total),
                };
                if !tight {
                    let how = if conflicts.is_some() { "with" } else { "on" };
                    text.push_str(&format!(" {how} {}", base.name));
                }
                let mut tip = format!(
                    "{} has {}",
                    base.name,
                    plural(base.new_total as usize, "new commit", "new commits")
                );
                if let Some(files) = conflicts {
                    const NAMED: usize = 3;
                    let named = match base.conflicts_total as usize > NAMED {
                        true => files_named(files, base.conflicts_total as usize),
                        false => {
                            let names: Vec<&str> = files.iter().map(|f| basename(f)).collect();
                            names.join(", ")
                        }
                    };
                    tip.push_str(&format!(", conflicts in {named}"));
                }
                link("changes-base-news", text)
                    .when(conflicts.is_some(), |d| d.text_color(style::wait()))
                    .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_base(cx)))
            });
        div()
            .flex_none()
            .h(style::r(TOP))
            .px(style::space::S6)
            .flex()
            .items_center()
            .gap(style::space::S2)
            .border_b_1()
            .border_color(style::border())
            .debug_selector(|| "changes-history-closed".into())
            .child(self.opener(cx))
            .children(work)
            .map(|d| match news {
                Some(news) => d.child(news),
                None => d.children(self.closed_merge(cx)),
            })
            .children(self.steppers(cx))
            .into_any_element()
    }

    /// `‹` and `›`.
    pub(in crate::changes) fn steppers(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let all = self.shown().is_some_and(|s| s.chosen() == Chosen::All);
        [true, false].map(|older| {
            let (id, glyph, tip, key) = match (older, all) {
                (true, _) => ("changes-older", Icon::ChevronLeft, "Older commit", "["),
                (false, true) => ("changes-newer", Icon::ChevronRight, "First commit", "]"),
                (false, false) => ("changes-newer", Icon::ChevronRight, "Newer commit", "]"),
            };
            let can = self.step_to(older, false).is_some();
            bar_button(id, glyph, style::icon::I12)
                .tooltip_beside(move |_, cx| crate::tooltip::keyed(tip, Some(key), cx))
                .map(|d| match can {
                    true => {
                        d.cursor_pointer()
                            .tinted()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.timeline.keyed = false;
                                this.step_commit(older, false, cx)
                            }))
                    }
                    false => d.opacity(0.35),
                })
                .into_any_element()
        })
    }
}

fn own_commits(shown: &Shown) -> usize {
    rows::own_total(shown.history)
}

/// The mark around what the keys are on.
pub(in crate::changes) fn key_ring() -> Div {
    div()
        .absolute()
        .top(px(1.))
        .bottom(px(1.))
        .left(px(1.))
        .right(px(1.))
        .rounded(style::radius::R5)
        .border(px(1.5))
        .border_color(style::alpha(style::accent(), 0.75))
}
