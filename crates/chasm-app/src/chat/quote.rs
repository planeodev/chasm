//! Quoting a reply: the selected text of an assistant reply goes into the
//! draft as a Markdown blockquote, plain text that every harness reads and
//! that can be edited, with a blank line and the caret after it. Quotes
//! append to the end of the draft in the order taken, so each can be
//! answered under it.
//!
//! A button over the selection, the `>` key and the selection's
//! right-click menu offer it. The selection is taken in the reply it starts
//! in, clipped to that reply's end: a triple-click selects up to the start
//! of what follows, and a drag can run past the reply.

use chasm_ui::tip::Beside as _;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use chasm_model::{ItemBody, ItemStatus, ScopeId};
use chasm_ui::menu::{MenuItem, anchored_menu, menu_panel};
use chasm_ui::selectable::{
    Key, SelectionChanged, SelectionFinished, SelectionStarted, TextSelection,
};
use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, Entity, Focusable, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, Task, Window, div, point, prelude::*,
};

use super::ChatView;
use super::model::RowKey;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// How long the button waits after a double-click, so that a third click
/// selects the paragraph instead of landing on the button.
const DOUBLE_CLICK_WAIT: Duration = Duration::from_millis(500);
/// The button's gap from the line it is by, in design px.
const GAP: f32 = 6.;

#[derive(Default)]
pub(crate) struct QuoteUi {
    /// Whether the button may show: the selection is made, and a
    /// double-click's wait is over.
    ready: bool,
    wait: Option<Task<()>>,
    /// Where the button goes, from where the last frame painted the
    /// selection.
    at: Rc<Cell<Option<Point<Pixels>>>>,
    menu: Option<Menu>,
}

impl QuoteUi {
    fn hide(&mut self) {
        self.ready = false;
        self.wait = None;
        self.at.set(None);
    }

    /// Hides the button and closes the menu.
    pub(super) fn close(&mut self) {
        self.hide();
        self.menu = None;
    }
}

/// The selection's menu, open at a point, with what it quotes and copies
/// as they were when it opened.
struct Menu {
    at: Point<Pixels>,
    quote: String,
    copy: String,
}

/// The selection in a reply, clipped to the reply.
pub(super) struct Quoted {
    /// As a blockquote.
    pub text: String,
    /// The paragraphs it starts and ends in.
    first: Key,
    last: Key,
}

/// The drop shadow under the floating quote button.
fn quote_shadow() -> Vec<gpui::BoxShadow> {
    vec![chasm_ui::shadow(
        style::shadows::quote_shadow().into(),
        6.,
        18.,
        0.,
    )]
}

impl QuoteUi {
    /// Shows the button once a selection is made, after a double-click's
    /// wait, and hides it while a new one is made or none is left.
    pub(crate) fn watch<V: 'static>(
        selection: &Entity<TextSelection>,
        ui: fn(&mut V) -> &mut Self,
        cx: &mut Context<V>,
    ) {
        cx.subscribe(selection, move |this, _, _: &SelectionStarted, _| {
            ui(this).close();
        })
        .detach();
        cx.subscribe(selection, move |this, _, done: &SelectionFinished, cx| {
            ui(this).hide();
            if done.clicks != 2 {
                ui(this).ready = true;
                cx.notify();
                return;
            }
            ui(this).wait = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DOUBLE_CLICK_WAIT).await;
                this.update(cx, |this, cx| {
                    ui(this).ready = true;
                    cx.notify();
                })
                .ok();
            }));
        })
        .detach();
        cx.subscribe(
            selection,
            move |this, selection, _: &SelectionChanged, cx| {
                if selection.read(cx).range().is_none() {
                    ui(this).close();
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub(crate) fn ready(&self) -> bool {
        self.ready && self.menu.is_none()
    }
}

pub(crate) fn is_quote_key(event: &KeyDownEvent) -> bool {
    let key = &event.keystroke;
    let m = key.modifiers;
    key.key_char.as_deref() == Some(">") && !m.platform && !m.control && !m.alt
}

impl ChatView {
    /// The selection as a quote, if it starts in an assistant reply of the
    /// main conversation of a chat being typed into.
    pub(super) fn quoted(&mut self, cx: &mut Context<Self>) -> Option<Quoted> {
        if self.mode != super::Mode::Active {
            return None;
        }
        let selection = self.selection.read(cx);
        let (start, end) = selection.range()?;
        // A selection begun in the gap above a paragraph starts at the end
        // of the one before, which it takes nothing from.
        let first = (selection.paragraphs())
            .skip_while(|(key, _)| *key < start.key)
            .take_while(|(key, _)| *key <= end.key)
            .find(|(key, text)| selection.range_in(*key, text.len()).is_some())?
            .0;
        let ix = first.0 / 2;
        let id = match &self.rows.get(ix)?.key {
            RowKey::Item(ScopeId::Main {}, id) | RowKey::Part(ScopeId::Main {}, id, _)
                if first.0 % 2 == 0 =>
            {
                id.clone()
            }
            _ => return None,
        };
        let hub = self.hub.clone();
        let item = &self.view(hub.read(cx), &ScopeId::Main {})?.get(&id)?.item;
        let ItemBody::AssistantText { text, .. } = &item.body else {
            return None;
        };
        let shown = self.reveals.shown(&id, text, item.status);
        let streaming = shown.status == ItemStatus::Streaming;
        let parsed = match self.markdown.peek(&id) {
            Some(parsed) => parsed,
            None => {
                let text = shown.text.to_owned();
                self.markdown.get(&id, &text, streaming)
            }
        };
        let selection = self.selection.read(cx);
        let mut pieces = Vec::new();
        let mut last = first;
        for (row_ix, row) in self.rows.iter().enumerate().skip(ix) {
            if row_ix * 2 > end.key.0 {
                break;
            }
            let n = match &row.key {
                RowKey::Item(ScopeId::Main {}, other) if row_ix == ix && *other == id => 0,
                RowKey::Part(ScopeId::Main {}, other, n) if *other == id => *n,
                _ => break,
            };
            let Some(part) = parsed.parts.get(n) else {
                break;
            };
            let leaves = markup::quote::leaves(parsed.block(part), part.part);
            for (p, leaf) in leaves.into_iter().enumerate() {
                let key = (row_ix * 2, p + 1);
                if let Some(range) = selection.range_in(key, leaf.text.len()) {
                    last = key;
                    pieces.push((leaf, range));
                }
            }
        }
        let pieces: Vec<_> = pieces.iter().map(|(l, r)| (l, r.clone())).collect();
        let text = markup::quote::markdown(&pieces);
        (!text.is_empty()).then(|| Quoted {
            text: markup::quote::blockquote(&text),
            first,
            last,
        })
    }

    /// Whether a right-click at `at` opens the selection's menu: the
    /// selection can be quoted and `at` is on it.
    pub(super) fn quote_menu_takes(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(quoted) = self.quoted(cx) else {
            return false;
        };
        let selection = self.selection.read(cx);
        let rects = selected_rects(selection.selection_rects(), quoted.first, quoted.last);
        rects.iter().any(|(_, r)| r.contains(&at))
    }

    /// Quotes the selection into the draft. Whether there was one to quote.
    pub(super) fn quote_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(quoted) = self.quoted(cx) else {
            return false;
        };
        self.append_quote(&quoted.text, window, cx);
        true
    }

    /// Adds `quote` to the end of the draft as one edit, and gives the
    /// composer focus with the caret after it.
    pub(crate) fn append_quote(
        &mut self,
        quote: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.editor.clone();
        editor.update(cx, |editor, cx| {
            let (range, text) = markup::quote::append(editor.text(), quote);
            editor.replace_range(range, &text, cx);
        });
        self.selection.update(cx, |s, cx| s.clear(cx));
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// `>` quotes the selection while the transcript has focus.
    pub(super) fn quote_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_quote_key(event) {
            return;
        }
        if !self.selection.focus_handle(cx).is_focused(window) {
            return;
        }
        if self.quote_selection(window, cx) {
            cx.stop_propagation();
        }
    }

    /// A right click on the quotable selection opens its menu there.
    pub(super) fn quote_menu_at(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.quote_menu_takes(event.position, cx) {
            return;
        }
        let Some(quoted) = self.quoted(cx) else {
            return;
        };
        let copy = self.selection.read(cx).selected_text();
        cx.stop_propagation();
        self.quote.menu = Some(Menu {
            at: event.position,
            quote: quoted.text,
            copy,
        });
        cx.notify();
    }

    /// What follows the selection while it may be quoted: a canvas, laid
    /// out after the transcript's rows, that places the button by where
    /// they painted the selection, and the button.
    pub(super) fn render_quote(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let quoted = if self.quote.ready() {
            self.quoted(cx)
        } else {
            None
        };
        let ends = quoted.as_ref().map(|q| (q.first, q.last));
        self.quote
            .overlay(&self.selection, &self.list, ends, Self::quote_selection, cx)
    }
}

impl QuoteUi {
    pub(crate) fn overlay<V: 'static>(
        &self,
        selection: &Entity<TextSelection>,
        list: &gpui::ListState,
        ends: Option<(Key, Key)>,
        quote: fn(&mut V, &mut Window, &mut Context<V>) -> bool,
        cx: &mut Context<V>,
    ) -> (AnyElement, Option<AnyElement>) {
        let selection = selection.clone();
        let list = list.clone();
        let at = self.at.clone();
        let view = cx.entity_id();
        let canvas = gpui::canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let rem = window.rem_size();
                let placed = ends.and_then(|(first, last)| {
                    place(
                        selection.read(cx).selection_rects(),
                        (first, last),
                        list.viewport_bounds(),
                        style::height::H26.to_pixels(rem),
                        style::r(GAP).to_pixels(rem),
                    )
                });
                if placed != at.get() {
                    at.set(placed);
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
            },
        )
        .absolute()
        .size_0()
        .into_any_element();
        let button = self
            .at
            .get()
            .filter(|_| ends.is_some())
            .map(|at| Self::quote_button(at, quote, cx).into_any_element());
        (canvas, button)
    }

    fn quote_button<V: 'static>(
        at: Point<Pixels>,
        quote: fn(&mut V, &mut Window, &mut Context<V>) -> bool,
        cx: &mut Context<V>,
    ) -> impl IntoElement {
        let button = div()
            .id("quote")
            .occlude()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .h(style::height::H26)
            .pl(style::space::S8)
            .pr(style::space::S10)
            .rounded(style::radius::R6)
            .bg(style::panel2())
            .border_1()
            .border_color(style::edge())
            .shadow(quote_shadow())
            .ty(style::ty::LABEL)
            .text_color(style::text())
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .tooltip_beside(|_, cx| crate::tooltip::keyed("Quote in your reply", Some(">"), cx))
            // On press, before a press anywhere else would move the
            // selection it quotes.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    quote(this, window, cx);
                }),
            )
            .child(icon(Icon::Quote, style::icon::I12).text_color(style::text()))
            .child("Quote")
            .child(
                div()
                    .ml(style::space::S4)
                    .text_color(style::faint())
                    .child(">")
                    .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
            );
        anchored_menu(button).position(at)
    }
}

impl ChatView {
    /// The selection's menu, while open.
    pub(super) fn render_quote_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.quote.menu.as_ref()?;
        if self.mode != super::Mode::Active {
            return None;
        }
        let items = [
            MenuItem::action("Quote in reply", true).detail(">"),
            MenuItem::action("Copy", false).detail(chasm_editor::by_platform!("⌘C", "Ctrl+C")),
        ];
        let pick = cx.entity().downgrade();
        let dismiss = pick.clone();
        Some(
            anchored_menu(menu_panel(
                &items,
                move |quote, window, cx| {
                    pick.update(cx, |this, cx| this.quote_menu_pick(quote, window, cx))
                        .ok();
                },
                move |_, cx| {
                    dismiss
                        .update(cx, |this, cx| {
                            this.quote.menu = None;
                            cx.notify();
                        })
                        .ok();
                },
            ))
            .id("quote-menu")
            .position(menu.at)
            .priority(2)
            .into_any_element(),
        )
    }

    fn quote_menu_pick(&mut self, quote: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.quote.menu.take() else {
            return;
        };
        // The chat may have stopped taking input since the menu opened.
        if quote && self.mode != super::Mode::Active {
            cx.notify();
            return;
        }
        if quote {
            self.append_quote(&menu.quote, window, cx);
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(menu.copy));
        }
        cx.notify();
    }
}

/// The painted rectangles of paragraphs `first` to `last`, in reading
/// order.
fn selected_rects(
    rects: &[(Key, Bounds<Pixels>)],
    first: Key,
    last: Key,
) -> Vec<(Key, Bounds<Pixels>)> {
    let mut rects: Vec<_> = (rects.iter())
        .filter(|(key, _)| first <= *key && *key <= last)
        .copied()
        .collect();
    rects.sort_by_key(|(key, _)| *key);
    rects
}

/// Where the button, `height` tall, goes for the selection of paragraphs
/// `ends` painted as `rects` in `view`: `gap` above its first line, or
/// under its last when the first is at the top edge or out of view.
/// `None` when neither is in view.
fn place(
    rects: &[(Key, Bounds<Pixels>)],
    (first, last): (Key, Key),
    view: Bounds<Pixels>,
    height: Pixels,
    gap: Pixels,
) -> Option<Point<Pixels>> {
    let rects = selected_rects(rects, first, last);
    let (top_key, top) = rects.first()?;
    let (bottom_key, bottom) = rects.last()?;
    if bottom.bottom() < view.top() || top.top() > view.bottom() {
        return None;
    }
    // Only the first paragraph's lines tell where the selection starts;
    // one scrolled out of the list isn't painted at all.
    if *top_key == first && top.top() - height - gap >= view.top() {
        return Some(point(top.left().max(view.left()), top.top() - height - gap));
    }
    let under = bottom.bottom() + gap;
    (*bottom_key == last && under + height <= view.bottom())
        .then(|| point(bottom.left().max(view.left()), under))
}

#[cfg(test)]
mod tests {
    use chasm_model::ItemStatus;
    use chasm_ui::selectable::Pos;
    use gpui::{TestAppContext, VisualTestContext, bounds, px, size};

    use super::super::find::tests::{frames, prompt, serve};
    use super::super::tests::{live, mount_split, reply, serve_live};
    use super::*;

    /// Selects from offset `from` of paragraph `first` of row `start` to
    /// offset `to` of paragraph `last` of row `end`. A prompt is
    /// paragraph 0, a reply's from 1.
    fn select(
        chat: &Entity<ChatView>,
        (start, first, from): (usize, usize, usize),
        (end, last, to): (usize, usize, usize),
        cx: &mut VisualTestContext,
    ) {
        chat.update(cx, |c, cx| {
            c.selection.update(cx, |s, cx| {
                let at = |row: usize, para, offset| Pos {
                    key: (row * 2, para),
                    offset,
                };
                s.select(at(start, first, from), at(end, last, to), cx)
            })
        });
    }

    fn draft(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> String {
        chat.read_with(cx, |c, cx| c.editor.read(cx).text().to_owned())
    }

    #[gpui::test]
    fn a_reply_quotes_into_the_end_of_the_draft(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, "hello"))).collect(), 0);
        serve(
            cx,
            vec![
                prompt(0, "Question"),
                reply(
                    1,
                    "Run `just check` first.\n\n- one\n- two",
                    ItemStatus::Complete,
                ),
                prompt(2, "Next question"),
            ],
            None,
        );
        frames(cx);
        let chat = &chats[0];
        // The prompt, the reply's paragraph and two list items, the prompt.
        let rows = chat.read_with(cx, |c, _| c.rows.len());
        assert_eq!(rows, 5);

        // A selection from the prompt doesn't quote; one from the reply
        // that runs into the next prompt quotes up to the reply's end.
        select(chat, (0, 0, 0), (1, 1, 3), cx);
        assert!(chat.update(cx, |c, cx| c.quoted(cx)).is_none());
        select(chat, (1, 1, 4), (4, 0, 4), cx);
        let quoted = chat.update_in(cx, |c, window, cx| c.quote_selection(window, cx));
        assert!(quoted);
        assert_eq!(
            draft(chat, cx),
            "hello\n\n> `just check` first.\n>\n> - one\n> - two\n\n"
        );
        let (composer, cleared) = chat.read_with(cx, |c, cx| {
            (
                c.composer_focus(cx).unwrap(),
                c.selection.read(cx).range().is_none(),
            )
        });
        assert!(cx.update(|window, _| composer.is_focused(window)));
        assert!(cleared);

        // Another quote goes after it, whatever the draft's caret.
        select(chat, (3, 1, 0), (3, 1, 3), cx);
        chat.update_in(cx, |c, window, cx| c.quote_selection(window, cx));
        assert_eq!(
            draft(chat, cx),
            "hello\n\n> `just check` first.\n>\n> - one\n> - two\n\n> two\n\n"
        );
    }

    fn line(key: Key, x: f32, y: f32) -> (Key, Bounds<Pixels>) {
        (key, bounds(point(px(x), px(y)), size(px(200.), px(20.))))
    }

    fn view() -> Bounds<Pixels> {
        bounds(point(px(0.), px(100.)), size(px(800.), px(400.)))
    }

    #[test]
    fn the_button_goes_over_the_first_line_or_under_the_last() {
        let place = |rects: &[(Key, Bounds<Pixels>)]| {
            place(rects, ((2, 1), (4, 2)), view(), px(26.), px(6.))
        };
        let rects = [line((2, 1), 40., 200.), line((4, 2), 10., 260.)];
        assert_eq!(place(&rects), Some(point(px(40.), px(168.))));
        // At the top edge, under the last line.
        let rects = [line((2, 1), 40., 110.), line((4, 2), 10., 160.)];
        assert_eq!(place(&rects), Some(point(px(10.), px(186.))));
        // The first paragraph scrolled out: under the last line too.
        let rects = [line((3, 1), 40., 300.), line((4, 2), 10., 330.)];
        assert_eq!(place(&rects), Some(point(px(10.), px(356.))));
        // Neither fits: hidden.
        let rects = [line((2, 1), 40., 110.), line((4, 2), 10., 480.)];
        assert_eq!(place(&rects), None);
        // Out of view, or another paragraph's lines only.
        assert_eq!(place(&[line((2, 1), 40., 20.)]), None);
        assert_eq!(place(&[line((9, 1), 40., 200.)]), None);
        assert_eq!(place(&[]), None);
    }
}
