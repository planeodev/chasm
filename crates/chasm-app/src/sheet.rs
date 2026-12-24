//! Widgets the modal sheets share: the scrim and panel, titled blocks of
//! rows, buttons and notes.

use chasm_protocol::FetchError;
use gpui::{AnimationExt, FocusHandle, FontWeight, SharedString, Window, div, prelude::*, px};

use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::style::modal_shadow;

pub(crate) fn checking(what: &str, cx: &gpui::App) -> gpui::AnyElement {
    div()
        .h(style::r(36.))
        .flex()
        .items_center()
        .gap(style::r(9.))
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(crate::icons::beside_text(
            crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::run()),
            style::ty::LABEL,
            cx,
        ))
        .child(SharedString::from(what.to_owned()))
        .into_any_element()
}

pub(crate) fn note(text: &str, color: gpui::Rgba) -> gpui::Div {
    div()
        .ty(style::ty::LABEL)
        .text_color(color)
        .child(SharedString::from(text.to_owned()))
}

/// An error message inside a sheet, under or in place of the field it
/// concerns: an icon at the start of the first line, then the text in
/// sentence case, in a muted red rather than the full alarm of a
/// destructive button. It starts at the field's left edge, so it reads as
/// part of the form.
pub(crate) fn inline_error(text: &str) -> gpui::Div {
    let ty = style::ty::LABEL;
    let color = style::mix(style::fail(), 0.55, style::muted());
    div()
        .flex()
        .items_start()
        .gap(style::r(7.))
        .ty(ty)
        .text_color(color)
        .child(
            div()
                .flex_none()
                .h(ty.line)
                .flex()
                .items_center()
                .child(icon(Icon::Warn, style::icon::I13).text_color(color)),
        )
        .child(
            div()
                .min_w_0()
                .child(SharedString::from(sentence_case(text))),
        )
}

/// `text` with its first letter capitalised and a full stop at the end,
/// for messages that come from chasmd or git as bare lowercase phrases.
pub(crate) fn sentence_case(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with(['.', '!', '?', '…', ':']) && !out.contains('\n') {
        out.push('.');
    }
    out
}

/// A bordered list under a tinted heading.
pub(crate) fn block(
    glyph: Icon,
    heading: String,
    color: gpui::Rgba,
    rows: Vec<gpui::Div>,
) -> gpui::AnyElement {
    block_with(glyph, heading, color, rows, None)
}

/// A [`block`] with `action` at the right of its heading.
pub(crate) fn block_with(
    glyph: Icon,
    heading: String,
    color: gpui::Rgba,
    rows: Vec<gpui::Div>,
    action: Option<gpui::AnyElement>,
) -> gpui::AnyElement {
    let ok = matches!(glyph, Icon::Check);
    div()
        .flex()
        .flex_col()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::border())
        .overflow_hidden()
        .ty(style::ty::LABEL)
        .child(
            div()
                .flex()
                .items_center()
                .gap(style::r(8.))
                .px(style::r(11.))
                .py(style::r(8.))
                .bg(if ok {
                    style::panel2()
                } else {
                    style::mix(color, 0.08, style::panel())
                })
                .text_color(color)
                .child(icon(glyph, style::icon::I13).text_color(if ok {
                    style::run()
                } else {
                    color
                }))
                .child(div().flex_1().child(SharedString::from(heading)))
                .children(action),
        )
        .children(rows)
        .into_any_element()
}

/// A small text button, as a block's heading or row has.
pub(crate) fn small_action(
    id: (&'static str, usize),
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(style::r(6.))
        .rounded(style::radius::R6)
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::MEDIUM)
        .text_color(style::text2())
        .cursor_pointer()
        .hover(|s| s.bg(style::panel2()).text_color(style::text()))
        .child(label)
}

/// A row of a [`block`]: a one-character kind, what, and a note on the
/// right.
pub(crate) fn line(key: &str, color: gpui::Rgba, what: String, detail: String) -> gpui::Div {
    div()
        .h(style::r(27.))
        .flex()
        .items_center()
        .gap(style::r(9.))
        .px(style::r(11.))
        .border_t_1()
        .border_color(style::border())
        .child(
            div()
                .w(style::r(12.))
                .flex_none()
                .text_center()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(SharedString::from(key.to_owned()))
                .beside(style::ty::CAPTION.mono(), style::ty::CAPTION),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(style::text2())
                .child(SharedString::from(what))
                .beside(style::ty::CAPTION.mono(), style::ty::CAPTION),
        )
        .child(
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(detail)),
        )
}

/// A checkbox with its label and, if it has one, the key that toggles it.
pub(crate) fn checkbox(
    id: &'static str,
    label: impl Into<SharedString>,
    key: Option<&'static str>,
    checked: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(style::r(8.))
        .cursor_pointer()
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .hover(|s| s.text_color(style::text()))
        .child(
            div()
                .size(style::r(14.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .border_1()
                .map(|b| {
                    if checked {
                        b.border_color(style::accent()).bg(style::accent()).child(
                            icon(Icon::Check, style::icon::I10).text_color(style::on_accent()),
                        )
                    } else {
                        b.border_color(style::edge()).bg(style::bg())
                    }
                }),
        )
        .child(label.into())
        .children(key.map(|k| kbd(k, Look::Quiet)))
}

/// The key that does what a button or checkbox does, beside its label, in
/// a colour that reads on `look`.
pub(crate) fn kbd(key: &'static str, look: Look) -> gpui::Div {
    div()
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::NORMAL)
        .text_color(match look {
            Look::Danger => style::mix(style::bg(), 0.7, style::fail()),
            Look::Quiet | Look::Plain => style::faint(),
        })
        .child(key)
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Look {
    Quiet,
    Plain,
    Danger,
}

pub(crate) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    look: Look,
) -> gpui::Stateful<gpui::Div> {
    button_face(id, label, look)
        .cursor_pointer()
        .hover(|s| s.opacity(0.88))
        .active(|s| s.opacity(0.76))
}

/// A [`button`] that can't be pressed now: dimmed, and inert under the
/// pointer. It keeps the button's size, so it holds the button's place.
pub(crate) fn button_off(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    look: Look,
) -> gpui::Stateful<gpui::Div> {
    button_face(id, label, look).opacity(0.45).cursor_default()
}

fn button_face(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    look: Look,
) -> gpui::Stateful<gpui::Div> {
    let (bg, border, fg) = match look {
        Look::Quiet => (style::panel(), style::panel(), style::muted()),
        Look::Plain => (style::panel2(), style::edge(), style::text()),
        Look::Danger => (style::fail(), style::fail(), style::bg()),
    };
    div()
        .id(id)
        .h(style::r(26.))
        .px(style::r(11.))
        .flex()
        .items_center()
        .gap(style::r(6.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .ty(style::ty::LABEL)
        .font_weight(if look == Look::Danger {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .child(label.into())
}

/// Vertical placement of a modal panel within its backdrop.
#[derive(Clone, Copy)]
pub(crate) enum ModalAlign {
    /// Near the top of the viewport, offset by a fraction of viewport height.
    Top(f32),
    /// Centered vertically in the viewport.
    Center,
}

/// Configuration for [`modal_shell`]: backdrop + panel chrome shared by
/// sheets, dialogs, and searchable pickers.
pub(crate) struct ModalShell<'a> {
    pub backdrop_id: gpui::ElementId,
    pub panel_id: gpui::ElementId,
    pub key_context: &'static str,
    pub focus: &'a FocusHandle,
    pub width: gpui::Rems,
    pub align: ModalAlign,
    pub clip: bool,
    pub stop_panel_click: bool,
}

/// The corner radius of a [`modal_shell`] panel.
const MODAL_RADIUS: gpui::Pixels = style::radius::R12;

/// The corner radius of what paints a background to a [`modal_shell`]
/// panel's edge: its radius less its 1 px border. GPUI clips children to a
/// rectangle, not to rounded corners, so such a child rounds its own.
const MODAL_INNER_RADIUS: gpui::Pixels = style::radius::R11;

/// The scrim and modal panel frame shared by sheets and pickers.
pub(crate) fn modal_shell(
    spec: ModalShell<'_>,
    window: &Window,
    build_panel: impl FnOnce(gpui::Stateful<gpui::Div>) -> gpui::AnyElement,
) -> gpui::Stateful<gpui::Div> {
    let viewport = window.viewport_size();
    let mut panel = div()
        .id(spec.panel_id)
        .w(spec.width)
        .max_w(viewport.width - px(48.))
        .flex()
        .flex_col()
        .rounded(MODAL_RADIUS)
        .border_1()
        .border_color(style::edge())
        .bg(style::panel())
        .shadow(modal_shadow());
    if spec.clip {
        panel = panel.overflow_hidden();
    }
    if spec.stop_panel_click {
        panel = panel.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    let backdrop = div()
        .id(spec.backdrop_id.clone())
        .key_context(spec.key_context)
        .track_focus(spec.focus)
        .occlude()
        .child(chasm_ui::float::mark())
        .absolute()
        .inset_0()
        .flex()
        .justify_center();
    let backdrop = match spec.align {
        ModalAlign::Top(frac) => backdrop.items_start().pt(viewport.height * frac),
        ModalAlign::Center => backdrop.items_center(),
    };
    // The scrim is its own layer so that it can fade while the panel
    // rises. Both animations are keyed by the modal's ids, so they run
    // once as it opens and a re-render of an open modal leaves them be.
    let scrim = div()
        .absolute()
        .inset_0()
        .bg(style::modal_scrim())
        .with_animation(
            SharedString::from(format!("{}-scrim-in", spec.backdrop_id)),
            gpui::Animation::new(style::motion::MODAL_FADE_IN).with_easing(gpui::ease_out_quint()),
            |el, t| el.opacity(t),
        );
    let rise = div()
        .relative()
        .flex()
        .child(build_panel(panel))
        .with_animation(
            SharedString::from(format!("{}-rise-in", spec.backdrop_id)),
            gpui::Animation::new(style::motion::MODAL_FADE_IN).with_easing(gpui::ease_out_quint()),
            |el, t| el.opacity(t).top(px(style::motion::MODAL_RISE * (1. - t))),
        );
    backdrop.child(scrim).child(rise)
}

/// The 48px search-input header row shared by searchable pickers
/// (`SearchPalette`, `Palette`, `Chooser`).
pub(crate) fn picker_header(
    glyph: crate::icons::Icon,
    editor: gpui::AnyElement,
    trailing: Option<gpui::AnyElement>,
) -> gpui::Div {
    div()
        .flex_none()
        .h(style::r(48.))
        .px(style::r(16.))
        .flex()
        .items_center()
        .gap(style::r(10.))
        .child(crate::icons::icon(glyph, style::icon::I14).text_color(style::faint()))
        .child(div().flex_1().min_w_0().child(editor))
        .children(trailing)
}

/// The 32px key-hint row along the bottom of a searchable picker, its
/// lower corners rounded to the [`modal_shell`] panel's.
pub(crate) fn picker_footer() -> gpui::Div {
    div()
        .flex_none()
        .h(style::r(32.))
        .px(style::r(14.))
        .flex()
        .items_center()
        .gap(style::r(16.))
        .border_t_1()
        .border_color(style::border())
        .bg(style::panel_low())
        .rounded_b(MODAL_INNER_RADIUS)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
}

/// How far what a sheet holds sits from its panel's sides.
pub(crate) const INSET: gpui::Rems = style::r(18.);

/// The scrim and centered panel of a sheet: `head`, its title, above
/// `body` and `foot`, its buttons. In a window too low for all of it, the
/// body scrolls and the other two stay in view.
pub(crate) fn sheet(
    key_context: &'static str,
    focus: &FocusHandle,
    window: &Window,
    head: impl IntoElement,
    body: impl IntoElement,
    foot: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    let body = chasm_ui::scroll_edges::shaded(
        div()
            .id("sheet-body")
            .min_h_0()
            .overflow_y_scroll()
            .px(INSET)
            .child(body),
    );
    sheet_around(key_context, focus, window, head, body, foot)
}

/// A [`sheet`] whose `middle` does its own scrolling, such as a bordered
/// list: it reaches the panel's sides, and has to shrink (`min_h_0`) when
/// the panel is at its full height.
pub(crate) fn sheet_around(
    key_context: &'static str,
    focus: &FocusHandle,
    window: &Window,
    head: impl IntoElement,
    middle: impl IntoElement,
    foot: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    let max_h = window.viewport_size().height * 0.8;
    modal_shell(
        ModalShell {
            backdrop_id: SharedString::from(format!("{key_context}-backdrop")).into(),
            panel_id: SharedString::from(format!("{key_context}-panel")).into(),
            key_context,
            focus,
            width: style::r(520.),
            align: ModalAlign::Top(0.13),
            clip: false,
            stop_panel_click: false,
        },
        window,
        |panel| {
            panel
                .debug_selector(|| "sheet-panel".to_owned())
                .max_h(max_h)
                .gap(style::r(12.))
                .py(style::r(16.))
                .child(div().flex_none().px(INSET).child(head))
                .child(middle)
                .child(div().flex_none().px(INSET).child(foot))
                .into_any_element()
        },
    )
}

/// The text role of a sheet's [`title`]. Text beside a title, in a row
/// that centres its children, takes [`Typed::ty_beside`] with this as the
/// base to share the title's baseline.
///
/// [`Typed::ty_beside`]: style::Typed::ty_beside
pub(crate) const TITLE: style::ty::Type = style::ty::BODY;

/// A sheet's title: `prefix`, then `name` in mono on its baseline.
pub(crate) fn title(prefix: &str, name: &str, cx: &gpui::App) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(style::r(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .ty(TITLE)
        .text_color(style::strong())
        .child(SharedString::from(prefix.to_owned()))
        .when(!name.is_empty(), |d| {
            d.child(
                div()
                    .ty_beside(style::ty::UI.mono(), TITLE, cx)
                    .child(SharedString::from(format!("{name}?"))),
            )
        })
}

pub(crate) fn fetch_error(e: &FetchError) -> String {
    match e {
        FetchError::NotFound {} => "it isn't there any more".into(),
        FetchError::Superseded {} => "another request replaced it".into(),
        FetchError::Internal { message } => message.clone(),
    }
}
