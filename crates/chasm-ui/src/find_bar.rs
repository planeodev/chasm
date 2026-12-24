//! The find bar (`.findbar`): a query field, a count of matches and the
//! buttons that step through them and close it. Every surface that
//! searches its text draws this one over its top right corner and gives
//! it the query's editor, what the count says and what the buttons do.

use editor::EditorStyle;
use gpui::{
    Action, AnyElement, AnyView, App, ClickEvent, Div, Hsla, IntoElement, KeyBinding, Rems,
    SharedString, Stateful, Transformation, Window, div, prelude::*, svg,
};

use crate::assets::{CHEVRON_DOWN_ICON, SEARCH_ICON, X_ICON};
use crate::tip::Beside as _;
use crate::tokens::ty::{self, Typed};
use crate::tokens::{color, height, icon, r, radius, space};

/// The bar with its glyph, to hold a [`field`], a [`count`] and
/// [`button`]s; its edge says whether the query has focus.
pub fn bar(focused: bool) -> Div {
    div()
        .occlude()
        .h(height::H32)
        .pl(space::S10)
        .pr(space::S4)
        .flex()
        .items_center()
        .gap(space::S2)
        .bg(color::panel2())
        .border_1()
        .border_color(if focused {
            color::accent()
        } else {
            color::edge()
        })
        .rounded(radius::R8)
        .shadow(crate::shadow_lg())
        .text_color(color::faint())
        .child(
            svg()
                .path(SEARCH_ICON)
                .flex_none()
                .size(icon::I13)
                .text_color(color::faint()),
        )
}

/// The query's `editor`, in the room the bar gives it.
pub fn field(editor: impl IntoElement) -> Div {
    div()
        .w(r(190.))
        .ml(space::S6)
        .overflow_hidden()
        .child(editor)
}

/// The bar's count of matches, `label`, which says that nothing matches
/// if the flag with it is set. A long one is cut short.
pub fn count(label: Option<(impl Into<SharedString>, bool)>) -> Div {
    div()
        .min_w(r(52.))
        .max_w(r(200.))
        .mr(space::S4)
        .flex_none()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_right()
        .children(label.map(|(label, none)| {
            let label: SharedString = label.into();
            if none {
                div()
                    .text_color(color::fail())
                    .child(label)
                    .beside(ty::CAPTION, ty::LABEL)
            } else {
                div().child(label).beside(ty::CAPTION.mono(), ty::LABEL)
            }
        }))
}

/// What a [`button`] of the bar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    /// A chevron up: the match before.
    Up,
    /// A chevron down: the match after.
    Down,
    Close,
}

/// A square button of the bar showing `glyph`.
pub fn button(id: &'static str, glyph: Glyph) -> Stateful<Div> {
    let (path, size): (_, Rems) = match glyph {
        Glyph::Up | Glyph::Down => (CHEVRON_DOWN_ICON, icon::I12),
        Glyph::Close => (X_ICON, icon::I11),
    };
    let mut drawn = svg()
        .path(path)
        .flex_none()
        .size(size)
        .text_color(color::muted());
    if glyph == Glyph::Up {
        drawn =
            drawn.with_transformation(Transformation::rotate(gpui::radians(std::f32::consts::PI)));
    }
    square(id).child(drawn)
}

/// A square button of the bar holding a short `label`, lit while `on`:
/// an option of the search.
pub fn toggle(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
    square(id)
        .ty(ty::CODE)
        .text_color(color::muted())
        .when(on, |b| b.bg(color::sel()).text_color(color::text()))
        .child(label)
}

fn square(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(height::H24)
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::R5)
        .cursor_pointer()
        .hover(|s| s.bg(color::hover()))
        .active(|s| s.bg(color::press()))
}

/// The tints of what a search found (`mark.fm`) and of the match it is at
/// (`.cur`), as [`crate::selectable::TextSelection::set_found_colors`]
/// takes them.
pub fn found_colors() -> (Hsla, Hsla) {
    let highlights = color::current().highlights;
    (
        highlights.find_bar_found.into(),
        highlights.find_bar_current.into(),
    )
}

/// The query field's text.
pub fn query_style() -> EditorStyle {
    let palette = crate::theme::Palette::current();
    EditorStyle {
        text: color::text().into(),
        caret: color::accent().into(),
        ..palette.inline_editor_style(ty::LABEL)
    }
}

/// Binds `enter` (`next`), `shift-enter` (`previous`), and `escape` (`close`)
/// in both `context` and `"{context} > Editor"`. Call after `chasm_editor::init`.
pub fn bind_keys(
    cx: &mut App,
    context: &str,
    next: impl Action + Clone,
    previous: impl Action + Clone,
    close: impl Action + Clone,
) {
    let field = format!("{context} > Editor");
    for ctx in [Some(context), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("enter", next.clone(), ctx),
            KeyBinding::new("shift-enter", previous.clone(), ctx),
            KeyBinding::new("escape", close.clone(), ctx),
        ]);
    }
}

/// Formats a match count for [`count`]: `None` when the query is empty,
/// `("No matches", true)` when `total == 0`, `("{i+1}/{total}", false)`
/// when `current` is `Some(i)`, and `("{total}", false)` otherwise.
pub fn format_count(query: &str, current: Option<usize>, total: usize) -> Option<(String, bool)> {
    if query.is_empty() {
        return None;
    }
    Some(match (current, total) {
        (_, 0) => ("No matches".to_owned(), true),
        (Some(i), n) => (format!("{}/{n}", i + 1), false),
        (None, n) => (n.to_string(), false),
    })
}

/// Tooltip builder closure for a find bar button.
pub type TooltipBuilder = Box<dyn Fn(&mut Window, &mut App) -> AnyView>;

/// Click handler closure for a find bar button.
pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Configuration for a composite find bar rendered with [`compose`].
pub struct FindBar {
    pub id: &'static str,
    pub context: &'static str,
    pub focused: bool,
    pub editor: AnyElement,
    pub count: Option<(SharedString, bool)>,
    pub count_selector: Option<&'static str>,
    pub toggles: Vec<AnyElement>,
    pub previous_id: &'static str,
    pub previous_tooltip: TooltipBuilder,
    pub on_previous: ClickHandler,
    pub next_id: &'static str,
    pub next_tooltip: TooltipBuilder,
    pub on_next: ClickHandler,
    pub close_id: &'static str,
    pub on_close: ClickHandler,
}

/// Renders a complete find bar with query field, match count, optional toggles,
/// previous/next buttons, and a close button. Callers attach action listeners
/// and positioning on the returned [`Stateful<Div>`].
pub fn compose(spec: FindBar) -> Stateful<Div> {
    let mut count_el = count(spec.count);
    if let Some(selector) = spec.count_selector {
        count_el = count_el.debug_selector(move || selector.to_owned());
    }
    let prev_tip = spec.previous_tooltip;
    let next_tip = spec.next_tooltip;
    let on_prev = spec.on_previous;
    let on_next = spec.on_next;
    let on_close = spec.on_close;
    bar(spec.focused)
        .id(spec.id)
        .key_context(spec.context)
        .child(field(spec.editor))
        .child(count_el)
        .children(spec.toggles)
        .child(
            button(spec.previous_id, Glyph::Up)
                .tooltip_beside(move |window, cx| prev_tip(window, cx))
                .on_click(move |event, window, cx| on_prev(event, window, cx)),
        )
        .child(
            button(spec.next_id, Glyph::Down)
                .tooltip_beside(move |window, cx| next_tip(window, cx))
                .on_click(move |event, window, cx| on_next(event, window, cx)),
        )
        .child(
            button(spec.close_id, Glyph::Close)
                .tooltip_beside(|_, cx| crate::tip::labelled("Close", Some("esc"), cx))
                .on_click(move |event, window, cx| on_close(event, window, cx)),
        )
}
