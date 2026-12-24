//! A pull request badge's card: resting the pointer on the badge shows,
//! after [`DWELL`], what decides whether the pull request can merge: its
//! checks, with the failing and running ones by name, its review, and its
//! conflicts. The card stays while the pointer is on the badge or the card,
//! and for [`GRACE`] after it leaves both, so the pointer can cross the gap
//! between them. Pressing the badge ends the card, and starts none until
//! the pointer leaves it. A check in the card opens its details.
//!
//! One card shows at a time across the app: the hover's state is kept per
//! thread, as GPUI keeps windows on the main thread, keyed by window and
//! badge.

use chasm_ui::float::Floats as _;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use chasm_protocol::{Checks, PrCheck, PrState, PullRequest, Review};
use gpui::{
    Anchor, AnyElement, App, Bounds, Div, FontWeight, Pixels, Rgba, SharedString, Stateful, Task,
    Window, WindowId, anchored, canvas, deferred, div, point, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::style::{self, Typed as _};
use chasm_ui::fade::Hover as Reveal;

/// How long the pointer rests on a badge before its card shows.
pub const DWELL: Duration = Duration::from_millis(400);
/// How long a card stays after the pointer leaves it and its badge.
pub const GRACE: Duration = Duration::from_millis(350);
/// The gap between a badge and its card, in design pixels.
const GAP: f32 = 6.;
const WIDTH: f32 = 312.;
/// Checks listed by name; the rest are counted.
const LISTED: usize = 4;

type Key = (WindowId, SharedString);

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Dwelling(Key),
    /// The card shows, staying while the pointer is on the `badge` or the
    /// `card`, and going [`GRACE`] after it is on neither. Each is
    /// reported apart, in no set order, as the pointer crosses from one
    /// to the other.
    Open {
        key: Key,
        badge: bool,
        card: bool,
    },
}

#[derive(Default)]
struct Hover {
    phase: Phase,
    /// A badge pressed under the pointer: no card until it leaves.
    suppressed: Option<Key>,
    /// Where the badge the pointer rests on was last drawn before its card
    /// opened. The card stays there while it shows, though the badge may
    /// move as its row's hover ends.
    anchor: Option<Bounds<Pixels>>,
    /// Where that badge was last drawn.
    badge_at: Option<Bounds<Pixels>>,
    /// Opens or closes the card; dropping it cancels that.
    timer: Option<Task<()>>,
}

impl Hover {
    fn target(&self) -> Option<&Key> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Dwelling(key) | Phase::Open { key, .. } => Some(key),
        }
    }

    fn shown(&self) -> Option<&Key> {
        match &self.phase {
            Phase::Open { key, .. } => Some(key),
            _ => None,
        }
    }
}

thread_local! {
    static HOVER: RefCell<Hover> = RefCell::new(Hover::default());
}

fn key(id: &SharedString, window: &Window) -> Key {
    (window.window_handle().window_id(), id.clone())
}

/// The pointer came onto `id`'s badge.
fn entered(id: &SharedString, window: &mut Window, cx: &mut App) {
    let key = key(id, window);
    let wait = HOVER.with_borrow_mut(|h| {
        if h.suppressed.as_ref() == Some(&key) {
            return false;
        }
        match &mut h.phase {
            Phase::Open { key: k, badge, .. } if *k == key => {
                *badge = true;
                h.timer = None;
                false
            }
            Phase::Dwelling(k) if *k == key => false,
            _ => {
                let was_shown = h.shown().is_some();
                h.phase = Phase::Dwelling(key.clone());
                h.timer = None;
                h.anchor = None;
                h.badge_at = None;
                if was_shown {
                    window.refresh();
                }
                true
            }
        }
    });
    if !wait {
        return;
    }
    let timer = window.spawn(cx, async move |cx| {
        cx.background_executor().timer(DWELL).await;
        let _ = cx.update(|window, _| {
            let opened = HOVER.with_borrow_mut(|h| match &h.phase {
                Phase::Dwelling(k) if *k == key => {
                    h.phase = Phase::Open {
                        key: key.clone(),
                        badge: true,
                        card: false,
                    };
                    h.timer = None;
                    true
                }
                _ => false,
            });
            if opened {
                window.refresh();
            }
        });
    });
    HOVER.with_borrow_mut(|h| h.timer = Some(timer));
}

/// Where the pointer is for `key`'s card: on its badge, on the card, or,
/// with neither, off both.
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Badge(bool),
    Card(bool),
    Neither,
}

/// The pointer came onto or left `key`'s badge or card. Off the badge, a
/// rest ends at once; off both, the card goes after [`GRACE`].
fn moved(key: Key, spot: Spot, window: &mut Window, cx: &mut App) {
    let close = HOVER.with_borrow_mut(|h| {
        if spot == Spot::Badge(false) && h.suppressed.as_ref() == Some(&key) {
            h.suppressed = None;
        }
        match &mut h.phase {
            Phase::Dwelling(k) if *k == key && spot != Spot::Card(true) => {
                h.phase = Phase::Idle;
                h.timer = None;
                false
            }
            Phase::Open {
                key: k,
                badge,
                card,
            } if *k == key => {
                match spot {
                    Spot::Badge(on) => *badge = on,
                    Spot::Card(on) => *card = on,
                    Spot::Neither => (*badge, *card) = (false, false),
                }
                if *badge || *card {
                    h.timer = None;
                    false
                } else {
                    // A close already on its way keeps its time.
                    h.timer.is_none()
                }
            }
            _ => false,
        }
    });
    if !close {
        return;
    }
    let timer = window.spawn(cx, async move |cx| {
        cx.background_executor().timer(GRACE).await;
        let _ = cx.update(|window, _| {
            let closed = HOVER.with_borrow_mut(|h| match &h.phase {
                Phase::Open {
                    key: k,
                    badge,
                    card,
                } if *k == key && !*badge && !*card => {
                    h.phase = Phase::Idle;
                    h.timer = None;
                    true
                }
                _ => false,
            });
            if closed {
                window.refresh();
            }
        });
    });
    HOVER.with_borrow_mut(|h| h.timer = Some(timer));
}

/// `id`'s badge was pressed: its card or rest ends, and it starts none
/// until the pointer leaves it.
pub fn pressed(id: &SharedString, window: &mut Window) {
    dismiss(id, true, window);
}

/// Ends the card or rest; a `suppress`ed badge starts none until the
/// pointer leaves it.
fn dismiss(id: &SharedString, suppress: bool, window: &mut Window) {
    let key = key(id, window);
    let shown = HOVER.with_borrow_mut(|h| {
        let shown = h.shown().is_some();
        h.phase = Phase::Idle;
        h.timer = None;
        if suppress {
            h.suppressed = Some(key);
        }
        shown
    });
    if shown {
        window.refresh();
    }
}

/// Wires `badge`, whose element ID is `id`, to the hover, and shows its
/// card for `pr` under it, or over it where there's no room below. The
/// badge reports its presses with [`pressed`].
pub fn hook(badge: Stateful<Div>, id: SharedString, pr: &PullRequest) -> Stateful<Div> {
    let on_hover = id.clone();
    let drawn = id.clone();
    badge
        .on_hover(move |hovered, window, cx| {
            if *hovered {
                entered(&on_hover, window, cx);
            } else {
                moved(key(&on_hover, window), Spot::Badge(false), window, cx);
            }
        })
        .child(
            canvas(
                move |bounds, window, _| {
                    let key = key(&drawn, window);
                    HOVER.with_borrow_mut(|h| {
                        if h.target() == Some(&key) {
                            h.badge_at = Some(bounds);
                            if matches!(h.phase, Phase::Dwelling(_)) {
                                h.anchor = Some(bounds);
                            }
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(Gate { id, pr: pr.clone() })
}

/// The card, drawn only in the window and for the badge it shows for.
#[derive(IntoElement)]
struct Gate {
    id: SharedString,
    pr: PullRequest,
}

impl RenderOnce for Gate {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = key(&self.id, window);
        let anchor = HOVER.with_borrow(|h| h.shown().filter(|k| **k == key).and(h.anchor));
        let Some(anchor) = anchor else {
            return div().into_any_element();
        };
        let gap = style::r(GAP).to_pixels(window.rem_size());
        let now = super::now_ms();
        let hovered = key.clone();
        let mut panel = card(&self.pr, now, cx)
            .id(SharedString::from(format!("{}-card", self.id)))
            .occlude()
            .floats()
            .on_hover(move |on, window, cx| {
                moved(hovered.clone(), Spot::Card(*on), window, cx);
            });
        // Over the card, the pointer isn't on the badge's list or row.
        panel = panel.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let stale = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let seen = stale.clone();
        let panel = panel.child(
            // A badge that stopped being drawn can't report the pointer
            // leaving it: a card the pointer is on neither it nor its
            // badge goes as if the pointer left.
            canvas(
                move |bounds, _, _| seen.set(Some(bounds)),
                move |_, _, window, cx| {
                    let at = window.mouse_position();
                    let badge = HOVER.with_borrow(|h| h.badge_at);
                    let on = [stale.get(), badge]
                        .iter()
                        .flatten()
                        .any(|b| b.contains(&at));
                    if !on {
                        moved(key.clone(), Spot::Neither, window, cx);
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        // Over everything, chooser and menus included.
        deferred(
            anchored()
                .attach(anchor, Anchor::BottomLeft)
                .anchor(Anchor::TopLeft)
                .offset(point(px(0.), gap))
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .with_priority(4)
        .into_any_element()
    }
}

/// The colour of a pull request in `state`.
fn state_color(state: PrState) -> Rgba {
    match state {
        PrState::Open => style::run(),
        PrState::Draft => style::draft(),
        PrState::Merged => style::merged(),
        PrState::Closed => style::faint(),
    }
}

pub(super) fn check_look(state: Checks) -> (Icon, Rgba) {
    match state {
        Checks::Passing => (Icon::ChecksPassing, style::run()),
        Checks::Failing => (Icon::ChecksFailing, style::fail()),
        Checks::Pending => (Icon::ChecksPending, style::wait()),
    }
}

/// A line of the card's facts: a glyph in its colour, what it is, and
/// after it, quieter, the detail.
fn fact(glyph: Icon, color: Rgba, what: String, detail: Option<String>, cx: &App) -> Div {
    div()
        .flex()
        .items_start()
        .gap(style::space::S7)
        .min_w_0()
        .ty(style::ty::CAPTION)
        .child(
            div()
                .flex_none()
                .w(style::icon::I12)
                .child(crate::icons::beside_text(
                    icon(glyph, style::icon::I12).text_color(color),
                    style::ty::CAPTION,
                    cx,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(style::text())
                .child(SharedString::from(what))
                .children(detail.map(|d| {
                    div()
                        .text_color(style::faint())
                        .child(SharedString::from(d))
                })),
        )
}

/// Names as a list: "a", "a and b", "a, b and 2 others".
fn names<'a>(all: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = all.collect();
    match all.as_slice() {
        [] => String::new(),
        [a] => (*a).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

/// A check's row on the checks' rail: a dot in its state's colour and its
/// name, and under the pointer a chevron when the row opens its details.
fn check_row(at: usize, check: &PrCheck) -> AnyElement {
    let (_, color) = check_look(check.state);
    let group = SharedString::from(format!("pr-card-check-{at}"));
    let link = check.url.is_some();
    let row = div()
        .id(("pr-card-check", at))
        .debug_selector(move || format!("ci-check-{at}"))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(style::space::S5)
        .min_w_0()
        .h(style::height::H20)
        .pl(style::space::S4)
        .pr(style::space::S5)
        .rounded(style::radius::R4)
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .child(icon(Icon::Dot, style::icon::I12).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(SharedString::from(check.name.clone())),
        )
        .when(link, |d| {
            d.child(Reveal::probe(group.clone()))
                .child(Reveal::revealed(
                    icon(Icon::ChevronRight, style::icon::I11).text_color(style::muted()),
                    &group,
                ))
        });
    match check.url.clone() {
        Some(url) => row
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()).text_color(style::text()))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                crate::dev_control::open_url(&url, cx);
                HOVER.with_borrow_mut(|h| {
                    h.phase = Phase::Idle;
                    h.timer = None;
                });
                window.refresh();
            })
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// The checks' line and the failing and running ones by name.
fn checks_part(pr: &PullRequest, cx: &App) -> Option<Div> {
    let rollup = pr.checks?;
    let (glyph, color) = check_look(rollup);
    let what = match rollup {
        Checks::Passing => "Checks passed",
        Checks::Failing => "Checks failing",
        Checks::Pending => "Checks running",
    };
    let detail = pr.check_counts.map(|c| {
        let mut parts = Vec::new();
        if c.failing > 0 {
            parts.push(format!("{} failing", c.failing));
        }
        if c.pending > 0 {
            parts.push(format!("{} running", c.pending));
        }
        if c.passing > 0 {
            parts.push(format!("{} passed", c.passing));
        }
        parts.join(" · ")
    });
    let line = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(style::space::S8)
        .child(fact(glyph, color, what.to_owned(), None, cx).flex_none())
        .children(detail.filter(|d| !d.is_empty()).map(|d| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(d))
        }));
    let listed = pr.check_runs.len().min(LISTED);
    let shown = |state| {
        let listed = pr.check_runs.iter().take(LISTED);
        listed.filter(|c| c.state == state).count() as u32
    };
    let more = pr.check_counts.map(|c| {
        let failing = c.failing.saturating_sub(shown(Checks::Failing));
        let running = c.pending.saturating_sub(shown(Checks::Pending));
        // "failing" only when the listed ones are too, so it reads as more.
        let more_failing = match (failing, shown(Checks::Failing)) {
            (0, _) => None,
            (n, 0) => Some(format!("{n} failing")),
            (n, _) => Some(format!("{n} more failing")),
        };
        let more_running = match (running, shown(Checks::Pending)) {
            (0, _) => None,
            (n, 0) => Some(format!("{n} running")),
            (n, _) => Some(format!("{n} more running")),
        };
        [more_failing, more_running]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    });
    let more = more.filter(|m| !m.is_empty());
    // A rail down from the checks' glyph, as the sidebar hangs a body
    // under its heading.
    let list = (listed > 0).then(|| {
        div()
            .flex()
            .flex_col()
            .ml(style::r(5.5))
            .pl(style::space::S7)
            .border_l_1()
            .border_color(style::border())
            .children(
                (pr.check_runs.iter().take(LISTED).enumerate()).map(|(at, c)| check_row(at, c)),
            )
            .when_some(more, |d, more| {
                d.child(
                    div()
                        .h(style::height::H18)
                        .flex()
                        .items_center()
                        // Under the names, past the dots.
                        .pl(style::r(21.))
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(SharedString::from(more)),
                )
            })
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(style::space::S2)
            .child(line)
            .children(list),
    )
}

/// The review's line: what it is, and who.
fn review_part(pr: &PullRequest, cx: &App) -> Option<Div> {
    let by = |r: Review| {
        names(
            pr.reviewers
                .iter()
                .filter(|p| p.review == r)
                .map(|p| p.name.as_str()),
        )
    };
    let approved = by(Review::Approved);
    let changes = by(Review::ChangesRequested);
    let waiting = by(Review::Required);
    let (glyph, color, what, detail) = match pr.review {
        Some(Review::ChangesRequested) => (
            Icon::StatusFailed,
            style::fail(),
            "Changes requested",
            Some(changes)
                .filter(|n| !n.is_empty())
                .map(|n| format!("by {n}")),
        ),
        Some(Review::Required) => (
            Icon::StatusAsk,
            style::wait(),
            "Review required",
            match (waiting.is_empty(), approved.is_empty()) {
                (false, _) => Some(format!("waiting on {waiting}")),
                (true, false) => Some(format!("approved by {approved}")),
                (true, true) => None,
            },
        ),
        Some(Review::Approved) => (
            Icon::Check,
            style::run(),
            "Approved",
            Some(approved)
                .filter(|n| !n.is_empty())
                .map(|n| format!("by {n}")),
        ),
        None if !approved.is_empty() => (
            Icon::Check,
            style::run(),
            "Approved",
            Some(format!("by {approved}")),
        ),
        None => return None,
    };
    Some(inline_fact(glyph, color, what, detail, cx))
}

/// [`fact`] with its detail after it on the same line, cut to fit.
fn inline_fact(glyph: Icon, color: Rgba, what: &str, detail: Option<String>, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S7)
        .min_w_0()
        .ty(style::ty::CAPTION)
        .child(crate::icons::beside_text(
            icon(glyph, style::icon::I12).text_color(color),
            style::ty::CAPTION,
            cx,
        ))
        .child(
            div()
                .flex_none()
                .text_color(style::text())
                .child(SharedString::from(what.to_owned())),
        )
        .children(detail.map(|d| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(style::faint())
                .child(SharedString::from(d))
        }))
}

/// Whether it merges cleanly, while it can still merge.
fn merge_part(pr: &PullRequest, cx: &App) -> Option<Div> {
    let base = pr.base.as_ref().map(|b| b.branch.as_str());
    Some(match pr.mergeable? {
        true => inline_fact(Icon::Check, style::run(), "No conflicts", None, cx),
        false => inline_fact(
            Icon::Warn,
            style::fail(),
            "Conflicts",
            base.map(|b| format!("with {b}")),
            cx,
        ),
    })
}

fn watch_label(state: &str, row: Option<&chasm_protocol::Row>) -> String {
    match row {
        Some(chasm_protocol::Row::Session(s)) => {
            format!("{state} · {}", super::model::agent_title(s))
        }
        _ => state.to_owned(),
    }
}

/// The card's content for `pr`, at `now_ms`.
pub fn card(pr: &PullRequest, now_ms: i64, cx: &App) -> Div {
    let state_color = state_color(pr.state);
    let state = match pr.state {
        PrState::Open => "Open",
        PrState::Draft => "Draft",
        PrState::Merged => "Merged",
        PrState::Closed => "Closed",
    };
    let pill = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S4)
        .h(style::height::H18)
        .px(style::space::S6)
        .rounded(style::radius::R4)
        .bg(style::alpha(state_color, 0.13))
        .text_color(state_color)
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::MEDIUM)
        .child(icon(Icon::Pr, style::icon::I10).text_color(state_color))
        .child(state);
    let updated = pr
        .updated_ms
        .map(|at| match super::ago(at, now_ms).as_str() {
            "now" => "updated just now".to_owned(),
            ago => format!("updated {ago} ago"),
        });
    let head = div()
        .flex()
        .items_center()
        .gap(style::space::S7)
        .child(pill)
        .child(
            div()
                .flex_none()
                .text_color(style::muted())
                .child(SharedString::from(format!("#{}", pr.number)))
                .beside(style::ty::CAPTION.mono(), style::ty::CAPTION),
        )
        .child(div().flex_1())
        .children(updated.map(|u| {
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(u))
        }));
    let title = pr.title.clone().map(|t| {
        div()
            .ty(style::ty::LABEL)
            .font_weight(FontWeight::MEDIUM)
            .text_color(style::strong())
            .line_clamp(2)
            .text_ellipsis()
            .child(SharedString::from(t))
    });
    let branches = match (pr.base.as_ref(), pr.head_branch.as_ref()) {
        (None, None) => None,
        (base, head) => Some(
            div()
                .flex()
                .items_center()
                .gap(style::space::S5)
                .min_w_0()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::faint())
                .children(base.map(|b| {
                    div()
                        .flex_none()
                        .text_color(style::muted())
                        .child(SharedString::from(b.branch.clone()))
                }))
                .when(base.is_some() && head.is_some(), |d| {
                    d.child(div().flex_none().child("←"))
                })
                .children(head.map(|h| {
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(style::muted())
                        .child(SharedString::from(h.clone()))
                })),
        ),
    };
    let open = matches!(pr.state, PrState::Open | PrState::Draft);
    let facts: Vec<Div> = if open {
        [checks_part(pr, cx), review_part(pr, cx), merge_part(pr, cx)]
            .into_iter()
            .flatten()
            .collect()
    } else {
        Vec::new()
    };
    let ended = match pr.state {
        PrState::Merged => Some("Merged"),
        PrState::Closed => Some("Closed without merging"),
        _ => None,
    }
    .map(|what| {
        let into = pr.base.as_ref().filter(|_| pr.state == PrState::Merged);
        inline_fact(
            if pr.state == PrState::Merged {
                Icon::Pr
            } else {
                Icon::X
            },
            state_color,
            what,
            into.map(|b| format!("into {}", b.branch)),
            cx,
        )
    });
    div()
        .w(style::r(WIDTH))
        .flex()
        .flex_col()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::edge())
        .bg(style::panel2())
        .shadow(vec![
            chasm_ui::shadow(style::shadow().into(), 0., 0., 1.),
            chasm_ui::shadow(style::alpha(style::shadow(), 0.55).into(), 16., 40., 0.),
        ])
        .cursor_default()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(style::space::S6)
                .px(style::space::S12)
                .pt(style::space::S10)
                .pb(style::r(11.))
                .child(head)
                .children(title)
                .children(branches)
                .children(pr.watch.clone().map(|w| {
                    let state = if w.interrupted {
                        "CI interrupted"
                    } else {
                        "Watching CI"
                    };
                    let hub = crate::sync::SyncHub::try_global(cx);
                    let row = hub.as_ref().and_then(|hub| {
                        hub.read(cx)
                            .index()?
                            .get(&chasm_protocol::Key::Session { id: w.session })
                    });
                    div()
                        .flex()
                        .gap(style::space::S6)
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .debug_selector(move || state.to_owned())
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(watch_label(state, row)),
                        )
                        .child(
                            div()
                                .id("stop-ci")
                                .debug_selector(|| "stop-ci".into())
                                .flex_none()
                                .text_color(style::text())
                                .cursor_pointer()
                                .child("Stop")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    crate::sync::SyncHub::global(cx).update(cx, |hub, _| {
                                        hub.fetch(chasm_protocol::FetchReq::Ci {
                                            session: w.session,
                                            command: chasm_protocol::CiCommand::Stop {
                                                generation: Some(w.generation.clone()),
                                            },
                                        })
                                    });
                                }),
                        )
                })),
        )
        .when(!facts.is_empty() || ended.is_some(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(style::space::S8)
                    .px(style::space::S12)
                    .pt(style::space::S10)
                    .pb(style::space::S12)
                    .border_t_1()
                    .border_color(style::border())
                    .children(facts)
                    .children(ended),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_watch_uses_the_sidebar_title_when_available() {
        let mut row = crate::sidebar::model::tests::session(
            1,
            "/repo",
            None,
            chasm_protocol::SessionStatus::Idle {},
        );
        let chasm_protocol::Row::Session(s) = &mut row else {
            unreachable!()
        };
        s.title = Some("Fix login".into());
        assert_eq!(
            watch_label("Watching CI", Some(&row)),
            "Watching CI · Fix login"
        );
        assert_eq!(watch_label("CI interrupted", None), "CI interrupted");
    }

    #[gpui::test]
    fn ci_watch_card(cx: &mut gpui::TestAppContext) {
        struct Demo(PullRequest);
        impl Render for Demo {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                card(&self.0, 0, cx)
            }
        }
        let hub = cx.update(crate::sync::SyncHub::init_offline);
        let session = "01MA2318KE9T8NNKF3A7QMDMKD".parse().unwrap();
        let url = "https://github.com/acme/widget/actions/runs/7";
        let (demo, cx) = cx.add_window_view(|_, _| {
            Demo(PullRequest {
                number: 7,
                checks: Some(Checks::Failing),
                check_runs: vec![PrCheck {
                    name: "linux".into(),
                    url: Some(url.into()),
                    state: Checks::Failing,
                }],
                watch: Some(chasm_protocol::CiWatcher {
                    session,
                    generation: "g".into(),
                    interrupted: false,
                }),
                ..Default::default()
            })
        });
        assert!(cx.debug_bounds("Watching CI").is_some());
        let check = cx.debug_bounds("ci-check-0").unwrap();
        cx.simulate_click(check.center(), gpui::Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some(url));
        demo.update(cx, |v, cx| {
            v.0.watch.as_mut().unwrap().interrupted = true;
            cx.notify()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("CI interrupted").is_some());
        let stop = cx.debug_bounds("stop-ci").unwrap();
        cx.simulate_click(stop.center(), gpui::Modifiers::none());
        assert_eq!(
            hub.read_with(cx, |hub, _| hub.asked()[0].1.clone()),
            chasm_protocol::FetchReq::Ci {
                session,
                command: chasm_protocol::CiCommand::Stop {
                    generation: Some("g".into())
                }
            }
        );
    }
    #[test]
    fn names_read_as_a_list() {
        let n = |v: &[&str]| names(v.iter().copied());
        assert_eq!(n(&[]), "");
        assert_eq!(n(&["a"]), "a");
        assert_eq!(n(&["a", "b"]), "a and b");
        assert_eq!(n(&["a", "b", "c"]), "a, b and c");
        assert_eq!(n(&["a", "b", "c", "d"]), "a, b and 2 others");
    }
}
