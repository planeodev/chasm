//! A sidebar of made-up projects, drawn from the parts the real one is
//! made of, to show what a theme does to it.

use chasm_protocol::DiffStat;

use super::project_icon::letter_icon;
use super::*;

/// A branch with its pull request, and the sessions in it.
struct Branch {
    name: &'static str,
    pr: Option<(u64, PrState, Option<Checks>)>,
    /// Lines added and deleted.
    changes: Option<(u64, u64)>,
    lines: Vec<Session>,
}

struct Session {
    n: usize,
    /// Its status, and the colour that has.
    status: (Icon, Rgba),
    harness: Harness,
    title: &'static str,
    age: &'static str,
    needs_attention: bool,
}

/// A sidebar `width` wide, as tall as what holds it, cut off where its
/// projects are taller. Its first session is the one in view.
pub(crate) fn sidebar(width: gpui::Rems) -> Div {
    let webshop = [
        Branch {
            name: "retries",
            pr: Some((207, PrState::Open, Some(Checks::Passing))),
            changes: Some((23, 4)),
            lines: vec![Session {
                n: 1,
                status: (Icon::StatusRunning, style::run()),
                harness: Harness::Claude,
                title: "Back off retries",
                age: "2m",
                needs_attention: false,
            }],
        },
        Branch {
            name: "login-form",
            pr: Some((204, PrState::Open, Some(Checks::Failing))),
            changes: None,
            lines: vec![
                Session {
                    n: 2,
                    status: (Icon::StatusApproval, style::wait()),
                    harness: Harness::Codex,
                    title: "Fix the login form",
                    age: "5m",
                    needs_attention: true,
                },
                Session {
                    n: 3,
                    status: (Icon::StatusAsk, style::ask()),
                    harness: Harness::Claude,
                    title: "Add passkeys",
                    age: "8m",
                    needs_attention: true,
                },
            ],
        },
        Branch {
            name: "search",
            pr: None,
            changes: Some((118, 40)),
            lines: vec![Session {
                n: 4,
                status: (Icon::StatusFailed, style::fail()),
                harness: Harness::Pi,
                title: "Rank results by sales",
                age: "1h",
                needs_attention: true,
            }],
        },
    ];
    let docs_site = [
        Branch {
            name: "setup-guide",
            pr: Some((58, PrState::Merged, None)),
            changes: None,
            lines: vec![Session {
                n: 5,
                status: (Icon::StatusDone, style::done()),
                harness: Harness::Claude,
                title: "Rewrite setup guide",
                age: "3h",
                needs_attention: true,
            }],
        },
        Branch {
            name: "main",
            pr: None,
            changes: None,
            lines: vec![Session {
                n: 6,
                status: (Icon::StatusIdle, style::muted()),
                harness: Harness::Codex,
                title: "Check links weekly",
                age: "2d",
                needs_attention: false,
            }],
        },
    ];
    div()
        .flex_none()
        .w(width)
        .h_full()
        .overflow_hidden()
        .px(style::space::S8)
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(style::border())
        .bg(style::panel())
        .child(project("webshop", true))
        .children(branches(&webshop, true))
        .child(project("docs-site", false))
        .children(branches(&docs_site, false))
}

fn project(name: &str, current: bool) -> Div {
    let color = if current {
        style::text()
    } else {
        style::text2()
    };
    heading_frame()
        .child(tic(
            icon(Icon::ChevronDown, style::icon::I10).text_color(style::faint())
        ))
        .child(letter_icon(name))
        .child(heading_name(name, color, FontWeight::SEMIBOLD))
}

/// A project's cards along its rail, the first in view if `current`.
fn branches(branches: &[Branch], current: bool) -> impl Iterator<Item = Div> {
    let last = branches.len() - 1;
    (branches.iter().enumerate()).map(move |(i, b)| {
        let edge = Edge {
            first: i == 0,
            last: i == last,
        };
        body_part(edge).child(branch(b, current && i == 0))
    })
}

fn branch(branch: &Branch, in_view: bool) -> Div {
    let glyph = match branch.pr {
        Some((_, state, checks)) => {
            icon(Icon::Pr, style::icon::I13).text_color(pr_state_color(state, checks))
        }
        None => icon(Icon::Branch, style::icon::I13).text_color(style::faint()),
    };
    let name_color = if in_view {
        style::text()
    } else {
        style::text2()
    };
    let badge = branch.pr.map(|(number, state, checks)| {
        pr_label(number, state, checks)
            .ty(style::ty::CAPTION.mono())
            .text_color(pr_label_color(state, checks))
    });
    let changes = branch.changes.map(|(added, deleted)| {
        let stat = DiffStat {
            added,
            deleted,
            ..DiffStat::default()
        };
        div()
            .flex_none()
            .ml_auto()
            .ty(style::ty::CAPTION.mono())
            .child(stats::numbers(&stat, false, style::ty::CAPTION.mono()))
    });
    let lines = (branch.lines.iter().enumerate())
        .map(|(i, s)| session(s, in_view && i == 0).into_any_element());
    card_frame(in_view)
        .child(
            card_header()
                .child(glyph.flex_none())
                .child(card_name(branch.name.to_owned(), name_color))
                .children(badge)
                .children(changes),
        )
        .children(card_rows(lines))
}

fn session(s: &Session, selected: bool) -> Div {
    let (glyph, color) = s.status;
    let age = match () {
        _ if matches!(glyph, Icon::StatusApproval | Icon::StatusAsk) => color,
        _ if glyph == Icon::StatusRunning => style::working_text(),
        _ => style::faint(),
    };
    line_box(selected).child(
        l1().child(shortcut(Some(s.n), selected, style::ty::UI))
            .child(tic(status_icon(glyph, style::icon::I14, color)))
            .child(harness_mark(s.harness, selected))
            .child(agent_title(s.title.to_owned(), s.needs_attention, selected))
            .child(time_label(s.age.to_owned(), age, style::ty::UI)),
    )
}
