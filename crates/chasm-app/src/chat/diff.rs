//! File edits as diffs (`.dl`): a line-number column, the sign, then the
//! line highlighted for its file's language, rows tinted by what they
//! added or removed and a "⋯" row between hunks.
//!
//! Where the hunks come from:
//!
//! - A result whose harness reports hunks with their positions (Claude's
//!   `structuredPatch`) shows them as reported, numbered.
//! - A Write without them shows its content as a new file, from line 1.
//! - An Edit without them (agy, or a Claude edit still running or failed)
//!   shows each replacement as a hunk with its unchanged first and last
//!   lines as context, unnumbered, since nothing says where in the file it
//!   is.
//!
//! An edit's rows are built once per item revision and highlighted once
//! through the fenced-code cache: one text per side, the old file's lines
//! (unchanged and removed) and the new file's (unchanged and added), so a
//! removed line never changes how an added one parses.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use chasm_markup_view::{Lookup, SyntaxColors, highlight_lookup};
use chasm_model::{Harness, ItemBody, ItemId, ScopeId, ToolKind, ToolResult, TurnId};
use chasm_protocol::{ItemRev, TimelineRow};
use chasm_ui::inline_text::{InlineText, Segment};
use chasm_ui::selectable::Select;
use gpui::{
    AnyElement, App, Context, EntityId, MouseButton, MouseDownEvent, Rgba, SharedString, div,
    prelude::*,
};
use serde_json::Value;

use super::ChatView;
use super::model::{RowKey, edit_path};
use super::output::CopyOf;
use super::rows::Well;
use super::ui;
use crate::file_actions::{FileMenuRequested, FileTarget, copy_path_button};
use crate::style;
use crate::style::Typed as _;
use chasm_ui::fade::Hover;

/// Rows of one edit shown; the rest are counted.
pub(super) const DIFF_ROWS: usize = 500;
/// Edits kept prepared before the least recently drawn is dropped.
const CAPACITY: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sign {
    Same,
    Added,
    Removed,
}

/// Part of an edit: its lines, and where it starts in the old and the new
/// file if known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hunk {
    pub start: Option<(u32, u32)>,
    pub lines: Vec<(Sign, String)>,
}

/// The hunks of a call of `tool` with `input` and `result`.
pub(super) fn hunks(tool: ToolKind, input: &Value, result: Option<&ToolResult>) -> Vec<Hunk> {
    if let Some(result) = result
        && !result.patch.is_empty()
    {
        return patch_hunks(&result.patch);
    }
    let field = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    match tool {
        ToolKind::Write => vec![Hunk {
            start: Some((1, 1)),
            lines: (field(input, "content").lines())
                .map(|l| (Sign::Added, l.to_owned()))
                .collect(),
        }],
        _ => {
            let edits = match input.get("edits").and_then(Value::as_array) {
                Some(edits) => edits.iter().collect(),
                None => vec![input],
            };
            (edits.into_iter())
                .map(|e| replacement(&field(e, "old_string"), &field(e, "new_string")))
                .filter(|h| !h.lines.is_empty())
                .collect()
        }
    }
}

/// The hunks of a unified diff whose hunks say where they are.
pub(crate) fn patch_hunks(patch: &[chasm_model::Hunk]) -> Vec<Hunk> {
    (patch.iter())
        .map(|hunk| Hunk {
            start: Some((hunk.old_start, hunk.new_start)),
            lines: (hunk.lines.iter())
                // `\ No newline at end of file` is no line.
                .filter(|line| !line.starts_with('\\'))
                .map(|line| {
                    let sign = match line.as_bytes().first() {
                        Some(b'+') => Sign::Added,
                        Some(b'-') => Sign::Removed,
                        _ => Sign::Same,
                    };
                    (sign, line.get(1..).unwrap_or("").to_owned())
                })
                .collect(),
        })
        .collect()
}

/// Lines of a replacement aligned line by line; past this many pairs of
/// changed lines, the old ones are shown removed and the new added.
const ALIGN_MAX: usize = 250_000;

/// `old` replaced by `new`, the lines both keep as context.
fn replacement(old: &str, new: &str) -> Hunk {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = (old[head..].iter().rev())
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let line = |sign, l: &&str| (sign, (*l).to_owned());
    let mut out: Vec<_> = new[..head].iter().map(|l| line(Sign::Same, l)).collect();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    if a.len() * b.len() <= ALIGN_MAX {
        // The longest run of lines both share, by its lengths from each end.
        let mut longest = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                longest[i][j] = match a[i] == b[j] {
                    true => longest[i + 1][j + 1] + 1,
                    false => longest[i + 1][j].max(longest[i][j + 1]),
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                out.push(line(Sign::Same, &b[j]));
                (i, j) = (i + 1, j + 1);
            } else if j == b.len() || (i < a.len() && longest[i + 1][j] >= longest[i][j + 1]) {
                out.push(line(Sign::Removed, &a[i]));
                i += 1;
            } else {
                out.push(line(Sign::Added, &b[j]));
                j += 1;
            }
        }
    } else {
        out.extend(a.iter().map(|l| line(Sign::Removed, l)));
        out.extend(b.iter().map(|l| line(Sign::Added, l)));
    }
    out.extend(new[new.len() - tail..].iter().map(|l| line(Sign::Same, l)));
    Hunk {
        start: None,
        lines: out,
    }
}

/// One row of a diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    /// Between hunks.
    Gap,
    Line {
        sign: Sign,
        /// The new file's line, or the old file's for a removed line.
        number: Option<u32>,
        /// Which side's text the line is in: the new file's, or for a
        /// removed line the old file's.
        new: bool,
        range: Range<usize>,
        /// Its line in the old file and in the new, where it is in them and
        /// the hunk says where that is: a removed line has no new one, an
        /// added line no old one.
        at: (Option<u32>, Option<u32>),
        /// The hunk it is in, by its order in the edit.
        hunk: usize,
        /// The new file's line a click on it opens the file at, where the
        /// hunk says: its own, or for a removed line the one now where it
        /// was.
        line: Option<u32>,
    },
}

/// An edit's rows, ready to draw, and their highlighting once known.
pub(crate) struct Prepared {
    lang: SharedString,
    /// The sides used to style the rows. Only removed rows draw from the old text.
    sides: [SharedString; 2],
    pub rows: Vec<Row>,
    pub added: usize,
    pub removed: usize,
    /// Rows past [`DIFF_ROWS`], not shown.
    pub hidden: usize,
    /// Where each hunk starts in the old file and the new, if known.
    starts: Vec<Option<(u32, u32)>>,
    /// Each side's tokens as looked up last.
    tokens: [Option<markup::highlight::Tokens>; 2],
    /// Rows' code styled with `tokens`, by row; at most [`STYLED_ROWS`].
    styled: HashMap<usize, Rc<[Segment]>>,
    /// The theme colour revision `styled` was built under.
    styled_revision: Option<u64>,
    /// Sides whose highlighting is known, so `tokens` has it.
    ready: usize,
    settled: bool,
}

/// The rows a [`Prepared`] keeps styled, so a long diff costs the rows
/// drawn, not all of them.
const STYLED_ROWS: usize = 1024;

impl Prepared {
    pub fn new(path: &str, hunks: &[Hunk]) -> Self {
        Self::capped(path, hunks, DIFF_ROWS)
    }

    /// `hunks` of the file at `path`, at most `cap` rows shown.
    pub fn capped(path: &str, hunks: &[Hunk], cap: usize) -> Self {
        let mut sides = [String::new(), String::new()];
        let mut rows = Vec::new();
        let (mut added, mut removed, mut hidden) = (0, 0, 0);
        for (i, hunk) in hunks.iter().enumerate() {
            if i > 0 {
                if rows.len() < cap {
                    rows.push(Row::Gap);
                } else {
                    hidden += 1;
                }
            }
            let (mut old, mut new) = hunk.start.unwrap_or_default();
            let known = hunk.start.is_some();
            for (sign, text) in &hunk.lines {
                let number = match sign {
                    Sign::Removed => old,
                    _ => new,
                };
                match sign {
                    Sign::Added => added += 1,
                    Sign::Removed => removed += 1,
                    Sign::Same => {}
                }
                if *sign != Sign::Added {
                    old += 1;
                }
                if *sign != Sign::Removed {
                    new += 1;
                }
                if rows.len() >= cap {
                    hidden += 1;
                    continue;
                }
                // An unchanged line is in both texts and draws from the new.
                let mut range = 0..0;
                for (side, text_side) in sides.iter_mut().enumerate() {
                    let wanted = match sign {
                        Sign::Same => true,
                        Sign::Added => side == 1,
                        Sign::Removed => side == 0,
                    };
                    if wanted {
                        range = text_side.len()..text_side.len() + text.len();
                        text_side.push_str(text);
                        text_side.push('\n');
                    }
                }
                let (was, is) = (
                    old - u32::from(*sign != Sign::Added),
                    new - u32::from(*sign != Sign::Removed),
                );
                rows.push(Row::Line {
                    sign: *sign,
                    number: known.then_some(number),
                    new: *sign != Sign::Removed,
                    range,
                    at: match (known, sign) {
                        (false, _) => (None, None),
                        (true, Sign::Added) => (None, Some(is)),
                        (true, Sign::Removed) => (Some(was), None),
                        (true, Sign::Same) => (Some(was), Some(is)),
                    },
                    hunk: i,
                    line: known.then_some(match sign {
                        Sign::Removed => new,
                        _ => is,
                    }),
                });
            }
        }
        let [old, new] = sides;
        let old = if removed > 0 {
            old.into()
        } else {
            SharedString::default()
        };
        Self {
            lang: lang(path).into(),
            sides: [old, new.into()],
            rows,
            added,
            removed,
            hidden,
            starts: hunks.iter().map(|h| h.start).collect(),
            tokens: [None, None],
            styled: HashMap::new(),
            styled_revision: None,
            ready: 0,
            settled: false,
        }
    }

    /// Its rows as a unified diff of the file at `path`.
    pub(crate) fn unified(&self, path: &str) -> String {
        let mut hunks: Vec<Hunk> = (self.starts.iter())
            .map(|&start| Hunk {
                start,
                lines: Vec::new(),
            })
            .collect();
        for (i, row) in self.rows.iter().enumerate() {
            if let (Row::Line { sign, hunk, .. }, Some(text)) = (row, self.text(i))
                && let Some(hunk) = hunks.get_mut(*hunk)
            {
                hunk.lines.push((*sign, text.to_owned()));
            }
        }
        let mut out = format!("--- a/{path}\n+++ b/{path}\n");
        unified(&hunks, &mut out);
        out
    }

    /// The new file's line of its first change, where its hunk says.
    pub(crate) fn first_change(&self) -> Option<u32> {
        self.rows.iter().find_map(|row| match row {
            Row::Line { sign, line, .. } if *sign != Sign::Same => Some(*line),
            _ => None,
        })?
    }

    /// Row `row`'s text, without its sign.
    pub(crate) fn text(&self, row: usize) -> Option<&str> {
        let Some(Row::Line { new, range, .. }) = self.rows.get(row) else {
            return None;
        };
        self.sides[usize::from(*new)].get(range.clone())
    }

    /// Releases the styled copies of the rows. Their text and syntax tokens
    /// stay available to draw them again.
    pub(crate) fn drop_styled_rows(&mut self) {
        self.styled = HashMap::new();
        self.styled_revision = None;
    }

    /// The code of the rows in `rows`, highlighted in `colors` once the
    /// fenced-code cache has its tokens; until then plain, and `view` draws
    /// again when they're ready.
    pub(crate) fn segments(
        &mut self,
        rows: Range<usize>,
        colors: Option<&SyntaxColors>,
        view: EntityId,
        cx: &mut App,
    ) -> Vec<Rc<[Segment]>> {
        let rev = chasm_ui::theme::color_revision(cx);
        if self.styled_revision != Some(rev) {
            self.drop_styled_rows();
            self.styled_revision = Some(rev);
        }
        self.look_up(colors, view, cx);
        let rows = rows.start.min(self.rows.len())..rows.end.min(self.rows.len());
        if self.styled.len() + rows.len() > STYLED_ROWS {
            self.styled.clear();
        }
        rows.map(|i| {
            if let Some(styled) = self.styled.get(&i) {
                return styled.clone();
            }
            let styled: Rc<[Segment]> = self.style(i, colors).into();
            self.styled.insert(i, styled.clone());
            styled
        })
        .collect()
    }

    /// Takes the sides' tokens from the fenced-code cache, dropping rows
    /// styled without them, until both are known.
    fn look_up(&mut self, colors: Option<&SyntaxColors>, view: EntityId, cx: &mut App) {
        if self.settled {
            return;
        }
        let mut tokens = [None, None];
        let mut pending = false;
        let mut ready = 0;
        for (side, text) in self.sides.iter().enumerate() {
            if colors.is_none() || self.lang.is_empty() || text.is_empty() {
                continue;
            }
            match highlight_lookup(&self.lang, text, view, cx) {
                Lookup::Ready(t) => {
                    ready += 1;
                    tokens[side] = t;
                }
                Lookup::Pending => pending = true,
            }
        }
        // A side ready while the other is pending shows now: the other
        // may come back without tokens, which draws nothing again.
        if ready != self.ready {
            self.tokens = tokens;
            self.styled.clear();
            self.ready = ready;
        }
        self.settled = !pending;
    }

    /// Row `row`'s code cut into its tokens, each in its color; a side
    /// without tokens is plain.
    fn style(&self, row: usize, colors: Option<&SyntaxColors>) -> Vec<Segment> {
        let Some(Row::Line { new, range, .. }) = self.rows.get(row) else {
            return Vec::new();
        };
        let side = usize::from(*new);
        let text = &self.sides[side];
        let piece = |r: Range<usize>| Segment {
            text: SharedString::from(text[r].to_owned()),
            ..Segment::default()
        };
        let mut out = Vec::new();
        let mut at = range.start;
        if let (Some(tokens), Some(colors)) = (&self.tokens[side], colors) {
            // A side's tokens come in its text's order.
            let first = tokens.partition_point(|(r, _)| r.end <= range.start);
            for (r, token) in tokens[first..]
                .iter()
                .take_while(|(r, _)| r.start < range.end)
            {
                let (start, end) = (r.start.max(range.start), r.end.min(range.end));
                if at < start {
                    out.push(piece(at..start));
                }
                let mut segment = piece(start..end);
                colors.style(&mut segment, *token);
                out.push(segment);
                at = end;
            }
        }
        if at < range.end {
            out.push(piece(at..range.end));
        }
        out
    }
}

/// The language a file is highlighted in: its extension, else its name
/// (`Dockerfile`, `Makefile`).
fn lang(path: &str) -> &str {
    let name = crate::paths::basename(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => name.trim_start_matches('.'),
    }
}

/// A tool's own patch and its file's cumulative patch can both be open.
type EditKey = (ItemId, ItemRev, Option<ItemRev>);

/// Prepared edits, by item and revision.
#[derive(Default)]
pub(super) struct DiffCache {
    entries: HashMap<EditKey, (Prepared, u64)>,
    /// Each edit's lines added and removed, kept past `entries`: a card
    /// counts all its turn's edits each time it draws. `None` for an edit
    /// with no rows to show.
    counts: HashMap<EditKey, Option<(usize, usize)>>,
    clock: u64,
    /// Edits prepared, for tests.
    pub prepares: usize,
}

/// A call drawn as a diff: the item and revision it is, and its tool,
/// input and result.
pub(super) struct Edit<'a> {
    pub id: &'a ItemId,
    pub rev: ItemRev,
    pub tool: ToolKind,
    pub input: &'a Value,
    pub result: Option<&'a ToolResult>,
    pub cumulative: Option<(ItemRev, &'a str)>,
}

impl Edit<'_> {
    fn key(&self) -> EditKey {
        (
            self.id.clone(),
            self.rev,
            self.cumulative.map(|(rev, _)| rev),
        )
    }
}

impl DiffCache {
    /// `edit` prepared, preparing it if it wasn't at this revision.
    pub fn get(&mut self, edit: &Edit) -> &mut Prepared {
        self.clock += 1;
        let clock = self.clock;
        let key = edit.key();
        if !self.entries.contains_key(&key) {
            self.prepares += 1;
            let path = edit.input.get("file_path").and_then(Value::as_str);
            let hunks = match edit.cumulative {
                Some((_, diff)) => patch_hunks(&chasm_model::hunks(diff)),
                None => hunks(edit.tool, edit.input, edit.result),
            };
            let prepared = Prepared::new(path.unwrap_or(""), &hunks);
            self.entries.insert(key.clone(), (prepared, clock));
            self.evict();
        }
        let entry = self.entries.get_mut(&key).expect("just inserted");
        entry.1 = clock;
        &mut entry.0
    }

    /// `edit`'s lines added and removed, or `None` if it has no rows.
    pub fn counts(&mut self, edit: &Edit) -> Option<(usize, usize)> {
        let key = edit.key();
        if let Some(counts) = self.counts.get(&key) {
            return *counts;
        }
        let prepared = self.get(edit);
        let counts = (!prepared.rows.is_empty()).then_some((prepared.added, prepared.removed));
        self.counts.insert(key, counts);
        counts
    }

    fn evict(&mut self) {
        if self.entries.len() <= CAPACITY {
            return;
        }
        let mut used: Vec<u64> = self.entries.values().map(|(_, used)| *used).collect();
        used.sort_unstable();
        let cutoff = used[used.len() / 4];
        self.entries.retain(|_, (_, used)| *used > cutoff);
    }

    /// `edit`'s rows, highlighted when known, with a note under them for
    /// rows not shown.
    /// Each row's code is a paragraph of `select`'s body, from its key on.
    /// How many rows [`Self::rows`] draws for `edit`.
    pub fn row_count(&mut self, edit: &Edit) -> usize {
        let prepared = self.get(edit);
        prepared.rows.len() + usize::from(prepared.hidden > 0)
    }

    pub fn rows(
        &mut self,
        edit: &Edit,
        colors: Option<&SyntaxColors>,
        view: EntityId,
        select: Option<&Select>,
        open: Option<OpenLine>,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let prepared = self.get(edit);
        let segments = prepared.segments(0..prepared.rows.len(), colors, view, cx);
        let mut out: Vec<AnyElement> = (prepared.rows.iter().zip(segments.iter()))
            .enumerate()
            .map(|(i, (row, code))| {
                // A gap between hunks has no text to copy.
                let select = (!matches!(row, Row::Gap)).then_some(select).flatten();
                let select = select.map(|select| Select {
                    key: (select.key.0, select.key.1 + i),
                    ..select.clone()
                });
                draw_row(row, code, select, open.clone())
            })
            .collect();
        if prepared.hidden > 0 {
            out.push(
                div()
                    .pl(style::space::S10)
                    .py(style::space::S4)
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(format!("{} more lines not shown", prepared.hidden))
                    .into_any_element(),
            );
        }
        out
    }
}

/// Opens a diff's file at a line, or at its top for `None`, on a click
/// on a row of it.
pub(crate) type OpenLine = Rc<dyn Fn(Option<u32>, &mut gpui::Window, &mut App)>;

/// One row: the number in 4ch, a space, the sign in 2ch, then the code,
/// which alone is selectable. With `open` and `select`, whose key names
/// it, a line opens its file at it on a click.
pub(crate) fn draw_row(
    row: &Row,
    code: &[Segment],
    select: Option<Select>,
    open: Option<OpenLine>,
) -> AnyElement {
    let (sign, number, line) = match row {
        Row::Gap => (Sign::Same, None, None),
        Row::Line {
            sign, number, line, ..
        } => (*sign, *number, *line),
    };
    let opens = match (row, &select, open) {
        (Row::Line { .. }, Some(select), Some(open)) => Some((select.key, open)),
        _ => None,
    };
    let (bg, bar, gutter) = tint(sign);
    let over = hovered(sign);
    let number = match (row, number) {
        (Row::Gap, _) => format!("{:>4} ", "⋯"),
        (_, Some(n)) => format!("{n:>4} "),
        (_, None) => " ".repeat(5),
    };
    let sign = match sign {
        Sign::Added => "+ ",
        Sign::Removed => "− ",
        Sign::Same => "  ",
    };
    let tinted = |text: String| Segment {
        text: text.into(),
        color: Some(gutter.into()),
        ..Segment::default()
    };
    let gutter = InlineText::new(vec![tinted(number), tinted(sign.to_owned())]);
    let code = InlineText::new(code.to_vec()).selectable(select);
    let code = match opens {
        Some(_) => code.inherit_cursor(),
        None => code,
    };
    let row = div()
        .flex()
        .pl(style::space::S8)
        .pr(style::space::S12)
        .border_l_2()
        .border_color(bar)
        .bg(bg)
        .text_color(style::text2())
        .ty(style::ty::CAPTION.code())
        .whitespace_nowrap()
        .child(div().flex_none().child(gutter))
        .child(div().flex_none().child(code));
    match opens {
        Some(((body, n), open)) => row
            .id(gpui::ElementId::NamedInteger(
                format!("diff-line-{body}").into(),
                n as u64,
            ))
            .cursor_pointer()
            .hover(move |s| s.bg(over))
            .on_click(move |_, window, cx| open(line, window, cx))
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// A clickable row's background under the pointer, by its sign.
fn hovered(sign: Sign) -> Rgba {
    match sign {
        Sign::Added => style::alpha(style::run(), 0.22),
        Sign::Removed => style::alpha(style::fail(), 0.2),
        Sign::Same => style::hover(),
    }
}

/// A row's background, the bar at its left edge, and its gutter's text
/// colour, by its sign.
pub(crate) fn tint(sign: Sign) -> (Rgba, Rgba, Rgba) {
    match sign {
        Sign::Added => (
            style::alpha(style::run(), 0.13),
            style::alpha(style::run(), 0.6),
            style::diff_added(),
        ),
        Sign::Removed => (
            style::alpha(style::fail(), 0.12),
            style::alpha(style::fail(), 0.6),
            style::diff_removed(),
        ),
        Sign::Same => (transparent(), transparent(), style::faint()),
    }
}

/// An `@@` header for a hunk at `old` and `new` of `olds` and `news`
/// lines; an empty side starts on the line before it.
fn header((old, new): (u32, u32), olds: usize, news: usize, out: &mut String) {
    let at = |start: u32, n: usize| {
        if n == 0 {
            start.saturating_sub(1)
        } else {
            start
        }
    };
    out.push_str(&format!(
        "@@ -{},{olds} +{},{news} @@\n",
        at(old, olds),
        at(new, news)
    ));
}

/// `edit` as a unified diff of its file: the hunks its harness reported
/// as they were, `\ No newline` lines and all, else its hunks with a bare
/// `@@` for those without a position.
fn unified_edit(edit: &Edit, path: &str, harness: Harness, out: &mut String) {
    if let Some((_, diff)) = edit.cumulative {
        out.push_str(diff);
        if !diff.ends_with('\n') {
            out.push('\n');
        }
        return;
    }
    match (harness, edit.tool) {
        (Harness::Codex, ToolKind::Write) => {
            out.push_str(&format!("--- /dev/null\n+++ b/{path}\n"))
        }
        (Harness::Codex, _) if edit.input["kind"] == "delete" => {
            out.push_str(&format!("--- a/{path}\n+++ /dev/null\n"));
        }
        _ => out.push_str(&format!("--- a/{path}\n+++ b/{path}\n")),
    }
    match edit.result.filter(|r| !r.patch.is_empty()) {
        Some(result) => {
            for hunk in &result.patch {
                let count = |sign| {
                    hunk.lines
                        .iter()
                        .filter(|l| l.starts_with([' ', sign]))
                        .count()
                };
                header(
                    (hunk.old_start, hunk.new_start),
                    count('-'),
                    count('+'),
                    out,
                );
                for line in &hunk.lines {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        None => unified(&hunks(edit.tool, edit.input, edit.result), out),
    }
}

/// `hunks` as a unified diff's hunks, under an `@@` header each; one
/// without a position has a bare `@@`.
fn unified(hunks: &[Hunk], out: &mut String) {
    for hunk in hunks {
        let count = |sign: Sign| hunk.lines.iter().filter(|(s, _)| *s != sign).count();
        match hunk.start {
            Some(start) => header(start, count(Sign::Added), count(Sign::Removed), out),
            None => out.push_str("@@\n"),
        }
        for (sign, text) in &hunk.lines {
            out.push(match sign {
                Sign::Same => ' ',
                Sign::Added => '+',
                Sign::Removed => '-',
            });
            out.push_str(text);
            out.push('\n');
        }
    }
}

/// Files in first-edit order. A cumulative patch replaces all the calls
/// for its file in both the card and the diff copied from it.
fn by_file(rows: &[TimelineRow]) -> Vec<(&str, Vec<Edit<'_>>)> {
    let net = rows.iter().find_map(|row| match &row.item.body {
        ItemBody::TurnDiff { files } => Some((row.rev, files)),
        _ => None,
    });
    let mut files: Vec<(&str, Vec<Edit>)> = Vec::new();
    for row in rows {
        let ItemBody::ToolCall {
            tool,
            input,
            result,
            ..
        } = &row.item.body
        else {
            continue;
        };
        let path = edit_path(row);
        let cumulative = net.and_then(|(rev, patches)| Some((rev, patches.get(path)?.as_str())));
        let edit = Edit {
            id: &row.item.id,
            rev: row.rev,
            tool: *tool,
            input,
            result: result.as_ref(),
            cumulative,
        };
        match files.iter_mut().find(|(p, _)| *p == path) {
            Some(_) if cumulative.is_some() => continue,
            Some((_, e)) => e.push(edit),
            None => files.push((path, vec![edit])),
        }
    }
    files
}

impl ChatView {
    /// The rows of `members` in the main transcript.
    fn member_rows(&self, members: &[ItemId], cx: &App) -> Vec<TimelineRow> {
        match self.view(self.hub.read(cx), &ScopeId::Main {}) {
            Some(view) => members
                .iter()
                .filter_map(|m| view.get(m))
                .cloned()
                .collect(),
            None => Vec::new(),
        }
    }

    /// `path` from the session's directory.
    fn relative<'p>(&self, path: &'p str) -> &'p str {
        let cwd = self.facts.as_ref().map(|f| f.cwd.trim_end_matches('/'));
        cwd.and_then(|cwd| path.strip_prefix(cwd)?.strip_prefix('/'))
            .unwrap_or(path)
    }

    /// The file an edit names at `path`, with `diff`, in the session's
    /// worktree.
    fn file_target(&self, path: &str, diff: Option<String>) -> Option<FileTarget> {
        let cwd = &self.facts.as_ref()?.cwd;
        let (root, _) = self.files_root()?;
        Some(FileTarget::at(root.to_str()?, cwd, path, diff))
    }

    /// What a click on a row of a diff of the file an edit names at `path`
    /// does: opens the file at the row's line in the changes panel's
    /// viewer, or in the editor with [`EDIT_CLICK`](super::file_links::EDIT_CLICK).
    /// A click ending a drag only selects.
    pub(super) fn line_opener(&self, path: &str, cx: &Context<Self>) -> Option<OpenLine> {
        if path.is_empty() {
            return None;
        }
        let cwd = &self.facts.as_ref()?.cwd;
        let path = std::path::Path::new(cwd).join(path);
        let chat = cx.weak_entity();
        Some(Rc::new(move |line, window, cx| {
            let edit = window.modifiers().secondary(cx);
            let path = path.clone();
            chat.update(cx, |chat, cx| {
                if chat.dragged(cx) {
                    return;
                }
                let worktree = chat.worktree();
                match edit {
                    true => cx.emit(super::EditFile {
                        worktree,
                        path,
                        line,
                    }),
                    false => cx.emit(super::ViewFile {
                        worktree,
                        path,
                        line,
                    }),
                }
            })
            .ok();
        }))
    }

    /// The card's unified diff, restricted to `only` if given. Without
    /// a cumulative diff, each edit applies to what the last one left.
    fn copy_diff(&self, members: &[ItemId], only: Option<&str>, cx: &App) -> String {
        let rows = self.member_rows(members, cx);
        let mut out = String::new();
        for (path, edits) in by_file(&rows) {
            if only.is_some_and(|only| only != path) {
                continue;
            }
            let path = self.relative(path).trim_start_matches('/');
            for edit in edits {
                unified_edit(&edit, path, self.harness(), &mut out);
            }
        }
        out
    }

    /// The files a turn edited (`.cf`): how many and the lines changed,
    /// a button copying the diff, then a row per file that opens to its
    /// edits.
    pub(super) fn files_card(
        &mut self,
        key: &RowKey,
        turn: TurnId,
        members: &[ItemId],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.member_rows(members, cx);
        // The files' diff rows are paragraphs of the row's selection.
        let mut next = 0;
        let files = by_file(&rows);
        let counts: Vec<(usize, usize)> = (files.iter())
            .map(|(_, edits)| {
                edits.iter().fold((0, 0), |(a, d), e| {
                    let (added, removed) = self.diffs.counts(e).unwrap_or_default();
                    (a + added, d + removed)
                })
            })
            .collect();
        let total =
            (counts.iter()).fold((0, 0), |(a, d), (added, removed)| (a + added, d + removed));
        let copied = members.to_vec();
        let n = files.len();
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .h(style::height::H30)
            .pl(style::space::S10)
            .pr(style::space::S4)
            .bg(style::panel())
            .text_color(style::text2())
            .child(format!("{n} changed file{}", if n == 1 { "" } else { "s" }))
            .child(ui::change_counts(total, style::space::S6, style::ty::LABEL))
            .child(div().flex_1())
            .child(self.copy_control(
                "copy-diff",
                "Copy diff",
                CopyOf::Diff(turn),
                move |this, cx| {
                    let diff = this.copy_diff(&copied, None, cx);
                    this.copied(CopyOf::Diff(turn), diff, cx);
                },
                cx,
            ));
        let mut card = div()
            .flex()
            .flex_col()
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R8)
            .overflow_hidden()
            .ty(style::ty::LABEL)
            .child(header);
        for (i, (path, edits)) in files.iter().enumerate() {
            // A file whose edits changed no line has no diff to open.
            let opens = counts[i] != (0, 0);
            let open = opens && self.model.is_file_open(turn, path);
            let which = file_well(path);
            let shown = self.relative(path);
            let (dir, name) = match shown.rfind('/') {
                Some(j) => shown.split_at(j + 1),
                None => ("", shown),
            };
            let toggle_path = path.to_string();
            let group: SharedString = format!("cf-{}-{turn:?}-{i}", cx.entity_id()).into();
            let of = CopyOf::Path(turn, path.to_string());
            let copied = self.copying(&of).is_some();
            let menu_path = path.to_string();
            let menu_members = members.to_vec();
            let menu_line = (edits.first()).and_then(|e| self.diffs.get(e).first_change());
            let copy_path = path.to_string();
            let copy = copy_path_button(&format!("file-copy-{i}"), &group, copied).on_click(
                cx.listener(move |this, _, _, cx| {
                    // Not a click on the row, which opens or closes it.
                    cx.stop_propagation();
                    if let Some(file) = this.file_target(&copy_path, None) {
                        this.copied(of.clone(), file.path, cx);
                    }
                }),
            );
            card = card.child(
                div()
                    .id(("file", i))
                    .group(group.clone())
                    .child(Hover::probe(group))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let diff = this.copy_diff(&menu_members, Some(&menu_path), cx);
                            if let Some(mut file) = this.file_target(&menu_path, Some(diff)) {
                                file.line = menu_line;
                                let at = event.position;
                                cx.emit(FileMenuRequested { file, at });
                            }
                        }),
                    )
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(style::height::H28)
                    .px(style::space::S10)
                    .border_t_1()
                    .border_color(style::border())
                    .when(opens, |row| {
                        row.cursor_pointer().hover(|s| s.bg(style::panel()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !opens || this.dragged(cx) {
                            return;
                        }
                        // A file opened again starts at its top.
                        this.wells.remove(&(RowKey::Files(turn), which));
                        this.selection
                            .update(cx, |s, _| s.forget_body(ix * 2..ix * 2 + 2));
                        this.model.toggle_file(turn, &toggle_path);
                        this.invalidate(cx);
                    }))
                    // Without a chevron the name keeps its place.
                    .child(
                        div()
                            .flex_none()
                            .size(style::icon::I12)
                            .when(opens, |d| d.child(ui::chevron(open, style::icon::I12))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::CODE)
                            .text_color(style::text())
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(style::muted())
                            .child(dir.to_owned())
                            .beside(style::ty::CAPTION.mono(), style::ty::CODE),
                    )
                    .child(copy)
                    .child(ui::change_counts(
                        counts[i],
                        style::space::S6,
                        style::ty::CODE,
                    )),
            );
            if open {
                let mut body = Vec::new();
                for edit in edits {
                    let select = self.select_at(ix, next);
                    let rows = self.diff_rows(edit, Some(&select), cx);
                    next += rows.len();
                    if !body.is_empty() && !rows.is_empty() {
                        body.push(draw_row(&Row::Gap, &[], None, None));
                    }
                    body.extend(rows);
                }
                let well = well(body);
                card = card.child(self.capped(key, which, well, false, cx));
            }
        }
        card.into_any_element()
    }
}

/// A well of diff rows. The rows are as wide as the longest line and the
/// well scrolls sideways to it, so no line is clipped; every row's tint
/// spans that width.
pub(crate) fn well(rows: Vec<AnyElement>) -> gpui::Div {
    div()
        .border_t_1()
        .border_color(style::border())
        .bg(style::well())
        .flex()
        // As tall as its rows, not the well, which scrolls down them.
        .items_start()
        .child(
            div()
                .flex_none()
                .min_w_full()
                // Unpadded, so the rows' tints meet the card's edges.
                .flex()
                .flex_col()
                .children(rows),
        )
}

/// The well of a file's edits in its turn's card.
fn file_well(path: &str) -> Well {
    let mut h = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(path, &mut h);
    Well::File(std::hash::Hasher::finish(&h))
}

fn transparent() -> Rgba {
    style::alpha(style::run(), 0.)
}

#[cfg(test)]
mod tests {
    use chasm_model::{Hunk as Reported, ToolOutcome};
    use serde_json::json;

    use super::*;

    fn numbered(prepared: &Prepared) -> Vec<String> {
        (prepared.rows.iter())
            .map(|row| match row {
                Row::Gap => "⋯".to_owned(),
                Row::Line {
                    sign,
                    number,
                    new,
                    range,
                    ..
                } => {
                    let sign = match sign {
                        Sign::Added => '+',
                        Sign::Removed => '-',
                        Sign::Same => ' ',
                    };
                    let number = number.map_or("_".to_owned(), |n| n.to_string());
                    let text = &prepared.sides[usize::from(*new)][range.clone()];
                    format!("{number}{sign}{text}")
                }
            })
            .collect()
    }

    fn result(patch: Vec<Reported>) -> ToolResult {
        ToolResult {
            outcome: ToolOutcome::Success,
            preview: String::new(),
            full: None,
            patch,
            exit_code: None,
        }
    }

    fn reported(old_start: u32, new_start: u32, lines: &[&str]) -> Reported {
        Reported {
            old_start,
            new_start,
            lines: lines.iter().map(|l| (*l).to_owned()).collect(),
        }
    }

    #[test]
    fn hunks_number_the_new_file_and_the_old_for_removed_lines() {
        let result = result(vec![
            reported(10, 10, &[" a", "-b", "-c", "+B", " d"]),
            reported(40, 39, &[" x", "+y", "\\ No newline at end of file"]),
        ]);
        let edit = hunks(ToolKind::Edit, &json!({}), Some(&result));
        let prepared = Prepared::new("src/a.rs", &edit);
        assert_eq!(
            numbered(&prepared),
            ["10 a", "11-b", "12-c", "11+B", "12 d", "⋯", "39 x", "40+y"]
        );
        assert_eq!((prepared.added, prepared.removed), (2, 2));
        assert_eq!(&*prepared.lang, "rs");
        // A file's menu opens it at its first change.
        assert_eq!(prepared.first_change(), Some(11));
    }

    #[test]
    fn a_write_without_hunks_is_a_new_file_from_line_1() {
        let input = json!({"file_path": "/w/a.py", "content": "one\ntwo\n"});
        let prepared = Prepared::new("/w/a.py", &hunks(ToolKind::Write, &input, None));
        assert_eq!(numbered(&prepared), ["1+one", "2+two"]);
        assert_eq!((prepared.added, prepared.removed), (2, 0));
    }

    #[test]
    fn an_edit_without_hunks_is_unnumbered_with_its_shared_lines_as_context() {
        let input = json!({"edits": [
            {"old_string": "fn a() {\n    1\n}", "new_string": "fn a() {\n    2\n}"},
            {"old_string": "x", "new_string": "y\nz"},
        ]});
        let prepared = Prepared::new("a.rs", &hunks(ToolKind::Edit, &input, None));
        assert_eq!(
            numbered(&prepared),
            [
                "_ fn a() {",
                "_-    1",
                "_+    2",
                "_ }",
                "⋯",
                "_-x",
                "_+y",
                "_+z"
            ]
        );
        // Nothing says where it is, so it opens at the file's top.
        assert_eq!(prepared.first_change(), None);
        let single = json!({"old_string": "a", "new_string": "b"});
        let prepared = Prepared::new("a.rs", &hunks(ToolKind::Edit, &single, None));
        assert_eq!(numbered(&prepared), ["_-a", "_+b"]);
        // A line kept between changed ones is context, once.
        let kept = json!({"old_string": "a\nkeep\nb", "new_string": "A\nkeep\nB"});
        let prepared = Prepared::new("a.rs", &hunks(ToolKind::Edit, &kept, None));
        assert_eq!(numbered(&prepared), ["_-a", "_+A", "_ keep", "_-b", "_+B"]);
        assert_eq!((prepared.added, prepared.removed), (2, 2));
    }

    #[test]
    fn a_copied_edit_is_its_reported_patch() {
        let input = json!({"file_path": "/w/src/a.rs"});
        let result = result(vec![reported(
            3,
            3,
            &[" a", "-b", "\\ No newline at end of file", "+c"],
        )]);
        let edit = Edit {
            id: &ItemId::user("e"),
            cumulative: None,
            rev: ItemRev { epoch: 1, n: 1 },
            tool: ToolKind::Edit,
            input: &input,
            result: Some(&result),
        };
        let mut out = String::new();
        unified_edit(&edit, "src/a.rs", Harness::Claude, &mut out);
        assert_eq!(
            out,
            "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -3,2 +3,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n"
        );
    }

    #[test]
    fn card_counts_draws_and_copies_the_final_diff_once_per_file() {
        let row = |pos, body| TimelineRow {
            pos: chasm_protocol::TimelinePos(pos),
            rev: ItemRev { epoch: 1, n: 1 },
            item: chasm_model::Item {
                id: ItemId::user(&pos.to_string()),
                scope: ScopeId::Main {},
                parent: None,
                turn: None,
                status: chasm_model::ItemStatus::Complete,
                at_ms: 0,
                body,
            },
            text_total: None,
        };
        let edit = |pos, path, lines: &[&str]| {
            row(
                pos,
                ItemBody::ToolCall {
                    tool: ToolKind::Edit,
                    name: "Edit".into(),
                    input: json!({"file_path":path}),
                    result: Some(result(vec![reported(1, 1, lines)])),
                    ended_ms: None,
                    live_tail: None,
                },
            )
        };
        let first = "/other/AGENTS.md";
        let second = "/other/docs/guide.md";
        let a = "--- a//other/AGENTS.md\n+++ b//other/AGENTS.md\n@@ -1 +1,2 @@\n-old\n+one\n+two\n";
        let b = format!(
            "--- a//other/docs/guide.md\n+++ b//other/docs/guide.md\n@@ -20 +20,23 @@\n head\n+final\n{}",
            "+line\n".repeat(21)
        );
        let rows = [
            edit(1, first, &["-old", "+one", "+two"]),
            edit(2, second, &["+draft"]),
            edit(3, second, &["-draft", "+final"]),
            row(
                4,
                ItemBody::TurnDiff {
                    files: [(first.into(), a.into()), (second.into(), b.clone())].into(),
                },
            ),
        ];
        let mut cache = DiffCache::default();
        let fallback = by_file(&rows[..3]);
        assert_eq!(fallback[1].1.len(), 2);
        assert_eq!(cache.counts(&fallback[1].1[0]), Some((1, 0)));
        let files = by_file(&rows);
        assert_eq!(files.len(), 2);
        let mut out = String::new();
        for (path, edits) in &files {
            assert_eq!(edits.len(), 1);
            unified_edit(&edits[0], path, Harness::Codex, &mut out);
        }
        assert_eq!(out, format!("{a}{b}"));
        assert_eq!(cache.counts(&files[0].1[0]), Some((2, 1)));
        assert_eq!(cache.counts(&files[1].1[0]), Some((22, 0)));
        assert_eq!(numbered(cache.get(&files[1].1[0]))[1], "21+final");
        assert_eq!(numbered(cache.get(&fallback[1].1[0])), ["1+draft"]);
    }

    #[test]
    fn long_edits_show_their_first_rows_and_count_the_rest() {
        let content = "x\n".repeat(DIFF_ROWS + 7);
        let input = json!({"content": content});
        let prepared = Prepared::new("a.txt", &hunks(ToolKind::Write, &input, None));
        assert_eq!(prepared.rows.len(), DIFF_ROWS);
        assert_eq!((prepared.hidden, prepared.added), (7, DIFF_ROWS + 7));
    }

    #[test]
    fn each_side_holds_its_lines_and_rows_draw_from_theirs() {
        let result = result(vec![reported(1, 1, &[" a", "-b", "+c"])]);
        let prepared = Prepared::new("a.rs", &hunks(ToolKind::Edit, &json!({}), Some(&result)));
        assert_eq!(&*prepared.sides[0], "a\nb\n");
        assert_eq!(&*prepared.sides[1], "a\nc\n");
    }

    /// Opening a long diff styles the rows drawn, from their own tokens,
    /// and keeps few styled however far it scrolls.
    #[gpui::test]
    fn a_long_diff_styles_only_the_rows_drawn(cx: &mut gpui::TestAppContext) {
        let lines = (0..10_000)
            .map(|i| (Sign::Same, format!("line {i}")))
            .collect();
        let hunk = Hunk {
            start: Some((1, 1)),
            lines,
        };
        let mut prepared = Prepared::capped("a.rs", &[hunk], usize::MAX);
        assert!(prepared.sides[0].is_empty());
        cx.update(|cx| {
            let view = cx.new(|_| ()).entity_id();
            let drawn = prepared.segments(5000..5040, None, view, cx);
            assert_eq!(drawn.len(), 40);
            assert_eq!(&*drawn[0][0].text, "line 5000");
            assert_eq!(prepared.styled.len(), 40);
            assert_eq!(prepared.segments(9990..10_020, None, view, cx).len(), 10);
            for start in (0..10_000).step_by(40) {
                prepared.segments(start..start + 40, None, view, cx);
            }
            assert!(prepared.styled.len() <= STYLED_ROWS);
            prepared.drop_styled_rows();
            assert!(prepared.styled.is_empty());
            assert_eq!(
                &*prepared.segments(5000..5001, None, view, cx)[0][0].text,
                "line 5000"
            );
        });
        let Row::Line { range, .. } = prepared.rows[5000].clone() else {
            panic!("a gap");
        };
        let token = (
            range.start..range.start + 4,
            markup::highlight::Token::Keyword,
        );
        prepared.tokens[1] = Some(vec![(0..4, token.1), token].into());
        let colors = chasm_markup_view::MarkupStyle::github(true).syntax.unwrap();
        let styled = prepared.style(5000, Some(&colors));
        let texts: Vec<&str> = styled.iter().map(|s| &*s.text).collect();
        assert_eq!(texts, ["line", " 5000"]);
        assert_eq!(
            styled.iter().map(|s| s.color.is_some()).collect::<Vec<_>>(),
            [true, false]
        );
    }

    #[test]
    fn copied_hunks_are_unified_diff_hunks() {
        let hunk = |start, lines: &[(Sign, &str)]| Hunk {
            start,
            lines: lines.iter().map(|(s, l)| (*s, (*l).to_owned())).collect(),
        };
        let mut out = String::new();
        unified(
            &[
                hunk(
                    Some((10, 10)),
                    &[(Sign::Same, "a"), (Sign::Removed, "b"), (Sign::Added, "c")],
                ),
                // A new file's hunk starts before its first line on the old side.
                hunk(Some((1, 1)), &[(Sign::Added, "x")]),
                hunk(None, &[(Sign::Removed, "y")]),
            ],
            &mut out,
        );
        assert_eq!(
            out,
            "@@ -10,2 +10,2 @@\n a\n-b\n+c\n@@ -0,0 +1,1 @@\n+x\n@@\n-y\n"
        );
    }

    #[test]
    fn prepared_rows_copy_as_the_patch_they_came_from() {
        let patch = [
            chasm_model::Hunk {
                old_start: 3,
                new_start: 3,
                lines: vec![" a".into(), "-b".into(), "+c".into(), "+d".into()],
            },
            chasm_model::Hunk {
                old_start: 20,
                new_start: 21,
                lines: vec!["-e".into()],
            },
        ];
        let prepared = Prepared::capped("x.rs", &patch_hunks(&patch), usize::MAX);
        assert_eq!(
            prepared.unified("src/x.rs"),
            "--- a/src/x.rs\n+++ b/src/x.rs\n\
             @@ -3,2 +3,3 @@\n a\n-b\n+c\n+d\n\
             @@ -20,1 +20,0 @@\n-e\n"
        );
    }

    #[test]
    fn files_are_highlighted_by_extension_or_name() {
        assert_eq!(lang("/w/src/main.rs"), "rs");
        assert_eq!(lang("/w/Dockerfile"), "Dockerfile");
        assert_eq!(lang("/w/.bashrc"), "bashrc");
        assert_eq!(lang("a.tar.gz"), "gz");
    }

    #[gpui::test]
    fn prepared_segments_recolor_on_theme_change_without_dropping_tokens(
        cx: &mut gpui::TestAppContext,
    ) {
        use chasm_config::{ThemeId, ThemeSetting};

        cx.update(chasm_ui::theme::init);
        let hunk = Hunk {
            start: Some((1, 1)),
            lines: vec![(Sign::Added, "fn main() {}".to_owned())],
        };
        let mut prepared = Prepared::capped("main.rs", &[hunk], usize::MAX);
        let Row::Line { range, .. } = prepared.rows[0].clone() else {
            panic!("expected code row");
        };
        prepared.tokens[1] = Some(
            vec![(
                range.start..range.start + 2,
                markup::highlight::Token::Keyword,
            )]
            .into(),
        );
        prepared.ready = 1;
        prepared.settled = true;

        cx.update(|cx| {
            let view = cx.new(|_| ()).entity_id();
            let keyword = chasm_markup_view::Token::Keyword;
            let dark_colors = style::well_syntax_colors();
            let dark_segs = prepared.segments(0..1, Some(&dark_colors), view, cx);
            assert_eq!(dark_segs[0][0].color, dark_colors.color(keyword));

            chasm_ui::theme::set_theme_config(
                ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
            let latte_colors = style::well_syntax_colors();
            assert_ne!(latte_colors.color(keyword), dark_colors.color(keyword));

            let latte_segs = prepared.segments(0..1, Some(&latte_colors), view, cx);
            assert_eq!(latte_segs[0][0].color, latte_colors.color(keyword));
            // Parsed tokens survived the theme transition intact.
            assert!(prepared.tokens[1].is_some());
        });
    }
}
