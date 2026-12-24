//! Title and snippet styling for history hits in Search and History.

use std::ops::Range;

use chasm_protocol::{Harness, HistoryHit, HistorySnippet, Key, Row};
use gpui::{
    App, Div, FontWeight, HighlightStyle, ParentElement, SharedString, Styled, StyledText, div,
    prelude::FluentBuilder as _,
};

use crate::search::Ran;
use crate::style::Typed as _;
use crate::{harness, style};

/// `hit`'s title as shown, and where the query matched it: each session
/// it mentions named by that session's title in the `Index`. Empty if it
/// has none.
pub(crate) fn shown_title(hit: &HistoryHit, cx: &App) -> (String, Vec<(u32, u32)>) {
    let matches: Vec<(usize, usize)> = (hit.title_matches.iter())
        .map(|&(s, e)| (s as usize, e as usize))
        .collect();
    let hub = crate::sync::SyncHub::try_global(cx);
    let rows = hub.as_ref().and_then(|h| h.read(cx).index());
    let (title, matches) = chasm_model::with_session_titles_mapped(&hit.title, &matches, |id| {
        match rows?.get(&Key::Session { id })? {
            Row::Session(s) => s.title.clone(),
            _ => None,
        }
    });
    let matches = (matches.into_iter())
        .map(|(s, e)| (s as u32, e as u32))
        .collect();
    (title, matches)
}

/// Where a hit ran, for the second line of its row: a worktree as
/// `project › branch`, any other path as its last two components, the
/// parent faint and the leaf muted. One whose directory is `gone` is
/// struck through and all faint.
pub(crate) fn place_line(ran: &Ran, gone: bool, cx: &App) -> Div {
    let mono = style::ty::CAPTION.mono();
    let drop = mono.drop_beside(style::ty::CAPTION, cx);
    let line = div()
        .min_w_0()
        .truncate()
        .relative()
        .top(drop)
        .ty(mono)
        .when(gone, |d| d.line_through());
    match ran {
        Ran::Worktree(text) => line.child(SharedString::from(text.clone())),
        Ran::Path(path) => {
            let (parent, leaf) = last_two(path);
            let leaf_color = if gone { style::faint() } else { style::muted() };
            // One run of text, so the line truncates as a whole.
            line.child(
                StyledText::new(format!("{parent}{leaf}")).with_highlights([(
                    parent.len()..parent.len() + leaf.len(),
                    HighlightStyle {
                        color: Some(leaf_color.into()),
                        ..Default::default()
                    },
                )]),
            )
        }
    }
}

/// `path` split before its last component, the parent kept with its
/// trailing slash and only its own name; all of it as the leaf when it
/// has no components.
fn last_two(path: &str) -> (&str, &str) {
    let trimmed = path.trim_end_matches('/');
    let Some((head, leaf)) = trimmed.rsplit_once('/') else {
        return ("", if trimmed.is_empty() { path } else { trimmed });
    };
    let start = head.rfind('/').map_or(0, |i| i + 1);
    (&trimmed[start..=head.len()], leaf)
}

/// The marker on a row of a session Chasm runs.
pub(crate) fn open_in_chasm() -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(4.))
        .child(div().size(style::r(6.)).rounded_full().bg(style::run()))
        .child("open in Chasm")
}

/// `no audit`: the words of the query the session holds nowhere, but for
/// those its row shows in `ran`, as a branch's name isn't searched; `None`
/// without any.
pub(crate) fn missing(hit: &HistoryHit, ran: Option<&Ran>) -> Option<String> {
    let shown = match ran {
        Some(Ran::Worktree(text) | Ran::Path(text)) => text.to_lowercase(),
        None => String::new(),
    };
    let missing: Vec<&str> = (hit.missing.iter())
        .map(String::as_str)
        .filter(|word| !shown.contains(&word.to_lowercase()))
        .collect();
    (!missing.is_empty()).then(|| format!("no {}", missing.join(", ")))
}

/// A row's right-hand column: its age, with the session's prompt count
/// beneath. It never shrinks.
pub(crate) fn age_column(hit: &HistoryHit, ago: String) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .items_end()
        .gap(style::r(2.))
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(
            div()
                .child(SharedString::from(ago))
                .beside(style::ty::CAPTION, style::ty::UI),
        )
        .children(prompt_count(hit))
}

/// `51 prompts`: the number brighter than the unit, all faint for one.
/// None when the session has no prompts or they weren't counted.
fn prompt_count(hit: &HistoryHit) -> Option<StyledText> {
    let n = hit.counts?.prompts;
    let text = prompt_text(n)?;
    let number = n.to_string().len();
    let text = StyledText::new(text);
    Some(if n > 1 {
        text.with_highlights([(
            0..number,
            HighlightStyle {
                color: Some(style::text2().into()),
                ..Default::default()
            },
        )])
    } else {
        text
    })
}

/// `2 prompts · 60 replies · 224 tool calls`, the numbers brighter than
/// their units and a kind with none left out; None when nothing was
/// counted.
pub(crate) fn stats_line(hit: &HistoryHit) -> Option<StyledText> {
    let counts = hit.counts?;
    let kinds = [
        (counts.prompts, "prompt"),
        (counts.replies, "reply"),
        (counts.tool_calls, "tool call"),
    ];
    let mut text = String::new();
    let mut numbers = Vec::new();
    for (n, unit) in kinds.into_iter().filter(|(n, _)| *n > 0) {
        if !text.is_empty() {
            text.push_str(" · ");
        }
        let start = text.len();
        let digits = n.to_string();
        numbers.push((
            start..start + digits.len(),
            HighlightStyle {
                color: Some(style::text2().into()),
                ..Default::default()
            },
        ));
        let plural = match (n, unit) {
            (1, _) => unit.to_owned(),
            (_, "reply") => "replies".to_owned(),
            _ => format!("{unit}s"),
        };
        text.push_str(&format!("{digits} {plural}"));
    }
    (!text.is_empty()).then(|| StyledText::new(text).with_highlights(numbers))
}

fn prompt_text(n: u32) -> Option<String> {
    match n {
        0 => None,
        1 => Some("1 prompt".to_owned()),
        _ => Some(format!("{n} prompts")),
    }
}

/// `hit`'s title, [`shown_title`], or that it has none.
pub(crate) fn title_text(hit: &HistoryHit, cx: &App) -> String {
    match shown_title(hit, cx).0 {
        title if title.is_empty() => "Untitled session".to_owned(),
        title => title,
    }
}

pub(crate) fn title(hit: &HistoryHit, cx: &App) -> Div {
    let (text, matches) = shown_title(hit, cx);
    let title = if text.is_empty() {
        StyledText::new("Untitled session")
    } else {
        let ranges = valid(&text, &matches, 0);
        StyledText::new(text).with_highlights(ranges.into_iter().map(|r| (r, matched())))
    };
    div()
        .min_w_0()
        .truncate()
        .ty(style::ty::UI)
        .text_color(if hit.title.is_empty() {
            style::faint()
        } else {
            style::text()
        })
        .child(title)
}

pub(crate) fn snippet(hit: &HistoryHit) -> Option<Div> {
    hit.snippet.as_ref().map(|s| {
        let (text, ranges) = snippet_content(hit.harness, s);
        div()
            .min_w_0()
            .truncate()
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(StyledText::new(text).with_highlights(ranges))
    })
}

fn snippet_content(
    harness: Harness,
    snippet: &HistorySnippet,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let who = if snippet.user {
        "You: ".to_owned()
    } else {
        format!("{}: ", harness::short_name(harness))
    };
    // A cut-off excerpt ends in "…", which the row's own truncation would
    // follow with another; the line's end draws it.
    let body = snippet.text.strip_suffix('…').unwrap_or(&snippet.text);
    let text = format!("{who}{body}");
    let mut ranges = vec![(
        0..who.len(),
        HighlightStyle {
            color: Some(
                if snippet.user {
                    style::accent()
                } else {
                    style::run()
                }
                .into(),
            ),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        },
    )];
    ranges.extend(
        valid(&text, &snippet.matches, who.len())
            .into_iter()
            .map(|r| (r, matched())),
    );
    (text, ranges)
}

/// `ranges` of `text` that are valid to highlight, in order.
fn valid(text: &str, ranges: &[(u32, u32)], shift: usize) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = ranges
        .iter()
        .map(|&(s, e)| (s as usize + shift)..(e as usize + shift))
        .filter(|r| {
            r.start < r.end
                && r.end <= text.len()
                && text.is_char_boundary(r.start)
                && text.is_char_boundary(r.end)
        })
        .collect();
    out.sort_by_key(|r| r.start);
    out.dedup_by(|b, a| b.start < a.end);
    out
}

/// How a search hit's matched text reads: the accent, semibold, with no
/// box, as the palette, minimap and composer mark theirs. A background
/// can't be rounded or padded in a text run, and a square one reads as a
/// block against the line.
fn matched() -> HighlightStyle {
    HighlightStyle {
        color: Some(style::accent().into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_matches_are_shifted_past_the_speaker_prefix() {
        for (user, prefix) in [(true, "You: "), (false, "Antigravity: ")] {
            let snippet = HistorySnippet {
                user,
                text: "héllo".into(),
                matches: vec![(3, 6)],
            };
            let (text, highlights) = snippet_content(Harness::Agy, &snippet);
            assert_eq!(text, format!("{prefix}héllo"));
            assert_eq!(highlights.len(), 2);
            assert_eq!(&text[highlights[0].0.clone()], prefix);
            assert_eq!(&text[highlights[1].0.clone()], "llo");
        }
    }

    #[test]
    fn a_cut_off_snippet_leaves_the_ellipsis_to_the_line() {
        let snippet = HistorySnippet {
            user: true,
            text: "…héllo wor…".into(),
            matches: vec![(6, 9)],
        };
        let (text, highlights) = snippet_content(Harness::Claude, &snippet);
        assert_eq!(text, "You: …héllo wor");
        assert_eq!(&text[highlights[1].0.clone()], "llo");
    }

    #[test]
    fn a_path_shows_its_last_two_components() {
        assert_eq!(last_two("~/code/a__wt/fix-x"), ("a__wt/", "fix-x"));
        assert_eq!(last_two("/code/x/"), ("code/", "x"));
        assert_eq!(last_two("/code"), ("/", "code"));
        assert_eq!(last_two("~/code"), ("~/", "code"));
        assert_eq!(last_two("~"), ("", "~"));
        assert_eq!(last_two("/"), ("", "/"));
    }

    #[test]
    fn only_valid_ranges_are_highlighted() {
        let text = "You: héllo";
        // "hé", shifted past "You: ".
        assert_eq!(valid(text, &[(0, 3)], 5), vec![5..8]);
        // Inside the é, past the end, empty.
        assert!(valid(text, &[(1, 2)], 5).is_empty());
        assert!(valid(text, &[(0, 40)], 5).is_empty());
        assert!(valid(text, &[(3, 3)], 5).is_empty());
        // Of overlapping ranges, the first stays.
        assert_eq!(valid(text, &[(3, 6), (0, 3), (1, 5)], 5), vec![5..8, 8..11]);
    }
}
