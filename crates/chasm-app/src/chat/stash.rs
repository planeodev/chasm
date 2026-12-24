//! The session's stashed drafts: the Stash tab over the composer
//! (`.stasht`) and the drawer it opens (`.sdrawer`), which restores a
//! stashed draft into the composer or deletes it. While the composer
//! answers a form, the tab shows the follow-up set aside instead.

use chasm_model::ActionId;
use chasm_ui::tip::Beside as _;
use gpui::{AnyElement, Context, Focusable as _, SharedString, div, prelude::*, relative};

use super::{ChatView, Mode, attachments};
use crate::actions::Busy;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// The rows the drawer shows before it scrolls.
const MAX_ROWS: f32 = 10.;

impl ChatView {
    /// Stashes the composer's draft, by the `stash-draft` key.
    pub(super) fn stash(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Active {
            return;
        }
        self.adopt_recalled(cx);
        let session = self.session;
        if self.actions.update(cx, |a, cx| a.stash(session, cx)) {
            self.stash_open = false;
            cx.notify();
        }
    }

    /// Closes the drawer of stashed drafts; whether it showed, so Escape
    /// does nothing else.
    pub(super) fn close_stash(&mut self, cx: &mut Context<Self>) -> bool {
        let shown = std::mem::take(&mut self.stash_open)
            && self.mode == Mode::Active
            && self.live_ref(cx).is_some_and(|l| !l.stash.is_empty());
        cx.notify();
        shown
    }

    /// The Stash tab, right-aligned over the composer, and its drawer when
    /// open; nothing while no draft is stashed.
    pub(super) fn stash_tab(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.mode != Mode::Active || self.answering.is_some() {
            return None;
        }
        let stash = &self.live_ref(cx)?.stash;
        if stash.is_empty() {
            return None;
        }
        let open = self.stash_open;
        let can_act = self.hub.read(cx).state().can_act();
        let actions = self.actions.read(cx);
        let session = self.session;
        let now = crate::sidebar::now_ms();
        let tab = div()
            .id("stash-tab")
            .debug_selector(|| "stash-tab".to_owned())
            .flex()
            .items_center()
            .gap(style::space::S6)
            .h(style::height::H22)
            .mr(style::space::S14)
            .px(style::space::S9)
            .border_1()
            .border_b_0()
            .border_color(style::edge())
            .rounded_t(style::radius::R6)
            .bg(style::panel())
            .ty(style::ty::CAPTION)
            .text_color(if open { style::text() } else { style::muted() })
            .cursor_pointer()
            .hover(|s| s.text_color(style::text()))
            .tooltip_beside(|_, cx| {
                let tip = match crate::keymap::composer_shortcut("stash-draft", cx) {
                    Some(key) => format!("Stashed drafts. {key} stashes what you are typing."),
                    None => "Stashed drafts.".to_owned(),
                };
                crate::tooltip::text(tip, cx)
            })
            .child("Stash")
            .child(
                div()
                    .text_color(style::faint())
                    .child(SharedString::from(stash.len().to_string()))
                    .beside(style::ty::CAPTION.mono(), style::ty::CAPTION),
            )
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                this.stash_tab_hovered = *hovered;
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.stash_open = !this.stash_open;
                cx.notify();
            }));
        let drawer = open.then(|| {
            let rows = stash.iter().map(|entry| {
                let id = entry.id;
                let enabled = can_act && !actions.is_busy(&Busy::Stashed(session, id));
                let preview = attachments::with_summary(
                    entry.text.trim().lines().next().unwrap_or(""),
                    &entry.attachments,
                );
                div()
                    .id(SharedString::from(format!("stash-{id}")))
                    // Keeps its height; a long list scrolls instead.
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(style::space::S9)
                    .h(style::height::H28)
                    .pl(style::space::S8)
                    .pr(style::space::S4)
                    .rounded(style::radius::R5)
                    .when(!enabled, |d| d.opacity(0.5))
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(style::sel()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.restore_stashed(id, window, cx);
                            }))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(style::text())
                            .child(SharedString::from(preview)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(SharedString::from(crate::sidebar::ago(
                                entry.stashed_ms,
                                now,
                            ))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("stash-drop-{id}")))
                            .flex_none()
                            .p(style::r(4.))
                            .rounded(style::radius::R4)
                            .when(enabled, |d| {
                                d.cursor_pointer().hover(|s| s.bg(style::hover())).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.drop_stashed(id, cx);
                                    }),
                                )
                            })
                            .tooltip_beside(|_, cx| crate::tooltip::text("Delete", cx))
                            .child(icon(Icon::X, style::icon::I10).text_color(style::faint())),
                    )
            });
            chasm_ui::menu::panel()
                .debug_selector(|| "stash-drawer".to_owned())
                .absolute()
                .right_0()
                .bottom(relative(1.))
                .mb(style::r(4.))
                .w(style::r(440.))
                .max_w_full()
                // A press on the tab toggles the drawer instead.
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    if !this.stash_tab_hovered {
                        this.close_stash(cx);
                    }
                }))
                .child(
                    div()
                        .px(style::space::S8)
                        .pt(style::r(5.))
                        .pb(style::r(4.))
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child("Stashed in this session"),
                )
                .child(chasm_ui::scroll_edges::shaded(
                    div()
                        .id("stash-rows")
                        .flex()
                        .flex_col()
                        .max_h(style::r(MAX_ROWS * 28.))
                        .overflow_y_scroll()
                        .children(rows),
                ))
        });
        Some(
            div()
                .id("stash")
                .w_full()
                .flex()
                .justify_end()
                .relative()
                .child(tab)
                .children(drawer)
                .into_any_element(),
        )
    }

    /// The follow-up set aside while the composer answers a form, in the
    /// Stash tab's place; nothing for an empty one.
    pub(super) fn set_aside_tab(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.answering.as_ref()?;
        let draft = (self.actions.read(cx).draft(self.session)).filter(|d| !d.is_blank())?;
        let preview = attachments::with_summary(
            draft.text().trim().lines().next().unwrap_or(""),
            draft.attachments(),
        );
        let tab = div()
            .id("set-aside-tab")
            .debug_selector(|| "set-aside-tab".to_owned())
            .flex()
            .items_center()
            .gap(style::space::S6)
            .min_w_0()
            .max_w(relative(0.7))
            .h(style::height::H22)
            .mr(style::space::S14)
            .px(style::space::S9)
            .border_1()
            .border_b_0()
            .border_color(style::edge())
            .rounded_t(style::radius::R6)
            .bg(style::panel())
            .ty(style::ty::CAPTION)
            .text_color(style::muted())
            .whitespace_nowrap()
            .child(div().flex_none().child("Follow-up set aside"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(style::text2())
                    .child(SharedString::from(preview)),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child("· back when the question closes"),
            );
        Some(
            div()
                .w_full()
                .flex()
                .justify_end()
                .child(tab)
                .into_any_element(),
        )
    }

    /// Takes the stashed draft `id` into the composer, stashing what it
    /// holds in its place.
    fn restore_stashed(&mut self, id: ActionId, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let session = self.session;
        if self
            .actions
            .update(cx, |a, cx| a.restore_stashed(session, id, cx))
        {
            self.stash_open = false;
            let focus = self.editor.read(cx).focus_handle(cx);
            focus.focus(window, cx);
            cx.notify();
        }
    }

    fn drop_stashed(&mut self, id: ActionId, cx: &mut Context<Self>) {
        let session = self.session;
        let action = chasm_protocol::Action::DropStashed { session, stash: id };
        self.actions
            .update(cx, |a, cx| a.act(Busy::Stashed(session, id), action, cx));
    }
}
