//! The chat's small parts after the prototype's CSS: key caps, buttons,
//! status marks and the animated ones (spinner, shimmer, streaming caret).

use gpui::{
    AnyElement, Div, ElementId, FontWeight, Pixels, Rgba, SharedString, Stateful, div, prelude::*,
    px,
};

use crate::icons::{Icon, icon, status_icon};
use crate::style;
use crate::style::Typed as _;

/// How a key cap sits on what holds it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// On its own or on a quiet surface: an outlined cap (`.kh kbd`).
    Outline,
    /// Inside a bordered button: a light fill (`.btn kbd`).
    Fill,
    /// Inside an accent button: a dark fill (`.btn.pri kbd`).
    OnAccent,
    /// An outlined cap picked out in the ask colour, as an option's is under
    /// the pointer.
    Ask,
}

/// A key cap, such as `↵` or an option's number.
pub fn kbd(label: impl Into<SharedString>, cap: Cap) -> Div {
    let base = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_w(style::r(17.))
        .h(style::r(17.))
        .px(style::space::S4)
        .rounded(style::radius::R4)
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::MEDIUM);
    match cap {
        Cap::Outline => base
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .text_color(style::muted()),
        Cap::Ask => base
            .border_1()
            .border_color(style::ask())
            .bg(style::panel2())
            .text_color(style::strong()),
        Cap::Fill => base.bg(style::wash()),
        Cap::OnAccent => base.bg(style::wash_dark()),
    }
    .child(label.into())
}

/// A button's look (`.btn`, `.btn.pri`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Primary,
    Secondary,
}

/// A 26 px button in a card. It takes the pointer only when `enabled`;
/// callers attach the click. Without a label, callers add its content.
pub fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    tone: Tone,
    enabled: bool,
) -> Stateful<Div> {
    let b = div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .h(style::height::H26)
        .px(style::r(11.))
        .flex()
        .items_center()
        .gap(style::space::S7)
        .rounded(style::radius::R6)
        .border_1()
        .ty(style::ty::LABEL)
        .whitespace_nowrap();
    let label: SharedString = label.into();
    let b = if label.is_empty() { b } else { b.child(label) };
    let b = match tone {
        Tone::Primary => b
            .border_color(style::accent())
            .bg(style::accent())
            .text_color(style::on_accent())
            .font_weight(FontWeight::SEMIBOLD)
            .when(enabled, |b| {
                b.hover(|s| {
                    s.bg(style::mix(style::strong(), 0.08, style::accent()))
                        .border_color(style::mix(style::strong(), 0.08, style::accent()))
                })
                .active(|s| {
                    s.bg(style::press_fill(style::accent()))
                        .border_color(style::press_fill(style::accent()))
                })
            }),
        Tone::Secondary => b
            .border_color(style::edge())
            .bg(style::panel2())
            .text_color(style::text())
            .when(enabled, |b| {
                b.hover(|s| s.bg(style::hover()).border_color(style::edge_hover()))
                    .active(|s| s.bg(style::press()).border_color(style::edge_hover()))
            }),
    };
    b.when(enabled, |b| b.cursor_pointer())
        .when(!enabled, |b| b.opacity(0.5))
}

/// A small text button in a strip's header or row (`.qdock .qi button`).
pub fn text_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .px(style::space::S7)
        .py(style::r(3.))
        .rounded(style::radius::R5)
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .when(!enabled, |b| b.opacity(0.5))
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
                .active(|s| s.bg(style::press()).text_color(style::text()))
        })
        .child(label.into())
}

/// A disclosure chevron, turned down when `open`.
pub fn chevron(open: bool, size: gpui::Rems) -> gpui::Svg {
    icon(
        if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        size,
    )
    .text_color(style::faint())
}

/// The thin rule between the parts of a line.
pub fn separator() -> Div {
    div()
        .flex_none()
        .w(style::border::HAIRLINE)
        .h(style::space::S10)
        .bg(style::edge())
}

/// The chip naming a subagent's kind.
pub fn kind_chip(kind: String) -> Div {
    div()
        .flex_none()
        .px(style::r(5.))
        .rounded(style::radius::R4)
        .bg(style::panel2())
        .ty(style::ty::MICRO.mono())
        .text_color(style::muted())
        .child(SharedString::from(kind))
}

/// "+3 −1" in the card's mono figures (`.cds`), `gap` apart, on the
/// baseline of the text of role `base` beside them.
pub fn change_counts<T: std::fmt::Display>(
    (added, removed): (T, T),
    gap: gpui::Rems,
    base: style::ty::Type,
) -> Div {
    let figure = |text: String, color| {
        div()
            .text_color(color)
            .child(text)
            .beside(style::ty::CAPTION.mono(), base)
    };
    div()
        .flex()
        .flex_none()
        .gap(gap)
        .child(figure(format!("+{added}"), style::run()))
        .child(figure(format!("−{removed}"), style::fail()))
}

/// A status dot with a soft halo, as an open request's (`.st.approval`).
pub fn halo_dot(color: Rgba) -> Div {
    div()
        .flex_none()
        .size(style::space::S8)
        .rounded_full()
        .bg(color)
        .shadow(vec![chasm_ui::shadow(
            style::alpha(color, 0.22).into(),
            0.,
            0.,
            3.,
        )])
}

/// A turning ring (`.st.running`), `size` square.
pub fn spinner(size: gpui::Rems, color: Rgba) -> AnyElement {
    status_icon(Icon::StatusRunning, size, color)
}

/// `text` with a highlight sweeping across it (`.shimmer`), from muted
/// to strong; see [`crate::icons::shimmer`].
pub fn shimmer(text: impl Into<SharedString>) -> AnyElement {
    crate::icons::shimmer(text, style::muted(), style::strong())
}

/// The dot that ends a reply still being written, breathing
/// (`.cursor`, `caret-pulse 1.2s ease-in-out infinite`).
pub fn caret() -> AnyElement {
    crate::icons::caret(CARET, style::radius::R3, style::muted().into())
}

/// The streaming caret's size (`.cursor`): a round dot.
const CARET: gpui::Size<gpui::Pixels> = gpui::size(px(6.), px(6.));

/// The streaming caret drawn after the last word of a reply's text
/// (`.cursor`: 4 px after it, its bottom half a pixel above the
/// baseline, about the middle of a lowercase letter), at the text `zoom`.
pub fn inline_caret(zoom: f32) -> chasm_ui::inline_text::Trailing {
    chasm_ui::inline_text::Trailing {
        size: CARET.map(|d| d * zoom),
        gap: px(4.) * zoom,
        drop: px(-0.5) * zoom,
        paint: std::rc::Rc::new(move |bounds, window, cx| {
            crate::icons::paint_caret(
                bounds,
                style::radius::R3 * zoom,
                style::muted().into(),
                window,
                cx,
            )
        }),
    }
}

/// CSS's `ease-out`, near enough, for `t` in 0..=1; later `t` hold at 1.
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t) * (1. - t)
}

/// A card for a question or a request: the panel with a border and a soft
/// ring of `tone`, and a drop shadow. Its parts are [`card_head`], a body,
/// and [`card_foot`].
///
/// GPUI clips children to a rectangle, not to the rounded corners, so
/// the card doesn't clip: a child that fills to its edge rounds its own
/// corners by [`CARD_INNER_RADIUS`], as [`card_foot`] does.
pub fn card(tone: Rgba) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .rounded(CARD_RADIUS)
        .border_1()
        .border_color(style::mix(tone, 0.34, style::border()))
        .bg(style::panel())
        .shadow(vec![chasm_ui::shadow(
            style::shadow().into(),
            12.,
            28.,
            -16.,
        )])
        .ty(style::ty::UI)
        .text_color(style::text())
        // The ring, concentric with the border, where a spread shadow's
        // corners would keep the card's radius.
        .child(chasm_ui::focus_ring(
            CARD_RADIUS,
            px(1.),
            px(3.),
            style::alpha(tone, 0.07).into(),
        ))
}

/// A [`card`]'s corner radius.
const CARD_RADIUS: Pixels = style::radius::R10;

/// The corner radius of what fills a [`card`] to its edge: its own radius
/// less its 1 px border.
pub const CARD_INNER_RADIUS: Pixels = style::radius::R9;

/// A card's first line: `glyph` in `tone` at 14 px in, then what the
/// caller adds, which starts 40 px in.
pub fn card_head(glyph: Icon, tone: Rgba) -> Div {
    div()
        .flex()
        .items_start()
        .gap(style::space::S10)
        .pt(style::r(11.))
        .px(style::space::S14)
        .pb(style::space::S10)
        .ty(style::ty::BODY)
        .child(
            div()
                .flex_none()
                .mt(style::r(3.))
                .child(icon(glyph, style::r(16.)).text_color(tone)),
        )
}

/// A card title's text beside its glyph.
pub fn card_title() -> Div {
    div()
        .flex_1()
        .min_w_0()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::strong())
}

/// A card's option list: rows of one list, set off from the head by a
/// hairline of `tone`.
pub fn card_options(tone: Rgba) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(1.))
        .p(style::space::S4)
        .border_t_1()
        .border_color(style::mix(tone, 0.12, style::border()))
}

/// A card's footer band, its last child: key hints and notes, or with
/// `actions` its buttons.
pub fn card_foot(actions: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(style::space::S8)
        .min_h(style::r(31.))
        .py(if actions {
            style::space::S8
        } else {
            style::space::S6
        })
        .pl(style::space::S14)
        .pr(if actions {
            style::space::S10
        } else {
            style::space::S14
        })
        .border_t_1()
        .border_color(style::border())
        .bg(style::panel_low())
        .rounded_b(CARD_INNER_RADIUS)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
}

/// The fill of an option row under the pointer, picked, or being typed in.
pub fn option_lit() -> Rgba {
    style::mix(style::ask(), 0.09, style::panel())
}

/// An option's row in a card's list. With `enabled` it takes the pointer,
/// and tints under it; its cap and label follow through `group`.
pub fn option_row(id: impl Into<ElementId>, group: &SharedString, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .group(group.clone())
        .flex()
        .items_start()
        .gap(style::space::S9)
        .px(style::space::S10)
        .py(style::space::S6)
        .rounded(style::radius::R6)
        .ty(style::ty::UI)
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(option_lit()))
        })
}

/// An option's number as a key cap, which lights up with its row's `group`
/// under the pointer when `enabled`.
pub fn option_cap(number: impl Into<SharedString>, group: &SharedString, enabled: bool) -> Div {
    div()
        .flex_none()
        .mt(px(1.5))
        .child(kbd(number, Cap::Outline).when(enabled, |k| {
            let group = group.clone();
            k.group_hover(group, |s| {
                s.border_color(style::ask()).text_color(style::strong())
            })
        }))
}
