//! The changes panel: a worktree's changed files, flat beside the chat and
//! as a tree when maximised, their diff, and comments on its lines sent to
//! an agent as one prompt.
//!
//! What it shows ([`ChangeScope`]) is chosen in the branch's [`timeline`]:
//! everything since its base (uncommitted changes included, as the
//! sidebar's dimmed stat counts them), the uncommitted ones, commits, or
//! an agent's turn. chasmd lists the files; the diff shows one of them, or
//! all of them in one scroll under their headers, the one at the top held
//! above the rows, after a card on the commit or turn. Rows are drawn as the
//! chat draws an edit ([`crate::chat::diff`]), in a list that lays out
//! and styles only the rows in view. A file's patch is read when its rows
//! first come into view, a few files at a time, and read again when they
//! show after the files changed.
//!
//! The panel shows the changes or one file ([`file_mode`]). A file a chat
//! cites or links to opens here whole and read-only at its line
//! ([`ChangesView::open_file`], [`ChangesView::view_local`]), wherever it
//! is, under a bar of its own in place of the timeline and the tree. A file
//! the branch changed can be switched to its diff there. Back and forward
//! step through the files opened and the changes. `find` searches the
//! file or the diff shown ([`find`]).
//!
//! A click on a line opens a comment on it under the diff; Enter adds it,
//! Esc drops it. Comments are kept per worktree until sent: "Send N
//! comments" sends them as one prompt ([`comments::prompt`]) to the agent,
//! queued while it works, without touching its composer.

mod acting;
mod ahead;
mod comment_cards;
mod commenting;
pub mod comments;
mod conflict;
mod diff_view;
mod drafts;
mod file_list;
mod file_mode;
pub mod find;
mod items;
mod kept;
mod picture;
mod prefs;
mod reading;
mod rendered;
pub mod review;
mod timeline;
mod toolbar;
mod tray;
pub mod tree;
mod tree_split;
mod whole;

pub use self::acting::{Discards, GitUndo, Standing, rebased};
pub use self::kept::KeptComments;
pub use self::prefs::ChangesPrefs;
pub use self::timeline::CommitMenu;
pub use self::tree_split::TreeShare;
pub(crate) use self::whole::WHOLE_KEY;

use crate::style::Pressable;
use chasm_ui::tip::Beside as _;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use chasm_editor::{Editor, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, ChangeScope, ChangedFile, Changes, FetchBody, FetchId, FetchReq, FilePatch,
    TurnSummary, WorktreeRef,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyBinding, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, Pixels,
    ScrollEvent, SharedString, StyledText, Task, Window, actions, div, list, prelude::*, px,
    relative, uniform_list,
};

use self::comments::Comment;
use self::drafts::Drafting;
use self::file_mode::{Git, Mark, Place, Tab};
pub use self::find::{Find, FindNext, FindPrevious};
use self::items::Item;
use self::reading::{Reading, Reread};
use self::review::{Anchor, Placed, Side};
use self::timeline::{Area, Card};
use self::tree::TreeRow;
use chasm_ui::inline_text::InlineText;
use chasm_ui::selectable::{self, Scroller, Select, TextSelection};

use crate::actions::Actions;
use crate::chat::diff::{self, Prepared};
use crate::file_actions::{COPIED_SHOWN, FileMenuRequested, FileTarget, copy_path_button};
use crate::fmt::plural;
use crate::icons::{forget_spin_scope, spin_scope};
use crate::paths::{basename, one_line};
use crate::sheet::fetch_error;
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};
use chasm_ui::fade::Hover;

/// The key context of the panel, and of its comment's editor.
pub const KEY_CONTEXT: &str = "Changes";
const COMMENT_CONTEXT: &str = "ChangesComment";

/// Patches the panel asks for at once; chasmd reads a few for every
/// client together.
const FETCHES: usize = 3;

/// Files either side of the selected one in the tree whose patches are
/// asked for ahead of a pick, so a pick shows at once.
const PREFETCH: usize = 3;

/// Characters of code a side of side by side needs room for, past its
/// gutter of [`GUTTER`].
const SPLIT_COLUMNS: f32 = 56.;
const GUTTER: f32 = 8.;

/// Narrower than this, long lines wrap unless told not to.
const WRAP_UNDER: f32 = 600.;

/// Narrower than this, the panel drops the totals.
const NARROW: f32 = 400.;

/// The width of the commits and the files beside the diff, in design
/// pixels.
const NAV: f32 = 384.;

/// How long the panel waits to ask again for the files to change after
/// asking failed.
const WATCH_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

actions!(
    changes,
    [
        Close,
        AddComment,
        /// Sends the comment being written by itself.
        SendComment,
        CancelComment,
        PageUp,
        PageDown,
        /// Opens the find bar to take a line's number.
        GoToLine,
    ]
);

pub fn init(cx: &mut App) {
    let comment = format!("{COMMENT_CONTEXT} > Editor");
    let panel = Some("Changes && !Editor");
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some(KEY_CONTEXT)),
        KeyBinding::new("pageup", PageUp, panel),
        KeyBinding::new("pagedown", PageDown, panel),
        KeyBinding::new("ctrl-g", GoToLine, panel),
        KeyBinding::new("enter", AddComment, Some(comment.as_str())),
        KeyBinding::new(
            chasm_editor::secondary!("enter"),
            SendComment,
            Some(comment.as_str()),
        ),
        KeyBinding::new("escape", CancelComment, Some(comment.as_str())),
    ]);
    cx.bind_keys(acting::bindings());
    cx.bind_keys(timeline::bindings());
    find::init(cx);
}

/// What the panel asks of the shell.
pub enum ChangesEvent {
    /// Append the rendered selection to this chat's draft.
    Quote(SessionId, String),
    Close,
    /// Cover the tabs, or go back beside them.
    Maximise(bool),
    /// Set git up in the folder project's folder.
    SetUpGit(chasm_protocol::ProjectId),
    /// Open a changed file's menu.
    FileMenu(crate::file_actions::FileMenuRequested),
    /// Open the file in view in the editor.
    Edit,
    /// Put this on the clipboard, and say so.
    Copy(String),
    /// Open the menu of a row of the timeline, where it was asked for.
    CommitMenu(Box<CommitMenu>, gpui::Point<Pixels>),
    /// The commit of this hash, asked to be shown, isn't in the branch.
    NoCommit(String),
    /// Go to the prompt that started a turn, in its chat.
    ShowTurn {
        session: SessionId,
        prompt: ActionId,
        title: String,
    },
    /// Say so, with an Undo if it can be undone.
    Said {
        text: String,
        undo: Option<GitUndo>,
    },
    /// What this did is undone, so nothing offers to undo it any more.
    Undone(chasm_protocol::ActionId),
    /// Something is asked of a branch: why the last thing wasn't done is
    /// no longer news.
    Acting,
    /// Say why something wasn't done.
    Failed(String),
    /// Rebase the worktree onto its base, as they were seen.
    Rebase(WorktreeRef, chasm_protocol::SeenRebase),
    /// Merge the worktree into its base.
    Merge(WorktreeRef),
    /// Open the sheet that merges the worktree and removes it.
    MergeAndRemove(WorktreeRef),
    CreatePullRequest(WorktreeRef),
    /// Choose another base for the worktree, there.
    ChangeBase(WorktreeRef, gpui::Point<Pixels>),
    /// Open this file of the worktree in the editor, at the line.
    EditAt(std::path::PathBuf, Option<u32>, WorktreeRef),
}

/// The agent comments go to, whose turns the panel offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipient {
    pub id: SessionId,
    pub title: String,
    /// Its agent is in a turn.
    pub working: bool,
    pub harness: Option<chasm_model::Harness>,
}

/// A file in view: its path, the line to open it at, and the worktree
/// the panel shows.
pub type InView = (std::path::PathBuf, Option<u32>, Option<WorktreeRef>);

/// The list of changed files.
enum Listing {
    Loading,
    Ready(Changes),
    Failed(String),
}

/// A file's patch, as far as the panel has it.
enum Patch {
    Ready {
        prepared: Box<Prepared>,
        /// Its longest line, in characters.
        widest: usize,
        /// The files changed since it was read: it is read again when it
        /// next shows, and shown as it was meanwhile.
        stale: bool,
        /// It as chasmd gave it, of uncommitted changes with whitespace
        /// shown.
        source: Option<std::rc::Rc<acting::Source>>,
    },
    /// Why there is no diff to show.
    Note(String),
}

/// What the panel last showed of a worktree's scope, shown again at once
/// when the panel comes back to it, while it is read again.
struct Kept {
    worktree: WorktreeRef,
    scope: ChangeScope,
    /// The agent whose turns `changes` lists.
    turns_of: Option<SessionId>,
    changes: Changes,
    patches: HashMap<String, Patch>,
    compares: HashMap<String, picture::Compare>,
    /// The selected file, by path.
    selected: Option<String>,
    /// What was in view.
    reading: Option<Reading>,
}

/// Scopes [`Kept`] at most, the last shown kept.
const KEPT: usize = 8;

/// A patch asked for and not answered yet.
struct Asked {
    id: FetchId,
    what: FetchReq,
    /// [`ChangesView::generation`] when asked.
    generation: u64,
    /// The worktree's state as told before.
    seen: Option<std::rc::Rc<chasm_protocol::GitState>>,
}

/// Where in a file [`ChangesView::arrive`] brings the diff.
#[derive(Clone, Debug)]
enum Goal {
    /// Select a file in this turn only, once its listing arrives.
    TurnFile,
    /// A comment's lines.
    Comment(Anchor),
    /// A line by its number in the file now, or the file's top.
    Line(Option<u32>),
}

/// The file the panel shows in place of the changes: whole and
/// read-only, or as its diff on the branch.
struct Viewing {
    /// As shown: relative to the worktree, or for a local file, its path
    /// from the home directory.
    path: String,
    /// A local file's path, which may be outside the worktree.
    local: Option<std::path::PathBuf>,
    /// The line it was opened at or sent to, marked.
    line: Option<u32>,
    /// Which of its two views shows.
    tab: Tab,
    /// Its lines, once read.
    patch: Option<Patch>,
    /// The file's size, when larger than the [`VIEW_BYTES`] shown.
    cut: Option<u64>,
    /// What may open it outside chasm, as the menu names it.
    external: Option<&'static str>,
    /// Its whole path.
    absolute: std::path::PathBuf,
    /// A Markdown file's rendered view.
    rendered: Option<rendered::Rendered>,
    /// A Markdown file shows its source rather than rendered.
    source: bool,
    /// An image's, a video's or a document's picture, in place of lines.
    picture: Option<picture::Picture>,
    list: ListState,
    /// Over its code, a line's at the line's key.
    selection: Entity<TextSelection>,
    /// The row to bring a third of the way down the view, once the view
    /// knows its height.
    land: Option<usize>,
    /// The row to show at the top once its lines are read, coming back to
    /// it.
    top: Option<usize>,
    /// What the branch did to it.
    git: Git,
    /// The lines the branch added or changed, and those after lines it
    /// removed, by their number.
    marks: HashMap<u32, Mark>,
    /// The branch's changes asked for, to tell `git`.
    git_req: Option<(FetchId, FetchReq)>,
    /// Its patch on the branch asked for, to tell `marks`.
    marks_req: Option<(FetchId, FetchReq)>,
    /// Reading its lines, and again as the file changes: dropped with the
    /// view.
    _read: Task<()>,
}

/// Bytes of a file shown at most: the rest isn't read.
const VIEW_BYTES: u64 = 2 << 20;

/// Lines being picked with the pointer, by row of a file's diff.
struct Pick {
    path: String,
    /// The column it started in, in side by side.
    column: Option<Side>,
    from: usize,
    to: usize,
}

/// Comments sent and not yet acknowledged.
struct Sending {
    id: ActionId,
    worktree: WorktreeRef,
    to: String,
    comments: Vec<Comment>,
    /// Where among the saved comments they go back if refused.
    at: usize,
}

/// A folder project's folder, which has no changes to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoGit {
    pub project: chasm_protocol::ProjectId,
    pub name: String,
    pub path: String,
    /// It is Home, which never gets git.
    pub home: bool,
}

pub struct ChangesView {
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    worktree: Option<WorktreeRef>,
    /// Shown instead of changes: the selection is a folder project's
    /// folder.
    folder: Option<NoGit>,
    recipient: Option<Recipient>,
    /// Only the selected chat, never the fallback recipient for comments.
    quote_target: Option<SessionId>,
    quote: crate::chat::quote::QuoteUi,
    scope: ChangeScope,
    /// The scope picked to show after it, once its files are read. What
    /// was up stays up meanwhile.
    next: Option<ChangeScope>,
    /// The scope is the worktree's first, not one picked.
    scope_default: bool,
    /// The branch's commits, and what is chosen of them.
    timeline: timeline::Timeline,
    /// What is done to the branch, and what was seen of it.
    acting: acting::Acting,
    /// What the card over the diff says.
    carded: Option<Card>,
    /// The commits are listed under the turns that made them.
    by_turn: bool,
    /// The commits show, or are closed to a row: beside the chat, and over
    /// it. None until chosen.
    open_beside: Option<bool>,
    open_wide: Option<bool>,
    /// The share of the panel's height the commits take at most, in
    /// thousandths; none for the usual.
    timeline_share: Option<u16>,
    /// The titles of the worktree's agents.
    agents: HashMap<SessionId, String>,
    /// The chat of the selected agent.
    chat: Option<gpui::WeakEntity<crate::chat::ChatView>>,
    /// The scopes shown before, the latest last, and the commit read ahead.
    kept: Vec<Kept>,
    /// The commit a step on leads to, read before it is stepped to.
    ahead: Option<ahead::Ahead>,
    listing: Listing,
    /// The list asked for and not answered yet: one at a time.
    listing_req: Option<(FetchId, FetchReq)>,
    /// The list changed after `listing_req` was asked: asks again.
    listing_dirty: bool,
    /// The recipient's turns in the worktree, the latest first.
    turns: Vec<TurnSummary>,
    rows: Vec<TreeRow>,
    /// The rows of `rows` the tree shows, by index: those not under a
    /// collapsed directory.
    tree_shown: Vec<usize>,
    /// The tree's directories collapsed, by path. Kept across listings
    /// and scopes of the worktree, forgotten for another worktree.
    collapsed: HashSet<String>,
    /// The selected file, by its index in the listing.
    selected: Option<usize>,
    /// Every file in one scroll, rather than the selected one.
    all_files: bool,
    /// Files folded to their header in the one scroll, by path.
    folded: HashSet<String>,
    /// The file a click in the tree went to, marked in the tree until the
    /// diff scrolls: a short file at the end can't reach the top.
    went_to: Option<usize>,
    /// The listing's files' patches read, by path.
    patches: HashMap<String, Patch>,
    /// Patches asked for, at most [`FETCHES`].
    asked: Vec<Asked>,
    /// Files whose rows showed without their patch while [`FETCHES`]
    /// were out, by index, the first drawn first.
    wanted: Vec<usize>,
    /// Counts the listings read, so a patch asked before the last one is
    /// read again.
    generation: u64,
    /// Changed images before and after, by path.
    compares: HashMap<String, picture::Compare>,
    /// Bitmaps no longer drawn, dropped from the GPU at the next frame.
    graveyard: picture::Graveyard,
    /// The file tree shows.
    tree_open: bool,
    /// Where the file tree is scrolled to.
    tree_scroll: gpui::UniformListScrollHandle,
    /// The files' list over the diff keeps the height of this many rows, so
    /// what is read under it stays where it is.
    tree_held: Option<usize>,
    /// The line between the file tree and the diff.
    tree_split: tree_split::TreeSplit,
    /// Where the comments and the comment being written are in each
    /// file's diff, by path: their rows, the column each was picked in,
    /// and whether it is the one being written.
    marks: HashMap<String, Vec<(Placed, Option<Side>, bool)>>,
    /// Each shown file's rows side by side, by path, while split.
    pairs: HashMap<String, Vec<review::Pair>>,
    /// The diff is drawn side by side: asked for, with room for it.
    split_on: bool,
    /// Long lines wrap as drawn last.
    wrap_on: bool,
    /// The width of a character of code, at the last frame.
    ch: Pixels,
    /// Device pixels to a point, at the last frame.
    scale: f32,
    /// The colours of highlighted code; they don't follow the zoom.
    syntax: chasm_markup_view::SyntaxColors,
    /// The theme colour revision `syntax`, diffs, and rendered Markdown use.
    color_revision: style::ColorRevision,
    /// The panel covers the tabs.
    maximised: bool,
    /// Changes to whitespace aren't shown, nor counted.
    ignore_whitespace: bool,
    /// Test files aren't shown.
    hide_tests: bool,
    /// The diff shows side by side when there is room.
    split: bool,
    /// Long lines wrap, or scroll; none wraps them in a narrow panel.
    wrap: Option<bool>,
    /// The diff's width at the last frame, or the panel's while nothing
    /// shows a list to measure, such as with no changes.
    width: Pixels,
    /// The panel's size at the last frame.
    panel_size: std::rc::Rc<std::cell::Cell<gpui::Size<Pixels>>>,
    /// The panel's width in the frame being drawn, as the shell lays it
    /// out; `None` until it tells one for where the panel now is.
    told_width: Option<Pixels>,
    /// The commits and files are beside the diff, as laid out last.
    laid_wide: bool,
    /// The diff's items, as `list` has them.
    items: Vec<Item>,
    list: ListState,
    /// Applied during layout so Page Up can measure rows above the viewport.
    pending_pages: i32,
    /// How far the keys scroll the diff at the next frame, in design pixels.
    pending_scroll: f32,
    /// Over the diff's code, a line's at the line's key.
    selection: Entity<TextSelection>,
    /// How far down the item at the top of the diff is to be, once the
    /// items above it can be measured.
    settling: Option<Pixels>,
    /// The heights of what was in view before a change not drawn yet, by
    /// path and as an item of file 0.
    heights: Vec<(String, Item, Pixels)>,
    /// The height of the header held over the top of the one scroll.
    cover: Pixels,
    /// How far long lines are scrolled to the left.
    scroll_x: Pixels,
    /// The panel shows, so it reads the changes again as the files change.
    watching: bool,
    /// chasmd's count of the worktree's changes: all that shows was read
    /// after it, or is being read again.
    moved: Option<u64>,
    /// Everything is being read with no such count: the state read first
    /// tells it, and the wait for changes starts there.
    uncounted: bool,
    /// The wait for the worktree's files to change, while watching.
    watch_req: Option<(FetchId, FetchReq)>,
    /// Asks for that again in a while, after asking failed.
    watch_retry: Option<Task<()>>,
    /// The changes moved while a comment was being written: read again
    /// once it is added or dropped, so its line can't go from under it.
    held: bool,
    /// The files changed since the lines of the comment being written
    /// were last found where it was written.
    draft_behind: bool,
    /// Comments not sent yet, by worktree.
    comments: HashMap<WorktreeRef, Vec<Comment>>,
    drafting: Option<Drafting>,
    /// The comments being written in the worktrees not shown, and their
    /// text: each comes back when its worktree shows again.
    parked: HashMap<WorktreeRef, (Drafting, String)>,
    pick: Option<Pick>,
    /// Counts the nudges of the comment being written, each shaking it.
    nudged: usize,
    /// Where to bring into view once its file's rows are read.
    going: Option<(String, Goal)>,
    /// The file shown in place of the changes.
    viewing: Option<Viewing>,
    /// The diff as it was before that file went over it.
    behind: Option<whole::Behind>,
    /// What the panel showed, in order, for back and forward; it always
    /// has the place shown, at `place`.
    places: Vec<Place>,
    place: usize,
    /// The find bar, while open.
    find: Option<find::Bar>,
    /// The file bar's menu is open.
    file_menu: bool,
    /// The Markdown files switched to their source, by whole path, which
    /// show so again while the app runs.
    sources: HashSet<std::path::PathBuf>,
    /// Ids the next comment takes.
    next_id: u64,
    /// The comments are listed above the tray's bar.
    tray_open: bool,
    editor: Entity<Editor>,
    /// The editor's, which the list keeps drawn while it has the keys.
    editor_focus: FocusHandle,
    sending: Option<Sending>,
    /// What the last send came to.
    outcome: Option<(String, bool)>,
    /// The panel takes the keys back at the next render, the comment's
    /// editor having gone.
    refocus: bool,
    /// The file whose path was copied last, by path, while its button
    /// says so, and the wait until it stops.
    copied: Option<(String, Task<()>)>,
    /// A changed image at full size, over the window.
    viewer: Option<crate::chat::viewer::Viewer>,
    focus: FocusHandle,
}

impl EventEmitter<ChangesEvent> for ChangesView {}

impl crate::chat::viewer::ImageHost for ChangesView {
    fn image_viewer(&self) -> &Option<crate::chat::viewer::Viewer> {
        &self.viewer
    }

    fn image_viewer_mut(&mut self) -> &mut Option<crate::chat::viewer::Viewer> {
        &mut self.viewer
    }

    fn gallery(&mut self, _: &App) -> Vec<crate::chat::viewer::Shot> {
        (self.diff_images().into_iter())
            .map(|image| image.shot)
            .collect()
    }

    fn shot_tag(&self, shot: &crate::chat::viewer::Shot) -> Option<&'static str> {
        (self.diff_images().into_iter())
            .find(|image| image.shot.same(shot))
            .map(|image| image.side)
    }
}

impl Focusable for ChangesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChangesView {
    pub fn new(actions: Entity<Actions>, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        let list = ListState::new(0, ListAlignment::Top, px(200.));
        let view = cx.entity().downgrade();
        // The reader scrolled: the file a tree click went to is no
        // longer held marked.
        list.set_scroll_handler(move |_, _, cx| {
            let _ = view.update(cx, |this, cx| {
                this.settling = None;
                if this.went_to.take().is_some() {
                    cx.notify();
                }
            });
        });
        let editor = cx.new(|cx| chasm_ui::theme::editor("", |_| comment_style(), cx));
        // Another panel's choice, or the stored one read, shows here too.
        cx.observe_global::<ChangesPrefs>(|this: &mut Self, cx| {
            this.apply_prefs(*cx.global::<ChangesPrefs>(), cx)
        })
        .detach();
        style::observe_theme_colors(cx).detach();
        // Its spinners and shimmers turn in the shell's layer.
        let scope = cx.entity_id();
        cx.on_release(move |_, cx| forget_spin_scope(scope, cx))
            .detach();
        let prefs = cx.try_global::<ChangesPrefs>().copied().unwrap_or_default();
        Self {
            hub,
            actions,
            worktree: None,
            folder: None,
            recipient: None,
            quote_target: None,
            quote: Default::default(),
            scope: ChangeScope::Branch {},
            next: None,
            scope_default: true,
            timeline: Default::default(),
            acting: Default::default(),
            carded: None,
            by_turn: prefs.by_turn,
            open_beside: prefs.open_beside,
            open_wide: prefs.open_wide,
            timeline_share: prefs.timeline_share,
            agents: HashMap::new(),
            chat: None,
            kept: Vec::new(),
            ahead: None,
            listing: Listing::Loading,
            listing_req: None,
            listing_dirty: false,
            turns: Vec::new(),
            rows: Vec::new(),
            tree_shown: Vec::new(),
            collapsed: HashSet::new(),
            selected: None,
            all_files: prefs.all_files,
            folded: HashSet::new(),
            went_to: None,
            patches: HashMap::new(),
            asked: Vec::new(),
            wanted: Vec::new(),
            generation: 0,
            compares: HashMap::new(),
            graveyard: Default::default(),
            tree_open: true,
            tree_scroll: gpui::UniformListScrollHandle::new(),
            tree_held: None,
            tree_split: tree_split::TreeSplit::default(),
            marks: HashMap::new(),
            pairs: HashMap::new(),
            split_on: false,
            wrap_on: false,
            ch: px(7.),
            scale: 2.,
            syntax: style::well_syntax_colors(),
            color_revision: style::ColorRevision::current(cx),
            maximised: false,
            ignore_whitespace: prefs.ignore_whitespace,
            hide_tests: prefs.hide_tests,
            split: prefs.split,
            wrap: prefs.wrap,
            width: px(0.),
            panel_size: Default::default(),
            told_width: None,
            laid_wide: false,
            items: Vec::new(),
            selection: code_selection(&list, cx),
            list,
            pending_pages: 0,
            pending_scroll: 0.,
            settling: None,
            heights: Vec::new(),
            cover: px(0.),
            scroll_x: px(0.),
            watching: false,
            moved: None,
            uncounted: false,
            watch_req: None,
            watch_retry: None,
            held: false,
            draft_behind: false,
            comments: HashMap::new(),
            drafting: None,
            parked: HashMap::new(),
            pick: None,
            nudged: 0,
            going: None,
            viewing: None,
            behind: None,
            places: vec![Place::Changes],
            place: 0,
            find: None,
            file_menu: false,
            sources: HashSet::new(),
            next_id: 0,
            tray_open: false,
            editor_focus: editor.read(cx).focus_handle(cx),
            editor,
            sending: None,
            outcome: None,
            refocus: false,
            copied: None,
            viewer: None,
            focus: cx.focus_handle(),
        }
    }

    /// Says `folder` has no changes to show, or with `None` shows those
    /// of the target set.
    pub fn set_folder(&mut self, folder: Option<NoGit>, cx: &mut Context<Self>) {
        if folder != self.folder {
            self.folder = folder;
            self.reset_places(cx);
            cx.notify();
        }
    }

    /// Why a folder project's folder has no changes, in place of them.
    fn folder_note(&self, folder: &NoGit, cx: &Context<Self>) -> AnyElement {
        let line = |text: String| {
            div()
                .max_w(style::r(380.))
                .text_center()
                .ty(style::ty::LABEL)
                .text_color(style::muted())
                .child(SharedString::from(text))
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(style::space::S8)
            .px(style::space::S20)
            .child(
                crate::icons::icon(crate::icons::Icon::Folder, style::icon::I22)
                    .text_color(style::faint()),
            )
            .child(
                div()
                    .ty(style::ty::UI)
                    .text_color(style::strong())
                    .child("No changes to show"),
            )
            .child(line(format!(
                "{} isn't a git repository, so there is no branch or uncommitted work to \
                 compare. Turns' file changes, worktrees and pull requests need git too.",
                crate::paths::tilde(&folder.path)
            )))
            .map(|d| match folder.home {
                true => d.child(line(
                    "Home stays a plain folder: Chasm never sets up git there.".into(),
                )),
                false => {
                    let project = folder.project.clone();
                    d.child(
                        crate::chat::ui::button(
                            "changes-set-up-git",
                            "",
                            crate::chat::ui::Tone::Secondary,
                            true,
                        )
                        .child(
                            crate::icons::icon(crate::icons::Icon::Plus, style::icon::I12)
                                .text_color(style::muted()),
                        )
                        .child(SharedString::from(format!("Set up git in {}", folder.name)))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ChangesEvent::SetUpGit(project.clone()))
                        })),
                    )
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child("Runs git init and makes an empty first commit. Its files stay untracked."),
                    )
                }
            })
            .into_any_element()
    }

    /// The titles of the worktree's agents, and the selected agent's chat,
    /// which name a turn.
    pub fn set_agents(
        &mut self,
        titles: HashMap<SessionId, String>,
        chat: Option<gpui::WeakEntity<crate::chat::ChatView>>,
        cx: &mut Context<Self>,
    ) {
        if titles != self.agents || chat != self.chat {
            (self.agents, self.chat) = (titles, chat);
            cx.notify();
        }
    }

    /// Shows `worktree`'s changes, commenting to `recipient`, and asks
    /// for them if they aren't what it shows; true if it asked. A new
    /// worktree starts on its branch's changes; a turn of an agent no
    /// longer the recipient goes back to them too, unless the timeline
    /// lists it.
    pub fn set_target(
        &mut self,
        worktree: Option<WorktreeRef>,
        recipient: Option<Recipient>,
        cx: &mut Context<Self>,
    ) -> bool {
        if worktree == self.worktree && recipient == self.recipient {
            return false;
        }
        let moved = worktree != self.worktree;
        let turn_gone = match self.scope_picked() {
            scope @ ChangeScope::Turn { session, .. } => {
                recipient.as_ref().is_none_or(|r| r.id != *session)
                    && (self.timeline.follows_last() || !self.lists(scope))
            }
            _ => false,
        };
        let other_agent = recipient.as_ref().map(|r| r.id) != self.recipient.as_ref().map(|r| r.id);
        // A turn starting or ending changes the turns, and the files of one
        // that ended may have settled since chasmd last said they changed.
        let turn_moved = !other_agent
            && recipient.as_ref().map(|r| r.working) != self.recipient.as_ref().map(|r| r.working);
        if moved {
            // Before the changes are put away, so they are kept as they
            // show with no file over them.
            self.reset_places(cx);
        }
        if moved || turn_gone {
            self.drop_next();
            self.put_away();
        }
        let of = |worktree: &Option<WorktreeRef>, to: &Option<Recipient>| {
            Some((worktree.clone()?, to.as_ref().map(|r| r.id)))
        };
        let was = of(&self.worktree, &self.recipient);
        let left = std::mem::replace(&mut self.worktree, worktree);
        self.recipient = recipient;
        if moved || other_agent {
            self.swap_history(was, of(&self.worktree, &self.recipient));
        }
        if other_agent {
            self.turns.clear();
        }
        if moved {
            self.reset_timeline();
            self.reset_acting();
            self.collapsed.clear();
            self.outcome = None;
            self.moved = None;
            self.unwatch(cx);
            self.park(left, cx);
            self.going = None;
        }
        if moved || turn_gone {
            self.scope = self.first_scope();
            self.scope_default = true;
            self.restore();
            self.recard();
        }
        cx.notify();
        if moved || turn_gone || other_agent {
            self.refresh(cx);
            return true;
        }
        if turn_moved {
            self.moved_on(cx);
            return true;
        }
        false
    }

    /// Starts or stops reading the changes again as the worktree's files
    /// change, as the panel shows or hides. The wait for the first change
    /// starts with the next [`Self::refresh`].
    pub fn set_watching(&mut self, watching: bool, cx: &mut Context<Self>) {
        self.watching = watching;
        if !watching {
            self.unwatch(cx);
            self.moved = None;
            let whole_file = self.viewing.as_mut().and_then(|v| v.patch.as_mut());
            for patch in self.patches.values_mut().chain(whole_file) {
                if let Patch::Ready { prepared, .. } = patch {
                    prepared.drop_styled_rows();
                }
            }
        }
    }

    /// Everything shown is read after chasmd counted `moved`, or none if it
    /// couldn't: waits for what changes past it, unless that is being
    /// waited for from an earlier count.
    fn count_from(&mut self, moved: Option<u64>, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.uncounted) || !self.watching {
            return;
        }
        self.moved = moved;
        // What the file shown asked for may be from before the count.
        self.ask_git(cx);
        self.watch(cx);
    }

    /// Ends the wait for the files to change, if one is out. Its answer
    /// is ignored.
    fn unwatch(&mut self, cx: &mut Context<Self>) {
        self.watch_retry = None;
        if let Some((req, _)) = self.watch_req.take() {
            self.hub
                .update(cx, |hub, _| hub.fetch(FetchReq::FilesMovedEnd { req }));
        }
    }

    /// Asks chasmd to answer once the worktree's files change, unless it
    /// was asked already.
    fn watch(&mut self, cx: &mut Context<Self>) {
        if !self.watching || self.watch_req.is_some() {
            return;
        }
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        let what = FetchReq::FilesMoved {
            worktree,
            seen: self.moved.unwrap_or(0),
        };
        let me = cx.weak_entity();
        let id = self
            .hub
            .update(cx, |hub, _| hub.fetch_to(what.clone(), me, Self::fetched));
        self.watch_req = Some((id, what));
        self.watch_retry = None;
    }

    /// The worktree's files changed, or didn't, as `body` says: reads the
    /// changes again if they did, and waits for the next change.
    fn files_moved(
        &mut self,
        body: &Result<FetchBody, chasm_protocol::FetchError>,
        cx: &mut Context<Self>,
    ) {
        match body {
            Ok(FetchBody::FilesMoved { moved }) => {
                // The first answer with no count before it may follow a
                // change the list read before it missed.
                if self.moved.replace(*moved) != Some(*moved) {
                    self.moved_on(cx);
                    self.ask_git(cx);
                }
                self.watch(cx);
            }
            // Not connected, or the worktree is gone for now: asks again
            // in a while rather than at once.
            _ => {
                // What was read meanwhile may have failed too, so the next
                // answer has it read again.
                self.moved = None;
                self.watch_retry = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(WATCH_RETRY).await;
                    this.update(cx, |this, cx| this.watch(cx)).ok();
                }));
            }
        }
    }

    /// Forgets the listing with everything that refers to its files by
    /// index, so none of it outlives the files.
    fn clear(&mut self) {
        if matches!(self.going, Some((_, Goal::TurnFile))) {
            self.going = None;
        }
        self.listing = Listing::Loading;
        self.acting.listing_unseen();
        self.rows.clear();
        self.tree_shown.clear();
        self.selected = None;
        self.patches.clear();
        self.compares.clear();
        self.wanted.clear();
        self.went_to = None;
        self.scroll_x = px(0.);
        self.pick = None;
        self.relist();
    }

    /// Clears the panel for another target or scope, keeping what it
    /// shows of this one, if listed, to show at once when it comes back.
    fn put_away(&mut self) {
        let selected = self.selected_file().map(|f| f.path.clone());
        let reading = self.reading();
        let listing = std::mem::replace(&mut self.listing, Listing::Loading);
        let patches = std::mem::take(&mut self.patches);
        let compares = std::mem::take(&mut self.compares);
        self.clear();
        let (Some(worktree), Listing::Ready(changes)) = (self.worktree.clone(), listing) else {
            return;
        };
        self.keep(Kept {
            worktree,
            scope: self.scope.clone(),
            turns_of: self.recipient.as_ref().map(|r| r.id),
            changes,
            patches,
            compares,
            selected,
            reading,
        });
    }

    /// Keeps `what` in place of what was kept of its scope before.
    fn keep(&mut self, what: Kept) {
        self.kept
            .retain(|k| !(k.worktree == what.worktree && k.scope == what.scope));
        self.kept.push(what);
        if self.kept.len() > KEPT {
            self.kept.remove(0);
        }
    }

    /// Shows what was kept of the worktree's scope, as it was, until it
    /// is read again. True if something was kept.
    fn restore(&mut self) -> bool {
        let Some(worktree) = &self.worktree else {
            return false;
        };
        let at = (self.kept.iter()).rposition(|k| &k.worktree == worktree && k.scope == self.scope);
        let Some(at) = at else {
            return false;
        };
        let kept = self.kept.remove(at);
        if self.turns.is_empty() && kept.turns_of == self.recipient.as_ref().map(|r| r.id) {
            self.turns = kept.changes.turns.clone();
        }
        // Read again before they show as current.
        self.generation += 1;
        self.patches = kept.patches;
        let fixed = settled(&self.scope);
        for patch in self.patches.values_mut() {
            if let Patch::Ready { stale, .. } = patch {
                *stale |= !fixed;
            }
        }
        self.compares = kept.compares;
        self.listing = Listing::Ready(kept.changes);
        self.acting.listing_unseen();
        self.selected = (kept.selected).and_then(|p| self.files().iter().position(|f| f.path == p));
        self.retree();
        self.relist();
        self.resume(kept.reading, None);
        true
    }

    /// The list couldn't be read: nothing of the last one is drawn.
    fn failed(&mut self, why: String) {
        self.clear();
        self.going = None;
        self.listing = Listing::Failed(why);
    }

    /// The list the panel shows.
    fn listing_want(&self) -> Option<FetchReq> {
        Some(FetchReq::Changes {
            worktree: self.worktree.clone()?,
            scope: self.scope_picked().clone(),
            turns_of: self.recipient.as_ref().map(|r| r.id),
            ignore_whitespace: self.ignore_whitespace,
        })
    }

    /// Asks for the branch's commits and the scope's files again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.state_behind();
        self.read_history(cx);
        self.refresh_files(cx);
    }

    /// Asks for the scope's files again, once the list asked for before
    /// is answered.
    fn refresh_files(&mut self, cx: &mut Context<Self>) {
        self.held = false;
        if self.listing_want().is_none() {
            self.failed("No worktree is selected.".into());
            self.turns.clear();
            return cx.notify();
        }
        if self.listing_req.is_some() {
            // Its answer, if no longer wanted or older than a change,
            // asks again.
            self.listing_dirty = true;
            return;
        }
        if matches!(self.listing, Listing::Failed(_)) {
            self.listing = Listing::Loading;
        }
        self.files_after_state(cx);
        cx.notify();
    }

    /// Asks for the scope's files, the worktree's state having been told
    /// unless they are those of commits.
    fn ask_files(&mut self, cx: &mut Context<Self>) {
        let Some(what) = self.listing_want() else {
            return;
        };
        let me = cx.weak_entity();
        let id = self
            .hub
            .update(cx, |hub, _| hub.fetch_to(what.clone(), me, Self::fetched));
        self.listing_req = Some((id, what));
    }

    /// The scope's files are being read, or about to be.
    fn reading_files(&self) -> bool {
        self.listing_req.is_some() || self.acting.files_due()
    }

    /// Shows `scope`, as picked: the sidebar's stats open the scope they
    /// count.
    pub fn show_scope(&mut self, scope: ChangeScope, cx: &mut Context<Self>) {
        self.show_changes(cx);
        self.set_scope(scope, cx);
    }

    /// A chat citation targets the turn just opened, even if its file
    /// list is still loading. Unlike a line jump it never changes scope.
    pub fn show_turn_file(&mut self, path: String, cx: &mut Context<Self>) {
        if self.hide_tests && review::is_test(&path) {
            self.set_tests(false, cx);
        }
        self.going = Some((path, Goal::TurnFile));
        self.arrive(cx);
    }

    /// The worktree shown and the scope of its changes.
    #[cfg(test)]
    pub(crate) fn showing(&self) -> (Option<&WorktreeRef>, &ChangeScope) {
        (self.worktree.as_ref(), self.scope_picked())
    }

    /// Shows `scope`. A file shown stays over it.
    fn set_scope(&mut self, scope: ChangeScope, cx: &mut Context<Self>) {
        self.scope_default = false;
        match scope == *self.scope_picked() {
            true => self.refresh(cx),
            false => self.switch_scope(scope, cx),
        }
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if self.git_fetched(fetched, cx)
            || self.state_fetched(fetched, cx)
            || self.history_fetched(fetched, cx)
            || self.ahead_fetched(fetched, cx)
        {
            return;
        }
        if self
            .listing_req
            .as_ref()
            .is_some_and(|(id, _)| *id == fetched.req)
        {
            let (_, asked) = self.listing_req.take().expect("checked");
            let dirty = std::mem::take(&mut self.listing_dirty);
            if Some(&asked) != self.listing_want().as_ref() {
                return self.refresh_files(cx);
            }
            if let Some(scope) = self.next.clone() {
                self.enter_scope(scope, cx);
            }
            self.acting.listing_told();
            match &fetched.body {
                Ok(FetchBody::Changes { changes }) if self.await_history(changes, cx) => {}
                Ok(FetchBody::Changes { changes }) => self.listed(changes.clone(), cx),
                Ok(other) => self.failed(format!("chasmd answered {other:?}")),
                Err(e) => self.failed(fetch_error(e)),
            }
            if dirty {
                self.refresh_files(cx);
            }
            self.read_ahead(cx);
            cx.notify();
        } else if let Some(at) = self.asked.iter().position(|a| a.id == fetched.req) {
            let asked = self.asked.remove(at);
            self.patched(asked, &fetched.body);
            self.arrive(cx);
            self.refind(cx);
            self.pump(cx);
            self.prefetch(cx);
            self.read_ahead(cx);
            cx.notify();
        } else if self
            .watch_req
            .as_ref()
            .is_some_and(|(id, _)| *id == fetched.req)
        {
            self.watch_req = None;
            self.files_moved(&fetched.body, cx);
        }
    }

    fn listed(&mut self, changes: Changes, cx: &mut Context<Self>) {
        self.turns = changes.turns.clone();
        if changes.turn_gone {
            // A rewind discarded the turn shown: the latest left, else the
            // branch's changes.
            let latest = self.turns.first().zip(self.recipient.as_ref());
            let scope = latest.map_or(ChangeScope::Branch {}, |(turn, to)| ChangeScope::Turn {
                session: to.id,
                prompt: turn.prompt,
            });
            return self.set_scope(scope, cx);
        }
        self.hold_above();
        // The file shown stays shown while it is still listed, and the one
        // clicked stays marked.
        let path_of = |index: Option<usize>| Some(self.files().get(index?)?.path.clone());
        let (mut path, mut went_to) = (path_of(self.selected), path_of(self.went_to));
        let mut reading = self.reading();
        let was: Vec<String> = self.files().iter().map(|f| f.path.clone()).collect();
        let renamed = renames(&was, &changes.files);
        for path in [&mut path, &mut went_to].into_iter().flatten() {
            if let Some(new) = renamed.get(path) {
                *path = new.clone();
            }
        }
        if let Some(reading) = &mut reading {
            reading.rename(&renamed);
        }
        if let Some(behind) = &mut self.behind {
            behind.rename(&renamed);
        }
        for (old, new) in &renamed {
            if let Some(patch) = self.patches.remove(old) {
                self.patches.insert(new.clone(), patch);
            }
        }
        // The files may have changed since their patches were read: they
        // show as read until read again.
        self.generation += 1;
        let fixed = settled(&self.scope);
        let listed: HashSet<&str> = changes.files.iter().map(|f| f.path.as_str()).collect();
        self.patches.retain(|path, patch| {
            if let Patch::Ready { stale, .. } = patch {
                *stale |= !fixed;
            }
            matches!(patch, Patch::Ready { .. }) && listed.contains(path.as_str())
        });
        self.compares
            .retain(|path, _| listed.contains(path.as_str()));
        self.wanted.clear();
        self.listing = Listing::Ready(changes);
        self.reindex(&was, &renamed);
        let at = |path: &str| self.files().iter().position(|f| f.path == path);
        let (selected, went_to) = (
            path.as_deref().and_then(at),
            went_to.as_deref().and_then(at),
        );
        (self.selected, self.went_to) = (selected, went_to);
        self.retree();
        if let (Some(path), Some(reading)) = (&path, &reading)
            && !self.files().iter().any(|f| f.path == *path)
        {
            self.selected = reading.nearest(self, path).or(self.selected);
        }
        self.relist();
        self.resume(reading, None);
        // Files come above the one clicked.
        self.reveal_row(self.went_to);
        self.arrive(cx);
        self.settle_tab(cx);
        self.refind(cx);
        cx.notify();
    }

    /// The test files listed, by index.
    fn tests(&self) -> usize {
        self.files()
            .iter()
            .filter(|f| review::is_test(&f.path))
            .count()
    }

    /// Hides whitespace changes, or shows them again: every patch and the
    /// counts are read again.
    fn set_whitespace(&mut self, ignore: bool, cx: &mut Context<Self>) {
        if ignore == self.ignore_whitespace {
            return;
        }
        self.ignore_whitespace = ignore;
        self.kept.clear();
        self.ahead = None;
        self.patches.clear();
        self.wanted.clear();
        self.relist();
        self.refresh(cx);
        self.store_prefs(cx);
        cx.notify();
    }

    /// Hides test files, or shows them again.
    fn set_tests(&mut self, hide: bool, cx: &mut Context<Self>) {
        if hide == self.hide_tests {
            return;
        }
        self.hide_tests = hide;
        self.retree();
        self.relist();
        self.store_prefs(cx);
        cx.notify();
    }

    /// Shows the diff side by side when there is room, or stacked.
    fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        self.split = split;
        self.store_prefs(cx);
        cx.notify();
    }

    /// Wraps long lines, or scrolls them.
    fn set_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        self.wrap = Some(wrap);
        self.store_prefs(cx);
        cx.notify();
    }

    /// The toolbar's choices as they are.
    fn prefs(&self) -> ChangesPrefs {
        ChangesPrefs {
            all_files: self.all_files,
            split: self.split,
            wrap: self.wrap,
            ignore_whitespace: self.ignore_whitespace,
            hide_tests: self.hide_tests,
            by_turn: self.by_turn,
            open_beside: self.open_beside,
            open_wide: self.open_wide,
            timeline_share: self.timeline_share,
        }
    }

    /// Makes the toolbar's choices every panel's, which the shell stores.
    fn store_prefs(&self, cx: &mut Context<Self>) {
        let prefs = self.prefs();
        if cx.try_global::<ChangesPrefs>() != Some(&prefs) {
            cx.set_global(prefs);
        }
    }

    /// Takes the choices made in another panel, or read from the store.
    fn apply_prefs(&mut self, prefs: ChangesPrefs, cx: &mut Context<Self>) {
        if prefs == self.prefs() {
            return;
        }
        self.split = prefs.split;
        self.wrap = prefs.wrap;
        self.by_turn = prefs.by_turn;
        self.open_beside = prefs.open_beside;
        self.open_wide = prefs.open_wide;
        self.timeline_share = prefs.timeline_share;
        self.set_all_files(prefs.all_files, cx);
        self.set_whitespace(prefs.ignore_whitespace, cx);
        self.set_tests(prefs.hide_tests, cx);
        cx.notify();
    }

    /// The width side by side needs: two gutters and two columns of code.
    fn split_fits(&self, ch: Pixels) -> bool {
        self.width >= ch * (2. * (GUTTER + SPLIT_COLUMNS))
    }

    /// Long lines wrap: always side by side; in a narrow panel unless
    /// turned off.
    fn wrapping(&self, split: bool) -> bool {
        split
            || self
                .wrap
                .unwrap_or(self.width > px(0.) && self.width < px(WRAP_UNDER))
    }

    /// The panel is too narrow for the totals.
    fn narrow(&self) -> bool {
        self.width > px(0.) && self.width < px(NARROW)
    }

    /// The panel covers the tabs, or sits beside them.
    pub fn set_maximised(&mut self, max: bool, cx: &mut Context<Self>) {
        if max != self.maximised {
            self.maximised = max;
            // The width it had is not the one it gets.
            self.told_width = None;
            let height = self.panel_size.get().height;
            self.panel_size.set(gpui::size(px(0.), height));
            self.release_above();
            self.timeline.reveal();
            self.settle_wide();
        }
        cx.notify();
    }

    /// Tells the width the panel is laid out in, before a frame draws it.
    pub fn set_width(&mut self, width: Pixels) {
        self.told_width = Some(width);
    }

    /// The panel's width: as told for this frame, else as measured in the
    /// last one, and zero before either.
    fn panel_width(&self) -> Pixels {
        self.told_width.unwrap_or(self.panel_size.get().width)
    }

    fn files(&self) -> &[ChangedFile] {
        match &self.listing {
            Listing::Ready(changes) => &changes.files,
            _ => &[],
        }
    }

    fn selected_file(&self) -> Option<&ChangedFile> {
        self.files().get(self.selected?)
    }

    /// Shows every file in one scroll, or the selected one alone.
    fn set_all_files(&mut self, all: bool, cx: &mut Context<Self>) {
        if all == self.all_files {
            return;
        }
        self.all_files = all;
        self.relist();
        match self.selected {
            Some(index) if all => self.select(index, cx),
            _ => self.jump(ListOffset::default()),
        }
        self.store_prefs(cx);
        cx.notify();
    }

    /// Folds or unfolds the file at `index` in the one scroll.
    fn fold(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(path) = self.files().get(index).map(|f| f.path.clone()) else {
            return;
        };
        if !self.folded.remove(&path) {
            self.folded.insert(path);
        }
        self.relist_file(index);
        cx.notify();
    }

    /// The patch of the file at `index` of the listing as the panel asks
    /// for it.
    fn patch_want(&self, index: usize) -> Option<FetchReq> {
        let file = self.files().get(index)?;
        Some(FetchReq::ChangedFile {
            worktree: self.worktree.clone()?,
            scope: self.scope.clone(),
            path: file.path.clone(),
            old_path: file.old_path.clone(),
            ignore_whitespace: self.ignore_whitespace,
        })
    }

    /// The file at `index` showed: asks for its patch unless it has one
    /// read since the files last changed, or it is asked for already.
    /// Past [`FETCHES`], it waits its turn.
    fn want(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(file) = self.files().get(index) else {
            return;
        };
        if self.ignore_whitespace && file.whitespace_only {
            return;
        }
        if file.lines.is_none() {
            let note = Patch::Note("A binary file: its changes aren't shown.".into());
            self.patches.insert(file.path.clone(), note);
            return;
        }
        if matches!(
            self.patches.get(&file.path),
            Some(Patch::Note(_) | Patch::Ready { stale: false, .. })
        ) || (self.asked.iter()).any(|a| Some(&a.what) == self.patch_want(index).as_ref())
        {
            return;
        }
        if self.asked.len() >= FETCHES {
            if !self.wanted.contains(&index) {
                self.wanted.push(index);
            }
            return;
        }
        let Some(what) = self.patch_want(index) else {
            return;
        };
        let me = cx.weak_entity();
        let id = self
            .hub
            .update(cx, |hub, _| hub.fetch_to(what.clone(), me, Self::fetched));
        self.asked.push(Asked {
            id,
            what,
            generation: self.generation,
            seen: self.acting.state(),
        });
    }

    /// Asks for the patches of the files next to the selected one, the
    /// nearest first, once the selected one's is in, so picking one shows
    /// it with no wait. Only files with no patch at all are asked for: one
    /// read before is shown as it was while it is read again. A fetch is
    /// always left free for the file picked next.
    fn prefetch(&mut self, cx: &mut Context<Self>) {
        if self.one_scroll() || self.viewing.is_some() {
            return;
        }
        let Some(selected) = self.selected else {
            return;
        };
        let Some(file) = self.files().get(selected) else {
            return;
        };
        if !self.patches.contains_key(&file.path) {
            return;
        }
        let order = self.listed_order();
        let Some(at) = order.iter().position(|i| *i == selected) else {
            return;
        };
        for step in 1..=PREFETCH {
            let around = [at.checked_add(step), at.checked_sub(step)];
            for index in around.into_iter().flatten().filter_map(|i| order.get(i)) {
                if self.asked.len() + 1 >= FETCHES {
                    return;
                }
                let has =
                    (self.files().get(*index)).is_none_or(|f| self.patches.contains_key(&f.path));
                if !has {
                    self.want(*index, cx);
                }
            }
        }
    }

    /// Asks for the patches waiting their turn, as fetches come back.
    fn pump(&mut self, cx: &mut Context<Self>) {
        while self.asked.len() < FETCHES && !self.wanted.is_empty() {
            let index = self.wanted.remove(0);
            self.want(index, cx);
        }
    }

    /// A patch came back: kept if it is still the one the panel would ask
    /// for, as read before a change if the files changed since it was asked.
    fn patched(&mut self, asked: Asked, body: &Result<FetchBody, chasm_protocol::FetchError>) {
        let FetchReq::ChangedFile { path, .. } = &asked.what else {
            return;
        };
        let Some(index) = self.files().iter().position(|f| f.path == *path) else {
            return;
        };
        if self.patch_want(index).as_ref() != Some(&asked.what) {
            return;
        }
        // Its lines changed as it was listed and no longer do: it was
        // committed or put back since. Its diff stays until the list, about
        // to be read again, tells which.
        let changed = self.files()[index].lines.is_some_and(|(a, d)| a + d > 0);
        let stale = asked.generation != self.generation && !settled(&self.scope);
        if let Ok(FetchBody::ChangedFile {
            patch: FilePatch::Unchanged {},
        }) = body
            && changed
            && let Some(Patch::Ready { stale: was, .. }) = self.patches.get_mut(path)
        {
            *was = stale;
            return;
        }
        let mut from = None;
        let patch = match body {
            Ok(FetchBody::ChangedFile { patch }) => {
                if self.scope == (ChangeScope::Uncommitted {}) && !self.ignore_whitespace {
                    from = acting::Source::of(patch, asked.seen.clone());
                }
                prepare(path, patch)
            }
            Ok(other) => Patch::Note(format!("chasmd answered {other:?}")),
            Err(e) => Patch::Note(format!("It can't be shown: {}", fetch_error(e))),
        };
        let patch = match patch {
            Patch::Ready {
                prepared, widest, ..
            } => Patch::Ready {
                prepared,
                widest,
                stale,
                source: from,
            },
            note => note,
        };
        let reading = self.reading();
        let old = self.patches.insert(path.clone(), patch);
        let rows = match (&old, self.patches.get(path)) {
            (Some(Patch::Ready { prepared: old, .. }), Some(Patch::Ready { prepared, .. })) => {
                Some(reading::carry(old, prepared))
            }
            _ => None,
        };
        self.follow_lines(path, old.as_ref(), rows.as_deref());
        if let Some(rows) = &rows {
            self.follow_behind(path, rows);
        }
        // Its rows may have changed in place.
        if let Some(items) = self.relist_file(index) {
            self.list.remeasure_items(items);
        }
        self.resume(reading, rows.as_deref().map(|rows| Reread { path, rows }));
    }

    /// Every file shows in one scroll: asked for, and no file is shown
    /// in place of the changes, whose diff shows alone.
    fn one_scroll(&self) -> bool {
        self.all_files && self.viewing.is_none()
    }

    /// Brings the lines of `anchor` in the file at `path` into view: on
    /// the branch's changes if this scope hasn't the file, unfolded, once
    /// its rows are read.
    fn go(&mut self, path: String, anchor: Anchor, cx: &mut Context<Self>) {
        self.go_to(path, Goal::Comment(anchor), cx);
    }

    /// Brings the saved comment `id` into view: here if this scope has its
    /// lines, in the commits it is on, or on the branch's changes.
    fn go_to_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(comment) = self.pending().iter().find(|c| c.id == id).cloned() else {
            return;
        };
        let here = self.comment_away(&comment).is_none();
        let home = comment.home.filter(|home| !here && settled(home));
        if let Some(home) = home.filter(|home| home != self.scope_picked()) {
            self.show_changes(cx);
            if self.hide_tests && review::is_test(&comment.path) {
                self.set_tests(false, cx);
            }
            self.going = Some((comment.path, Goal::Comment(comment.anchor)));
            return self.set_scope(home, cx);
        }
        self.go(comment.path, comment.anchor, cx);
    }

    /// Goes to `goal` in the file at `path`: a line on the branch's
    /// changes, a comment in this scope if it has the file.
    fn go_to(&mut self, path: String, goal: Goal, cx: &mut Context<Self>) {
        // The diff of the file shown is where its own comments are.
        let here = (self.viewing.as_ref()).is_some_and(|v| v.tab == Tab::Diff && v.path == path);
        if !here {
            self.show_changes(cx);
        }
        if self.hide_tests && review::is_test(&path) {
            self.set_tests(false, cx);
        }
        let branch = matches!(goal, Goal::Line(_)) || !self.files().iter().any(|f| f.path == path);
        self.going = Some((path, goal));
        if branch && *self.scope_picked() != (ChangeScope::Branch {}) {
            return self.set_scope(ChangeScope::Branch {}, cx);
        }
        self.arrive(cx);
    }

    /// Where `goal` is in the rows read of the file at `path`.
    fn goal_rows(&self, path: &str, goal: &Goal) -> Option<Placed> {
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(path) else {
            return None;
        };
        match goal {
            Goal::TurnFile => None,
            Goal::Comment(anchor) => (review::place(prepared, anchor).filter(|p| !p.stale))
                .or_else(|| review::place_new(prepared, anchor))
                .or_else(|| review::place(prepared, anchor)),
            Goal::Line(line) => {
                let row = match line {
                    Some(line) => review::nearest_row(prepared, *line)?,
                    None => 0,
                };
                Some(Placed {
                    a: row,
                    b: row,
                    stale: false,
                })
            }
        }
    }

    /// Goes where [`Self::go_to`] was asked to, if its file is listed;
    /// when its rows are read, scrolls them into view.
    fn arrive(&mut self, cx: &mut Context<Self>) {
        let Some((path, goal)) = &self.going else {
            return;
        };
        // It is for the scope to come.
        if self.next.is_some() {
            return;
        }
        let Some(index) = self.files().iter().position(|f| f.path == *path) else {
            // A list being read again may have it.
            if matches!(self.listing, Listing::Ready(_)) && !self.reading_files() {
                self.going = None;
            }
            return;
        };
        if matches!(goal, Goal::TurnFile) {
            self.going = None;
            return self.select(index, cx);
        }
        let path = path.clone();
        if self.one_scroll() {
            if self.folded.remove(&path) {
                self.relist_file(index);
            }
        } else if self.selected != Some(index) {
            self.selected = Some(index);
            self.scroll_x = px(0.);
            self.relist();
        }
        self.went_to = self.one_scroll().then_some(index);
        let Some((_, goal)) = &self.going else {
            return;
        };
        let Some(placed) = self.goal_rows(&path, goal) else {
            // Its rows aren't read yet: drawing its note reads them.
            if let Some(at) = self.items.iter().position(|i| *i == Item::Header(index)) {
                self.jump(ListOffset {
                    item_ix: at,
                    offset_in_item: px(0.),
                });
            }
            let whitespace_only = self.files()[index].whitespace_only;
            let read = matches!(
                self.patches.get(&path),
                Some(Patch::Ready { .. } | Patch::Note(_))
            );
            if self.ignore_whitespace && (read || whitespace_only) {
                // Its lines may be whitespace changes: shown, they come
                // back in the patch read again.
                return self.set_whitespace(false, cx);
            }
            if read {
                self.going = None;
            }
            return cx.notify();
        };
        self.going = None;
        if let Some(at) = self.item_of(index, &path, placed.a) {
            // A few rows above it show what leads to it, in its file.
            let header = (self.items.iter()).position(|i| *i == Item::Header(index));
            self.jump(ListOffset {
                item_ix: at.saturating_sub(3).max(header.unwrap_or(0)),
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// The file in view and the line to open it at, with the worktree it
    /// is in: the file viewed, at its marked line until it scrolls away,
    /// else its first line in view; or the diff's file at the top, at the
    /// first line of the file now in view. A deleted file has no line.
    pub fn file_in_view(&self) -> Option<InView> {
        let first_new = |prepared: &Prepared, from: usize| {
            (from..prepared.rows.len()).find_map(|row| review::line(prepared, row)?.new)
        };
        if let Some(viewing) = self.whole() {
            // A local file is in whichever worktree holds it, if any.
            let (path, worktree) = match &viewing.local {
                Some(local) => (local.clone(), None),
                None => {
                    let worktree = self.worktree.clone()?;
                    let path = std::path::Path::new(&worktree.path).join(&viewing.path);
                    (path, Some(worktree))
                }
            };
            if let Some(rendered) = self.rendered() {
                return Some((path, rendered.top_line().or(viewing.line), worktree));
            }
            let Some(Patch::Ready { prepared, .. }) = &viewing.patch else {
                return Some((path, viewing.line, worktree));
            };
            // The line it was opened at while that is in view, else the
            // first line in view.
            let list = &viewing.list;
            let top = list.logical_scroll_top().item_ix;
            let marked = viewing.line.and_then(|l| review::nearest_row(prepared, l));
            let marked_in_view = marked.is_some_and(|row| {
                row >= top
                    && (list.bounds_for_item(row))
                        .is_some_and(|b| b.top() < list.viewport_bounds().bottom())
            });
            let line = match marked {
                // The line the mark is on: the last one, past the file's end.
                Some(row) if marked_in_view => first_new(prepared, row).or(viewing.line),
                _ => first_new(prepared, top),
            };
            return Some((path, line, worktree));
        }
        let worktree = self.worktree.as_ref()?;
        let index = self.current()?;
        let file = self.files().get(index)?;
        let path = std::path::Path::new(&worktree.path).join(&file.path);
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&file.path) else {
            return Some((path, None, Some(worktree.clone())));
        };
        // The first new line from the top of the view, past comments and
        // lines only the old side has.
        let pairs = self.pairs.get(&file.path);
        let top = self.list.logical_scroll_top().item_ix;
        let rows = (self.items.iter().skip(top))
            .take_while(|item| item.file() == index)
            .filter_map(|item| match *item {
                Item::Row(_, row) => Some(row),
                Item::Pair(_, k) => pairs.and_then(|p| p.get(k)).and_then(|p| p.new),
                _ => None,
            });
        let line = (rows.clone())
            .find_map(|row| review::line(prepared, row)?.new)
            .or_else(|| first_new(prepared, rows.last().unwrap_or(0)));
        Some((path, line, Some(worktree.clone())))
    }

    /// The scope as a comment's prompt names it.
    fn scope_label(&self) -> String {
        self.label_of(&self.scope)
    }

    fn label_of(&self, scope: &ChangeScope) -> String {
        match scope {
            ChangeScope::Branch {} => "the branch's changes".into(),
            ChangeScope::Uncommitted {} => "the uncommitted changes".into(),
            ChangeScope::Commits { first, last } if first == last => {
                format!("the changes of commit {}", short_oid(last))
            }
            ChangeScope::Commits { first, last } => {
                format!(
                    "the changes of commits {} to {}",
                    short_oid(first),
                    short_oid(last)
                )
            }
            ChangeScope::Since { first } => {
                format!("the changes since commit {}", short_oid(first))
            }
            ChangeScope::Stopped {} => "the files of the stopped rebase".into(),
            ChangeScope::Turn { session, prompt } => match self.turn_made(*session, *prompt) {
                Some(turn) => format!("the changes of the turn “{}”", turn.title),
                None => "the changes of one turn".into(),
            },
        }
    }
}

/// The changes of `scope` never change: those of commits.
fn settled(scope: &ChangeScope) -> bool {
    matches!(scope, ChangeScope::Commits { .. })
}

/// The files of `was` listed under another path in `now`, by the old one.
fn renames(was: &[String], now: &[ChangedFile]) -> HashMap<String, String> {
    let had: HashSet<&str> = was.iter().map(String::as_str).collect();
    let listed: HashSet<&str> = now.iter().map(|f| f.path.as_str()).collect();
    (now.iter())
        .filter(|f| !had.contains(f.path.as_str()))
        .filter_map(|f| Some((f.old_path.as_deref()?, f)))
        .filter(|(old, _)| had.contains(old) && !listed.contains(old))
        .map(|(old, f)| (old.to_owned(), f.path.clone()))
        .collect()
}

fn short_oid(oid: &str) -> &str {
    oid.get(..7).unwrap_or(oid)
}

/// `patch` of the file at `path`, ready to draw.
fn prepare(path: &str, patch: &FilePatch) -> Patch {
    match patch {
        FilePatch::Hunks {
            hunks, truncated, ..
        } => {
            let mut prepared = Prepared::capped(path, &diff::patch_hunks(hunks), usize::MAX);
            if *truncated {
                // The cut-off lines aren't counted, only said to be.
                prepared.hidden = prepared.hidden.max(1);
            }
            ready(prepared)
        }
        FilePatch::Binary {} => Patch::Note("A binary file: its changes aren't shown.".into()),
        FilePatch::TooLarge {} => Patch::Note("Its changes are too large to show.".into()),
        FilePatch::Unchanged {} => {
            Patch::Note("Its content is the same; only its mode or path changed.".into())
        }
    }
}

/// `prepared`, ready to draw.
fn ready(prepared: Prepared) -> Patch {
    let widest = (0..prepared.rows.len())
        .filter_map(|row| prepared.text(row))
        .map(|text| text.chars().count())
        .max()
        .unwrap_or(0);
    Patch::Ready {
        prepared: Box::new(prepared),
        widest,
        stale: false,
        source: None,
    }
}

/// The lines of the file at `path` in the worktree at `root`; why not
/// for one that can't be shown, or leads out of the worktree through a
/// link.
fn read_whole(root: &std::path::Path, path: &str) -> Result<Text, &'static str> {
    read_text(&within(root, path)?)
}

/// The file at `path` in the worktree at `root`, unless a link leads out
/// of the worktree.
fn within(root: &std::path::Path, path: &str) -> Result<std::path::PathBuf, &'static str> {
    let (Ok(root), Ok(file)) = (
        chasm_core::os::canonicalize(root),
        chasm_core::os::canonicalize(root.join(path)),
    ) else {
        return Err(UNREADABLE);
    };
    if !file.starts_with(&root) {
        return Err("The file is outside the worktree.");
    }
    Ok(file)
}

const UNREADABLE: &str = "The file can't be read.";

/// A text file's lines, as far as they are shown.
#[derive(Debug)]
struct Text {
    lines: Vec<String>,
    /// The file's size, when larger than the [`VIEW_BYTES`] read.
    cut: Option<u64>,
}

/// The lines of the text file at `path`, its first [`VIEW_BYTES`] if
/// larger; why not for one that isn't a regular file of UTF-8 text. It
/// only ever reads the file.
fn read_text(path: &std::path::Path) -> Result<Text, &'static str> {
    use std::io::Read as _;

    if !std::fs::metadata(path).map_err(|_| UNREADABLE)?.is_file() {
        return Err("It isn't a file.");
    }
    // Not blocking on a pipe put in the file's place since.
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.read(true).open(path).map_err(|_| UNREADABLE)?;
    let meta = file.metadata().map_err(|_| UNREADABLE)?;
    if !meta.is_file() {
        return Err("It isn't a file.");
    }
    let mut bytes = Vec::new();
    file.take(VIEW_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    let cut = (bytes.len() as u64 > VIEW_BYTES).then(|| meta.len().max(VIEW_BYTES + 1));
    bytes.truncate(VIEW_BYTES as usize);
    let binary = "A binary file: it isn't shown.";
    if bytes.contains(&0) {
        return Err(binary);
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        // The cut may split a character.
        Err(e) if cut.is_some() && e.error_len().is_none() => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).expect("valid")
        }
        Err(_) => {
            return Err("The file isn't UTF-8 text: it isn't shown.");
        }
    };
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if lines.is_empty() {
        return Err("The file is empty.");
    }
    Ok(Text { lines, cut })
}

/// The file at `path` as `read`, ready to show, and its size if cut.
fn shown_whole(path: &str, read: Result<Text, &'static str>) -> (Patch, Option<u64>) {
    match read {
        Ok(text) => (whole(path, text.lines), text.cut),
        Err(why) => (Patch::Note(why.to_owned()), None),
    }
}

/// `lines` of the file at `path` as a diff that changed none of them.
fn whole(path: &str, lines: Vec<String>) -> Patch {
    let hunk = diff::Hunk {
        start: Some((1, 1)),
        lines: (lines.into_iter())
            .map(|line| (diff::Sign::Same, line))
            .collect(),
    };
    ready(Prepared::capped(path, &[hunk], usize::MAX))
}

/// A selection over the code of the lines in `list`, which the pane draws
/// again as it changes.
fn code_selection(list: &ListState, cx: &mut Context<ChangesView>) -> Entity<TextSelection> {
    let selection = cx.new(|cx| {
        let mut selection = TextSelection::new(cx);
        selection.set_scroller(Some(Scroller::List(list.clone())));
        let (found, current) = chasm_ui::find_bar::found_colors();
        selection.set_found_colors(found, current);
        selection
    });
    cx.observe(&selection, |_, _, cx| cx.notify()).detach();
    selection
}

/// A comment's card where it opens: `right`, under the right column of
/// side by side. A press on it, as into its field, selects no code.
fn beside(right: bool, card: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .when(right, |d| d.pl(relative(0.5)))
        .child(
            div()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(card),
        )
        .into_any_element()
}

/// An icon button of the controls row, as [`timeline::bar_button`], lit
/// while `on`.
fn control(
    id: &'static str,
    glyph: crate::icons::Icon,
    on: bool,
    enabled: bool,
    tip: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    let tip: SharedString = tip.into();
    let color = match (on, enabled) {
        (_, false) => style::alpha(style::muted(), 0.35),
        (true, true) => style::accent(),
        (false, true) => style::muted(),
    };
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(style::height::H26)
        .h(style::height::H22)
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .text_color(color)
        .when(on && enabled, |d| d.bg(style::alpha(style::accent(), 0.14)))
        .when(enabled, |d| d.cursor_pointer().tinted())
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .child(crate::icons::icon(glyph, style::icon::I14).text_color(color))
        .children(crate::dev_control::maybe_target(|| id))
}

/// A comment's card under its lines.
fn bubble() -> gpui::Div {
    div()
        .mt(style::space::S4)
        .mb(style::space::S8)
        .mr(style::space::S12)
        .ml(style::space::S10)
        .max_w(style::r(560.))
        .px(style::space::S10)
        .py(style::space::S8)
        .relative()
        .rounded(style::radius::R6)
        .border_1()
        .border_color(style::edge())
        .bg(style::panel2())
        .ty(style::ty::UI)
        .whitespace_normal()
        // The accent edge of a comment, inside its border.
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(2.))
                .rounded_l(style::radius::R6)
                .bg(style::accent()),
        )
}

/// `text` cut to `max` characters, an ellipsis ending it if cut.
fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// The comment editor's text: two rows, growing to eight.
fn comment_style() -> EditorStyle {
    EditorStyle {
        line_height: px(18.),
        padding_x: px(9.),
        padding_top: px(6.),
        padding_bottom: px(6.),
        grow_rows: Some((2, 8)),
        ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::UI)
    }
}

/// The gutter's sign for a line.
fn sign_glyph(sign: diff::Sign) -> &'static str {
    match sign {
        diff::Sign::Added => "+",
        diff::Sign::Removed => "−",
        diff::Sign::Same => " ",
    }
}

/// A status letter's colour.
fn status_color(status: char) -> gpui::Rgba {
    match status {
        'A' => style::diff_added(),
        'D' => style::diff_removed(),
        'R' | 'C' => style::accent(),
        _ => style::wait(),
    }
}

/// `+added −deleted`, on the baseline of the text of role `base` beside it.
fn counts((added, deleted): (u64, u64), base: style::ty::Type) -> gpui::Div {
    div()
        .flex()
        .gap(style::space::S4)
        .child(
            div()
                .text_color(style::diff_added())
                .child(format!("+{added}"))
                .beside(style::ty::CAPTION.mono(), base),
        )
        .child(
            div()
                .text_color(style::diff_removed())
                .child(format!("−{deleted}"))
                .beside(style::ty::CAPTION.mono(), base),
        )
}

/// The width of a character of the diff's code.
fn ch_width(window: &mut Window) -> Pixels {
    let ty = style::ty::CAPTION.code();
    let font = gpui::Font {
        family: ty.family(),
        features: ty.features(),
        ..gpui::font(ty.family())
    };
    let size = ty.size.to_pixels(window.rem_size());
    let id = window.text_system().resolve_font(&font);
    (window.text_system().ch_width(id, size)).unwrap_or(size * 0.6)
}

/// A line saying something is being read, which shimmers once the read has
/// taken longer than a moment, so a quick one shows nothing. `id` tells
/// the reads on screen apart.
fn loading(id: &'static str, text: &'static str) -> AnyElement {
    chasm_ui::fade::after_loading_delay(
        id,
        div()
            .px(style::space::S12)
            .py(style::space::S12)
            .ty(style::ty::LABEL)
            .child(crate::chat::ui::shimmer(text)),
    )
    .into_any_element()
}

fn message(text: &str) -> AnyElement {
    div()
        .px(style::space::S12)
        .py(style::space::S12)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

impl ChangesView {
    fn sync_theme(&mut self, cx: &mut Context<Self>) {
        if !self.color_revision.changed(cx) {
            return;
        }
        self.syntax = style::well_syntax_colors();
        style::refresh_found_colors(&self.selection, cx);
        if let Some(viewing) = self.viewing.as_mut() {
            style::refresh_found_colors(&viewing.selection, cx);
            if let Some(rendered) = viewing.rendered.as_mut() {
                rendered.restyle(&viewing.absolute, cx);
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Panels rendered, on this thread.
    pub(crate) static RENDERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Render for ChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        RENDERS.with(|n| n.set(n.get() + 1));
        self.sync_theme(cx);
        // The comment's editor is gone: if it had the keys, the panel
        // takes them; focus elsewhere stays where it is.
        if std::mem::take(&mut self.refocus)
            && self.editor.read(cx).focus_handle(cx).is_focused(window)
        {
            window.focus(&self.focus, cx);
        }
        self.settle_layout(window);
        self.settle(window, cx);
        self.apply_paging(window, cx);
        let dropped = std::mem::take(&mut *self.graveyard.borrow_mut());
        for image in dropped {
            cx.drop_image(image, Some(window));
        }
        let panel_size = self.panel_size.clone();
        let panel = self
            .with_keys(div(), cx)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_drag_move(cx.listener(Self::drag_history_line))
            // The first child is as large as the panel.
            .on_children_prepainted(move |children, window, _| {
                let size = children.first().map(|b| b.size).unwrap_or_default();
                if panel_size.replace(size) != size {
                    // What went by the size before is drawn again. A
                    // `refresh` is dropped while the window draws.
                    window.request_animation_frame();
                }
            })
            .on_action(cx.listener(|this, _: &Close, window, cx| {
                // Esc closes the find bar first.
                match this.find.is_some() {
                    true => this.close_find(window, cx),
                    false if this.step_back(window, cx) => {}
                    false => cx.emit(ChangesEvent::Close),
                }
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.pending_pages -= 1;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.pending_pages += 1;
                cx.notify();
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg())
            .child(div().absolute().inset_0())
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.open_find(Some(":"), window, cx)),
            )
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(None, window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.step_find(true, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.step_find(false, cx)))
            .children(crate::chat::viewer::ImageHost::render_viewer(
                self, window, cx,
            ))
            .map(|d| {
                let tab = self.viewing.as_ref().map(|v| v.tab);
                match (tab, self.folder.clone()) {
                    (Some(Tab::File), _) => {
                        let file = match self.rendered().is_some() {
                            true => self.rendered_view(cx),
                            false => self.file_view(cx),
                        };
                        d.child(self.file_bar(window, cx))
                            .child(self.searched(file, window, cx))
                    }
                    (Some(Tab::Diff), _) => {
                        let diff = self.diff_view(cx);
                        d.child(self.file_bar(window, cx))
                            .child(self.searched(diff, window, cx))
                            .children(self.tray(window, cx))
                    }
                    (None, Some(folder)) => d
                        .child(self.header(cx))
                        .child(self.folder_note(&folder, cx)),
                    (None, None) => {
                        let diff = self.diff_view(cx);
                        let tree = self.file_tree(cx);
                        let diff = self.searched(diff, window, cx);
                        let history = self.history_area(window, cx);
                        let d = d.child(self.header(cx)).children(self.strips(cx));
                        match self.wide() {
                            true => d.child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(style::r(NAV))
                                            .h_full()
                                            .flex()
                                            .flex_col()
                                            .border_r_1()
                                            .border_color(style::border())
                                            .children(history)
                                            .children(self.files_bar(cx))
                                            .child(tree),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h_full()
                                            .flex()
                                            .flex_col()
                                            .children(self.diff_bar(cx))
                                            .child(diff)
                                            .children(self.tray(window, cx)),
                                    ),
                            ),
                            false => d
                                .children(history)
                                .children(self.files_bar(cx))
                                .child(self.tree_and_diff(tree, diff, cx))
                                .children(self.tray(window, cx)),
                        }
                    }
                }
            })
            .children(self.keys_sheet(cx));
        // Drawn from its cache, it paints no ink: the layer has what it
        // last painted.
        spin_scope(cx.entity_id(), panel)
    }
}

#[cfg(test)]
pub(crate) mod tests;
