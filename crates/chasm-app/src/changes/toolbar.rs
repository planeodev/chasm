//! The panel's header, and the bars over the files and the diff with what
//! changes how those show.

use super::*;
use crate::icons::{Icon, icon};
use crate::prefix::Cmd;
use crate::style::Pressable;

impl ChangesView {
    pub(super) fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let keyed = |id: &'static str, glyph, tip: &'static str, cmd: Cmd| {
            let focus = self.focus.clone();
            let editor_focus = self.editor_focus.clone();
            // Esc closes the panel once there is nothing to step back from.
            let esc = cmd == Cmd::ToggleChanges && !self.steps_back();
            timeline::bar_button(id, glyph, style::icon::I14)
                .cursor_pointer()
                .tinted()
                .tooltip_beside(move |window, cx| {
                    let key = crate::keymap::shortcut(cmd, cx).or_else(|| {
                        (esc && focus.contains_focused(window, cx)
                            && !editor_focus.is_focused(window))
                        .then(|| "esc".to_owned())
                    });
                    crate::tooltip::keyed(tip, key, cx)
                })
        };
        let max = self.maximised;
        let (glyph, tip) = match max {
            true => (Icon::Restore, "Back beside the chat"),
            false => (Icon::Maximise, "Maximise over the chat"),
        };
        let maximise = keyed("changes-maximise", glyph, tip, Cmd::MaximiseChanges)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ChangesEvent::Maximise(!max))));
        let close = keyed("changes-close", Icon::X, "Close", Cmd::ToggleChanges)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChangesEvent::Close)));
        let changes = self.folder.is_none();
        let turns = changes && self.timeline_open() && self.shown().is_some_and(|s| s.has_turns());
        // The menu has it too.
        let turns = turns && !(self.has_pr() && self.tight());
        let by_turn = self.by_turn;
        let group = turns.then(|| {
            let tip = match by_turn {
                true => "Show commits without their turns",
                false => "Group commits by the agent turn that made them",
            };
            div()
                .id("changes-by-turn")
                .relative()
                .flex_none()
                .h(style::height::H22)
                .px(style::space::S8)
                .mr(style::space::S4)
                .flex()
                .items_center()
                .rounded(style::radius::R6)
                .ty(style::ty::CAPTION)
                .whitespace_nowrap()
                .cursor_pointer()
                .map(|d| match by_turn {
                    true => d.bg(style::sel()).text_color(style::text()),
                    false => d.text_color(style::muted()).tinted_to(style::text()),
                })
                .tooltip_beside(move |_, cx| crate::tooltip::keyed(tip, Some("T"), cx))
                .child("By turn")
                .children(crate::dev_control::maybe_target(|| "changes-by-turn"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_by_turn(cx)))
        });
        div()
            .flex_none()
            .h(style::r(43.))
            .pl(style::space::S12)
            .pr(style::space::S6)
            .flex()
            .items_center()
            .gap(style::space::S2)
            .border_b_1()
            .border_color(style::border())
            .child(
                self.branch_label(cx)
                    .relative()
                    .children(self.shown_targets()),
            )
            .when(changes, |d| {
                d.children(self.pr_pill()).children(self.push_pill(cx))
            })
            .child(div().flex_1())
            .children(group)
            .when(changes, |d| d.child(self.header_more(cx)))
            .child(maximise)
            .child(close)
            .into_any_element()
    }

    /// Under dev control, targets that name what the diff shows and how
    /// many files it lists, once those are read.
    fn shown_targets(&self) -> Vec<crate::dev_control::Target> {
        crate::dev_control::when_enabled(|| {
            let (Some(shown), None, Listing::Ready(changes)) =
                (self.drawn(), &self.next, &self.listing)
            else {
                return Vec::new();
            };
            let what = shown.chosen().id();
            let files = changes.files.len();
            [
                format!("changes-shows-{what}"),
                format!("changes-files-{files}"),
            ]
            .into_iter()
            .filter_map(|id| crate::dev_control::maybe_target(|| id))
            .collect()
        })
        .unwrap_or_default()
    }

    /// The branch the panel shows, or where HEAD is on none.
    fn branch_label(&self, cx: &App) -> gpui::Div {
        let label = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .ty(style::ty::UI)
            .text_color(style::strong())
            .whitespace_nowrap();
        let history = self.timeline.history().filter(|_| self.folder.is_none());
        let Some(history) = history else {
            return label.child("Changes");
        };
        let name = |text: String| {
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .ty_beside(style::ty::LABEL.mono(), style::ty::UI, cx)
                .child(SharedString::from(text))
        };
        let label = label.child(
            icon(Icon::Branch, style::icon::I13)
                .flex_none()
                .text_color(style::faint()),
        );
        match (&history.branch, &history.head) {
            (Some(branch), _) => label.child(name(branch.clone())),
            (None, Some(head)) => label
                .child(
                    div()
                        .flex_none()
                        .text_color(style::wait())
                        .child("Detached"),
                )
                .child(name(format!("at {}", short_oid(head))).text_color(style::muted())),
            (None, None) => label.child("No commits yet"),
        }
    }

    /// The bar over the files: their counts, which fold the list, and
    /// beside the chat the controls too.
    pub(super) fn files_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let summary = self.files_summary(cx)?;
        let buttons = (!self.wide()).then(|| self.diff_controls(cx));
        Some(bar().child(summary).children(buttons).into_any_element())
    }

    /// The bar over the diff with the files beside it: what the diff shows,
    /// or while the commits are closed what opens them, and the controls.
    pub(super) fn diff_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.files().is_empty() {
            return None;
        }
        let what = match self.timeline_open() {
            true => div()
                .flex_1()
                .min_w_0()
                .pl(style::space::S6)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .ty(style::ty::UI)
                .text_color(style::text())
                .child(self.scope_place())
                .into_any_element(),
            false => self.opener(cx).into_any_element(),
        };
        Some(
            bar()
                .child(what)
                .children(self.steppers(cx))
                .child(self.diff_controls(cx).pl(style::space::S6))
                .into_any_element(),
        )
    }

    /// The files and their counts, which fold the list.
    fn files_summary(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Listing::Ready(changes) = &self.listing else {
            return None;
        };
        if changes.files.is_empty() || changes.unavailable.is_some() {
            return None;
        }
        let shown: Vec<&ChangedFile> = (changes.files.iter())
            .filter(|f| !(self.hide_tests && review::is_test(&f.path)))
            .collect();
        let (added, deleted) = (shown.iter())
            .filter_map(|f| f.lines)
            .fold((0, 0), |(a, d), (x, y)| (a + x, d + y));
        let mut says = match shown.len() < changes.files.len() {
            true => format!(
                "{} of {}",
                shown.len(),
                plural(changes.files.len(), "file", "files")
            ),
            false => plural(changes.files.len(), "file", "files"),
        };
        if changes.omitted > 0 {
            says.push_str(&format!(", {} more", changes.omitted));
        }
        // Of what else is live, it goes without saying.
        if changes.live && matches!(self.scope, ChangeScope::Turn { .. }) {
            says.push_str(" · up to now");
        }
        let open = self.tree_open;
        let summary = div()
            .id("changes-summary")
            .relative()
            .flex_1()
            .min_w_0()
            .h(style::height::H22)
            .pl(style::r(timeline::ARROW - 6.))
            .pr(style::space::S6)
            .flex()
            .items_center()
            .gap(style::space::S6)
            .rounded(style::radius::R6)
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .tinted_to(style::text())
            .tooltip_beside(move |_, cx| {
                let tip = match open {
                    true => "Hide the file list",
                    false => "Show the file list",
                };
                crate::tooltip::keyed(tip, Some("F"), cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_files(cx)))
            .child(
                icon(
                    if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    style::icon::I11,
                )
                .text_color(style::faint()),
            )
            .child(says)
            .when(self.wide() || !self.narrow(), |d| {
                d.child(counts((added, deleted), style::ty::LABEL))
            })
            .children(crate::dev_control::maybe_target(|| "changes-summary"));
        Some(summary.into_any_element())
    }

    /// How the diff shows its files.
    fn diff_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let all = self.all_files;
        let seg = |id: &'static str, glyph, on: bool, tip: &'static str| {
            div()
                .id(id)
                .relative()
                .w(style::height::H26)
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .when(on, |d| d.bg(style::sel()))
                .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(style::hover())))
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
                .child(icon(glyph, style::icon::I13).text_color(if on {
                    style::text()
                } else {
                    style::muted()
                }))
                .children(crate::dev_control::maybe_target(|| id))
        };
        let segmented = switch()
            // As far from the next icon as the icons are from each other.
            .mr(style::space::S6)
            .child(
                seg("changes-one", Icon::File, !all, "One file at a time")
                    .on_click(cx.listener(|this, _, _, cx| this.set_all_files(false, cx))),
            )
            .child(
                seg(
                    "changes-all",
                    Icon::FilesAll,
                    all,
                    "All files in one scroll",
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_all_files(true, cx))),
            );
        let fits = self.split_fits(self.ch);
        let split_tip = match (fits, self.split_on, self.maximised) {
            (true, true, _) => "Show the diff stacked",
            (true, false, _) => "Show the diff side by side",
            (false, _, true) => "Side by side needs a wider window",
            (false, _, false) => "Side by side needs more room: maximise the panel",
        };
        let split = control(
            "changes-split",
            Icon::SideBySide,
            self.split_on,
            fits,
            split_tip,
        )
        .when(fits, |d| {
            d.on_click(cx.listener(|this, _, _, cx| {
                this.set_split(!this.split_on, cx);
            }))
        });
        let wrap_on = self.wrap_on;
        let wrap_tip = match (self.split_on, wrap_on) {
            (true, _) => "Side by side always wraps long lines",
            (false, true) => "Scroll long lines",
            (false, false) => "Wrap long lines",
        };
        let wrap = control(
            "changes-wrap",
            Icon::Wrap,
            wrap_on,
            !self.split_on,
            wrap_tip,
        )
        .when(!self.split_on, |d| {
            d.on_click(cx.listener(move |this, _, _, cx| {
                this.set_wrap(!wrap_on, cx);
            }))
        });
        let ignore = self.ignore_whitespace;
        let whitespace = control(
            "changes-whitespace",
            Icon::Pilcrow,
            ignore,
            true,
            if ignore {
                "Show whitespace changes"
            } else {
                "Hide whitespace changes"
            },
        )
        .on_click(cx.listener(move |this, _, _, cx| this.set_whitespace(!ignore, cx)));
        let tests = self.tests();
        let hide = self.hide_tests;
        let flask = (tests > 0).then(|| {
            let tip = match hide {
                true => format!("Show {} hidden", plural(tests, "test file", "test files")),
                false => format!("Hide {}", plural(tests, "test file", "test files")),
            };
            control("changes-tests", Icon::Flask, hide, true, tip)
                .when(hide, |d| {
                    d.w_auto().px(style::space::S6).gap(style::space::S2).child(
                        div()
                            .ty(style::ty::MICRO.mono())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tests.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_tests(!hide, cx)))
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S2)
            .child(segmented)
            .child(split)
            .child(wrap)
            .child(whitespace)
            .children(flask)
    }
}

/// The frame of a switch between views, as high as the buttons beside it.
/// Its segments fill it, as far from its line on every side.
pub(super) fn switch() -> gpui::Div {
    div()
        .flex_none()
        .h(style::height::H22)
        .flex()
        .p(px(1.))
        .gap(px(1.))
        .rounded(style::radius::R6)
        .bg(style::bg())
        .border_1()
        .border_color(style::border())
}

/// A bar over the files or the diff.
fn bar() -> gpui::Div {
    div()
        .flex_none()
        .h(style::r(34.))
        .flex()
        .items_center()
        .gap(style::space::S2)
        .px(style::space::S6)
        .border_b_1()
        .border_color(style::border())
}
