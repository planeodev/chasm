//! A native subagent's cards in the lead's transcript: the handoff at its
//! launch item, one line that says to whom the work went and where it is,
//! and the report where a background subagent ended, which says what came
//! back. Both open the agent in the pane; its own transcript shows there,
//! never inline. A fact the harness doesn't give is left out, not guessed.

use std::hash::Hash;

use chasm_model::{FileStat, Item, ItemBody, MoreFiles, SubagentOutcome, SubagentPhase};
use chasm_protocol::TimelineRow;
use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnimationExt as _, AnyElement, Context, Div, ElementId, FontWeight, SharedString, div,
    prelude::*,
};

use super::ChatView;
use super::model::RowKey;
use super::output::{Output, whole_text};
use super::ui;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::subagents::{self, Subagent};

/// The most of a report its gist shows, in bytes.
const GIST_MAX: usize = 280;

/// What a handoff card says of its subagent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Handoff {
    /// Its model as people say it, else "Agent".
    pub name: String,
    pub title: String,
    /// Its kind of agent, where one other than the default is known.
    pub kind: Option<String>,
    pub phase: SubagentPhase,
    /// When it started, while it works, for a clock that counts up.
    pub since_ms: Option<i64>,
    /// How long it worked, once ended, where known.
    pub took: Option<String>,
}

impl Handoff {
    pub(crate) fn of(agent: &Subagent) -> Self {
        let live = agent.is_live();
        Self {
            name: agent.name(),
            title: agent.title.clone(),
            kind: agent.kind(),
            phase: agent.phase,
            since_ms: agent.started_ms.filter(|_| live),
            took: (!live).then(|| agent.elapsed_text(0)).flatten(),
        }
    }
}

/// What a report card says of how a subagent ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Report {
    pub outcome: SubagentOutcome,
    /// "Sonnet 5.5 reported back", "Sonnet 5.5 failed".
    pub head: String,
    pub title: String,
    /// Lines its edits added and removed, where files are known.
    pub lines: Option<(u32, u32)>,
    /// How long it worked: "6m 12s", or "after 6m 12s" for one that
    /// didn't finish.
    pub took: Option<String>,
    /// The first of what it reported.
    pub gist: Option<String>,
    /// There is more to read than the gist.
    pub more: bool,
    /// For one that didn't finish: how far it got and what it leaves.
    pub left: Option<String>,
    pub files: Vec<FileStat>,
    pub more_files: Option<MoreFiles>,
}

impl Report {
    /// Report item `item`, whose text the row cut where `cut`, with what
    /// else is known of its subagent.
    pub(crate) fn of(item: &Item, cut: bool, agent: Option<&Subagent>) -> Option<Self> {
        let ItemBody::SubagentReport {
            title,
            model,
            outcome,
            text,
            stats,
            ..
        } = &item.body
        else {
            return None;
        };
        let name = match agent {
            Some(agent) => agent.name(),
            None => subagents::display_name(model.as_deref()),
        };
        let outcome = *outcome;
        let head = match outcome {
            SubagentOutcome::Finished => format!("{name} reported back"),
            SubagentOutcome::Failed => format!("{name} failed"),
            SubagentOutcome::Stopped => format!("{name} was stopped"),
        };
        let took = (agent.and_then(|a| a.elapsed_ms(0)))
            .or(stats.duration_ms)
            .map(|ms| crate::fmt::duration(ms.max(0) / 1000))
            .map(|d| match outcome {
                SubagentOutcome::Finished => d,
                _ => format!("after {d}"),
            });
        let text = text.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let (gist, more) = match text.map(gist) {
            Some((gist, whole)) => (Some(gist), cut || !whole),
            None => (None, cut),
        };
        let steps = (agent.and_then(Subagent::step_count)).or_else(|| stats.step_count());
        let left = (outcome != SubagentOutcome::Finished)
            .then(|| left_behind(steps, stats.file_count()))
            .flatten();
        let title = match title.trim() {
            "" => agent.map(|a| a.title.clone()).unwrap_or_default(),
            title => title.to_owned(),
        };
        Some(Self {
            outcome,
            head,
            title,
            lines: stats.lines(),
            took,
            gist,
            more,
            left,
            files: stats.files.clone(),
            more_files: stats.more_files,
        })
    }
}

/// How far a subagent that didn't finish got, by `steps` and the files it
/// had changed, where either is known.
fn left_behind(steps: Option<u32>, files: Option<u32>) -> Option<String> {
    let steps = steps
        .filter(|n| *n > 0)
        .map(|n| crate::fmt::plural(n as usize, "step", "steps"));
    let files = files.map(|n| crate::fmt::plural(n as usize, "file", "files"));
    Some(match (steps, files) {
        (Some(steps), Some(files)) => {
            format!("It was {steps} in and had edited {files}.")
        }
        (Some(steps), None) => format!("It was {steps} in."),
        (None, Some(files)) => format!("It had edited {files}."),
        (None, None) => return None,
    })
}

/// The gist of report `text`: its first paragraph that isn't a heading,
/// with the list it leads into when it ends in a colon, as plain text,
/// cut to [`GIST_MAX`]; and whether that is all it says. A list in it
/// loses its shape, so a gist with one is never all.
pub(crate) fn gist(text: &str) -> (String, bool) {
    let text = text.replace("\r\n", "\n");
    let mut paragraphs = text
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .peekable();
    let mut skipped = false;
    while paragraphs.next_if(|p| is_heading(p)).is_some() {
        skipped = true;
    }
    let (flat, whole) = match paragraphs.next() {
        Some(first) => {
            // A list may follow its lead-in on the next line.
            let (lead, list) = match first.split_once("\n") {
                Some((lead, rest))
                    if lead.trim_end().ends_with(':')
                        && rest.lines().next().is_some_and(is_item) =>
                {
                    (lead, Some(rest))
                }
                _ => (first, None),
            };
            let mut flat = plain(lead);
            let mut lists = list.into_iter().collect::<Vec<_>>();
            if list.is_none() && flat.ends_with(':') {
                // A loose list's items are paragraphs of their own.
                while let Some(list) = paragraphs.next_if(|p| is_list(p)) {
                    lists.push(list);
                }
            }
            let items = lists
                .iter()
                .flat_map(|list| items(list))
                .collect::<Vec<_>>();
            if !items.is_empty() {
                flat = format!("{flat} {}", join_items(&items));
            }
            (flat, lists.is_empty() && paragraphs.next().is_none())
        }
        None => (plain(&text), true),
    };
    if flat.len() <= GIST_MAX {
        return (flat, !skipped && whole);
    }
    let end = flat.floor_char_boundary(GIST_MAX);
    let end = flat[..end].rfind(char::is_whitespace).unwrap_or(end);
    (format!("{}…", flat[..end].trim_end()), false)
}

/// A paragraph that only heads what follows: a heading, a rule or a
/// fence.
fn is_heading(p: &str) -> bool {
    let first = p.lines().next().unwrap_or_default().trim_start();
    !p.contains('\n')
        && (first.starts_with('#')
            || first.starts_with("```")
            || first.chars().all(|c| matches!(c, '-' | '*' | '_' | ' ')))
}

/// What follows the list marker `line` opens with, after an indent of
/// at most one space: `- `, `* `, `+ `, `1. `, `1) `.
fn after_marker(line: &str) -> Option<&str> {
    let line = line.strip_prefix(' ').unwrap_or(line);
    strip_bullet(line).or_else(|| {
        let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = line.len() - number.len();
        ((1..=9).contains(&digits))
            .then(|| number.strip_prefix(". ").or(number.strip_prefix(") ")))
            .flatten()
    })
}

/// What follows a `- `, `* ` or `+ ` that `line` opens with.
fn strip_bullet(line: &str) -> Option<&str> {
    match line.as_bytes() {
        [b'-' | b'*' | b'+', b' ', ..] => Some(&line[2..]),
        _ => None,
    }
}

/// A line that opens a list item, not a rule such as `* * *`.
fn is_item(line: &str) -> bool {
    after_marker(line).is_some() && !is_heading(line)
}

/// A paragraph that is a list: its first line opens an item.
fn is_list(p: &str) -> bool {
    p.lines().next().is_some_and(is_item)
}

/// The items of list paragraph `list`, without their markers. An
/// indented line goes on with the item above it, without the bullet of
/// an item nested in it.
fn items(list: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        if let Some(item) = after_marker(line) {
            items.push(item.trim().to_owned());
            continue;
        }
        let line = line.trim();
        let line = strip_bullet(line).unwrap_or(line);
        match items.last_mut() {
            Some(item) => {
                item.push(' ');
                item.push_str(line);
            }
            None => items.push(line.to_owned()),
        }
    }
    items
}

/// `items` as one line of plain text: a sentence followed by the next, a
/// phrase by a semicolon.
fn join_items(items: &[String]) -> String {
    let mut out = String::new();
    for item in items.iter().map(|item| plain(item)) {
        if item.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(if out.ends_with(['.', '!', '?', ':', ';']) {
                " "
            } else {
                "; "
            });
        }
        out.push_str(&item);
    }
    out
}

/// Markdown `text` as one line of plain text: its lines joined, without
/// code marks, and without bold marks outside code.
fn plain(text: &str) -> String {
    let line = (text.lines().map(str::trim))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (line.split('`').enumerate())
        .map(|(i, part)| match i % 2 {
            0 => part.replace("**", ""),
            _ => part.to_owned(),
        })
        .collect()
}

impl ChatView {
    /// The handoff card of subagent launch `row` on row `key`, as row
    /// `ix`; where its subagent has no transcript to open, `open` shows
    /// what it sent back below it.
    pub(super) fn subagent_handoff(
        &mut self,
        key: &RowKey,
        row: &TimelineRow,
        open: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &row.item;
        let Some(agent) = self.launched_subagent(item, cx) else {
            return div().into_any_element();
        };
        let facts = Handoff::of(&agent);
        let opens = agent.task.clone().filter(|_| agent.openable);
        let selected = opens.is_some() && agent.task.as_ref() == self.subagent_open();
        // Without a pane to open, what it sent back opens below the card.
        let result =
            (agent.report_text.clone()).filter(|_| opens.is_none() && agent.report.is_none());
        let group = SharedString::from(format!("handoff-{}", item.id));
        let tail = handoff_tail(&group, &item.id, &facts, opens.is_some());
        let line = div()
            .id(ElementId::Name(format!("handoff-{}", item.id).into()))
            .debug_selector(|| "subagent-handoff".to_owned())
            .group(group.clone())
            .child(Hover::probe(group.clone()))
            .relative()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::height::H32)
            .px(style::space::S10)
            .border_1()
            .border_color(if selected {
                style::edge()
            } else {
                style::border()
            })
            .rounded(style::radius::R8)
            // Too narrow even for the phase and the clock, it cuts them at
            // its border rather than painting past it.
            .overflow_hidden()
            .when(selected, |d| d.bg(style::panel()))
            .whitespace_nowrap()
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(icon(Icon::Steer, style::icon::I13).text_color(style::faint()))
            // Where the line runs short, the title gives way first, then
            // the name, then the words, so the phase and the clock keep
            // inside the card.
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .gap(style::space::S4)
                    .child(super::rows::ellipsis("Handed to"))
                    .child(
                        super::rows::ellipsis(facts.name.clone())
                            .debug_selector(|| "subagent-handoff-name".to_owned())
                            // All of the name goes before the words do.
                            .flex_shrink(1000.)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::strong()),
                    ),
            )
            .child(ui::separator())
            .child(
                super::rows::ellipsis(facts.title.clone())
                    .flex_1()
                    .text_color(style::text2()),
            )
            .children(facts.kind.clone().map(ui::kind_chip))
            .child(phase_label(facts.phase))
            .children(tail)
            .when_some(target(opens.as_ref(), "subagent-handoff"), |d, t| {
                d.child(t)
            });
        let line = match (&opens, &result) {
            (Some(task), _) => {
                let task = task.clone();
                line.cursor_pointer()
                    .hover(|s| s.bg(style::panel()).border_color(style::edge()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.dragged(cx) {
                            this.open_subagent(task.clone(), cx)
                        }
                    }))
            }
            (None, Some(_)) => line
                .cursor_pointer()
                .hover(|s| s.bg(style::panel()))
                .on_click(cx.listener(super::rows::toggle(key))),
            (None, None) => line,
        };
        let shown = result.filter(|_| open).map(|text| {
            let body = self.markdown(item, &text, ix);
            div()
                .px(style::space::S12)
                .pt(style::space::S8)
                .pb(style::space::S4)
                .child(body)
        });
        div()
            .flex()
            .flex_col()
            .child(line)
            .children(shown)
            .into_any_element()
    }

    /// The card of subagent report `row` on row `key`, as row `ix`. Its
    /// text is the timeline's preview, cut where `row.text_total` says;
    /// read whole, it is fetched whole.
    pub(super) fn subagent_report(
        &mut self,
        row: &TimelineRow,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &row.item;
        let ItemBody::SubagentReport { task, text, .. } = &item.body else {
            return div().into_any_element();
        };
        let agent = self.find_subagent(task, cx);
        let Some(facts) = Report::of(item, row.text_total.is_some(), agent.as_ref()) else {
            return div().into_any_element();
        };
        let opens = agent.filter(|a| a.openable).and_then(|a| a.task);
        let expanded = facts.more && self.report_expanded(&item.id);
        let tone = match facts.outcome {
            SubagentOutcome::Finished => style::run(),
            SubagentOutcome::Failed => style::fail(),
            SubagentOutcome::Stopped => style::wait(),
        };
        let glyph = match facts.outcome {
            SubagentOutcome::Finished => Icon::ReportBack,
            SubagentOutcome::Failed => Icon::StatusFailed,
            SubagentOutcome::Stopped => Icon::StatusStopped,
        };
        let head = div()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::height::H32)
            .px(style::space::S10)
            .whitespace_nowrap()
            .bg(match facts.outcome {
                SubagentOutcome::Finished => style::panel(),
                SubagentOutcome::Failed => style::mix(style::fail(), 0.05, style::panel()),
                SubagentOutcome::Stopped => style::bg(),
            })
            .ty(style::ty::LABEL)
            .child(icon(glyph, style::icon::I13).text_color(tone))
            .child(
                super::rows::ellipsis(facts.head.clone())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong()),
            )
            .child(
                super::rows::ellipsis(facts.title.clone())
                    .flex_1()
                    .text_color(style::muted()),
            )
            .children(
                facts
                    .lines
                    .map(|lines| ui::change_counts(lines, style::space::S6, style::ty::LABEL)),
            )
            .children(facts.took.clone().map(|took| {
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child(SharedString::from(took))
                    .beside(style::ty::CAPTION, style::ty::LABEL)
            }));
        let body: Option<AnyElement> = if expanded {
            let total = row.text_total;
            let preview = text.as_deref().unwrap_or_default();
            let whole = match total {
                Some(total) => {
                    let full = whole_text(total);
                    // Read when first opened, and again when the report
                    // grows while open.
                    if self.outputs.get(&item.id, &full).is_none() {
                        self.load_output(item.id.clone(), full.clone(), cx);
                    }
                    self.outputs.get(&item.id, &full)
                }
                None => Some(Output::Loaded(preview)),
            };
            match whole {
                Some(Output::Loaded(whole)) => {
                    let whole = whole.to_owned();
                    Some(self.markdown(item, whole.trim(), ix))
                }
                Some(Output::Failed) => {
                    Some(note("Couldn't load the report", style::fail()).into_any_element())
                }
                _ => Some(note("Loading the report…", style::faint()).into_any_element()),
            }
        } else {
            // What it said and how far it got read as one paragraph.
            collapsed(facts.gist.as_deref(), facts.left.as_deref())
                .map(|line| paragraph(line).into_any_element())
        };
        let left = facts.left.clone().filter(|_| expanded).map(paragraph);
        let read = facts.more.then(|| {
            let id = item.id.clone();
            let total = row.text_total;
            link(
                format!("read-report-{}", item.id),
                if expanded {
                    "Hide report"
                } else {
                    "Read the report"
                },
                false,
            )
            .debug_selector(|| "subagent-report-read".to_owned())
            .when_some(target(Some(task), "subagent-report-read"), |d, t| {
                d.child(t)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.dragged(cx) {
                    return;
                }
                // Opening it again tries a read that failed again.
                if let Some(total) = total
                    && !this.report_expanded(&id)
                    && this.outputs.get(&id, &whole_text(total)) == Some(Output::Failed)
                {
                    this.load_output(id.clone(), whole_text(total), cx);
                }
                this.toggle_report(&id, cx)
            }))
        });
        let see = opens.map(|task| {
            link(format!("see-agent-{}", item.id), "See what it did", true)
                .debug_selector(|| "subagent-report-open".to_owned())
                .when_some(target(Some(&task), "subagent-report-open"), |d, t| {
                    d.child(t)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.dragged(cx) {
                        this.open_subagent(task.clone(), cx)
                    }
                }))
        });
        let chips = file_chips(&item.id, &facts.files, facts.more_files);
        let foot = (!chips.is_empty() || read.is_some() || see.is_some()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(style::space::S14)
                .gap_y(style::space::S6)
                .children(chips)
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .items_center()
                        .gap(style::space::S14)
                        .children(read)
                        .children(see),
                )
        });
        let shows = body.is_some() || left.is_some() || foot.is_some();
        div()
            .debug_selector(|| "subagent-report".to_owned())
            .flex()
            .flex_col()
            .border_1()
            .border_color(match facts.outcome {
                SubagentOutcome::Finished => style::border(),
                SubagentOutcome::Failed => style::mix(style::fail(), 0.35, style::border()),
                SubagentOutcome::Stopped => style::edge(),
            })
            .when(facts.outcome == SubagentOutcome::Stopped, |d| {
                d.border_dashed()
            })
            .rounded(style::radius::R8)
            .overflow_hidden()
            .child(head)
            .when(shows, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(style::space::S9)
                        .px(style::space::S12)
                        .pt(style::space::S9)
                        .pb(style::space::S10)
                        .border_t_1()
                        .border_color(style::border())
                        .children(body)
                        .children(left)
                        .children(foot),
                )
            })
            .into_any_element()
    }

    /// What of report `item`'s card changes its height besides its row:
    /// whether it is read whole, and how far its whole text is read.
    pub(super) fn report_shape(&self, row: &TimelineRow) -> impl Hash + use<> {
        let expanded = self.report_expanded(&row.item.id);
        let read = row.text_total.filter(|_| expanded).map(|total| {
            match self.outputs.get(&row.item.id, &whole_text(total)) {
                None => 0u8,
                Some(Output::Loading) => 1,
                Some(Output::Failed) => 2,
                Some(Output::Loaded(_)) => 3,
            }
        });
        (expanded, read)
    }
}

/// The end of a handoff's line: how long it has worked, counting up
/// while it works, and in its place while hovered, "Open" where it opens.
fn handoff_tail(
    group: &SharedString,
    id: &chasm_model::ItemId,
    facts: &Handoff,
    opens: bool,
) -> Option<AnyElement> {
    if !opens && facts.since_ms.is_none() && facts.took.is_none() {
        return None;
    }
    let clock = div()
        .flex()
        .justify_end()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .when(opens, |d| d.group_hover(group.clone(), |s| s.invisible()));
    let clock = match (facts.since_ms, &facts.took) {
        (Some(since), _) => clock
            .with_animation(
                ElementId::Name(format!("handoff-clock-{id}").into()),
                gpui::Animation::new(std::time::Duration::from_secs(1))
                    .repeat()
                    .with_max_fps(1.),
                move |el, _| {
                    let now = crate::sidebar::now_ms();
                    el.child(crate::fmt::duration((now - since).max(0) / 1000))
                },
            )
            .into_any_element(),
        (None, Some(took)) => clock
            .child(SharedString::from(took.clone()))
            .into_any_element(),
        (None, None) => clock.into_any_element(),
    };
    let open = opens.then(|| {
        Hover::revealed(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .flex()
                .items_center()
                .gap(style::space::S2)
                .ty(style::ty::CAPTION)
                .text_color(style::accent()),
            group,
        )
        .child("Open")
        .child(icon(Icon::ChevronRight, style::icon::I11).text_color(style::accent()))
    });
    // "Open" takes the clock's place in a box wide enough for either, so
    // neither the line nor the words before it move on hover.
    let tail = div()
        .debug_selector(|| "subagent-handoff-tail".to_owned())
        .flex_none()
        .relative()
        .h_full()
        .flex()
        .items_center()
        .justify_end()
        .min_w(style::r(44.))
        .child(clock)
        .children(open)
        .into_any_element();
    Some(tail)
}

/// The demo control's target `<name>-<task>` on a card's control, where
/// targets are drawn and the card's subagent is known.
fn target(task: Option<&chasm_model::TaskId>, name: &str) -> Option<impl IntoElement> {
    let task = task?;
    crate::dev_control::maybe_target(|| format!("{name}-{}", task.0))
}

/// A subagent's phase as a glyph and a word, in its colour.
fn phase_label(phase: SubagentPhase) -> Div {
    let color = subagents::phase_color(phase);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S7)
        .text_color(color)
        .child(subagents::phase_glyph(phase))
        .child(subagents::phase_word(phase))
}

/// "+42 −7", in the colours of what was added and removed.
fn lines_stat(added: u32, removed: u32) -> Div {
    div()
        .flex()
        .gap(style::space::S6)
        .child(div().text_color(style::run()).child(format!("+{added}")))
        .child(div().text_color(style::fail()).child(format!("−{removed}")))
}

/// A chip per file a subagent changed, then one counting those not
/// listed.
fn file_chips(
    report: &chasm_model::ItemId,
    files: &[FileStat],
    more: Option<MoreFiles>,
) -> Vec<AnyElement> {
    let mut chips: Vec<AnyElement> = (files.iter().enumerate())
        .map(|(ix, file)| {
            let base = file
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&file.path)
                .to_owned();
            let path = SharedString::from(file.path.clone());
            div()
                .id(ElementId::Name(format!("report-file-{report}-{ix}").into()))
                .flex()
                .items_center()
                .gap(style::space::S6)
                .ty(style::ty::CAPTION.mono())
                .text_color(style::soft())
                .tooltip_beside(move |_, cx| crate::tooltip::text(path.clone(), cx))
                .child(icon(Icon::File, style::icon::I11).text_color(style::faint()))
                .child(SharedString::from(base))
                .child(lines_stat(file.added, file.removed))
                .into_any_element()
        })
        .collect();
    if let Some(more) = more.filter(|m| m.files > 0) {
        chips.push(
            div()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(format!(
                    "{} more",
                    crate::fmt::plural(more.files as usize, "file", "files")
                ))
                .into_any_element(),
        );
    }
    chips
}

/// A folded report's `gist` and how far it got (`left`) as one
/// paragraph, each a sentence of its own.
pub(crate) fn collapsed(gist: Option<&str>, left: Option<&str>) -> Option<String> {
    match (gist, left) {
        (Some(gist), Some(left)) if gist.ends_with(['.', '!', '?', '…', ':']) => {
            Some(format!("{gist} {left}"))
        }
        (Some(gist), Some(left)) => Some(format!("{gist}. {left}")),
        (Some(one), None) | (None, Some(one)) => Some(one.to_owned()),
        (None, None) => None,
    }
}

/// A paragraph of a report's body.
pub(crate) fn paragraph(text: String) -> Div {
    div()
        .ty(style::ty::LABEL)
        .text_color(style::text2())
        .child(SharedString::from(text))
}

/// A quiet line in a report's body.
fn note(text: &'static str, color: gpui::Rgba) -> Div {
    div().ty(style::ty::CAPTION).text_color(color).child(text)
}

/// One of a report's links; `onward` ones lead elsewhere and end in a
/// chevron.
pub(crate) fn link(id: String, label: &'static str, onward: bool) -> gpui::Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S2)
        .px(style::space::S5)
        .py(style::space::S2)
        .mx(-style::space::S5)
        .my(-style::space::S2)
        .rounded(style::radius::R4)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .ty(style::ty::CAPTION)
        .text_color(style::accent())
        .child(label)
        .when(onward, |d| {
            d.child(icon(Icon::ChevronRight, style::icon::I11).text_color(style::accent()))
        })
}

#[cfg(test)]
mod tests;
