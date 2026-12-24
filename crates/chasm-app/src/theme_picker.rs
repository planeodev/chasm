//! The theme picker: every theme with a few of its colours, to search or
//! narrow to the dark or the light ones, beside a sample of the app in the
//! highlighted one.
//!
//! The app itself shows the highlighted theme while it is tried
//! ([`crate::themes`]), so the sample is drawn with the app's own styles
//! and shows the theme as it will be. Leaving the picker any way but by
//! keeping a theme puts back what showed before.

use std::ops::Range;

use chasm_config::ThemeId;
use chasm_editor::{Editor, EditorEvent};
use chasm_ui::scheme::{self, ColorScheme};
use chasm_ui::theme;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, KeyBinding, MouseButton, Pixels, ScrollStrategy, SharedString, Subscription,
    UniformListScrollHandle, Window, actions, div, prelude::*, px, uniform_list,
};
use markup::Document;

use crate::chat::diff::{Hunk, Prepared, Sign, draw_row};
use crate::chat::ui::{self, Tone, button};
use crate::chooser::{self, Complete, Confirm, Dismiss, Next, Previous};
use crate::icons::{Icon, icon};
use crate::style::{self, Pressable as _, Typed as _};
use crate::themes::{self, Kinds, Target};

actions!(theme_picker, [NextPage, PreviousPage, PreviousKinds]);

/// A chooser with keys of its own.
const KEY_CONTEXT: &str = "Chooser ThemePicker";

/// The gap between the backgrounds of neighbouring rows. It is part of the
/// rows, half on each side, so the pointer is always on one of them.
const ROW_GAP: f32 = 2.;

/// The height of a row with its gap, a heading's included.
const ROW_PITCH: f32 = 30. + ROW_GAP;

/// How many rows a page key moves.
const PAGE: isize = 10;

/// The list's width beside a sample.
const LIST_W: f32 = 296.;

/// The picker's width with a sample, and without where the window has no
/// room for one.
const WIDTH: f32 = 1060.;
const WIDTH_ALONE: f32 = 460.;

/// How wide the sample's chat is beside a sidebar, where its code fits, and
/// the narrowest it is alone.
const CHAT_W: f32 = 436.;
const CHAT_MIN_W: f32 = 376.;

/// The narrowest the sample's sidebar is: a narrower picker leaves it out.
const SIDEBAR_MIN_W: f32 = 180.;

/// What is beside the sample in the picker: the list, the sample's own
/// padding, and borders.
const BESIDE_SAMPLE: f32 = LIST_W + 2. * 14. + 5.;

/// The shortest picker body whose sample has room for a composer under its
/// chat.
const COMPOSER_MIN_H: f32 = 576.;

/// The reply in the sample. It has every common kind of token.
const SAMPLE: &str = r#"`client.rs` waits longer each time, as [the docs](https://example.com) advise:

```rust
pub fn next(&mut self) -> Option<Duration> {
    if self.tries >= MAX { return None } // give up
    info!("try {} of {MAX}\n", self.tries);
    Some(Duration::from_millis(250 * self.tries))
}
```
"#;

/// The edit in the sample, of `src/client.rs`.
fn sample_edit() -> Prepared {
    let line = |sign, text: &str| (sign, text.to_owned());
    let hunk = Hunk {
        start: Some((41, 41)),
        lines: vec![
            line(Sign::Same, "while let Err(e) = send(&req).await {"),
            line(Sign::Removed, "    sleep(SECOND).await;"),
            line(Sign::Added, "    let wait = retry.next().ok_or(e)?;"),
            line(Sign::Added, "    sleep(wait).await;"),
            line(Sign::Same, "}"),
        ],
    };
    Prepared::new("client.rs", &[hunk])
}

/// After the editor's and the chooser's bindings, so these win in its
/// search field.
pub fn init(cx: &mut App) {
    for ctx in ["ThemePicker", "ThemePicker > Editor"] {
        cx.bind_keys([
            KeyBinding::new("pagedown", NextPage, Some(ctx)),
            KeyBinding::new("pageup", PreviousPage, Some(ctx)),
            KeyBinding::new("shift-tab", PreviousKinds, Some(ctx)),
        ]);
    }
}

/// What ended the picker, with the key that did, if one did: it is still
/// down when the picker goes.
pub enum ThemePickerEvent {
    /// The theme to keep for the picker's target. It stays shown.
    Keep(ThemeId, Option<&'static str>),
    Dismissed(Option<&'static str>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Heading(&'static str),
    Theme(ThemeId),
}

pub struct ThemePicker {
    target: Target,
    /// Whether Esc goes back to the command palette, which opened it.
    from_palette: bool,
    /// Every theme, in [`themes::order`].
    themes: Vec<ThemeId>,
    /// The theme chosen for the target when it opened, which is marked.
    chosen: ThemeId,
    kinds: Kinds,
    /// How many themes of each of [`Kinds::EACH`] the query finds.
    counts: [usize; Kinds::EACH.len()],
    query: Entity<Editor>,
    /// The themes listed, under their headings.
    rows: Vec<Row>,
    /// The highlighted theme's row; `None` while no theme is listed.
    selected: Option<usize>,
    sample: Document,
    edit: Prepared,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<ThemePickerEvent> for ThemePicker {}

impl ThemePicker {
    pub fn new(
        target: Target,
        from_palette: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| theme::editor("", |_| chooser::query_style(), cx));
        let edits = cx.subscribe(&query, |this: &mut Self, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.refilter(cx);
            }
        });
        // An edited theme file changes the list, and its theme's colours.
        let colors = cx.observe_global::<theme::Theme>(|this, cx| {
            let themes = themes::order(theme::custom_themes(cx));
            if themes != this.themes {
                this.themes = themes;
                this.refilter(cx);
            }
            cx.notify();
        });
        // However it goes, a theme tried goes with it.
        let release = cx.on_release(|_, cx| theme::set_preview(None, cx));
        window.focus(&query.read(cx).focus_handle(cx), cx);
        let (_, light, dark) = theme::get(cx).chosen();
        let chosen = match target {
            Target::Theme => theme::chosen(cx),
            Target::Light => light,
            Target::Dark => dark,
        };
        // The chosen theme is always listed at first.
        let kinds = match target.kinds() {
            kinds if kinds.has(chosen) => kinds,
            _ => Kinds::All,
        };
        let mut this = Self {
            target,
            from_palette,
            themes: themes::order(theme::custom_themes(cx)),
            chosen,
            kinds,
            counts: Default::default(),
            query,
            rows: Vec::new(),
            selected: None,
            sample: markup::github::parse(SAMPLE),
            edit: sample_edit(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: [edits, colors, release],
        };
        this.refilter(cx);
        this
    }

    pub fn target(&self) -> Target {
        self.target
    }

    pub fn came_from_palette(&self) -> bool {
        self.from_palette
    }

    /// The theme highlighted.
    pub fn highlighted(&self) -> Option<ThemeId> {
        self.theme_at(self.selected?)
    }

    fn theme_at(&self, at: usize) -> Option<ThemeId> {
        match self.rows.get(at) {
            Some(Row::Theme(id)) => Some(*id),
            _ => None,
        }
    }

    /// The themes the query finds, of every kind.
    fn found(&self, cx: &App) -> Vec<ThemeId> {
        let query = self.query.read(cx).text();
        (self.themes.iter().copied())
            .filter(|t| themes::found(*t, query))
            .collect()
    }

    /// Lists what the query and the kinds leave. The highlighted theme
    /// stays highlighted while it is listed, else the chosen one is.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let was = self.highlighted();
        self.rows.clear();
        let found = self.found(cx);
        self.counts = Kinds::EACH.map(|kinds| found.iter().filter(|t| kinds.has(**t)).count());
        for id in found {
            if !self.kinds.has(id) {
                continue;
            }
            let heading = Row::Heading(themes::section(id));
            if self.rows.iter().rfind(|r| matches!(r, Row::Heading(_))) != Some(&heading) {
                self.rows.push(heading);
            }
            self.rows.push(Row::Theme(id));
        }
        let row_of = |id: ThemeId| {
            (self.rows.iter()).position(|r| matches!(r, Row::Theme(t) if t.same_name(id)))
        };
        // The first row is a heading.
        let first = (!self.rows.is_empty()).then_some(1);
        self.selected = (was.and_then(row_of))
            .or_else(|| row_of(self.chosen))
            .or(first);
        self.highlight(self.selected, ScrollStrategy::Center, cx);
    }

    fn show_kinds(&mut self, kinds: Kinds, cx: &mut Context<Self>) {
        if self.kinds != kinds {
            self.kinds = kinds;
            self.refilter(cx);
        }
    }

    /// Highlights the theme at `at` and shows it.
    fn highlight(&mut self, at: Option<usize>, scroll: ScrollStrategy, cx: &mut Context<Self>) {
        self.selected = at;
        if let Some((at, id)) = at.and_then(|at| Some((at, self.theme_at(at)?))) {
            // A section's first theme comes into view with its heading.
            let above = at.saturating_sub(1);
            let first = matches!(self.rows[above], Row::Heading(_));
            self.scroll
                .scroll_to_item(if first { above } else { at }, scroll);
            theme::set_preview(Some(id), cx);
        }
        cx.notify();
    }

    /// Moves `by` themes on, wrapping by one but stopping at the ends by
    /// more.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let at: Vec<usize> = (0..self.rows.len())
            .filter(|at| self.theme_at(*at).is_some())
            .collect();
        let Some(now) = at.iter().position(|at| Some(*at) == self.selected) else {
            return;
        };
        let (to, n) = (now as isize + by, at.len() as isize);
        let to = match by.abs() {
            1 => to.rem_euclid(n),
            _ => to.clamp(0, n - 1),
        };
        self.highlight(Some(at[to as usize]), ScrollStrategy::Nearest, cx);
    }

    fn keep(&mut self, key: Option<&'static str>, cx: &mut Context<Self>) {
        if let Some(id) = self.highlighted() {
            cx.emit(ThemePickerEvent::Keep(id, key));
        }
    }

    fn dismiss(&mut self, key: Option<&'static str>, cx: &mut Context<Self>) {
        theme::set_preview(None, cx);
        cx.emit(ThemePickerEvent::Dismissed(key));
    }

    /// All, Dark and Light, each with how many themes the query finds.
    fn kinds_control(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(2.))
            .children(
                Kinds::EACH
                    .into_iter()
                    .zip(self.counts)
                    .map(|(kinds, count)| {
                        let on = kinds == self.kinds;
                        div()
                            .id(kinds.label())
                            .debug_selector(move || format!("themes-{}", kinds.label()))
                            .h(style::r(24.))
                            .px(style::r(9.))
                            .flex()
                            .items_center()
                            .gap(style::r(6.))
                            .rounded(style::radius::R6)
                            .ty(style::ty::LABEL)
                            .text_color(if on { style::text() } else { style::muted() })
                            .when(on, |d| d.bg(style::sel()))
                            .when(!on, |d| {
                                d.cursor_pointer()
                                    .tinted_with(style::hover(), style::sel())
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.show_kinds(kinds, cx)
                                    }))
                            })
                            .child(kinds.label())
                            .child(
                                div()
                                    .text_color(style::faint())
                                    .child(SharedString::from(count.to_string()))
                                    .beside(style::ty::CAPTION, style::ty::LABEL),
                            )
                    }),
            )
            .into_any_element()
    }

    fn row(&self, at: usize, cx: &Context<Self>) -> AnyElement {
        let id = match self.rows[at] {
            Row::Theme(id) => id,
            Row::Heading(name) => {
                return div()
                    .h(style::r(ROW_PITCH))
                    .px(style::r(10.))
                    .pb(style::r(4. + ROW_GAP / 2.))
                    .flex()
                    .items_end()
                    .ty(style::ty::CAPTION)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::muted())
                    .child(name)
                    .into_any_element();
            }
        };
        let selected = self.selected == Some(at);
        let group = SharedString::from(format!("theme-row-{at}"));
        let body = div()
            .id("body")
            .size_full()
            .px(style::r(10.))
            .flex()
            .items_center()
            .gap(style::r(10.))
            .rounded(style::radius::R7)
            .when(selected, |d| d.bg(style::sel()))
            .when(!selected, |d| {
                d.group_hover(group.clone(), |s| s.bg(style::hover()))
                    .group_active(group.clone(), |s| s.bg(style::sel()))
            })
            .child(swatch(id))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .ty(style::ty::UI)
                    .text_color(style::text())
                    .child(id.label()),
            )
            .when(id.same_name(self.chosen), |d| {
                d.child(icon(Icon::Check, style::icon::I12).text_color(style::muted()))
            });
        div()
            .id(("theme", at))
            .debug_selector(move || format!("theme-{}", id.as_str()))
            .group(group)
            .w_full()
            .h(style::r(ROW_PITCH))
            .py(style::r(ROW_GAP / 2.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.highlight(Some(at), ScrollStrategy::Nearest, cx);
                if event.click_count() > 1 {
                    this.keep(None, cx);
                }
            }))
            .child(body)
            .into_any_element()
    }

    fn list(&self, cx: &Context<Self>) -> gpui::Div {
        let none = self.rows.is_empty();
        div()
            .relative()
            .flex_none()
            .h_full()
            .px(style::r(6.))
            // The first and last rows bring half a gap of their own.
            .py(style::r(6. - ROW_GAP / 2.))
            .when(none, |d| {
                d.child(
                    div()
                        .debug_selector(|| "themes-empty".to_owned())
                        .px(style::r(10.))
                        .py(style::r(14.))
                        .ty(style::ty::LABEL)
                        .text_color(style::faint())
                        .child("No theme matches."),
                )
            })
            .when(!none, |d| {
                d.child(
                    uniform_list(
                        "themes",
                        self.rows.len(),
                        cx.processor(|this, range: Range<usize>, _, cx| {
                            range.map(|at| this.row(at, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                )
                .child(chasm_ui::scroll_edges::scroll_edges(
                    "themes-edges",
                    &self.scroll,
                ))
            })
    }

    /// The sample edit's lines, highlighted as soon as they can be.
    fn edit_rows(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = style::well_syntax_colors();
        let shown = 0..self.edit.rows.len();
        let code = (self.edit).segments(shown, Some(&colors), cx.entity_id(), cx);
        (self.edit.rows.iter().zip(&code))
            .map(|(row, code)| draw_row(row, code, None, None))
            .collect()
    }

    /// The highlighted theme's name, what keeping it does, and the app in
    /// its colours, with a sidebar as wide as `sidebar` and a `composer`
    /// where there is room for them.
    fn sample(
        &mut self,
        id: ThemeId,
        sidebar: Option<f32>,
        composer: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let origin = match id {
            ThemeId::Custom(theme) => format!("themes/{}", theme.slug),
            _ => "built in".to_owned(),
        };
        let about = format!("{} · {origin}", themes::polarity(id));
        let keep = match self.target {
            Target::Theme => "Use theme",
            Target::Light => "Use in light mode",
            Target::Dark => "Use in dark mode",
        };
        let saves = format!("{}: {}", self.target.key(), id.as_str());
        let rows = self.edit_rows(cx);
        let composer =
            composer.then(|| crate::chat::composer::sample("And stop after ", "30 seconds", cx));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .p(style::r(14.))
            .flex()
            .flex_col()
            .gap(style::r(12.))
            .border_l_1()
            .border_color(style::border())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(style::r(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .ty(style::ty::BODY)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(style::strong())
                                    .child(id.label()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::muted())
                                    .child(SharedString::from(about)),
                            ),
                    )
                    .child(
                        button("theme-keep", keep, Tone::Primary, true)
                            .debug_selector(|| "theme-keep".to_owned())
                            .tooltip(move |_, cx| {
                                crate::tooltip::text(format!("Saves {saves}"), cx)
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.keep(None, cx);
                            })),
                    ),
            )
            .child(app_sample(
                &self.sample,
                theme::zoom(cx),
                edit_sample(rows),
                sidebar,
                composer,
            ))
    }
}

/// A changed file's card, as a chat shows one, its edit open.
fn edit_sample(rows: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R8)
        .overflow_hidden()
        .ty(style::ty::LABEL)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(style::height::H28)
                .px(style::space::S10)
                .bg(style::panel())
                .child(ui::chevron(true, style::icon::I12))
                .child(
                    div()
                        .flex_none()
                        .ty(style::ty::CODE)
                        .text_color(style::text())
                        .child("client.rs"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(style::muted())
                        .child("src/")
                        .beside(style::ty::CAPTION.mono(), style::ty::CODE),
                )
                .child(ui::change_counts((2, 1), style::space::S6, style::ty::CODE)),
        )
        .child(crate::chat::diff::well(rows))
}

/// A theme's background with a few of its colours on it: its accent, then
/// what most code is made of.
pub fn swatch(id: ThemeId) -> gpui::Div {
    let s: &ColorScheme = scheme::get(id);
    let code = &s.syntax;
    div()
        .flex_none()
        .h(style::r(18.))
        .px(style::r(5.))
        .flex()
        .items_center()
        .gap(style::r(3.))
        .rounded(style::radius::R5)
        .border_1()
        .border_color(s.edge)
        .bg(s.bg)
        .children(
            [s.accent, code.keyword, code.function, code.string, code.ty].map(|color| {
                div()
                    .flex_none()
                    .size(style::r(6.))
                    .rounded_full()
                    .bg(color)
            }),
        )
}

/// A small window of the app: the sidebar, a chat with code and an edit,
/// and a terminal. What doesn't fit is cut off at the terminal's top.
fn app_sample(
    reply: &Document,
    zoom: f32,
    edit: gpui::Div,
    sidebar: Option<f32>,
    composer: Option<gpui::Div>,
) -> gpui::Div {
    let sidebar = sidebar.map(|width| {
        crate::sidebar::sample::sidebar(style::r(width))
            .debug_selector(|| "sample-sidebar".to_owned())
    });
    let mut markup = style::chat_markup(true, zoom);
    markup.code_copy = None;
    markup.code_wraps = false;
    let chat = div()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .px(style::r(14.))
        .pt(style::r(12.))
        .flex()
        .flex_col()
        .gap(style::r(12.))
        .child(
            div().flex_none().flex().justify_end().child(
                div()
                    .px(style::r(12.))
                    .py(style::r(7.))
                    .rounded(style::radius::R10)
                    .bg(style::panel2())
                    .ty(style::ty::BODY)
                    .text_color(style::text())
                    .child("Back off between retries"),
            ),
        )
        .child(div().flex_none().child(chasm_markup_view::render(
            reply,
            &markup,
            "theme-sample",
            None,
        )))
        .child(edit);
    div()
        .debug_selector(|| "theme-sample".to_owned())
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .overflow_hidden()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::edge())
        .bg(style::bg())
        .children(sidebar)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(chat)
                .children(composer.map(|composer| {
                    div()
                        .flex_none()
                        .px(style::r(14.))
                        .py(style::r(12.))
                        .debug_selector(|| "sample-composer".to_owned())
                        .child(composer)
                }))
                .child(terminal_sample()),
        )
        // It is only to look at: its link opens nothing.
        .child(div().absolute().inset_0().occlude())
}

/// A command and the terminal's sixteen colours, dark over bright.
fn terminal_sample() -> gpui::Div {
    let t = style::terminal();
    let color = |[r, g, b]: [u8; 3]| gpui::rgb(u32::from_be_bytes([0, r, g, b]));
    let line = |parts: Vec<(&'static str, [u8; 3])>| {
        div()
            .flex()
            .children((parts.into_iter()).map(|(text, c)| div().text_color(color(c)).child(text)))
    };
    div()
        .flex_none()
        .px(style::r(14.))
        .py(style::r(9.))
        .flex()
        .items_center()
        .justify_between()
        .gap(style::r(12.))
        .overflow_hidden()
        .border_t_1()
        .border_color(style::border())
        .bg(color(t.background))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .ty(style::ty::CAPTION.mono())
                .child(line(vec![
                    ("~/webshop ", t.ansi[4]),
                    ("$ ", t.ansi[5]),
                    ("cargo test", t.foreground),
                ]))
                .child(line(vec![
                    ("test result: ", t.foreground),
                    ("ok", t.ansi[2]),
                    (". 42 passed", t.foreground),
                ])),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(style::r(3.))
                .children(t.ansi.chunks(8).map(|half| {
                    div()
                        .flex()
                        .gap(style::r(3.))
                        .children(half.iter().map(|c| {
                            div()
                                .size(style::r(11.))
                                .rounded(style::radius::R3)
                                .bg(color(*c))
                        }))
                })),
        )
}

/// How tall the list and the sample are.
fn body_h(window: &Window) -> Pixels {
    let most = style::r(620.).to_pixels(window.rem_size());
    (window.viewport_size().height * 0.7).min(most)
}

impl Render for ThemePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // What the picker may take of the window, in design px.
        let room =
            (window.viewport_size().width - px(48.)) / style::r(1.).to_pixels(window.rem_size());
        let beside = room >= BESIDE_SAMPLE + CHAT_MIN_W;
        let highlighted = self.highlighted().filter(|_| beside);
        self.query.update(cx, |e, _| {
            e.sync_placeholder(match self.target {
                Target::Theme => "Select a theme",
                Target::Light => "Select the light mode theme",
                Target::Dark => "Select the dark mode theme",
            })
        });
        let kinds = self.kinds_control(cx);
        let list = self.list(cx);
        let sidebar =
            Some(room.min(WIDTH) - BESIDE_SAMPLE - CHAT_W).filter(|width| *width >= SIDEBAR_MIN_W);
        let composer = body_h(window) >= style::r(COMPOSER_MIN_H).to_pixels(window.rem_size());
        let sample = highlighted.map(|id| self.sample(id, sidebar, composer, cx));
        let field = self.query.clone().into_any_element();
        crate::sheet::modal_shell(
            crate::sheet::ModalShell {
                backdrop_id: "theme-picker-backdrop".into(),
                panel_id: "theme-picker".into(),
                key_context: KEY_CONTEXT,
                focus: &self.focus,
                width: style::r(if beside { WIDTH } else { WIDTH_ALONE }),
                align: crate::sheet::ModalAlign::Top(0.1),
                clip: true,
                stop_panel_click: true,
            },
            window,
            |panel| {
                panel
                    .child(crate::sheet::picker_header(
                        Icon::Search,
                        field,
                        Some(kinds),
                    ))
                    .child(
                        div()
                            .flex_none()
                            .h(body_h(window))
                            .flex()
                            .border_t_1()
                            .border_color(style::border())
                            .child(list.map(|d| match beside {
                                true => d.w(style::r(LIST_W)),
                                false => d.w_full(),
                            }))
                            .children(sample),
                    )
                    .child(
                        crate::sheet::picker_footer()
                            .child(chooser::key_hint(&["↑", "↓"], "choose"))
                            .child(chooser::key_hint(&["↵"], "use"))
                            .child(chooser::key_hint(&["tab"], "dark or light"))
                            .child(div().flex_1())
                            .child(chooser::key_hint(
                                &["esc"],
                                if self.from_palette { "back" } else { "close" },
                            )),
                    )
                    .into_any_element()
            },
        )
        .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
        .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
        .on_action(cx.listener(|this, _: &NextPage, _, cx| this.step(PAGE, cx)))
        .on_action(cx.listener(|this, _: &PreviousPage, _, cx| this.step(-PAGE, cx)))
        .on_action(cx.listener(|this, _: &Complete, _, cx| {
            this.show_kinds(this.kinds.step(true), cx);
        }))
        .on_action(cx.listener(|this, _: &PreviousKinds, _, cx| {
            this.show_kinds(this.kinds.step(false), cx);
        }))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.keep(Some("enter"), cx)))
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(Some("escape"), cx)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.dismiss(None, cx)),
        )
    }
}
