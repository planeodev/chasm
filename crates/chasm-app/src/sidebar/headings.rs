//! Project headings: the name, the pips and pills that summarise a
//! project's agents, the fold line and the snoozed section.

use super::project_icon::project_icon;
use super::*;
use chasm_protocol::ProjectGithub;
use chasm_ui::fade::Hover;

pub(super) fn heading(name: &str) -> Div {
    heading_frame().child(heading_name(name, style::text2(), FontWeight::SEMIBOLD))
}

pub(super) fn heading_frame() -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .h(style::r(32.))
        .mt(style::r(4.))
        .pl(style::r(6.))
        .pr(style::r(8.))
}

pub(super) fn heading_name(name: &str, color: Rgba, weight: FontWeight) -> Div {
    div()
        .flex_none()
        .max_w(relative(0.5))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::UI)
        .font_weight(weight)
        .text_color(color)
        .child(SharedString::from(name.to_owned()))
}

/// The inline editor rendered in place of [`heading_name`] while renaming a
/// project in the sidebar.
fn heading_editor(editor: gpui::Entity<chasm_editor::Editor>, cx: &Ctx) -> Div {
    let on_commit = cx.on_event.clone();
    let on_cancel = cx.on_event.clone();
    div()
        .flex_1()
        .min_w_0()
        .px(style::r(5.))
        .py(px(1.))
        .bg(style::well())
        .border_1()
        .border_color(style::accent())
        .rounded(style::radius::R4)
        .key_context(crate::tabs::RENAME_CONTEXT)
        .children(crate::dev_control::maybe_target(|| "project-rename-input"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_action(move |_: &crate::tabs::CommitRename, window, cx| {
            on_commit(SidebarEvent::CommitRename, window, cx)
        })
        .on_action(move |_: &crate::tabs::CancelRename, window, cx| {
            on_cancel(SidebarEvent::CancelRename, window, cx)
        })
        .child(editor)
}

/// A 14 px square slot that centers a line's leading glyph, so titles
/// after glyphs of other sizes line up.
pub(super) fn tic(child: impl IntoElement) -> Div {
    div()
        .flex_none()
        .size(style::r(14.))
        .flex()
        .items_center()
        .justify_center()
        .child(child)
}

/// The width of the heading's content in a sidebar `width` wide: less
/// its border, the list's sides and the heading's own.
pub(super) fn heading_room(width: f32) -> f32 {
    width - 1. - 16. - 6. - 8.
}
/// What a hovered heading's end makes for the button that opens a branch.
const BRANCH_ROOM: f32 = 20.;
/// A pip's side, and the gap between pips.
pub(super) const PIP: f32 = 20.;
pub(super) const PIP_GAP: f32 = 3.;
/// The least of a folded project's name that its counts leave.
const MIN_NAME: f32 = 24.;
/// The most of a focused project's name that what is beside it gives way
/// to.
const FOCUSED_NAME: f32 = 72.;
/// The "+N" marker's sides.
pub(super) const MORE_PAD: f32 = 3.;

/// What a folded project's heading sums up at its end.
pub(super) enum HeadingSummary {
    /// The agents that need the user, a button.
    NeedsYou(usize),
    Text(String, Rgba),
}

/// What a folded project's heading sums up; `None` for one with no
/// sessions, whose tooltip says so.
pub(super) fn folded_summary(
    attention: &focus::Summary,
    agents: &[&AgentRow],
    terminals: usize,
    empty: bool,
    fits: impl Fn(&str) -> bool,
) -> Option<HeadingSummary> {
    let summary = |text: String, color| Some(HeadingSummary::Text(text, color));
    if attention.needs_you > 0 {
        return Some(HeadingSummary::NeedsYou(attention.needs_you));
    }
    if attention.unread > 0 {
        return summary(format!("{} finished", attention.unread), style::text());
    }
    if agents.is_empty() {
        let text = match terminals {
            0 if empty => return None,
            0 => "no agents".to_owned(),
            1 => "1 terminal".to_owned(),
            n => format!("{n} terminals"),
        };
        return summary(text, style::faint());
    }

    // Keep the order stable as agents move between worktrees.
    let mut working = 0;
    let mut counts = std::collections::BTreeMap::new();
    for agent in agents {
        let label = match agent.status {
            SessionStatus::Working {} => {
                working += 1;
                continue;
            }
            SessionStatus::Idle {} => agent
                .stop
                .as_ref()
                .map_or("idle", |stop| menu::stop_tag(stop).0),
            SessionStatus::Ended { starting: true, .. } => "starting",
            SessionStatus::Ended { .. } => "stopped",
            SessionStatus::New {} => "new",
            SessionStatus::Blocked {} => "waiting",
            SessionStatus::Failed { .. } => "failed",
        };
        *counts.entry(label).or_insert(0usize) += 1;
    }
    if working > 0 {
        return summary(format!("{working} working"), style::working_text());
    }

    // Leave room for the project name and at least the "+N" marker.
    if counts.len() <= 2 {
        let text = counts
            .iter()
            .map(|(label, count)| format!("{count} {label}"))
            .collect::<Vec<_>>()
            .join(" · ");
        if counts.len() == 1 || fits(&text) {
            return summary(text, style::faint());
        }
    }
    summary(format!("{} agents", agents.len()), style::faint())
}

/// The issue and pull request counts a heading shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GithubCounts {
    /// What is new, always on show.
    New { issues: u32, prs: u32 },
    /// How many are open while nothing is new, shown under the pointer.
    Open { issues: u32, prs: u32 },
}

/// The sides, icon, and gaps in and between the counts, as
/// [`GithubCounts::element`] draws them, and how far their sides reach
/// into the gaps around them.
const COUNTS_PAD: f32 = 5.;
const COUNTS_ICON: f32 = 12.;
const COUNT_GAP: f32 = 4.;
const COUNTS_GAP: f32 = 7.;
const COUNTS_REACH: f32 = 3.;

impl GithubCounts {
    /// What the heading of a project with `github` shows, if anything.
    pub(super) fn of(github: Option<&ProjectGithub>) -> Option<Self> {
        let g = github?;
        match () {
            _ if g.new_issues + g.new_prs > 0 => Some(Self::New {
                issues: g.new_issues,
                prs: g.new_prs,
            }),
            _ if g.open_issues + g.open_prs > 0 => Some(Self::Open {
                issues: g.open_issues,
                prs: g.open_prs,
            }),
            _ => None,
        }
    }

    fn weight(self) -> FontWeight {
        match self {
            Self::New { .. } => FontWeight::SEMIBOLD,
            Self::Open { .. } => FontWeight::NORMAL,
        }
    }

    /// The icon and number of each kind it has any of.
    fn parts(self) -> impl Iterator<Item = (Icon, String)> {
        let (issues, prs) = match self {
            Self::New { issues, prs } => (new_text(issues), new_text(prs)),
            Self::Open { issues, prs } => (issues.to_string(), prs.to_string()),
        };
        [(Icon::Issue, issues), (Icon::Pr, prs)]
            .into_iter()
            .filter(|(_, n)| n != "0")
    }

    /// Its width between its sides, which reach into the gaps around it.
    pub(super) fn width(self, text: impl Fn(&str, FontWeight) -> f32) -> f32 {
        let parts: Vec<f32> = self
            .parts()
            .map(|(_, n)| COUNTS_ICON + COUNT_GAP + text(&n, self.weight()))
            .collect();
        parts.iter().sum::<f32>()
            + parts.len().saturating_sub(1) as f32 * COUNTS_GAP
            + 2. * (COUNTS_PAD - COUNTS_REACH)
    }

    pub(super) fn tip(self) -> String {
        let (issues, prs, kind) = match self {
            Self::New { issues, prs } => (issues, prs, "new"),
            Self::Open { issues, prs } => (issues, prs, "open"),
        };
        let part = |n: u32, one: &str| {
            let text = match self {
                Self::New { .. } => new_text(n),
                Self::Open { .. } => n.to_string(),
            };
            (n > 0).then(|| format!("{text} {kind} {one}{}", if n == 1 { "" } else { "s" }))
        };
        [part(issues, "issue"), part(prs, "pull request")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The counts, a button that opens the popover of project `id`.
    fn element(self, id: &ProjectId, cx: &Ctx) -> Stateful<Div> {
        let on_open = cx.on_event.clone();
        let project = id.clone();
        let open = cx.props.github_open == Some(id);
        let (color, hovered) = match self {
            Self::New { .. } => (style::accent(), style::accent()),
            Self::Open { .. } => (style::faint(), style::text()),
        };
        let tip = SharedString::from(self.tip());
        let name = SharedString::from(format!("github-{}", id.0));
        let target = name.clone();
        div()
            .id(name.clone())
            .debug_selector(move || name.to_string())
            .relative()
            .children(crate::dev_control::maybe_target(|| target))
            .flex_none()
            .flex()
            .items_center()
            .h(style::r(PIP))
            .px(style::r(COUNTS_PAD))
            .gap(style::r(COUNTS_GAP))
            .rounded(style::radius::R5)
            .ty(style::ty::CAPTION)
            .font_weight(self.weight())
            .text_color(color)
            .cursor_pointer()
            .hover(|s| s.bg(style::stripe()).text_color(hovered))
            .when(open, |d| d.bg(style::stripe()))
            .children(self.parts().map(|(glyph, n)| {
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(COUNT_GAP))
                    .child(icon(glyph, style::icon::I12).text_color(color))
                    .child(SharedString::from(n))
            }))
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            // Its double click isn't the heading's either.
            .on_click(move |event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let at = chasm_ui::menu::press_position(event);
                on_open(SidebarEvent::OpenGithub(project.clone(), at), window, cx)
            })
    }
}

/// A number of new items. GitHub is asked for the newest 50 of each kind,
/// so that many may be more.
pub(super) fn new_text(n: u32) -> String {
    if n < 50 {
        n.to_string()
    } else {
        "50+".to_owned()
    }
}

/// Where a heading's open totals show, over its right end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TotalsPlace {
    /// How far from the end: past what stays there.
    pub from_end: f32,
    /// They take the place of the summary.
    pub over_summary: bool,
}

/// Where totals `width` wide go in a heading with `free` px between its
/// pips and its end. A summary's text gives way to them. What acts on a
/// click (`keeps` px wide) stays, with the totals before it if they fit.
pub(super) fn place_totals(width: f32, free: f32, keeps: Option<f32>) -> Option<TotalsPlace> {
    match keeps {
        None => Some(TotalsPlace {
            from_end: 0.,
            over_summary: true,
        }),
        Some(keeps) => (keeps + 8. + width <= free).then_some(TotalsPlace {
            from_end: keeps + 8.,
            over_summary: false,
        }),
    }
}

/// What of a folded heading's summary, with its width, and new counts,
/// `new` wide, shows in `spare` px: the counts take the place of a text
/// that doesn't fit beside them, and give way to the agents that need the
/// user.
pub(super) fn make_room(
    summary: Option<(HeadingSummary, f32)>,
    new: Option<f32>,
    spare: f32,
) -> (Option<(HeadingSummary, f32)>, bool) {
    let Some(new) = new else {
        return (summary, false);
    };
    let width = summary.as_ref().map_or(0., |(_, width)| *width);
    match &summary {
        _ if new + width <= spare => (summary, true),
        Some((HeadingSummary::Text(..), _)) if new <= spare => (None, true),
        _ => (summary, false),
    }
}

/// The widths of what a focused heading holds, all but the name's with the
/// gap before them.
pub(super) struct Focused {
    /// The project's name at its full width.
    pub name: f32,
    /// The counts, and whether they are of new items.
    pub counts: Option<(f32, bool)>,
    /// The agents waiting elsewhere, said in full and as a number alone.
    pub waiting: Option<(f32, f32)>,
}

/// How a focused heading fits its room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FocusedFit {
    pub counts: bool,
    /// The agents waiting elsewhere are a number alone.
    pub brief: bool,
}

/// What of `parts` shows in `room` px. For the name to keep
/// [`FOCUSED_NAME`], the agents waiting lose their word first, then the new
/// counts go. Totals, hidden until the pointer comes, change nothing: they
/// show only where the rest leaves room.
pub(super) fn fit_focused(parts: &Focused, room: f32) -> FocusedFit {
    let least = parts.name.min(FOCUSED_NAME);
    let (full, brief) = parts.waiting.unwrap_or_default();
    match parts.counts {
        Some((new, true)) if least + new + full <= room => FocusedFit {
            counts: true,
            brief: false,
        },
        Some((new, true)) if least + new + brief <= room => FocusedFit {
            counts: true,
            brief: true,
        },
        counts => FocusedFit {
            counts: counts.is_some_and(|(open, new)| !new && parts.name + open + full <= room),
            brief: least + full > room,
        },
    }
}

/// The tooltip of a project's heading: its path, and that it has no
/// sessions if so.
fn heading_tip(project: &FocusProject) -> SharedString {
    let path = tilde(&project.group.root);
    match project.empty && project.terminals() == 0 {
        true => format!("{path} · No sessions").into(),
        false => path.into(),
    }
}

/// Which of a folded heading's pips show in `room` px: as many as fit
/// beside the "+N" for those left out, `marker(N)` px wide, the
/// `required` ones first and then the others in order. The "+N" shows
/// even when nothing else fits.
pub fn fit_pips(required: &[bool], room: f32, marker: impl Fn(usize) -> f32) -> Vec<bool> {
    let n = required.len();
    let width = |k: usize| match k {
        0 => 0.,
        k => k as f32 * PIP + (k - 1) as f32 * PIP_GAP,
    };
    // The most pips the room holds with nothing beside them.
    let most = (((room + PIP_GAP) / (PIP + PIP_GAP)).floor().max(0.) as usize).min(n);
    let shown = if most == n {
        n
    } else {
        (1..=most)
            .rev()
            .find(|&k| width(k) + PIP_GAP + marker(n - k) <= room)
            .unwrap_or(0)
    };
    let must = required.iter().filter(|r| **r).count();
    let (mut must, mut extra) = (shown.min(must), shown.saturating_sub(must));
    let take = |slots: &mut usize| {
        *slots > 0 && {
            *slots -= 1;
            true
        }
    };
    required
        .iter()
        .map(|&r| if r { take(&mut must) } else { take(&mut extra) })
        .collect()
}

/// The width `text` takes in the window's font at `size` and `weight`,
/// or in `family`.
/// `text`'s width at `size`, in pixels at the design's text size, as the
/// sidebar's widths are written.
pub(crate) fn text_width(
    window: &Window,
    text: &str,
    t: style::ty::Type,
    weight: FontWeight,
) -> f32 {
    let mut font = window.text_style().font();
    font.weight = weight;
    font.family = t.family();
    font.features = t.features();
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: style::text().into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = (window.text_system()).shape_line(
        SharedString::from(text.to_owned()),
        style::design_px(t.size),
        &[run],
        None,
    );
    f32::from(line.width)
}

/// A project's line, which folds it: folded, a pip per agent and what
/// they come to. Its path shows on hover.
pub(super) fn project_heading(project: &FocusProject, cx: &Ctx, window: &Window) -> Stateful<Div> {
    let folded = project.folded;
    let current = cx
        .props
        .worktree
        .is_some_and(|w| w.project == project.group.id);
    // No line in any card, as a quiet card shows none.
    let quiet = project.lines().next().is_none();
    let inactive = !current && project.inactive(cx.props.ops, cx.props.ports, cx.props.mark);
    let (color, weight) = match () {
        _ if inactive => (style::faint(), FontWeight::MEDIUM),
        _ if project.empty => (style::text2(), FontWeight::MEDIUM),
        _ if quiet => (style::muted(), FontWeight::MEDIUM),
        _ if current => (style::text(), FontWeight::SEMIBOLD),
        _ => (style::text2(), FontWeight::SEMIBOLD),
    };
    let counts = GithubCounts::of(project.group.github.as_ref());
    let counts_width = counts.map_or(0., |c| {
        c.width(|text, weight| text_width(window, text, style::ty::CAPTION, weight))
    });
    let (mut new, totals) = match counts {
        Some(GithubCounts::New { .. }) => (counts, None),
        _ => (None, counts),
    };
    let git = project.group.kind.is_git() && cx.props.lists_current;
    // What the button that shows on hover takes of the end.
    let branch = if git { BRANCH_ROOM } else { 0. };
    let heat = folded
        .then(|| cx.props.chips.project(&project.group.id))
        .flatten()
        .map(|c| runaway(format!("heat-{}", project.group.id.0), c, true, cx).ml_auto());
    let folded_content = folded.then(|| {
        let agents = project.agents();
        let terminals: Vec<_> = (project.terminal_lines())
            .filter(|l| !matches!(l.kind, LineKind::Agent(_)))
            .collect();
        let required: Vec<bool> = (agents.iter().map(|a| a.needs_you))
            .chain(terminals.iter().map(|_| false))
            .collect();
        // Shaped as one line, as the name shows.
        let one_line = project.group.name.replace(['\n', '\r'], " ");
        let name = text_width(window, &one_line, style::ty::UI, weight)
            .min(heading_room(cx.props.width) / 2.);
        // The chevron, the icon, the gaps between them, the name, the pips
        // and the summary, and a pixel spare for rounding.
        let hide_chevron = cx.props.hide_chevrons && cx.props.icons.is_some();
        let chevron = if hide_chevron { 0. } else { 14. + 8. };
        let image = cx.props.icons.map_or(0., |icons| icons.side + 8.);
        let heat = if heat.is_some() { 20. + 8. + 6. } else { 0. };
        let around = heading_room(cx.props.width) - chevron - image - heat - 2. * 8. - 1.;
        let new_width = new.map(|_| counts_width + 8.);
        let mut room = around - name - new_width.unwrap_or(0.);
        let marker = |hidden: usize| {
            2. * MORE_PAD
                + text_width(
                    window,
                    &format!("+{hidden}"),
                    style::ty::CAPTION.mono(),
                    FontWeight::NORMAL,
                )
        };
        let caption = |text: &str| text_width(window, text, style::ty::CAPTION, FontWeight::NORMAL);
        let summary = folded_summary(
            &project.attention,
            &agents,
            project.terminals(),
            project.empty,
            |text| caption(text) + marker(required.len()) <= room,
        );
        let summary = summary.map(|summary| {
            let width = match &summary {
                HeadingSummary::NeedsYou(n) => wait_pill_width(window, &needs_text(*n)),
                HeadingSummary::Text(text, _) => caption(text),
            };
            (summary, width)
        });
        // However tight it is, a little of the name shows, and the count
        // of the pips left out.
        let more = if required.is_empty() {
            0.
        } else {
            marker(required.len())
        };
        let (summary, keep_new) = make_room(summary, new_width, around - MIN_NAME - more);
        if let Some(width) = new_width.filter(|_| !keep_new) {
            room += width;
            new = None;
        }
        let (summary, summary_width) = summary.unzip();
        let summary_width = summary_width.unwrap_or(0.);
        // What the totals leave in place at the end, as wide as it is.
        let keeps = match (&summary, heat > 0.) {
            (Some(HeadingSummary::NeedsYou(_)), _) | (_, true) => Some(summary_width + heat),
            _ => None,
        };
        // Totals that replace the summary never cover a pip.
        let end = match totals {
            Some(_) if keeps.is_none() => summary_width.max(counts_width + branch),
            _ => summary_width,
        };
        let shown = fit_pips(&required, room - end, marker);
        let hidden = shown.iter().filter(|s| !**s).count();
        let pips_width = {
            let n = shown.len() - hidden;
            let more = if hidden > 0 {
                marker(hidden) + PIP_GAP
            } else {
                0.
            };
            n as f32 * (PIP + PIP_GAP) + more
        };
        let place = place_totals(counts_width, room + heat - pips_width - branch, keeps);
        let mut shown = shown.into_iter();
        let agent_pips: Vec<_> = agents
            .iter()
            .filter(|_| shown.next() == Some(true))
            .map(|a| pip(a, cx))
            .collect();
        let terminal_pips: Vec<_> = terminals
            .into_iter()
            .filter(|_| shown.next() == Some(true))
            .filter_map(|l| terminal_pip(l, cx))
            .collect();
        let pips = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(PIP_GAP))
            .children(agent_pips)
            .children(terminal_pips)
            .children((hidden > 0).then(|| more_pips(project, hidden, cx)));
        (pips, summary, place)
    });
    // Unfolded, nothing else is at the end.
    let (pips, summary, place) = match folded_content {
        Some((pips, summary, place)) => (Some(pips), summary, place),
        None => (None, None, place_totals(counts_width, 0., None)),
    };
    let group = SharedString::from(format!("project-heading-{}", project.group.id.0));
    let github_open = cx.props.github_open == Some(&project.group.id);
    let totals = totals.zip(place);
    let gives_way = totals.is_some_and(|(_, place)| place.over_summary);
    let totals = totals.map(|(counts, place)| {
        let button = counts.element(&project.group.id, cx);
        // Shown while its popover is open, wherever the pointer is.
        let button = match github_open {
            true => button,
            false => Hover::revealed(button, &group),
        };
        button
            .absolute()
            .top(style::r(6.))
            .right(style::r(8. + branch - COUNTS_REACH + place.from_end))
    });
    let new = new.map(|counts| {
        counts
            .element(&project.group.id, cx)
            .mx(style::r(-COUNTS_REACH))
    });
    let after_heat = heat.is_some();
    let summary = summary.map(|summary| match summary {
        HeadingSummary::NeedsYou(n) => needs_pill(project, n, cx)
            .when(after_heat, |d| d.ml(style::r(6.)))
            .into_any_element(),
        HeadingSummary::Text(text, color) => div()
            .when(!after_heat, |d| d.ml_auto())
            .when(after_heat, |d| d.ml(style::r(6.)))
            .flex_none()
            .debug_selector({
                let id = project.group.id.0.clone();
                move || format!("summary-{id}")
            })
            .text_color(color)
            .when(gives_way && github_open, |d| d.invisible())
            .when(gives_way, |d| {
                d.group_hover(group.clone(), |s| s.invisible())
            })
            .child(
                div()
                    .child(SharedString::from(text))
                    .beside(style::ty::CAPTION, style::ty::UI),
            )
            .into_any_element(),
    });
    let on_toggle = cx.on_event.clone();
    let toggle = project.group.id.clone();
    let on_select = cx.on_event.clone();
    let select = project.group.id.clone();
    let drag = ProjectDrag {
        project: project.group.id.clone(),
        name: SharedString::from(project.group.name.clone()),
    };
    let bare = project.bare();
    let chevron = if folded {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };
    let editing = cx
        .props
        .renaming
        .filter(|(id, _)| *id == project.group.id)
        .map(|(_, editor)| editor.clone());
    let tip = heading_tip(project);
    let heading_id = project.group.id.0.clone();
    let mut frame = heading_frame()
        .relative()
        .group(group.clone())
        .child(Hover::probe(group.clone()))
        .id(SharedString::from(format!(
            "project-{}",
            project.group.id.0
        )))
        .debug_selector({
            let id = heading_id.clone();
            move || format!("project-{id}")
        })
        .children(crate::dev_control::maybe_target(|| {
            format!("project-heading-{heading_id}")
        }))
        .children(reveal_project_mark(&project.group.id, cx))
        .rounded(style::radius::R6)
        .when(editing.is_none(), |d| {
            d.cursor_pointer()
                // Hovered, it makes room for its button.
                .hover(move |s| {
                    let s = s.bg(style::hover());
                    if git {
                        s.pr(style::r(8. + BRANCH_ROOM))
                    } else {
                        s
                    }
                })
                // A click goes to the project; a double click folds or unfolds it,
                // the project having been gone to by its first click.
                .on_click(move |event: &ClickEvent, window, cx| {
                    let event = if event.click_count() >= 2 {
                        SidebarEvent::FlipProject(select.clone())
                    } else {
                        SidebarEvent::SelectProject(select.clone())
                    };
                    on_select(event, window, cx)
                })
                .on_drag(drag, |drag, _, _, cx| {
                    cx.new(|_| DragChip(drag.name.clone()))
                })
        })
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_mouse_down(MouseButton::Right, project_menu_opener(project, cx))
        .map(|d| {
            let image =
                (cx.props.icons).map(|icons| project_icon(project.group, icons, inactive, window));
            // A single click on it folds the project.
            let folds = |d: Div| {
                let id = format!("fold-{}", project.group.id.0);
                d.id(SharedString::from(id.clone()))
                    .children(crate::dev_control::maybe_target(|| id.clone()))
                    .debug_selector(move || id)
                    .on_click(move |_: &ClickEvent, window, cx| {
                        // With nothing to fold, it leaves the click to the
                        // heading.
                        if bare {
                            return;
                        }
                        cx.stop_propagation();
                        on_toggle(SidebarEvent::ToggleFold(toggle.clone()), window, cx)
                    })
            };
            if let Some(icons) = cx.props.icons.filter(|_| cx.props.hide_chevrons) {
                // As far from the highlight's side as from its top, and
                // over the line its cards hang from.
                return d
                    .mx(style::r(-3.))
                    .pl(style::r((32. - icons.side) / 2.))
                    .pr(style::r(11.))
                    .children(image.map(folds));
            }
            let chevron = tic(icon(chevron, style::icon::I10).text_color(style::faint()))
                .when(bare, |c| c.invisible())
                .size(style::r(20.))
                .mx(style::r(-3.))
                .rounded(style::radius::R6)
                .hover(|s| s.bg(style::stripe()));
            d.child(folds(chevron)).children(image)
        });
    if git && editing.is_none() {
        let id = SharedString::from(format!("open-branch-{}", project.group.id.0));
        let on_open = cx.on_event.clone();
        let project = project.group.id.clone();
        let button = row_button(id.clone(), Icon::Plus, "Open branch or PR…")
            .debug_selector(move || id.to_string())
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_open(SidebarEvent::OpenBranch(project.clone()), window, cx)
            });
        frame = frame.child(
            Hover::revealed(
                div().absolute().top(style::r(7.)).right(style::r(4.)),
                &group,
            )
            .child(button),
        );
    }
    frame = match editing {
        Some(editor) => frame.child(heading_editor(editor, cx)),
        None => frame
            // Gives way to pips that need the user, which always show.
            .child(heading_name(&project.group.name, color, weight).flex_shrink_1())
            .children(pips)
            .children(new)
            .children(heat)
            .children(summary)
            .children(totals),
    };
    frame
}

/// A right click on a project's heading: its menu, at the pointer. The
/// menu disables what needs chasmd while it is away.
pub(super) fn project_menu_opener(
    project: &FocusProject,
    cx: &Ctx,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let on_menu = cx.on_event.clone();
    let id = project.group.id.clone();
    move |event, window, cx| {
        cx.stop_propagation();
        let target = menu::MenuTarget::Project(id.clone());
        on_menu(SidebarEvent::OpenMenu(target, event.position), window, cx)
    }
}

/// What the way out of focus mode says.
const ALL_PROJECTS: &str = "All projects";

/// The one project's heading in focus mode: the accent target where the
/// chevron goes, as it doesn't fold; then what waits on the user in the
/// other projects, and a way back to all of them.
pub(super) fn focused_heading(
    focus: &FocusModel,
    project: &FocusProject,
    cx: &Ctx,
    window: &Window,
) -> Stateful<Div> {
    let waiting: usize = focus.waiting_elsewhere.iter().map(|w| w.agents.len()).sum();
    let counts = GithubCounts::of(project.group.github.as_ref());
    // Shaped as one line, as the name shows.
    let one_line = project.group.name.replace(['\n', '\r'], " ");
    let name = text_width(window, &one_line, style::ty::UI, FontWeight::SEMIBOLD);
    let waiting_text = format!("{waiting} elsewhere");
    let parts = Focused {
        name,
        counts: counts.map(|c| {
            let width =
                c.width(|text, weight| text_width(window, text, style::ty::CAPTION, weight));
            (width + 8., matches!(c, GithubCounts::New { .. }))
        }),
        waiting: (waiting > 0).then(|| {
            let pill = |text: &str| wait_pill_width(window, text) + 8.;
            (pill(&waiting_text), pill(&waiting.to_string()))
        }),
    };
    // Less the target, the icon, the way back and their gaps, and a pixel
    // spare for rounding.
    let back = 16. + text_width(window, ALL_PROJECTS, style::ty::CAPTION, FontWeight::NORMAL);
    let image = cx.props.icons.map_or(0., |icons| icons.side + 8.);
    let room = heading_room(cx.props.width) - 14. - 8. - image - back - 8. - 1.;
    let fit = fit_focused(&parts, room);
    let elsewhere = (waiting > 0).then(|| {
        let on_open = cx.on_event.clone();
        let target = project.group.id.clone();
        wait_pill(
            SharedString::from(format!("elsewhere-{}", project.group.id.0)),
            match fit.brief {
                true => waiting.to_string(),
                false => waiting_text,
            },
        )
        .debug_selector(|| "elsewhere".into())
        .tooltip_beside(|_, cx| crate::tooltip::text("Agents waiting on you in other projects", cx))
        .on_click(move |event: &ClickEvent, window, cx| {
            let target = menu::MenuTarget::Elsewhere(target.clone());
            on_open(
                SidebarEvent::OpenMenu(target, chasm_ui::menu::press_position(event)),
                window,
                cx,
            )
        })
    });
    let on_all = cx.on_event.clone();
    let all = div()
        .id("all-projects")
        .debug_selector(|| "all-projects".into())
        .children(crate::dev_control::maybe_target(|| "all-projects"))
        .flex_none()
        .when(waiting == 0, |d| d.ml_auto())
        .h(style::height::H22)
        .px(style::space::S8)
        .flex()
        .items_center()
        .rounded(style::radius::R11)
        .cursor_pointer()
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .tooltip_beside(|_, cx| {
            crate::tooltip::command("Show every project", crate::prefix::Cmd::ToggleFocus, cx)
        })
        .on_click(move |_: &ClickEvent, window, cx| {
            on_all(SidebarEvent::ShowAllProjects, window, cx)
        })
        .child(ALL_PROJECTS);
    let editing = cx
        .props
        .renaming
        .filter(|(id, _)| *id == project.group.id)
        .map(|(_, editor)| editor.clone());
    let tip = heading_tip(project);
    let heading_id = project.group.id.0.clone();
    let group = SharedString::from(format!("project-heading-{}", project.group.id.0));
    let frame = heading_frame()
        .relative()
        .group(group.clone())
        .child(Hover::probe(group.clone()))
        .id(SharedString::from(format!(
            "project-{}",
            project.group.id.0
        )))
        .children(crate::dev_control::maybe_target(|| {
            format!("project-heading-{heading_id}")
        }))
        .children(reveal_project_mark(&project.group.id, cx))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_mouse_down(MouseButton::Right, project_menu_opener(project, cx))
        .child(tic(
            icon(Icon::Target, style::icon::I13).text_color(style::accent())
        ))
        .children((cx.props.icons).map(|icons| project_icon(project.group, icons, false, window)));
    let counts = counts.filter(|_| fit.counts).map(|counts| {
        let button = counts.element(&project.group.id, cx);
        let open = cx.props.github_open == Some(&project.group.id);
        match counts {
            GithubCounts::New { .. } => button.mx(style::r(-COUNTS_REACH)),
            // Over the room after the name, which they fit: the end holds
            // buttons.
            GithubCounts::Open { .. } => {
                let button = match open {
                    true => button,
                    false => Hover::revealed(button, &group),
                };
                button
                    .absolute()
                    .top(style::r(6.))
                    .left(style::r(6. + 14. + 8. + image + name + 8. - COUNTS_REACH))
            }
        }
    });
    match editing {
        Some(editor) => frame.child(heading_editor(editor, cx)),
        None => frame
            .child(
                heading_name(&project.group.name, style::text(), FontWeight::SEMIBOLD)
                    .debug_selector(|| "focused-name".into())
                    .flex_shrink_1()
                    .min_w_0()
                    .max_w_full(),
            )
            .children(counts)
            .children(elsewhere)
            .child(all),
    }
}

/// What a folded heading's pips leave out: "+N", which unfolds the
/// project as the heading does.
pub(super) fn more_pips(project: &FocusProject, hidden: usize, cx: &Ctx) -> Stateful<Div> {
    let on_unfold = cx.on_event.clone();
    let unfold = project.group.id.clone();
    let tip = SharedString::from(format!(
        "{hidden} more; unfold {} to see them",
        project.group.name
    ));
    div()
        .id(SharedString::from(format!(
            "more-pips-{}",
            project.group.id.0
        )))
        .flex_none()
        .h(style::r(PIP))
        .px(style::r(MORE_PAD))
        .flex()
        .items_center()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_unfold(SidebarEvent::ToggleFold(unfold.clone()), window, cx)
        })
        .child(SharedString::from(format!("+{hidden}")))
}

pub(crate) fn needs_text(n: usize) -> String {
    format!("{n} need{} you", if n == 1 { "s" } else { "" })
}

/// An agent of a folded project, which opens it.
pub(super) fn pip(agent: &AgentRow, cx: &Ctx) -> Stateful<Div> {
    let (glyph, color) = agent_glyph(Some(agent));
    let selected = cx.props.selected == Some(Selection::Agent(agent.id));
    let on_select = cx.on_event.clone();
    let id = agent.id;
    // Its turn's times as of the hover.
    let row = agent.clone();
    let tip = move || match super::clock::words(&row, super::now_ms()) {
        Some(words) => format!("{} · {words}", row.title),
        None => row.title.clone(),
    };
    div()
        .id(SharedString::from(format!("pip-{id}")))
        .flex_none()
        .size(style::r(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_select(SidebarEvent::Select(Selection::Agent(id)), window, cx)
        })
        .child(status_icon(glyph, style::icon::I14, color))
}

/// A line of terminals of a folded project, which opens it.
pub(super) fn terminal_pip(line: &Line, cx: &Ctx) -> Option<Stateful<Div>> {
    let selection = line.selection();
    let selected = cx.props.selected.is_some_and(|s| line.shows(s));
    let on_select = cx.on_event.clone();
    let (key, name) = match &line.kind {
        LineKind::Window(w) => (format!("w{}", w.id), w.name.clone()),
        LineKind::Shell(s) => (format!("t{}", s.id), s.name().to_owned()),
        LineKind::Agent(_) => return None,
    };
    let tip = SharedString::from(name);
    let pip = div()
        .id(SharedString::from(format!("tpip-{key}")))
        .flex_none()
        .size(style::r(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_select(SidebarEvent::Select(selection), window, cx)
        })
        .child(icon(Icon::Terminal, style::icon::I12).text_color(style::muted()));
    Some(pip)
}

/// A folded project's "needs you" count, a button: it opens the one
/// agent waiting, or lists those waiting when there are several.
pub(super) fn needs_pill(project: &FocusProject, n: usize, cx: &Ctx) -> Stateful<Div> {
    let waiting: Vec<SessionId> = project.waiting().iter().map(|a| a.id).collect();
    let target = project.group.id.clone();
    let on_open = cx.on_event.clone();
    wait_pill(
        SharedString::from(format!("needs-{}", project.group.id.0)),
        needs_text(n),
    )
    .debug_selector({
        let id = project.group.id.0.clone();
        move || format!("needs-{id}")
    })
    .tooltip_beside(|_, cx| crate::tooltip::text("Show the agents waiting on you", cx))
    .on_click(move |event: &ClickEvent, window, cx| {
        // The heading under it folds and unfolds.
        cx.stop_propagation();
        let event = match waiting.as_slice() {
            [] => return,
            [one] => SidebarEvent::Select(Selection::Agent(*one)),
            _ => SidebarEvent::OpenMenu(
                menu::MenuTarget::NeedsYou(target.clone()),
                chasm_ui::menu::press_position(event),
            ),
        };
        on_open(event, window, cx)
    })
}

/// The width of a [`wait_pill`] that says `text`.
fn wait_pill_width(window: &Window, text: &str) -> f32 {
    // Its sides, glyph and gap.
    7. + 11. + 5. + 8. + text_width(window, text, style::ty::CAPTION, FontWeight::SEMIBOLD)
}

/// A count of agents waiting on the user, a button at a heading's end.
pub(super) fn wait_pill(id: SharedString, text: String) -> Stateful<Div> {
    div()
        .id(id)
        .ml_auto()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(5.))
        .h(style::r(20.))
        .pl(style::r(7.))
        .pr(style::r(8.))
        .rounded(style::radius::R10)
        .bg(style::alpha(style::wait(), 0.14))
        .hover(|s| s.bg(style::alpha(style::wait(), 0.24)))
        .cursor_pointer()
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::wait())
        .child(icon(Icon::StatusApproval, style::icon::I11).text_color(style::wait()))
        .child(SharedString::from(text))
}

/// The line under a project's cards that shows or hides its quiet
/// worktrees. Closed, it says how many of them have uncommitted changes.
pub(super) fn quiet_toggle(project: &FocusProject, cx: &Ctx) -> Option<Stateful<Div>> {
    if project.quiet == 0 {
        return None;
    }
    let mut label = crate::fmt::plural(project.quiet, "quiet worktree", "quiet worktrees");
    if project.quiet_uncommitted > 0 && !project.quiet_open {
        label += &format!(" · {} uncommitted", project.quiet_uncommitted);
    }
    let on_toggle = cx.on_event.clone();
    let toggle = project.group.id.clone();
    let chevron = if project.quiet_open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    Some(
        fold_line(
            SharedString::from(format!("quiet-{}", project.group.id.0)),
            chevron,
        )
        // Six from the card above, with the body's gap.
        .mt(style::r(2.))
        .debug_selector({
            let id = project.group.id.0.clone();
            move || format!("quiet-{id}")
        })
        .relative()
        .children(crate::dev_control::maybe_target(|| {
            format!("quiet-{}", project.group.id.0)
        }))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(SidebarEvent::ToggleQuiet(toggle.clone()), window, cx)
        })
        .child(SharedString::from(label)),
    )
}

/// A disclosure line: `chevron`, then what it shows or hides.
pub(super) fn fold_line(id: SharedString, chevron: Icon) -> Stateful<Div> {
    let group = SharedString::from(format!("{id}-fold"));
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(10.))
        .h(style::r(24.))
        .px(style::r(8.))
        .rounded(style::radius::R6)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .child(
            icon(chevron, style::icon::I10)
                .text_color(style::faint())
                .group_hover(group, |s| s.text_color(style::text())),
        )
}

/// The line over the channel's snoozed sessions, which shows or hides
/// them.
pub(super) fn snoozed_heading(focus: &FocusModel, cx: &Ctx) -> Stateful<Div> {
    let open = focus.snoozed_open;
    let on_toggle = cx.on_event.clone();
    fold_line(
        "snoozed".into(),
        if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
    )
    .mt(style::r(6.))
    .on_click(move |_: &ClickEvent, window, cx| on_toggle(SidebarEvent::ToggleSnoozed, window, cx))
    .child("Snoozed")
    .child(
        div()
            .child(SharedString::from(focus.snoozed.len().to_string()))
            .beside(style::ty::CAPTION.mono(), style::ty::CAPTION),
    )
}

/// When snoozed `row` wakes, briefly for its row and in words with its last
/// activity for its hover.
fn snooze_words(row: &AgentRow, now: &chrono::DateTime<chrono::Local>) -> (String, String) {
    let now_ms = now.timestamp_millis();
    let (until, tip) = match &row.disposition {
        Some(Disposition::Snoozed { until, .. }) => (
            match until {
                SnoozeUntil::Deadline { at_ms } => wakes_in(*at_ms, now_ms),
                SnoozeUntil::UntilNeeded {} => "until needed".to_owned(),
                SnoozeUntil::UntilWoken {} => "until woken".to_owned(),
            },
            menu::snoozed_until(until, now),
        ),
        _ => ("until needed".to_owned(), "Snoozed".to_owned()),
    };
    match clock::activity(row, now_ms) {
        Some(activity) => (until, format!("{tip} · {activity}")),
        None => (until, tip),
    }
}

/// What snoozed `row` starts with: an ordinary row's spinner while one would
/// turn there, else the alarm clock, whatever its state.
fn snoozed_mark(row: &AgentRow) -> (Icon, gpui::Rems, Rgba) {
    match agent_glyph(Some(row)) {
        (Icon::StatusRunning, color) => (Icon::StatusRunning, style::icon::I14, color),
        _ => (Icon::Alarm, style::icon::I13, style::accent()),
    }
}

/// A snoozed session, under the list: a click opens it, its buttons wake
/// it or open its menu.
pub(super) fn snoozed_row(focus: &FocusModel, row: &AgentRow, cx: &Ctx) -> Stateful<Div> {
    // The clock the short wake times read, so the two agree.
    let now = chrono::TimeZone::timestamp_millis_opt(&chrono::Local, cx.now_ms)
        .single()
        .unwrap_or_else(local_now);
    let selected = cx.props.selected == Some(Selection::Agent(row.id));
    let id = row.id;
    let on_select = cx.on_event.clone();
    let on_wake = cx.on_event.clone();
    let (until, tip) = snooze_words(row, &now);
    let tip = SharedString::from(tip);
    let (mark, mark_size, mark_color) = snoozed_mark(row);
    let group_name = SharedString::from(format!("zz-{id}"));
    let actions = cx.props.lists_current.then(|| {
        let wake = row_button(SharedString::from(format!("wake-{id}")), Icon::Undo, "Wake")
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_wake(SidebarEvent::Act(id, FocusOp::Wake), window, cx)
            });
        row_actions(&group_name, selected, style::r(-4.))
            .child(wake)
            .child(menu_button(id, cx))
    });
    // The hover strip covers the row's end; what it covers hides.
    let covered = |d: Div| {
        d.when(cx.props.lists_current, |d| {
            d.group_hover(group_name.clone(), |s| s.invisible())
        })
    };
    let stop = row.stop.as_ref().map(|s| {
        let (label, color) = menu::stop_tag(s);
        covered(time_label(label.to_owned(), color, style::ty::UI))
    });
    // Without a hover of its own, as the row's tells it.
    let time = clock::slot(row, cx.now_ms).map(|slot| {
        covered(div().flex_none().child(time_slot(
            SharedString::from(format!("time-{id}")),
            clock::Slot { tip: None, ..slot },
        )))
    });
    let branch = row
        .worktree
        .as_ref()
        .and_then(|w| worktree_label(focus, w))
        .unwrap_or_else(|| tilde(&row.cwd));
    let l2 = div()
        .flex()
        .items_center()
        .gap(style::r(7.))
        .h(style::r(16.))
        .pl(style::r(40.))
        .min_w_0()
        .text_color(style::muted())
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(SharedString::from(branch))
                .ty(style::ty::CAPTION.mono()),
        )
        .child(div().flex_1())
        .child(time_label(until, style::faint(), style::ty::CAPTION.mono()))
        .child(harness_mark(row.harness, selected));
    let frame = div()
        .id(SharedString::from(format!("snoozed-{id}")))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(1.))
        .pl(style::r(6.))
        .pr(style::r(8.))
        .pt(style::r(4.))
        .pb(style::r(5.))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
        // On the row, as its buttons cover the time on hover.
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx));
    on_right_click(frame, id, cx)
        .group(group_name.clone())
        .child(Hover::probe(group_name.clone()))
        .on_click(move |event: &ClickEvent, window, cx| {
            on_select(clicked(Selection::Agent(id), event, cx), window, cx)
        })
        .child(
            l1().h(style::r(18.))
                .child(shortcut(None, selected, style::ty::UI))
                .child(tic(status_icon(mark, mark_size, mark_color)))
                .child(title(row.title.clone()).text_color(style::text()))
                .children(stop)
                .children(time)
                .children(actions),
        )
        .child(l2)
        .children(reveal_mark(|s| s == Selection::Agent(id), cx))
}

/// The branch of `worktree`, listed or not.
pub(super) fn worktree_label(focus: &FocusModel, worktree: &WorktreeRef) -> Option<String> {
    focus
        .projects
        .iter()
        .find(|p| p.group.id == worktree.project)?
        .group
        .worktrees
        .iter()
        .find(|w| w.path == worktree.path)
        .map(|w| w.label.clone())
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{SessionStatus, TurnClock};

    use super::*;
    use crate::sidebar::menu::tests::row;

    const HOUR: i64 = 3_600_000;

    fn snoozed(row: AgentRow, until: SnoozeUntil, since_ms: i64) -> AgentRow {
        AgentRow {
            disposition: Some(Disposition::Snoozed { until, since_ms }),
            ..row
        }
    }

    #[test]
    fn a_snoozed_row_keeps_its_age_and_says_how_the_snooze_ends() {
        let now = local_now();
        let now_ms = now.timestamp_millis();
        let mut idle = row(SessionStatus::Idle {});
        idle.last_activity_ms = now_ms - 50 * HOUR;
        let deadline = SnoozeUntil::Deadline {
            at_ms: now_ms + 3 * HOUR,
        };
        for (until, brief) in [
            (deadline, "wakes in 3h"),
            (SnoozeUntil::UntilNeeded {}, "until needed"),
            (SnoozeUntil::UntilWoken {}, "until woken"),
        ] {
            // Snoozed a minute ago, which is no activity.
            let row = snoozed(idle.clone(), until, now_ms - 60_000);
            let slot = clock::slot(&row, now_ms);
            assert_eq!(slot.as_ref().unwrap().text, "2d");
            assert_eq!(slot, clock::slot(&idle, now_ms));
            let words = format!("{} · last active 2d ago", menu::snoozed_until(&until, &now));
            assert_eq!(snooze_words(&row, &now), (brief.to_owned(), words));
        }
    }

    #[test]
    fn an_agent_at_work_while_snoozed_shows_its_turns_clock() {
        let now = local_now();
        let now_ms = now.timestamp_millis();
        let mut working = row(SessionStatus::Working {});
        working.clock = Some(TurnClock::Working {
            since_ms: now_ms - 4 * 60_000,
            prior_ms: 0,
        });
        let row = snoozed(working.clone(), SnoozeUntil::UntilWoken {}, now_ms);
        assert_eq!(clock::slot(&row, now_ms), clock::slot(&working, now_ms));
        assert_eq!(
            snooze_words(&row, &now).1,
            "Snoozed until you wake it · working for 4m"
        );
    }

    #[test]
    fn a_snoozed_row_spins_at_work_and_keeps_its_alarm_otherwise() {
        use chasm_protocol::{AttentionRank, EffectiveAttention};

        let mark = |row: AgentRow| {
            let (glyph, _, color) = snoozed_mark(&snoozed(row, SnoozeUntil::UntilWoken {}, 1));
            (glyph, color)
        };
        let working = row(SessionStatus::Working {});
        let spinner = agent_glyph(Some(&working));
        assert_eq!(spinner.0, Icon::StatusRunning);
        assert_eq!(mark(working), spinner);

        let alarm = (Icon::Alarm, style::accent());
        let idle = row(SessionStatus::Idle {});
        assert_eq!(mark(idle.clone()), alarm);
        assert_eq!(mark(row(SessionStatus::Blocked {})), alarm);
        for reason in [
            AttentionReason::Question {},
            AttentionReason::TurnCompleted {},
        ] {
            let effective = Some(EffectiveAttention {
                rank: AttentionRank::NeedsYou,
                reason,
                cause_id: "cause".into(),
                cause_ms: 1,
            });
            assert_eq!(
                mark(AgentRow {
                    effective,
                    ..idle.clone()
                }),
                alarm
            );
        }
        let failed = AgentRow {
            last_turn_failed: true,
            ..idle.clone()
        };
        assert_eq!(mark(failed), alarm);
        // A command left running reads as idle on an ordinary row too.
        let command = AgentRow {
            background: Some("pnpm dev".into()),
            ..idle
        };
        assert_eq!(mark(command), alarm);
    }
}
