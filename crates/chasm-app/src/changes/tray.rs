//! The tray under the diff: the comments waiting to be sent, who gets
//! them and the send button.

use crate::style::Pressable;
use gpui::{Div, Stateful};

use super::*;

/// A row of the tray's list.
fn listed(id: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(style::space::S8)
        .h(style::height::H26)
        .ty(style::ty::LABEL)
}

/// Why a comment's lines aren't in the diff now.
fn away_tag(why: &'static str) -> Div {
    div()
        .flex_none()
        .ty(style::ty::CAPTION)
        .text_color(style::wait())
        .child(why)
}

/// The file and lines a comment is on, which go to them when clicked.
fn goes_to(path: &str, range: &str) -> Div {
    div()
        .flex_none()
        .max_w(relative(0.4))
        .overflow_hidden()
        .text_ellipsis()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::accent())
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(format!("{}:{range}", basename(path)))
}

/// The one-line text of a comment, clipped to its row.
fn summary(text: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

fn remove_glyph() -> impl IntoElement {
    crate::icons::icon(crate::icons::Icon::X, style::icon::I11).text_color(style::faint())
}

impl ChangesView {
    /// The comments, folded to one row: they are on their lines already.
    /// Open, it lists them, with those the diff doesn't show now; a
    /// comment being written whose lines are out of view is always
    /// listed, so it can't be lost.
    pub(super) fn tray(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.pending();
        // Not drawn under its lines, the comment being written is listed.
        let drawn = self.items.iter().any(|i| matches!(i, Item::Draft(_)));
        let draft_away = (self.drafting.as_ref())
            .filter(|_| !drawn)
            .map(|d| (d, self.draft_away(d)));
        if pending.is_empty() && draft_away.is_none() && self.outcome.is_none() {
            return None;
        }
        let mut list = div()
            .id("changes-comments")
            .flex()
            .flex_col()
            .max_h(window.viewport_size().height / 3.)
            .overflow_y_scroll()
            .px(style::space::S12)
            .pt(style::space::S6)
            .pb(style::space::S4)
            .border_b_1()
            .border_color(style::border());
        if let Some((drafting, why)) = draft_away {
            list = list.child(self.unfinished_entry(drafting, why, cx));
        }
        if self.tray_open {
            for comment in pending {
                list = list.child(self.comment_entry(comment, cx));
            }
        }
        let n = pending.len();
        let away = (pending.iter())
            .filter(|c| self.comment_away(c).is_some())
            .count();
        let toggle = (n > 0).then(|| self.toggle(n, away, cx));
        let outcome = self.outcome.as_ref().map(|(text, ok)| {
            div()
                .flex_1()
                .min_w_0()
                .map(|d| match n {
                    0 => d.overflow_hidden().whitespace_nowrap().text_ellipsis(),
                    _ => d.whitespace_normal(),
                })
                .ty(style::ty::LABEL)
                .text_color(if *ok { style::done() } else { style::fail() })
                .child(SharedString::from(text.clone()))
        });
        // Beside the count and the button it would be cut short.
        let (above, beside) = match n {
            0 => (None, outcome),
            _ => (outcome, None),
        };
        let send = (n > 0).then(|| self.send_button(n, cx));
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(style::border())
                .when(self.tray_open && n > 0 || draft_away.is_some(), |d| {
                    d.child(chasm_ui::scroll_edges::shaded(list))
                })
                .children(above.map(|outcome| {
                    div()
                        .flex()
                        .px(style::space::S12)
                        .pt(style::space::S8)
                        .child(outcome)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S8)
                        .h(style::r(42.))
                        .pl(style::space::S6)
                        .pr(style::space::S10)
                        .children(toggle)
                        .child(div().flex_1().min_w_0().flex().children(beside))
                        .children(send),
                )
                .into_any_element(),
        )
    }

    /// The row of the comment being written when its lines are out of
    /// view: where it goes, what it says so far and a way to discard it.
    fn unfinished_entry(
        &self,
        drafting: &Drafting,
        why: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let text = self.editor.read(cx).text();
        let text = match text.trim() {
            "" => "Unfinished comment".to_owned(),
            text => format!("Unfinished comment: {}", text.replace('\n', " ")),
        };
        listed("changes-unfinished".into())
            .child(
                div()
                    .id("changes-go-draft")
                    .child(goes_to(&drafting.path, &drafting.anchor.range))
                    .tooltip_beside(|_, cx| crate::tooltip::text("Go to it", cx))
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_draft(cx))),
            )
            .child(summary(text).italic().text_color(style::muted()))
            .children(why.map(away_tag))
            .child(
                div()
                    .id("changes-drop-draft")
                    .flex_none()
                    .cursor_pointer()
                    .tooltip_beside(|_, cx| crate::tooltip::text("Discard it", cx))
                    .on_click(cx.listener(|this, _, window, cx| this.cancel_comment(window, cx)))
                    .child(remove_glyph()),
            )
    }

    /// The row of a pending comment in the open list: where it goes, what
    /// it says and a way to remove it.
    fn comment_entry(&self, comment: &Comment, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = comment.id;
        let title = comment.place();
        listed(format!("changes-listed-{id}").into())
            .child(
                div()
                    .id(("changes-go", id as usize))
                    .child(goes_to(&comment.path, &comment.anchor.range))
                    .tooltip_beside(move |_, cx| crate::tooltip::text(title.clone(), cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to_comment(id, cx))),
            )
            .child(summary(comment.text.replace('\n', " ")).text_color(style::text()))
            .children(self.comment_away(comment).map(away_tag))
            .child(
                div()
                    .id(("changes-unlist", id as usize))
                    .cursor_pointer()
                    .tooltip_beside(|_, cx| crate::tooltip::text("Remove", cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_comment(id, cx)))
                    .child(remove_glyph()),
            )
    }

    /// The count of comments that opens and closes the list, and how many
    /// of them are out of view while it is closed.
    fn toggle(&self, n: usize, away: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.tray_open;
        div()
            .id("changes-tray")
            .flex()
            .items_center()
            .gap(style::space::S6)
            .h(style::height::H26)
            .px(style::space::S6)
            .rounded(style::radius::R6)
            .ty(style::ty::LABEL)
            .text_color(style::text2())
            .whitespace_nowrap()
            .cursor_pointer()
            .tinted_to(style::text())
            .tooltip_beside(move |_, cx| {
                crate::tooltip::text(
                    if open {
                        "Hide the comments"
                    } else {
                        "List the comments"
                    },
                    cx,
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.tray_open = !this.tray_open;
                cx.notify();
            }))
            .child(
                crate::icons::icon(
                    if open {
                        crate::icons::Icon::ChevronDown
                    } else {
                        crate::icons::Icon::ChevronUp
                    },
                    style::icon::I11,
                )
                .text_color(style::faint()),
            )
            .child(plural(n, "comment", "comments"))
            .when(away > 0 && !open, |d| {
                d.child(
                    div()
                        .text_color(style::wait())
                        .child(format!("{away} out of view"))
                        .beside(style::ty::CAPTION, style::ty::LABEL),
                )
            })
    }

    /// The button that sends the `n` comments to the agent working in the
    /// worktree, and says why it can't.
    fn send_button(&self, n: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let sending = self.sending.is_some();
        let to = self.recipient.as_ref().map(|r| r.title.clone());
        let label = match (&to, sending) {
            (_, true) => "Sending…".to_owned(),
            (Some(to), false) => format!("Send to {}", short(to, 34)),
            (None, false) => "Send to agent".to_owned(),
        };
        let editing = self.editing();
        let enabled = to.is_some() && !sending && !editing;
        let tip = match (&to, self.recipient.as_ref().is_some_and(|r| r.working)) {
            (None, _) => "No agent works in this worktree".to_owned(),
            (Some(_), _) if editing => "Save or cancel the comment being edited first".to_owned(),
            (Some(to), busy) => format!(
                "Send the {} to {to} as one prompt{}",
                if n == 1 { "comment" } else { "comments" },
                if busy {
                    ", queued until it finishes"
                } else {
                    ""
                }
            ),
        };
        crate::chat::ui::button(
            "changes-send",
            label,
            crate::chat::ui::Tone::Primary,
            enabled,
        )
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.send(cx)))
        })
    }
}
