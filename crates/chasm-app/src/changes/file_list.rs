//! The changed files over the diff: a flat list beside the chat, each file's
//! name before its folder, and a tree when the panel is maximised.

use super::conflict::Version;
use super::*;
use crate::style::Pressable;

/// The most of the panel's height the list takes over the diff until its
/// line is dragged.
const AUTO_SHARE: f32 = 0.19;

impl ChangesView {
    /// Builds the file tree from the files shown, and selects the first
    /// if the selected one isn't.
    pub(super) fn retree(&mut self) {
        let shown: Vec<(usize, &str)> = (self.files().iter().enumerate())
            .filter(|(_, f)| !(self.hide_tests && review::is_test(&f.path)))
            .map(|(i, f)| (i, f.path.as_str()))
            .collect();
        let paths: Vec<&str> = shown.iter().map(|(_, p)| *p).collect();
        // What is in conflict is what there is to see to.
        let mut rows = tree::rows_first(&paths, &|i| self.conflicted(paths[i]));
        for row in &mut rows {
            if let TreeRow::File { index, .. } = row {
                *index = shown[*index].0;
            }
        }
        let first = rows.iter().find_map(|r| match r {
            TreeRow::File { index, .. } => Some(*index),
            TreeRow::Dir { .. } => None,
        });
        let kept = |index: &usize| {
            (rows.iter()).any(|r| matches!(r, TreeRow::File { index: i, .. } if i == index))
        };
        self.selected = self.selected.filter(kept).or(first);
        self.rows = rows;
        self.show_rows();
    }

    /// Picks the rows drawn: the tree's when maximised, less those under a
    /// collapsed directory, and beside the chat every file in one flat
    /// list, in the same order.
    pub(super) fn show_rows(&mut self) {
        self.tree_shown = match self.laid_wide {
            true => tree::visible(&self.rows, &self.collapsed),
            false => (self.rows.iter().enumerate())
                .filter(|(_, row)| matches!(row, TreeRow::File { .. }))
                .map(|(at, _)| at)
                .collect(),
        };
    }

    /// The row drawn for the file at `index`, unless its directory is
    /// collapsed.
    pub(super) fn row_of_file(&self, index: usize) -> Option<usize> {
        (self.tree_shown.iter())
            .position(|at| matches!(self.rows[*at], TreeRow::File { index: i, .. } if i == index))
    }

    /// Scrolls the list just enough to show the row of the file at
    /// `index`.
    pub(super) fn reveal_row(&self, index: Option<usize>) {
        if let Some(row) = index.and_then(|index| self.row_of_file(index)) {
            (self.tree_scroll).scroll_to_item(row, gpui::ScrollStrategy::Nearest);
        }
    }

    /// The files listed, by index, in the order the list and the diff show
    /// them.
    pub(super) fn listed_order(&self) -> Vec<usize> {
        (self.rows.iter())
            .filter_map(|row| match row {
                TreeRow::File { index, .. } => Some(*index),
                TreeRow::Dir { .. } => None,
            })
            .collect()
    }

    /// Collapses the tree's directory at `path`, hiding what is under it
    /// in the tree, or expands it. The diff still shows its files.
    pub(super) fn toggle_dir(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_owned());
        }
        self.show_rows();
        cx.notify();
    }

    /// The file the tree marks: in the one scroll, the one a click went
    /// to until the diff scrolls, else the one at the top.
    pub(super) fn current(&self) -> Option<usize> {
        if !self.one_scroll() {
            return self.selected;
        }
        let top = self.list.logical_scroll_top().item_ix.min(self.items.len());
        let (above, below) = self.items.split_at(top);
        // The card is over the first file, and the next commit under the
        // last.
        (self.went_to).or_else(|| {
            (below.iter().chain(above.iter().rev()))
                .map(|item| item.file())
                .find(|file| *file != usize::MAX)
        })
    }

    /// Shows the file at `index` of the list: alone, from its top, or in
    /// the one scroll, unfolded at the top. A comment being written stays
    /// if the file does.
    pub(super) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.all_files && self.selected != Some(index) {
            self.scroll_x = px(0.);
        }
        self.selected = Some(index);
        if let Some(path) = self.files().get(index).map(|f| f.path.clone()) {
            self.folded.remove(&path);
        }
        self.relist();
        if self.all_files {
            self.went_to = Some(index);
            if let Some(at) = self.items.iter().position(|i| *i == Item::Header(index)) {
                self.jump(ListOffset {
                    item_ix: at,
                    offset_in_item: px(0.),
                });
            }
        } else {
            self.jump(ListOffset::default());
        }
        self.prefetch(cx);
        cx.notify();
    }

    pub(super) fn file_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let shows = matches!(&self.listing, Listing::Ready(c) if c.unavailable.is_none());
        if !shows || self.files().is_empty() || !self.tree_open {
            return div().into_any_element();
        }
        let count = self.tree_shown.len();
        let wide = self.laid_wide;
        let share = self.tree_share(cx);
        let content = tree_split::content_height(self.tree_held.unwrap_or(count), self.hide_tests);
        let panel = self.panel_size.get().height;
        div()
            .debug_selector(|| "changes-tree".into())
            .flex()
            .flex_col()
            .map(|d| match share {
                _ if wide => d.flex_1().min_h_0(),
                // Its height is told at the first frame.
                None => d
                    .flex_none()
                    .h(style::r(content + 1.))
                    .max_h(match panel > px(0.) {
                        true => (panel * AUTO_SHARE).into(),
                        false => gpui::Length::from(style::r(tree_split::least_height() * 2.)),
                    })
                    .min_h(style::r((content + 1.).min(tree_split::least_height()))),
                // Never taller than its rows, nor kept taller by its
                // least; the line keeps the share between the two.
                Some(share) => d
                    .flex_none()
                    .h(relative(share))
                    .max_h(style::r(content + 1.))
                    .min_h(style::r(content.min(tree_split::least_height()))),
            })
            .when(!wide, |d| d.border_b_1())
            .border_color(style::border())
            .child(
                uniform_list(
                    "changes-files",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|i| this.tree_row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.tree_scroll)
                .flex_1()
                .min_h_0(),
            )
            .child(chasm_ui::scroll_edges::scroll_edges(
                "changes-file-list-edges",
                &self.tree_scroll,
            ))
            .when(self.hide_tests, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S6)
                        .h(style::height::H24)
                        .px(style::space::S12)
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(format!(
                            "{} hidden",
                            plural(self.tests(), "test file", "test files")
                        ))
                        .child(
                            div()
                                .id("changes-show-tests")
                                .relative()
                                .text_color(style::accent())
                                .cursor_pointer()
                                .hover(|d| d.underline())
                                .on_click(cx.listener(|this, _, _, cx| this.set_tests(false, cx)))
                                .child("Show")
                                .children(crate::dev_control::maybe_target(
                                    || "changes-show-tests",
                                )),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn tree_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let indent = |depth: usize| px(12. + 14. * depth as f32);
        let base = div()
            .id(("changes-row", i))
            .w_full()
            .h(style::r(tree_split::ROW))
            .flex()
            .items_center()
            .gap(style::space::S6)
            .pr(style::space::S12)
            .ty(style::ty::LABEL)
            .whitespace_nowrap();
        let Some(&at) = self.tree_shown.get(i) else {
            return base.into_any_element();
        };
        match &self.rows[at] {
            TreeRow::Dir { name, path, depth } => {
                let collapsed = self.collapsed.contains(path);
                let path = path.clone();
                base.debug_selector(|| format!("changes-dir-{path}"))
                    .pl(indent(*depth))
                    .cursor_pointer()
                    .hover(|d| d.bg(style::hover()))
                    .child(
                        crate::icons::icon(
                            if collapsed {
                                crate::icons::Icon::ChevronRight
                            } else {
                                crate::icons::Icon::ChevronDown
                            },
                            style::icon::I11,
                        )
                        .flex_none()
                        .text_color(style::faint()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(style::muted())
                            .child(format!("{}/", one_line(name))),
                    )
                    .when(collapsed, |d| {
                        // What it hides, so nothing is out of sight unsaid.
                        let files = self.files();
                        let under: Vec<usize> = tree::files_under(&self.rows, at).collect();
                        let lines = (under.iter())
                            .filter_map(|&f| files.get(f)?.lines)
                            .reduce(|(a, d), (a2, d2)| (a + a2, d + d2));
                        d.child(
                            div()
                                .text_color(style::faint())
                                .child(plural(under.len(), "file", "files"))
                                .beside(style::ty::CAPTION, style::ty::LABEL),
                        )
                        .children(lines.map(|lines| counts(lines, style::ty::LABEL)))
                    })
                    .children(crate::dev_control::maybe_target(|| {
                        format!("tree-dir-{path}")
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_dir(&path, cx)))
                    .into_any_element()
            }
            TreeRow::File { index, depth } => {
                let index = *index;
                let file = &self.files()[index];
                let on = self.viewing.is_none() && self.current() == Some(index);
                let commented = self.comments_on(&file.path).count();
                let whitespace_only = self.ignore_whitespace && file.whitespace_only;
                let conflict = self.conflicted(&file.path);
                let (letter, color) = self.status_mark(file);
                let flat = !self.laid_wide;
                let depth = if flat { 0 } else { *depth };
                let folder = folder(&file.path).filter(|_| flat);
                let name = match &file.old_path {
                    // The folder after it is the old one's too.
                    Some(old) if flat && self::folder(old) == folder => {
                        format!("{} ← {}", basename(&file.path), basename(old))
                    }
                    Some(old) => format!("{} ← {}", basename(&file.path), old),
                    None => basename(&file.path).to_owned(),
                };
                let group: SharedString = format!("changes-row-{}-{i}", cx.entity_id()).into();
                base.relative()
                    .debug_selector(|| format!("changes-row-{}", file.path))
                    .pl(indent(depth))
                    .group(group.clone())
                    .child(Hover::probe(group.clone()))
                    .on_mouse_down(MouseButton::Right, self.file_menu_listener(index, cx))
                    .cursor_pointer()
                    .when(on, |d| d.bg(style::sel()))
                    .when(!on, |d| d.tinted_with(style::hover(), style::sel()))
                    .child(
                        div()
                            .w(style::r(10.))
                            .text_color(color)
                            .child(letter)
                            .beside(style::ty::CAPTION, style::ty::LABEL),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(style::space::S8)
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_color(match (whitespace_only, on) {
                                        (true, _) => style::faint(),
                                        (false, true) => style::strong(),
                                        (false, false) => style::text(),
                                    })
                                    .child(one_line(&name).into_owned()),
                            )
                            .children(folder.map(|folder| {
                                // Gives way before the name does, from its
                                // start, as the nearest folders tell most.
                                let mut dimmed = div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis_start()
                                    .ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                                    .text_color(style::faint())
                                    .child(SharedString::from(one_line(folder).into_owned()));
                                dimmed.style().flex_shrink = Some(1000.);
                                dimmed
                            })),
                    )
                    .children(self.discard_file_button("row", index, &group, cx))
                    .child(self.copy_path_button(index, &group, cx))
                    .when(commented > 0, |d| {
                        d.child(
                            div()
                                .text_color(style::accent())
                                .child(format!("● {commented}"))
                                .beside(style::ty::CAPTION, style::ty::LABEL),
                        )
                    })
                    .when(whitespace_only, |d| {
                        d.child(
                            div()
                                .text_color(style::faint())
                                .child("whitespace only")
                                .beside(style::ty::CAPTION, style::ty::LABEL),
                        )
                    })
                    .when(conflict, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(style::fail())
                                .child("conflict")
                                .beside(style::ty::CAPTION, style::ty::LABEL),
                        )
                    })
                    .when(!whitespace_only && !conflict, |d| {
                        d.children(file.lines.map(|lines| counts(lines, style::ty::LABEL)))
                    })
                    .when(on && self.keys_in_files(), |d| {
                        d.child(timeline::key_ring())
                    })
                    .children(crate::dev_control::maybe_target(|| {
                        format!("diff-file-{index}")
                    }))
                    .children(
                        crate::dev_control::when_enabled(|| {
                            (on && matches!(
                                self.patches.get(&file.path),
                                Some(Patch::Ready { stale: false, .. })
                            ))
                            .then(|| {
                                crate::dev_control::maybe_target(|| {
                                    format!("diff-selected-{index}")
                                })
                            })
                            .flatten()
                        })
                        .flatten(),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pointed(Some(Area::Files));
                        this.select(index, cx)
                    }))
                    .into_any_element()
            }
        }
    }
}

/// The files a stopped rebase has in conflict.
impl ChangesView {
    pub(super) fn conflicted(&self, path: &str) -> bool {
        self.conflict(path).is_some()
    }

    fn conflict(&self, path: &str) -> Option<&chasm_protocol::ConflictedFile> {
        let history =
            (self.timeline.history()).filter(|_| self.scope == (ChangeScope::Stopped {}))?;
        let conflicts = &history.rebase.as_ref()?.conflicts;
        conflicts.iter().find(|c| c.path == path && !c.resolved)
    }

    /// What names each version of the lines in conflict in the file at
    /// `path`, if it has the markers.
    pub(super) fn conflict_labels(&self, path: &str) -> Option<ConflictLabels> {
        self.conflict(path).filter(|c| c.markers)?;
        let history = self.timeline.history()?;
        let commit = history.rebase.as_ref()?.commit.as_ref();
        Some(ConflictLabels {
            head: match &history.base {
                Some(base) => format!("On {}", base.name),
                None => "On HEAD".to_owned(),
            },
            commit: commit.map(|c| c.subject.clone()).unwrap_or_default(),
        })
    }

    /// The letter for what was done to `file`, and its colour.
    pub(super) fn status_mark(&self, file: &ChangedFile) -> (String, gpui::Rgba) {
        match self.conflicted(&file.path) {
            true => ("!".to_owned(), style::fail()),
            false => (file.status.to_string(), status_color(file.status)),
        }
    }
}

/// What the versions of the lines in conflict are named.
pub(super) struct ConflictLabels {
    head: String,
    /// The subject of the commit being applied.
    commit: String,
}

impl ConflictLabels {
    pub(super) fn of(&self, version: Version) -> (String, String) {
        match version {
            Version::Head => (self.head.clone(), String::new()),
            Version::Before => ("Before both".to_owned(), String::new()),
            Version::Commit => ("This commit".to_owned(), self.commit.clone()),
        }
    }
}

/// The folder of the file at `path`; none at the top.
fn folder(path: &str) -> Option<&str> {
    path.rsplit_once('/').map(|(folder, _)| folder)
}

/// Copying a changed file's path, and its menu.
impl ChangesView {
    /// The file at `index` of the listing, with its diff once read.
    pub(super) fn file_target(&self, index: usize) -> Option<FileTarget> {
        let root = &self.worktree.as_ref()?.path;
        let path = &self.files().get(index)?.path;
        let diff = match self.patches.get(path) {
            Some(Patch::Ready { prepared, .. }) => Some(prepared.unified(path)),
            _ => None,
        };
        Some(FileTarget {
            whole: self.whole_label(index),
            discards: self.file_discards(index),
            ..FileTarget::at(root, root, path, diff)
        })
    }

    /// The button on the row of the file at `index` that copies its path,
    /// shown while the pointer is on the row's `group`.
    pub(super) fn copy_path_button(
        &self,
        index: usize,
        group: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let path = self.files().get(index).map(|f| f.path.clone());
        let copied = path.is_some() && self.copied.as_ref().map(|(p, _)| p) == path.as_ref();
        copy_path_button(&format!("{group}-copy-path"), group, copied).on_click(cx.listener(
            move |this, _, _, cx| {
                // Not a click on the row, which shows or folds the file.
                cx.stop_propagation();
                this.copy_path(index, cx);
            },
        ))
    }

    /// Puts the path of the file at `index` on the clipboard, and has its
    /// buttons say so for a moment.
    pub(super) fn copy_path(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(file) = self.file_target(index) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(file.path.clone()));
        let path = file.path;
        let wait = cx.spawn({
            let path = path.clone();
            async move |this, cx| {
                cx.background_executor().timer(COPIED_SHOWN).await;
                this.update(cx, |this, cx| {
                    if this.copied.as_ref().is_some_and(|(p, _)| *p == path) {
                        this.copied = None;
                        cx.notify();
                    }
                })
                .ok();
            }
        });
        self.copied = Some((path, wait));
        cx.notify();
    }

    /// Asks for the menu of the file at `index` where the right button
    /// went down.
    pub(super) fn file_menu_listener(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            if let Some(file) = this.file_target(index) {
                let at = event.position;
                cx.emit(ChangesEvent::FileMenu(FileMenuRequested { file, at }));
            }
        })
    }
}
