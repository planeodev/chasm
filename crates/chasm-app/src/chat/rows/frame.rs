use super::*;

/// The name of a hover group of `row`, `what` it is: unique among those on
/// screen, as a fade needs, which a name shared by every row isn't.
pub(in crate::chat::rows) fn group_name(what: &str, row: &RowKey) -> SharedString {
    format!("{what}-{row:?}").into()
}

pub(in crate::chat::rows) fn is_call(row: &TimelineRow) -> bool {
    matches!(row.item.body, ItemBody::ToolCall { .. })
}

pub(in crate::chat::rows) fn is_thought(row: &TimelineRow) -> bool {
    matches!(row.item.body, ItemBody::Reasoning { .. })
}

/// What separates a call's status from its time.
pub(in crate::chat) const DOT: &str = " · ";

/// `ms` in whole seconds, as `9s` or `3m 05s`; under half a second, `<1s`.
pub(in crate::chat) fn whole_secs(ms: i64) -> String {
    match (ms.max(0) + 500) / 1000 {
        0 => "<1s".to_owned(),
        secs => crate::chat::dock::duration(secs),
    }
}

/// `label` of the time since `since_ms`, gray, kept current each second.
pub(in crate::chat) fn ticking(
    id: ElementId,
    since_ms: i64,
    label: impl Fn(i64) -> String + 'static,
) -> Div {
    div().child(
        div().flex_none().text_color(style::faint()).with_animation(
            id,
            gpui::Animation::new(std::time::Duration::from_secs(1))
                .repeat()
                .with_max_fps(1.),
            move |el, _| el.child(label(crate::sidebar::now_ms() - since_ms)),
        ),
    )
}

/// `body` with the caret under it while `item` streams, unless `caret` is
/// unset because the text draws it, or a note if it was cut off.
pub(in crate::chat::rows) fn text_end(mut body: Div, status: ItemStatus, caret: bool) -> Div {
    if caret && status == ItemStatus::Streaming {
        body = body.child(div().mt(style::space::S4).child(ui::caret()));
    }
    if status == ItemStatus::Interrupted {
        body = body.child(
            div()
                .mt(style::r(4.))
                .ty(style::ty::CAPTION)
                .text_color(style::wait())
                .child("The reply was cut off when the turn ended."),
        );
    }
    body
}

/// The handler that opens or closes `key`.
pub(in crate::chat) fn toggle(
    key: &RowKey,
) -> impl Fn(&mut ChatView, &ClickEvent, &mut Window, &mut Context<ChatView>) + 'static {
    let key = key.clone();
    move |this, _, _, cx| {
        if !this.dragged(cx) {
            this.toggle(key.clone(), cx)
        }
    }
}

/// The space a row keeps above its content, inside the row.
pub(in crate::chat) fn row_gap(gap: Gap) -> gpui::Rems {
    match gap {
        Gap::None => gpui::Rems::ZERO,
        Gap::Top => style::space::S16 + style::space::S8,
        Gap::Tight => style::space::S6,
        Gap::Normal => style::space::S14,
        // `.col > * + .uwrap { margin-top: 10px }` on the column's gap.
        Gap::Turn => style::space::S14 + style::space::S10,
    }
}

/// A row placed in the centered column, indented under its subagents.
pub(in crate::chat::rows) fn frame(row: &Row, content: AnyElement) -> AnyElement {
    let gap = row_gap(row.gap);
    let mut inner = column();
    // Inside a subagent the gap is part of the indent, so its rule runs on.
    inner = if row.depth > 0 {
        inner.child(
            div()
                .ml(style::r(7. + 16. * f32::from(row.depth - 1)))
                .pl(style::r(14.))
                .pt(gap)
                .border_l_1()
                .border_color(style::border())
                .child(content),
        )
    } else {
        inner.pt(gap).child(content)
    };
    let calls = matches!(row.key, RowKey::Run(..) | RowKey::Live(..));
    centered(inner)
        .id(row_id(&row.key))
        .when(calls, |d| d.debug_selector(|| "calls-row".to_owned()))
        .into_any_element()
}

/// The readable column a transcript's rows share: as wide as its pane
/// allows, up to the cap. Place it with [`centered`].
pub(in crate::chat) fn column() -> Div {
    // The viewport and cap determine the width. An automatic flex minimum
    // would also measure the entire row at its min-content width.
    div().w_full().min_w_0().max_w(style::column::MAX_WIDTH)
}

/// `column` centered in its pane, inside the gutters.
pub(in crate::chat) fn centered(column: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(style::column::GUTTER)
        .child(column)
}

/// The status row's line: one height whatever it shows, so the rows
/// above stay where they are as it changes.
pub(in crate::chat::rows) fn status_row() -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(style::height::H24)
        .pl(style::space::S2)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
}

/// What the running turn is doing, with how long it has run.
pub(in crate::chat::rows) fn working_line(since_ms: i64, prior_ms: i64) -> Div {
    let elapsed = div().flex_none().text_color(style::faint()).with_animation(
        "working-for",
        gpui::Animation::new(std::time::Duration::from_secs(1))
            .repeat()
            .with_max_fps(1.),
        move |el, _| {
            let now = crate::sidebar::now_ms();
            let ran = crate::chat::dock::duration((prior_ms + (now - since_ms).max(0)) / 1000);
            el.child(
                div()
                    .child(format!("Working for {ran}"))
                    .beside(style::ty::CAPTION, style::ty::LABEL),
            )
        },
    );
    status_row()
        .child(ui::spinner(style::icon::I11, style::working()))
        .child(ui::shimmer("Working"))
        .child(div().flex_1())
        .child(elapsed)
}

/// How a turn ended, after `ms` of work if known.
pub(in crate::chat::rows) fn ended_text(outcome: Outcome, ms: Option<i64>) -> String {
    let what = match outcome {
        Outcome::Completed => "Worked",
        Outcome::Interrupted => "Stopped",
        Outcome::Failed => "Failed",
    };
    match (ms, outcome) {
        (None, _) => what.to_owned(),
        (Some(ms), Outcome::Completed) => {
            format!("{what} for {}", crate::chat::dock::duration(ms / 1000))
        }
        (Some(ms), _) => format!("{what} after {}", crate::chat::dock::duration(ms / 1000)),
    }
}

/// The id that scopes a row's element state, the same wherever it moves.
pub(in crate::chat::rows) fn row_id(key: &RowKey) -> ElementId {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    ElementId::NamedInteger("row".into(), h.finish())
}

pub(in crate::chat::rows) fn faint_line(text: &'static str) -> Div {
    div()
        .flex()
        .justify_center()
        .h(style::r(24.))
        .items_center()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(text)
}

/// A one-line row of the transcript's column (`.tfold`): a 12 px glyph
/// at 2 px, then what the caller adds.
pub(in crate::chat::rows) fn fold_row(glyph: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(style::height::H24)
        .pl(style::space::S2)
        .max_w_full()
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(glyph)
}

/// A one-line clickable row: chevron, then what the caller adds.
pub(crate) fn fold_header(
    open: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    foldable(fold_row(ui::chevron(open, style::icon::I12)), on_click)
}

/// `row` as a header that folds what it heads on a click.
pub(in crate::chat::rows) fn foldable(
    row: Div,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    row.id("fold")
        .cursor_pointer()
        .hover(|s| s.text_color(style::text()))
        .on_click(on_click)
}

pub(crate) fn ellipsis(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .child(text.into())
}

/// Tool text in code type, selectable as `select`.
pub(in crate::chat::rows) fn pre(text: impl Into<SharedString>, select: Select) -> Div {
    div()
        .ty(style::ty::CAPTION.code())
        .child(plain(text).selectable(Some(select)))
}

/// `text` as one paragraph in the surrounding style.
pub(in crate::chat) fn plain(text: impl Into<SharedString>) -> InlineText {
    InlineText::new(vec![Segment {
        text: text.into(),
        ..Segment::default()
    }])
}

/// The last `n` lines of `text`, and how many came before them.
pub(in crate::chat::rows) fn last_lines(text: &str, n: usize) -> (usize, String) {
    let lines: Vec<&str> = text.trim_end_matches('\n').lines().collect();
    let cut = lines.len().saturating_sub(n);
    (cut, lines[cut..].join("\n"))
}

/// `piece` of a header after a `·`, both in `color`, the dot as far from
/// what comes before it as from `piece`.
pub(in crate::chat::rows) fn dotted(piece: impl IntoElement, color: Rgba) -> Div {
    div()
        .ml(style::space::S4)
        .flex()
        .items_center()
        .gap(style::space::S4)
        .text_color(color)
        .child(div().flex_none().child("·"))
        .child(piece)
}

/// `text` with its first letter lower case, to follow other words.
pub(in crate::chat::rows) fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The id of the body of part `part` of `item`'s markdown. It is the
/// item's own, so that the body's tables keep how the user chose to see
/// them while the item is out of view.
pub(in crate::chat::rows) fn body_id(
    name: &'static str,
    item: &chasm_model::ItemId,
    part: usize,
) -> ElementId {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (item, part).hash(&mut hasher);
    ElementId::NamedInteger(name.into(), hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tail_shows_the_last_lines_a_terminal_would() {
        let out =
            "  Compiling a\n\n\u{1b}[1;32m   Compiling\u{1b}[0m b\nprogress 10%\rprogress 90%\r\n";
        assert_eq!(last_printed(out, 2), ["Compiling b", "progress 90%"]);
        assert_eq!(last_printed(out, 1), ["progress 90%"]);
        assert_eq!(printed(out).len(), 3);
        // A progress bar mid-redraw shows its last state.
        assert_eq!(last_printed("10%\r50%\r", 1), ["50%"]);
        let link = "\u{1b}]8;;file:///a.rs\u{7}a.rs\u{1b}]8;;\u{1b}\\ \u{1b}[?25lok";
        assert_eq!(last_printed(link, 1), ["a.rs ok"]);
        assert!(last_printed("\n  \n", 2).is_empty());
    }
}
