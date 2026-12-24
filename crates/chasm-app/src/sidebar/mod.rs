//! The Focus sidebar: a card per worktree of each project, with a line
//! per agent and per tab of terminals, in the order of its tab strip;
//! folded projects in one line, and snoozed sessions apart.

pub mod archived;
pub mod clock;
pub mod close;
mod emoji;
pub mod focus;
pub mod folds;
mod headings;
mod lines;
pub mod menu;
pub mod merge;
pub mod model;
pub mod peek;
pub mod pr_card;
pub mod project_icon;
pub(crate) mod sample;
pub(crate) mod stats;
pub mod traversal;
mod workers;
pub mod worktree_hover;

use std::rc::Rc;

use chasm_model::config::SidebarSort;
use chasm_model::{Harness, InterruptReason, RunOutcome, SessionId, TerminalId, WindowId};
use chasm_protocol::{
    AttentionRank, AttentionReason, Checks, Disposition, PrState, ProjectId, PullRequest,
    SessionStatus, SnoozeUntil, StopState, TerminalLifecycle, WorktreeRef,
};
use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use chrono::TimeZone as _;
use focus::{AgentLine, Card, FocusModel, FocusProject, Line, LineKind};
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, MouseButton, MouseDownEvent, Pixels, Point, Rgba,
    SharedString, Stateful, Window, div, linear_color_stop, linear_gradient, prelude::*, px,
    relative,
};
pub use headings::*;
use lines::*;
pub use model::SidebarModel;
use model::{AgentRow, Setup};
use workers::*;

use crate::actions::focus::FocusOp;
use crate::icons::{Icon, icon, status_icon};
use crate::paths::tilde;
use crate::prefix::Cmd;
use crate::style;
use crate::style::Typed as _;
use crate::titlebar;
use crate::workspace::Selection;

/// The sidebar's width at the design's text size, in design px.
pub const WIDTH: f32 = 336.;

/// The most of the window's width a sidebar widened by a larger text size
/// takes.
const WINDOW_SHARE: f32 = 0.4;

/// The sidebar's width in design px, at `zoom` times the design's text
/// size in a window `window_px` wide. A larger text widens it, short of
/// [`WINDOW_SHARE`] of the window, but never draws it narrower than
/// [`WIDTH`] px, its width at the design's size; a smaller text narrows
/// it with the text.
pub fn width(zoom: f32, window_px: f32) -> f32 {
    let cap = (WINDOW_SHARE * window_px).max(WIDTH);
    (WIDTH * zoom).min(cap) / zoom
}

/// The key of the `display` blob that says the sidebar is hidden.
const HIDDEN_KEY: &str = "sidebar_hidden";

/// Whether a `display` blob keeps the sidebar hidden; it shows when the
/// blob says nothing or can't be read.
pub fn hidden_in(blob: Option<&str>) -> bool {
    blob.and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok())
        .and_then(|v| v.get(HIDDEN_KEY)?.as_bool())
        .unwrap_or(false)
}

/// `blob` saying whether the sidebar is hidden, nothing when it shows,
/// and the rest kept; `None` if `blob` isn't a JSON object, which it would
/// lose.
pub fn patch_hidden(hidden: bool, blob: Option<&str>) -> Option<String> {
    use serde_json::Value;
    let mut root = match blob {
        None => serde_json::Map::new(),
        Some(b) => match serde_json::from_str::<Value>(b).ok()? {
            Value::Object(root) => root,
            _ => return None,
        },
    };
    if hidden {
        root.insert(HIDDEN_KEY.into(), true.into());
    } else {
        root.remove(HIDDEN_KEY);
    }
    Some(Value::Object(root).to_string())
}

/// The key of the `display` blob that holds the sort button's choice.
const SORT_KEY: &str = "sidebar_sort";

/// The order the sidebar's sort button chose, and what `sidebar.sort`
/// said when it did: the choice holds until the config says otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortChoice {
    pub sort: SidebarSort,
    pub over: SidebarSort,
}

impl SortChoice {
    /// The order the sidebar takes with `config` as `sidebar.sort`.
    pub fn effective(choice: Option<Self>, config: SidebarSort) -> SidebarSort {
        match choice {
            Some(c) if c.over == config => c.sort,
            _ => config,
        }
    }

    /// The choice a `display` blob holds; none when it holds none or
    /// can't be read.
    pub fn read(blob: Option<&str>) -> Option<Self> {
        let root = serde_json::from_str::<serde_json::Value>(blob?).ok()?;
        let at = |key: &str| SidebarSort::parse(root.get(SORT_KEY)?.get(key)?.as_str()?);
        Some(Self {
            sort: at("sort")?,
            over: at("over")?,
        })
    }

    /// `blob` holding `choice`, or none, and the rest kept; `None` if
    /// `blob` isn't a JSON object, which it would lose.
    pub fn patch(choice: Option<Self>, blob: Option<&str>) -> Option<String> {
        use serde_json::Value;
        let mut root = match blob {
            None => serde_json::Map::new(),
            Some(b) => match serde_json::from_str::<Value>(b).ok()? {
                Value::Object(root) => root,
                _ => return None,
            },
        };
        match choice {
            Some(c) => {
                let value = serde_json::json!({ "sort": c.sort.as_str(), "over": c.over.as_str() });
                root.insert(SORT_KEY.into(), value);
            }
            None => {
                root.remove(SORT_KEY);
            }
        }
        Some(Value::Object(root).to_string())
    }
}

/// What a click in the sidebar asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum SidebarEvent {
    Select(Selection),
    /// A ⇧- or ⌥-click on a session's line, which chooses it with others.
    Choose(SessionId, ChooseBy),
    /// A ⇧- or ⌥-click on a worktree's branch row, which chooses it with
    /// other worktrees.
    ChooseWorktree(WorktreeRef, ChooseBy),
    /// A ⌘-click on a session's line: a mention of it in the composer
    /// typed into, else the shown chat's.
    Mention(SessionId),
    MentionWorktree(WorktreeRef),
    /// A session's subagent: the session, with the subagent open in its
    /// chat's agent pane.
    OpenSubagent(crate::subagents::OpenSubagent),
    /// A worktree's line: its active tab or its empty state.
    SelectWorktree(WorktreeRef),
    /// A diff stat of a worktree's line: its changes panel at the scope
    /// the stat counts.
    OpenChanges(WorktreeRef, chasm_protocol::ChangeScope),
    NewAgentIn(WorktreeRef),
    NewShell(WorktreeRef),
    /// The + of a project's heading.
    OpenBranch(ProjectId),
    CloseShell(TerminalId),
    ToggleFold(ProjectId),
    /// Folds or unfolds the workers of the lead with this session.
    ToggleWorkers(SessionId),
    /// Unfolds the workers of the lead with this session.
    ShowWorkers(SessionId),
    /// A project's heading: goes to the project.
    SelectProject(ProjectId),
    /// A double click on a project's heading: flips the fold it had
    /// before the click that went to the project.
    FlipProject(ProjectId),
    /// A project dragged over where it would land, or over nowhere it
    /// can or where it would stay.
    DragOver(Option<folds::DropAt>),
    /// A project let go on a project's rows: it lands where the drag was
    /// last over, else at the place given, if any.
    DropProject(ProjectId, Option<folds::DropAt>),
    /// A worktree dragged over where it would land, or over nowhere it can.
    DragWorktreeOver(Option<folds::WorktreeDropAt>),
    /// A worktree let go on its project's cards: it lands where the drag
    /// was last over, else at the place given, if any.
    DropWorktree(WorktreeRef, Option<folds::WorktreeDropAt>),
    /// A tab's line dragged over where the tab would land, or over
    /// nowhere it can.
    DragTabOver(Option<folds::TabDropAt>),
    /// A tab's line let go on its worktree's card: the tab lands where
    /// the drag was last over, else at the place given, if any.
    DropTab(WorktreeRef, WindowId, Option<folds::TabDropAt>),
    /// Shows or hides a project's quiet worktrees.
    ToggleQuiet(ProjectId),
    /// Shows or hides the snoozed sessions.
    ToggleSnoozed,
    /// Turns focus mode on or off, as the palette's toggle-focus does.
    ToggleFocus,
    /// The profile button: opens the switcher, or closes it.
    ToggleProfileSwitcher,
    /// The top row's sidebar button: hides the sidebar.
    HideSidebar,
    /// Turns focus mode off.
    ShowAllProjects,
    /// Open or resume a project.
    OpenProject,
    /// The search of past sessions, as ⌘K.
    Search,
    /// A count of the attention line: the next agent of that rank, in
    /// next-attention's order.
    NextAttention(AttentionRank),
    /// The browser of past sessions in the main area.
    History,
    /// The settings page in the main area.
    Settings,
    /// Snoozes, wakes, archives or restores the session.
    Act(SessionId, FocusOp),
    /// Opens a session menu at a point in the window.
    OpenMenu(menu::MenuTarget, Point<Pixels>),
    /// The issue and pull request counts of a project's heading: its
    /// popover, at the press.
    OpenGithub(ProjectId, Point<Pixels>),
    /// A worktree's merge or removal on its line: the sheet that runs it.
    ShowWorktreeOp(WorktreeRef),
    /// Commits the inline project rename editor.
    CommitRename,
    /// Cancels the inline project rename editor.
    CancelRename,
}

impl SidebarEvent {
    /// Whether it is of a button in a row that takes the row away, so
    /// another comes under the pointer.
    pub fn takes_row(&self) -> bool {
        matches!(
            self,
            Self::Act(_, FocusOp::Archive | FocusOp::Wake) | Self::CloseShell(_)
        )
    }

    /// Whether it is of a button that shows while a chat loads and does
    /// what needs the app able to act. An [`Self::Act`] waits by itself.
    pub fn waits_to_act(&self) -> bool {
        matches!(
            self,
            Self::NewAgentIn(_) | Self::NewShell(_) | Self::CloseShell(_)
        )
    }
}

/// How a click chooses a session's line with others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChooseBy {
    /// ⌥ (Alt off macOS): adds the line, or drops it.
    Toggle,
    /// ⇧: the lines from the last chosen to this one.
    Range,
}

/// A merge, removal or setup of a worktree, as the worktree's line shows it
/// while it runs and once it stops short.
#[derive(Clone, Debug, PartialEq)]
pub struct WorktreeOp {
    pub state: WorktreeOpState,
    /// What its tooltip says, or of a setup, what its line does.
    pub detail: String,
    /// A sheet shows it, which a click on it opens.
    pub sheet: bool,
    /// The merge as chasmd tells of it, which the line and its hover card
    /// then show instead.
    pub merge: Option<merge::Merge>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeOpState {
    Merging,
    Removing,
    /// It stopped for the user to look at what is there now.
    Review,
    MergeFailed,
    RemoveFailed,
    Setup(Setup),
}

impl WorktreeOpState {
    fn running(self) -> bool {
        matches!(
            self,
            Self::Merging | Self::Removing | Self::Setup(Setup::Running)
        )
    }
}

/// What a shell did while it wasn't in view, the strongest last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    #[default]
    None,
    /// A command finished (OSC 133).
    Command,
    /// It rang its bell.
    Bell,
}

/// What the sidebar shows besides the model.
pub struct Props<'a> {
    pub loaded: bool,
    pub selected: Option<Selection>,
    /// The sessions whose lines are chosen together.
    pub chosen: &'a [SessionId],
    /// The worktrees whose branch rows are chosen together.
    pub chosen_worktrees: &'a [WorktreeRef],
    /// The worktree in view.
    pub worktree: Option<&'a WorktreeRef>,
    /// The app can act now, which it can't while a chat loads.
    pub can_act: bool,
    /// The buttons of rows and headings show, whatever chat loads. A click
    /// on one waits for it.
    pub lists_current: bool,
    pub mark: &'a dyn Fn(TerminalId) -> Mark,
    /// What besides its row decides what a session's buttons offer.
    pub menu_ctx: &'a dyn Fn(SessionId) -> menu::MenuCtx,
    pub peek: &'a peek::Hooks,
    /// The sidebar's [`width`].
    pub width: f32,
    pub idle_stop: IdleStop,
    /// The runaways to show.
    pub chips: &'a crate::resources::Chips,
    /// The ports lines show.
    pub ports: &'a crate::resources::Ports,
    /// The lines of processes Chasm didn't start.
    pub strays: &'a crate::resources::Strays,
    /// The key that opens a project, as the empty sidebar names it.
    pub open_key: Option<&'a str>,
    /// The line to bring into view, which tells where it is drawn.
    pub reveal: Option<&'a Reveal>,
    /// Where the project being dragged would land, once seen over a
    /// row: `None` in it where it can't or would stay.
    pub drop: Option<&'a Option<folds::DropAt>>,
    /// Where the worktree being dragged would land, the same way.
    pub worktree_drop: Option<&'a Option<folds::WorktreeDropAt>>,
    /// Where the tab whose line is dragged would land, the same way.
    pub tab_drop: Option<&'a Option<folds::TabDropAt>>,
    /// The merges and removals to show, by worktree.
    pub ops: &'a std::collections::HashMap<WorktreeRef, WorktreeOp>,
    /// The merges that landed lately, by the worktree of the branch they
    /// landed on.
    pub landed: &'a std::collections::HashMap<WorktreeRef, merge::LandedCount>,
    /// Motion is reduced.
    pub still: bool,
    /// Sorted by activity, worktrees and tabs don't drag: their order
    /// isn't the user's.
    pub by_activity: bool,
    /// The projects' icons, unless they are off.
    pub icons: Option<&'a project_icon::Icons>,
    /// Projects with icons have no chevrons and fold by the icons.
    pub hide_chevrons: bool,
    /// The project being renamed inline in its sidebar heading, if any.
    pub renaming: Option<&'a (ProjectId, gpui::Entity<chasm_editor::Editor>)>,
    /// The project whose GitHub popover is open.
    pub github_open: Option<&'a ProjectId>,
}

/// What a [`Reveal`] brings into view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevealTarget {
    Selection(Selection),
    Project(ProjectId),
    /// A worktree's card, by its header.
    Worktree(WorktreeRef),
}

/// A line or project heading to bring into view: what shows `target` marks
/// where it is drawn in `placed`, in window coordinates.
#[derive(Clone, Debug)]
pub struct Reveal {
    pub target: RevealTarget,
    pub placed: Placed,
    /// The heading of the project `target` is in, to show with it when
    /// both fit, and to show instead when the project lists no `target`.
    pub heading: Option<(ProjectId, Placed)>,
}

/// Where a revealed row was last drawn, in window coordinates.
pub type Placed = Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>;

impl Reveal {
    pub fn new(selection: Selection) -> Self {
        Self::of(RevealTarget::Selection(selection))
    }

    pub fn project(project: ProjectId) -> Self {
        Self::of(RevealTarget::Project(project))
    }

    pub fn of(target: RevealTarget) -> Self {
        Self {
            target,
            placed: Default::default(),
            heading: None,
        }
    }

    /// The same, with `project`'s heading shown above it when both fit.
    pub fn under(self, project: ProjectId) -> Self {
        Self {
            heading: Some((project, Default::default())),
            ..self
        }
    }

    /// What to scroll into view, as drawn: the target with its heading
    /// when the two fit in `height`, else the target alone.
    pub fn span(&self, height: Pixels) -> Option<gpui::Bounds<Pixels>> {
        let line = self.placed.get()?;
        let heading = self.heading.as_ref().and_then(|(_, placed)| placed.get());
        Some(match heading {
            Some(heading) if line.bottom() - heading.top() <= height => {
                gpui::Bounds::from_corners(heading.origin, line.bottom_right())
            }
            _ => line,
        })
    }
}

/// How far to scroll a list showing `view` for `line` to show whole, or
/// its top when it can't: none when it already shows.
pub fn reveal_distance(line: gpui::Bounds<Pixels>, view: gpui::Bounds<Pixels>) -> Pixels {
    if line.top() < view.top() {
        line.top() - view.top()
    } else if line.bottom() > view.bottom() {
        (line.bottom() - view.bottom()).min(line.top() - view.top())
    } else {
        px(0.)
    }
}

/// The list row of `items` that holds the line or heading showing `target`.
pub fn item_showing(focus: &FocusModel, items: &[Item], target: &RevealTarget) -> Option<usize> {
    match target {
        RevealTarget::Project(id) => items.iter().position(|item| match *item {
            Item::Heading(p) => focus.projects[p].group.id == *id,
            _ => false,
        }),
        RevealTarget::Worktree(worktree) => items.iter().position(|item| match *item {
            Item::Body {
                project,
                part: Part::Card(k),
                ..
            } => focus.projects[project].cards[k].worktree == *worktree,
            _ => false,
        }),
        RevealTarget::Selection(selected) => {
            let selected = *selected;
            let any = |lines: &[Line]| lines.iter().any(|l| l.shows(selected));
            items.iter().position(|item| match *item {
                Item::Body { project, part, .. } => {
                    let project = &focus.projects[project];
                    match part {
                        Part::Card(k) => project.cards[k].shown_lines().any(|l| l.shows(selected)),
                        Part::Elsewhere => any(&project.elsewhere),
                        Part::Former(k) => any(&project.former[k].lines),
                        Part::Quiet => false,
                    }
                }
                Item::Other => any(&focus.other),
                Item::Snoozed { n, .. } => selected == Selection::Agent(focus.snoozed[n].id),
                Item::Heading(_) | Item::OtherHeading | Item::SnoozedHeading | Item::Empty => false,
            })
        }
    }
}

/// A project's heading while it is dragged to another place in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectDrag {
    pub project: ProjectId,
    pub name: SharedString,
}

/// A worktree's card while it is dragged to another place among its
/// project's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeDrag {
    pub worktree: WorktreeRef,
    pub name: SharedString,
}

/// A tab's line while it is dragged to another place in its worktree's
/// tab strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabDrag {
    pub worktree: WorktreeRef,
    pub window: WindowId,
    pub name: SharedString,
}

/// What follows the pointer while a project, a worktree or a tab is
/// dragged: its name.
pub(crate) struct DragChip(pub SharedString);

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let shadow = style::shadows::float_shadow();
        div()
            .px(style::r(8.))
            .h(style::r(24.))
            .flex()
            .items_center()
            .rounded(style::radius::R6)
            .bg(style::panel2())
            .border_1()
            .border_color(style::edge())
            .max_w(style::r(220.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .shadow(vec![chasm_ui::shadow(
                style::alpha(shadow, shadow.a * 0.7).into(),
                6.,
                18.,
                0.,
            )])
            .ty(style::ty::UI)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(style::text())
            .child(self.0.clone())
    }
}

/// The line that shows where a dragged project would land, along the top
/// or the bottom of the row it is drawn in.
fn drop_line(bottom: bool) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .when(bottom, |d| d.bottom(style::r(2.)))
        .when(!bottom, |d| d.top(style::r(1.)))
        .h(px(2.))
        .rounded(px(1.))
        .bg(style::accent())
}

/// Makes `row`, one of project `p`'s rows, a place to drop a dragged
/// project: `place` says where one at a point in the row's bounds lands,
/// settled among `listed`, the projects in the order the list shows.
fn drop_target(
    row: Div,
    p: &FocusProject,
    listed: Rc<[ProjectId]>,
    cx: &Ctx,
    place: impl Fn(gpui::Bounds<Pixels>, Point<Pixels>) -> bool + 'static,
) -> Div {
    let id = p.group.id.clone();
    let (on_over, on_drop) = (cx.on_event.clone(), cx.on_event.clone());
    let lands = move |moving: &ProjectId, after| {
        let (project, after) = folds::settle(&listed, moving, &id, after)?;
        Some(folds::DropAt { project, after })
    };
    let lands = Rc::new(lands);
    let lands_over = lands.clone();
    let now = cx.props.drop.cloned();
    row.on_drag_move(
        move |event: &gpui::DragMoveEvent<ProjectDrag>, window, cx| {
            let at = event.event.position;
            if !event.bounds.contains(&at) {
                return;
            }
            let to = lands_over(&event.drag(cx).project, place(event.bounds, at));
            if now.as_ref() != Some(&to) {
                on_over(SidebarEvent::DragOver(to), window, cx);
            }
        },
    )
    .on_drop(move |drag: &ProjectDrag, window, cx| {
        // Before the row's project, as a drag too quick to be seen over
        // it lands.
        let fallback = lands(&drag.project, false);
        on_drop(
            SidebarEvent::DropProject(drag.project.clone(), fallback),
            window,
            cx,
        );
    })
}

/// Makes `row` answer a dragged worktree, which can land beside `card`
/// when it is another card of its project, not quiet, and nowhere else,
/// settled among `listed`, the project's cards that take one; and a
/// tab's line, which nothing but its own card takes.
fn reorder_target(row: Div, card: Option<&Card>, listed: Rc<[WorktreeRef]>, cx: &Ctx) -> Div {
    let card = card.map(|c| (c.worktree.clone(), c.quiet(), c.group.main));
    let (on_worktree, on_tab) = (cx.on_event.clone(), cx.on_event.clone());
    let worktree_now = cx.props.worktree_drop.cloned();
    let tab_now = cx.props.tab_drop.cloned();
    let own = card.as_ref().map(|(w, ..)| w.clone());
    let over = card.clone();
    let lands = Rc::new(move |drag: &WorktreeDrag, after| {
        worktree_lands(over.as_ref()?, &listed, drag, after)
    });
    let lands_over = lands.clone();
    let row = row
        .on_drag_move(
            move |event: &gpui::DragMoveEvent<WorktreeDrag>, window, cx| {
                let at = event.event.position;
                if !event.bounds.contains(&at) {
                    return;
                }
                let to = lands_over(event.drag(cx), at.y > event.bounds.center().y);
                if worktree_now.as_ref() != Some(&to) {
                    on_worktree(SidebarEvent::DragWorktreeOver(to), window, cx);
                }
            },
        )
        .on_drag_move(move |event: &gpui::DragMoveEvent<TabDrag>, window, cx| {
            // Its own card's lines say where it lands.
            if !event.bounds.contains(&event.event.position)
                || own.as_ref() == Some(&event.drag(cx).worktree)
                || tab_now == Some(None)
            {
                return;
            }
            on_tab(SidebarEvent::DragTabOver(None), window, cx);
        });
    let Some(worktree) = card.map(|(w, ..)| w) else {
        return row;
    };
    let (on_worktree, on_tab) = (cx.on_event.clone(), cx.on_event.clone());
    let project = worktree.project.clone();
    row.on_drop(move |drag: &WorktreeDrag, window, cx| {
        if drag.worktree.project == project {
            // Before the card let go on, as a drag too quick to be seen
            // over it lands.
            let fallback = lands(drag, false);
            on_worktree(
                SidebarEvent::DropWorktree(drag.worktree.clone(), fallback),
                window,
                cx,
            );
        }
    })
    .on_drop(move |drag: &TabDrag, window, cx| {
        if drag.worktree == worktree {
            on_tab(
                SidebarEvent::DropTab(drag.worktree.clone(), drag.window, None),
                window,
                cx,
            );
        }
    })
}

/// The projects in the order the list shows them.
fn listed_projects(focus: &FocusModel) -> Rc<[ProjectId]> {
    focus.projects.iter().map(|p| p.group.id.clone()).collect()
}

/// `project`'s cards a dragged worktree can land beside, in order.
fn taking_cards(project: &FocusProject) -> Rc<[WorktreeRef]> {
    (project.cards.iter())
        .filter(|c| !c.quiet())
        .map(|c| c.worktree.clone())
        .collect()
}

/// Where `drag` lands over `card`, its worktree, whether it is quiet and
/// whether it is the main worktree: before it, or after it if `after`,
/// settled among `listed`.
fn worktree_lands(
    (worktree, quiet, main): &(WorktreeRef, bool, bool),
    listed: &[WorktreeRef],
    drag: &WorktreeDrag,
    after: bool,
) -> Option<folds::WorktreeDropAt> {
    if worktree.project != drag.worktree.project || *quiet {
        return None;
    }
    // Nothing goes before the main worktree.
    let (worktree, after) = folds::settle(listed, &drag.worktree, worktree, *main || after)?;
    Some(folds::WorktreeDropAt { worktree, after })
}

/// Where a line stands among its tab's lines: a tab with several agents
/// has a line for each.
#[derive(Clone, Copy)]
struct TabEnds {
    first: bool,
    last: bool,
}

/// Each of `lines`' place among its tab's lines.
fn tab_ends(lines: &[Line]) -> Vec<TabEnds> {
    let window = |k: usize| lines.get(k).and_then(Line::window);
    (0..lines.len())
        .map(|k| TabEnds {
            first: k == 0 || window(k - 1) != window(k),
            last: window(k + 1) != window(k),
        })
        .collect()
}

/// What a drag of a tab's line carries.
fn tab_drag(l: &Line, worktree: &WorktreeRef) -> Option<TabDrag> {
    let name = match &l.kind {
        LineKind::Agent(a) => model::agent_name(a.row),
        LineKind::Window(w) => w.name.clone(),
        LineKind::Shell(_) => return None,
    };
    Some(TabDrag {
        worktree: worktree.clone(),
        window: l.window()?,
        name: SharedString::from(name),
    })
}

/// `frame`, line `l`'s, made to drag its tab, unless sorted by activity.
fn tab_drag_source(
    frame: Stateful<Div>,
    l: &Line,
    worktree: &WorktreeRef,
    cx: &Ctx,
) -> Stateful<Div> {
    match tab_drag(l, worktree).filter(|_| !cx.props.by_activity) {
        Some(drag) => frame.on_drag(drag, |drag, _, _, cx| {
            cx.new(|_| DragChip(drag.name.clone()))
        }),
        None => frame,
    }
}

/// `element`, the line `l` of `worktree`'s card, made a place a dragged
/// tab of the worktree lands before or after `l`'s tab, settled among
/// `windows`, the card's tabs, with the line that shows where it would.
fn tab_target(
    element: AnyElement,
    l: &Line,
    ends: TabEnds,
    worktree: &WorktreeRef,
    windows: Rc<[WindowId]>,
    cx: &Ctx,
) -> Div {
    let Some(target) = l.window() else {
        return div().child(element);
    };
    let indicator = (cx.props.tab_drop.and_then(Option::as_ref))
        .filter(|d| &d.worktree == worktree && d.window == target)
        .filter(|d| if d.after { ends.last } else { ends.first })
        .map(|d| drop_line(d.after));
    let now = cx.props.tab_drop.cloned();
    let (on_over, on_drop) = (cx.on_event.clone(), cx.on_event.clone());
    let (over, dropped) = (worktree.clone(), worktree.clone());
    let worktree = worktree.clone();
    let lands = Rc::new(move |drag: &TabDrag, after| {
        folds::TabDropAt::settled(&worktree, &windows, drag.window, target, after)
    });
    let lands_over = lands.clone();
    div()
        .relative()
        .child(element)
        .children(indicator)
        .on_drag_move(move |event: &gpui::DragMoveEvent<TabDrag>, window, cx| {
            let at = event.event.position;
            let drag = event.drag(cx);
            if !event.bounds.contains(&at) || drag.worktree != over {
                return;
            }
            let after = at.y > event.bounds.center().y;
            // The halves inside a tab of several lines are no place.
            if drag.window != target && ((after && !ends.last) || (!after && !ends.first)) {
                return;
            }
            let to = lands_over(drag, after);
            if now.as_ref() != Some(&to) {
                on_over(SidebarEvent::DragTabOver(to), window, cx);
            }
        })
        .on_drop(move |drag: &TabDrag, window, cx| {
            if drag.worktree != dropped {
                return;
            }
            // Before its tab, as a drag too quick to be seen over it
            // lands.
            let fallback = lands(drag, false);
            on_drop(
                SidebarEvent::DropTab(drag.worktree.clone(), drag.window, fallback),
                window,
                cx,
            );
        })
}

/// The window's top left, which the sidebar's first row holds.
pub struct TopRow<'a> {
    pub controls: titlebar::Controls,
    pub drag: &'a titlebar::Drag,
    /// Agents can be started.
    pub can_act: bool,
    /// The profile button, with two profiles or more.
    pub profile: Option<&'a crate::switcher::ButtonState>,
}

/// What a click in the sidebar does: [`SidebarEvent`]s go to it.
pub type OnEvent = std::rc::Rc<dyn Fn(SidebarEvent, &mut Window, &mut App)>;

struct Ctx<'a> {
    props: &'a Props<'a>,
    on_event: OnEvent,
    now_ms: i64,
}

/// A row of the sidebar's scrolling list, which draws only the rows in
/// view: a heading, or a part of what is under one, by its place in the
/// [`FocusModel`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
    Heading(usize),
    /// A part of project `project`'s body, along its rail.
    Body {
        project: usize,
        part: Part,
        edge: Edge,
    },
    OtherHeading,
    /// The lines outside every project.
    Other,
    SnoozedHeading,
    /// The `n`th snoozed session, while it shows: see
    /// [`FocusModel::shown_snoozed`].
    Snoozed {
        n: usize,
        edge: Edge,
    },
    /// What the list says while no project has live work: that nothing
    /// is open, and a way to open a project.
    Empty,
}

/// What of a project's body an [`Item::Body`] holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Card(usize),
    Quiet,
    /// An unlisted checkout with lines or outside processes.
    Former(usize),
    Elsewhere,
}

/// Where a part sits in its body, which spaces the first and last apart
/// from what is around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub first: bool,
    pub last: bool,
}

/// What a list row stands for, which stays while what is around it
/// changes: the list keeps the rows it has measured by it.
#[derive(Clone, Debug, PartialEq)]
pub enum ItemKey {
    Heading(ProjectId),
    Card(WorktreeRef),
    Quiet(ProjectId),
    Former(WorktreeRef),
    Elsewhere(ProjectId),
    OtherHeading,
    Other,
    SnoozedHeading,
    Snoozed(SessionId),
    Empty,
}

/// The list's rows, in order, and what each stands for.
pub fn items(focus: &FocusModel) -> Vec<(ItemKey, Item)> {
    let mut items = Vec::new();
    let edges = |n: usize| {
        (0..n).map(move |k| Edge {
            first: k == 0,
            last: k + 1 == n,
        })
    };
    for (p, project) in focus.projects.iter().enumerate() {
        let id = &project.group.id;
        items.push((ItemKey::Heading(id.clone()), Item::Heading(p)));
        if project.folded {
            continue;
        }
        let mut parts: Vec<_> = project
            .cards
            .iter()
            .enumerate()
            .map(|(k, c)| (ItemKey::Card(c.worktree.clone()), Part::Card(k)))
            .collect();
        let quiet = project.cards.partition_point(|c| !c.quiet());
        let elsewhere = (!project.elsewhere.is_empty())
            .then(|| (ItemKey::Elsewhere(id.clone()), Part::Elsewhere));
        // Over the quiet worktrees it shows, after all else.
        let fold = (project.quiet > 0).then(|| (ItemKey::Quiet(id.clone()), Part::Quiet));
        parts.splice(
            quiet..quiet,
            (project.former.iter().enumerate())
                .map(|(k, c)| (ItemKey::Former(c.worktree.clone()), Part::Former(k)))
                .chain(elsewhere)
                .chain(fold),
        );
        let n = parts.len();
        for ((key, part), edge) in parts.into_iter().zip(edges(n)) {
            items.push((
                key,
                Item::Body {
                    project: p,
                    part,
                    edge,
                },
            ));
        }
    }
    if !focus.other.is_empty() {
        items.push((ItemKey::OtherHeading, Item::OtherHeading));
        items.push((ItemKey::Other, Item::Other));
    }
    // Snoozed sessions alone leave it empty: they are set aside.
    if items.is_empty() {
        items.push((ItemKey::Empty, Item::Empty));
    }
    if !focus.snoozed.is_empty() {
        items.push((ItemKey::SnoozedHeading, Item::SnoozedHeading));
        let shown: Vec<_> = focus.shown_snoozed().collect();
        for ((k, row), edge) in shown.iter().zip(edges(shown.len())) {
            items.push((ItemKey::Snoozed(row.id), Item::Snoozed { n: *k, edge }));
        }
    }
    items
}

/// Whether rows of project `p` show under its heading.
fn items_after_heading(focus: &FocusModel, p: usize) -> Option<bool> {
    let project = focus.projects.get(p)?;
    Some(
        !project.folded
            && (!project.cards.is_empty()
                || project.quiet > 0
                || !project.former.is_empty()
                || !project.elsewhere.is_empty()),
    )
}

/// The sidebar around its scrolling `list` of [`item`]s: the top row
/// and the search field over it, the undo toast and the History footer
/// under it.
#[allow(clippy::too_many_arguments)]
pub fn render(
    focus: &FocusModel,
    top: &TopRow,
    list: AnyElement,
    undo: Option<AnyElement>,
    on_event: OnEvent,
    width: f32,
    sort: SidebarSort,
    cx: &gpui::App,
) -> Stateful<Div> {
    div()
        .id("sidebar")
        .w(style::r(width))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .bg(style::panel())
        .border_r_1()
        .border_color(style::border())
        .child(top_row(top, focus.focused, &on_event))
        .child(search_field(&on_event, cx))
        .children(attention_line(&focus.attention, &on_event, cx))
        .child(list)
        .children(undo)
        .child(footer(&focus.archived, sort, &on_event))
}

/// What looks like a search field under the top row: it opens the search
/// of past sessions, as ⌘K does, which is where the typing goes.
fn search_field(on_event: &OnEvent, cx: &gpui::App) -> Stateful<Div> {
    let on_search = on_event.clone();
    div()
        .id("sidebar-search")
        .group("sidebar-search")
        .flex_none()
        .mt(style::r(10.))
        .mx(style::r(8.))
        .mb(style::r(8.))
        .h(style::r(30.))
        .pl(style::r(9.))
        .pr(style::r(6.))
        .flex()
        .items_center()
        .gap(style::r(8.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .bg(style::bg())
        .ty(style::ty::UI)
        .text_color(style::faint())
        .cursor_text()
        .hover(|s| s.border_color(style::edge()))
        .on_click(move |_: &ClickEvent, window, cx| on_search(SidebarEvent::Search, window, cx))
        .child(icon(Icon::Search, style::icon::I13).text_color(style::faint()))
        .child(div().flex_1().min_w_0().truncate().child("Search sessions"))
        .children(
            crate::keymap::shortcut(Cmd::Search, cx)
                .map(|key| crate::chat::ui::kbd(key, crate::chat::ui::Cap::Outline)),
        )
}

/// The attention line's height, its margins included: the list moves by
/// this much as it comes and goes.
pub const ATTENTION_LINE: f32 = 24.;

/// Under the search field, how many of the profile's agents need the user
/// and how many finished a turn the user hasn't read, each a button to the
/// next such agent; nothing while both are zero.
fn attention_line(
    attention: &focus::Summary,
    on_event: &OnEvent,
    cx: &gpui::App,
) -> Option<Stateful<Div>> {
    if attention.needs_you == 0 && attention.unread == 0 {
        return None;
    }
    let count = |rank: AttentionRank, n: usize| {
        let (id, glyph, tone, number, words, tip) = match rank {
            AttentionRank::NeedsYou => (
                "attention-needs-you",
                Icon::StatusApproval,
                style::wait(),
                style::wait(),
                if n == 1 { "needs you" } else { "need you" },
                format!(
                    "{n} {} waiting on an approval, an answer or a failure",
                    if n == 1 { "agent is" } else { "agents are" }
                ),
            ),
            AttentionRank::FinishedUnread => (
                "attention-done",
                Icon::StatusDone,
                style::done(),
                style::text(),
                "done",
                format!(
                    "{n} {} a turn you haven't read",
                    if n == 1 {
                        "agent finished"
                    } else {
                        "agents finished"
                    }
                ),
            ),
        };
        let on_click = on_event.clone();
        (n > 0).then(|| {
            div()
                .id(id)
                .children(crate::dev_control::maybe_target(|| id))
                .flex_none()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .h(style::r(22.))
                .pl(style::r(6.))
                .pr(style::r(7.))
                .rounded(style::radius::R6)
                .text_color(style::muted())
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
                .active(|s| s.bg(style::press()).text_color(style::text()))
                .tooltip_beside(move |_, cx| {
                    crate::tooltip::text(format!("{tip}. Click for the next one"), cx)
                })
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_click(SidebarEvent::NextAttention(rank), window, cx)
                })
                .child(icon(glyph, style::icon::I12).text_color(tone))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::r(4.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(number)
                                .child(SharedString::from(n.to_string())),
                        )
                        .child(words),
                )
        })
    };
    let needs = count(AttentionRank::NeedsYou, attention.needs_you);
    let done = count(AttentionRank::FinishedUnread, attention.unread);
    let dot =
        (needs.is_some() && done.is_some()).then(|| div().text_color(style::faint()).child("·"));
    let group = SharedString::from("sidebar-attention");
    let key = crate::keymap::shortcut(Cmd::NextAttention, cx).map(|key| {
        Hover::revealed(
            div()
                .id("attention-key")
                .flex_none()
                .text_color(style::faint())
                .tooltip_beside(|_, cx| {
                    crate::tooltip::command("Next agent that needs you", Cmd::NextAttention, cx)
                })
                .child(SharedString::from(key)),
            &group,
        )
    });
    Some(
        div()
            .id("sidebar-attention")
            .group(group.clone())
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(2.))
            .h(style::r(22.))
            .mt(style::r(-3.))
            .mb(style::r(5.))
            .mx(style::r(8.))
            .pl(style::r(4.))
            .pr(style::r(6.))
            .ty(style::ty::CAPTION)
            .text_color(style::muted())
            .child(Hover::probe(group))
            .children(needs)
            .children(dot)
            .children(done)
            .child(div().flex_1())
            .children(key),
    )
}

/// The sidebar's foot: History, which browses past sessions,
/// beside it the archived sessions to restore, while there are any, and
/// the settings page's button.
fn footer(archived: &model::Archived, sort: SidebarSort, on_event: &OnEvent) -> Div {
    let on_history = on_event.clone();
    let history = div()
        .id("history")
        .children(crate::dev_control::maybe_target(|| "history"))
        .group("history")
        .flex_1()
        .min_w_0()
        .h(style::r(28.))
        .flex()
        .items_center()
        .justify_center()
        .gap(style::r(8.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .ty(style::ty::UI)
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .active(|s| s.bg(style::press()).text_color(style::text()))
        .tooltip_beside(|_, cx| {
            let label = match crate::keymap::shortcut(Cmd::Search, cx) {
                Some(key) => format!("Past sessions of every agent; {key} searches them"),
                None => "Past sessions of every agent".to_owned(),
            };
            crate::tooltip::command(label, Cmd::ShowHistory, cx)
        })
        .on_click(move |_: &ClickEvent, window, cx| on_history(SidebarEvent::History, window, cx))
        .child("History");
    let on_settings = on_event.clone();
    let settings = div()
        .id("settings")
        .children(crate::dev_control::maybe_target(|| "settings"))
        .group("settings")
        .flex_none()
        .size(style::r(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .active(|s| s.bg(style::press()).text_color(style::text()))
        .tooltip_beside(|_, cx| crate::tooltip::command("Settings", Cmd::ShowSettings, cx))
        .on_click(move |_: &ClickEvent, window, cx| on_settings(SidebarEvent::Settings, window, cx))
        .child(
            icon(Icon::Sliders, style::icon::I14)
                .text_color(style::muted())
                .group_hover("settings", |s| s.text_color(style::text())),
        );
    div()
        .flex_none()
        .p(style::r(8.))
        .flex()
        .gap(style::r(6.))
        .border_t_1()
        .border_color(style::border())
        .child(history)
        .children((!archived.is_empty()).then(|| archived_button(archived, on_event)))
        .child(sort_button(sort, on_event))
        .child(settings)
}

/// The button that picks the sidebar's order, showing which it is in.
fn sort_button(sort: SidebarSort, on_event: &OnEvent) -> Stateful<Div> {
    let on_open = on_event.clone();
    let (glyph, tip) = match sort {
        SidebarSort::Manual => (Icon::Sort, "Sorted as you arranged it"),
        SidebarSort::Activity => (Icon::Clock, "Sorted by activity"),
    };
    div()
        .id("sidebar-sort")
        .debug_selector(|| "sidebar-sort".to_owned())
        .children(crate::dev_control::maybe_target(|| "sidebar-sort"))
        .group("sidebar-sort")
        .flex_none()
        .size(style::r(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .active(|s| s.bg(style::press()))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
        .on_click(move |event: &ClickEvent, window, cx| {
            let at = chasm_ui::menu::press_position(event);
            on_open(
                SidebarEvent::OpenMenu(menu::MenuTarget::Sort, at),
                window,
                cx,
            )
        })
        .child(
            icon(glyph, style::icon::I14)
                .text_color(style::muted())
                .group_hover("sidebar-sort", |s| s.text_color(style::text())),
        )
}

/// How the list holding [`item`]s is spaced in the sidebar.
pub fn list_style<E: Styled>(list: E) -> E {
    list.flex_1()
        .min_h_0()
        .px(style::r(8.))
        .pt(style::r(2.))
        .pb(style::r(12.))
}

/// Row `item` of the list.
pub fn item(
    focus: &FocusModel,
    item: Item,
    props: &Props,
    on_event: OnEvent,
    now_ms: i64,
    window: &Window,
) -> AnyElement {
    let cx = Ctx {
        props,
        on_event,
        now_ms,
    };
    let cx = &cx;
    // A column, so the margins of what it holds count in its height, as
    // wide as the list: a row is laid out on its own, not in the list.
    let row = div().w_full().flex().flex_col();
    let row = match item {
        Item::Heading(p) if focus.focused => {
            row.child(focused_heading(focus, &focus.projects[p], cx, window))
        }
        Item::Heading(p) => {
            let project = &focus.projects[p];
            // Its last row: nothing of it shows under its heading.
            let alone = !matches!(items_after_heading(focus, p), Some(true));
            let line = (props.drop.and_then(Option::as_ref))
                .filter(|d| d.project == project.group.id && (!d.after || alone))
                .map(|d| drop_line(d.after));
            let row = row.relative().child(project_heading(project, cx, window));
            // Over the upper half it lands before; over the lower, after
            // a project with no rows under it, else before.
            drop_target(
                row,
                project,
                listed_projects(focus),
                cx,
                move |bounds, at| alone && at.y > bounds.top() + bounds.size.height / 2.,
            )
            .children(line)
        }
        Item::Body {
            project: p,
            part,
            edge,
        } => {
            let project = &focus.projects[p];
            let shown = match part {
                Part::Card(k) => Some(&project.cards[k]),
                _ => None,
            };
            let part = match part {
                Part::Card(k) => card(&project.cards[k], cx).into_any_element(),
                Part::Quiet => match quiet_toggle(project, cx) {
                    Some(toggle) => toggle.into_any_element(),
                    None => div().into_any_element(),
                },
                Part::Former(k) => former_card(&project.former[k], cx).into_any_element(),
                Part::Elsewhere => {
                    loose_card("no worktree", &project.elsewhere, cx).into_any_element()
                }
            };
            let line = (props.drop.and_then(Option::as_ref))
                .filter(|d| d.project == project.group.id && d.after && edge.last)
                .map(|_| drop_line(true));
            let worktree_line = (props.worktree_drop.and_then(Option::as_ref))
                .filter(|d| shown.is_some_and(|c| c.worktree == d.worktree))
                .map(|d| drop_line(d.after));
            let row = row.relative().child(body_part(edge).child(part));
            let row = reorder_target(row, shown, taking_cards(project), cx).children(worktree_line);
            if focus.focused {
                row
            } else {
                drop_target(row, project, listed_projects(focus), cx, |_, _| true).children(line)
            }
        }
        Item::OtherHeading => row.child(heading("Other")),
        Item::Other => row.child(
            body_part(Edge {
                first: true,
                last: true,
            })
            .child(loose_card("outside projects", &focus.other, cx)),
        ),
        Item::SnoozedHeading => row.child(snoozed_heading(focus, cx)),
        Item::Snoozed { n, edge } => {
            row.child(body_part(edge).child(snoozed_row(focus, focus.snoozed[n], cx)))
        }
        Item::Empty if !props.loaded => row.child(
            div()
                .px(style::r(14.))
                .py(style::r(26.))
                .text_center()
                .ty(style::ty::UI)
                .text_color(style::faint())
                .child("Loading…"),
        ),
        Item::Empty => row.child(empty_state(props.can_act, props.open_key, &cx.on_event)),
    };
    // A card answers drags of its own.
    match item {
        Item::Body { .. } => row,
        _ => reorder_target(row, None, Rc::new([]), cx),
    }
    .into_any_element()
}

/// The row at the window's top: the traffic lights, the button that hides
/// the sidebar, room for the profile switcher, the focus toggle and the
/// `+`. Its empty space moves the window.
fn top_row(top: &TopRow, focused: bool, on_event: &OnEvent) -> Div {
    div()
        .relative()
        .flex_none()
        .h(px(titlebar::ROW_HEIGHT))
        .pr(style::r(9.))
        .flex()
        .items_center()
        .child(
            top.drag
                .area("sidebar-top")
                .flex_1()
                .min_w_0()
                .h_full()
                .pl(top.controls.inset())
                .pr(style::r(8.))
                .flex()
                .items_center()
                .gap(style::r(8.))
                .child({
                    let on_event = on_event.clone();
                    titlebar::sidebar_button(false, move |window, cx| {
                        on_event(SidebarEvent::HideSidebar, window, cx)
                    })
                })
                .children(top.profile.map(|state| {
                    let on_event = on_event.clone();
                    crate::switcher::button(state, move |window, cx| {
                        on_event(SidebarEvent::ToggleProfileSwitcher, window, cx)
                    })
                })),
        )
        .child(focus_button(focused, on_event))
        .child(open_project_button(top.can_act, on_event))
        .children(top.controls.render(crate::actions::Actions::close_window))
}

/// The top row's target, which lists only the current project, or every
/// project again; accented while on.
fn focus_button(focused: bool, on_event: &OnEvent) -> Stateful<Div> {
    let on_toggle = on_event.clone();
    let tip = if focused {
        "Show all projects"
    } else {
        "Focus on this project"
    };
    div()
        .id("focus-toggle")
        .group("focus-toggle")
        .flex_none()
        .mr(style::r(8.))
        .size(style::r(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .cursor_pointer()
        .when(focused, |d| d.bg(style::alpha(style::accent(), 0.14)))
        .when(!focused, |d| {
            d.hover(|s| s.bg(style::hover()))
                .active(|s| s.bg(style::press()))
        })
        .tooltip_beside(move |_, cx| crate::tooltip::command(tip, Cmd::ToggleFocus, cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(SidebarEvent::ToggleFocus, window, cx)
        })
        .child(
            icon(Icon::Target, style::icon::I14)
                .text_color(if focused {
                    style::accent()
                } else {
                    style::faint()
                })
                .when(!focused, |i| {
                    i.group_hover("focus-toggle", |s| s.text_color(style::text()))
                }),
        )
}

fn open_project_button(can_act: bool, on_event: &OnEvent) -> Stateful<Div> {
    let on_open = on_event.clone();
    let id = "sidebar-open-project";
    div()
        .id(id)
        .group(id)
        .flex_none()
        .size(style::r(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .tooltip_beside(move |_, cx| crate::tooltip::command("Open project…", Cmd::OpenProject, cx))
        .when(can_act, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .active(|s| s.bg(style::press()))
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_open(SidebarEvent::OpenProject, window, cx)
                })
        })
        .child(
            icon(Icon::FolderPlus, style::icon::I14)
                .text_color(style::muted())
                .when(can_act, |i| {
                    i.group_hover(id, |s| s.text_color(style::text()))
                }),
        )
}

/// What the list shows with no project open: a way to open one.
fn empty_state(can_act: bool, open_key: Option<&str>, on_event: &OnEvent) -> Div {
    let on_open = on_event.clone();
    let key = |label: String| {
        div()
            .min_w(style::r(16.))
            .h(style::r(16.))
            .px(style::r(4.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(style::radius::R4)
            .bg(style::wash())
            .text_color(style::text2())
            .ty(style::ty::MICRO)
            .font_weight(FontWeight::MEDIUM)
            .child(label)
    };
    div()
        .mx(style::r(18.))
        .pt(style::r(40.))
        .flex()
        .flex_col()
        .items_center()
        .gap(style::r(10.))
        .text_center()
        .child(
            div()
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child("Projects you're working in appear here."),
        )
        .child(
            div()
                .id("open-project")
                .mt(style::r(4.))
                .px(style::r(9.))
                .py(style::r(4.))
                .flex()
                .items_center()
                .gap(style::r(6.))
                .rounded(style::radius::R6)
                .border_1()
                .border_color(style::border())
                .ty(style::ty::LABEL)
                .text_color(style::text())
                .when(can_act, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(style::hover()))
                        .active(|s| s.bg(style::press()))
                        .on_click(move |_: &ClickEvent, window, cx| {
                            on_open(SidebarEvent::OpenProject, window, cx)
                        })
                })
                .child(icon(Icon::Repo, style::icon::I13).text_color(style::muted()))
                .child("Open project…")
                .children(open_key.map(|keys| {
                    // A prefix and its key are two caps; a chord is one.
                    div()
                        .flex()
                        .gap(style::r(3.))
                        .children(keys.split(' ').map(|k| key(k.to_owned())))
                })),
        )
}

/// The footer's button that opens the archived sessions, to restore one;
/// it tells of their stops chasmd hasn't seen through.
fn archived_button(rows: &model::Archived, on_event: &OnEvent) -> Stateful<Div> {
    let stop = rows.stop().map(menu::stop_tag);
    let on_open = on_event.clone();
    div()
        .id("archived")
        .group("archived")
        .flex_none()
        .h(style::r(28.))
        .px(style::r(10.))
        .flex()
        .items_center()
        .gap(style::r(7.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .active(|s| s.bg(style::press()).text_color(style::text()))
        .tooltip_beside(|_, cx| {
            crate::tooltip::command("Archived sessions, to restore one", Cmd::RestoreSession, cx)
        })
        .on_click(move |event: &ClickEvent, window, cx| {
            let at = chasm_ui::menu::press_position(event);
            on_open(
                SidebarEvent::OpenMenu(menu::MenuTarget::Archived, at),
                window,
                cx,
            )
        })
        .child(
            icon(Icon::StatusDone, style::icon::I12)
                .text_color(style::faint())
                .group_hover("archived", |s| s.text_color(style::text())),
        )
        .child("Archived")
        .children(stop.map(|(label, color)| time_label(label.to_owned(), color, style::ty::LABEL)))
}

/// The button in a session's hover strip that opens its menu, which
/// starts with its snoozes.
fn menu_button(id: SessionId, cx: &Ctx) -> Stateful<Div> {
    let on_open = cx.on_event.clone();
    row_button(
        SharedString::from(format!("menu-{id}")),
        Icon::Alarm,
        "Snooze",
    )
    .on_click(move |event: &ClickEvent, window, cx| {
        cx.stop_propagation();
        let at = chasm_ui::menu::press_position(event);
        on_open(
            SidebarEvent::OpenMenu(menu::MenuTarget::Session(id), at),
            window,
            cx,
        )
    })
}

/// What a click on a line showing `selection` asks for: the line, or,
/// with ⌘ (Ctrl off macOS) held, a mention of its session; with ⇧ or ⌥
/// (Alt off macOS), choosing its session with others.
pub(super) fn clicked(selection: Selection, event: &ClickEvent, cx: &App) -> SidebarEvent {
    let keys = event.modifiers();
    match selection {
        Selection::Agent(id) if keys.secondary(cx) => SidebarEvent::Mention(id),
        Selection::Agent(id) if keys.shift => SidebarEvent::Choose(id, ChooseBy::Range),
        Selection::Agent(id) if keys.alt => SidebarEvent::Choose(id, ChooseBy::Toggle),
        selection => SidebarEvent::Select(selection),
    }
}

/// What a click on a worktree's branch row asks for: the worktree, or,
/// with ⌘ (Ctrl off macOS) held, a mention of it in the composer when it
/// is a git checkout (`git`); with ⇧ or ⌥ (Alt off macOS), choosing it
/// with other worktrees.
fn worktree_clicked(
    worktree: &WorktreeRef,
    git: bool,
    event: &ClickEvent,
    cx: &App,
) -> SidebarEvent {
    let keys = event.modifiers();
    let worktree = worktree.clone();
    if keys.secondary(cx) && git {
        SidebarEvent::MentionWorktree(worktree)
    } else if keys.shift {
        SidebarEvent::ChooseWorktree(worktree, ChooseBy::Range)
    } else if keys.alt {
        SidebarEvent::ChooseWorktree(worktree, ChooseBy::Toggle)
    } else {
        SidebarEvent::SelectWorktree(worktree)
    }
}

/// A right click on a session's row opens its menu there; on one of
/// the lines chosen together, the menu that acts on them all.
fn on_right_click(row: Stateful<Div>, id: SessionId, cx: &Ctx) -> Stateful<Div> {
    if !cx.props.can_act {
        return row;
    }
    let on_open = cx.on_event.clone();
    let chosen = cx.props.chosen;
    let target = match chosen.len() > 1 && chosen.contains(&id) {
        true => menu::MenuTarget::Sessions(chosen.to_vec()),
        false => menu::MenuTarget::Session(id),
    };
    row.on_mouse_down(
        MouseButton::Right,
        move |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            on_open(
                SidebarEvent::OpenMenu(target.clone(), event.position),
                window,
                cx,
            )
        },
    )
}

/// Now, by Chasm's clock, which a demo can hold still.
pub fn now_ms() -> i64 {
    chasm_core::clock::now_ms()
}

/// [`now_ms`] in the local time zone.
pub fn local_now() -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp_millis(now_ms())
        .map_or_else(chrono::Local::now, |t| t.with_timezone(&chrono::Local))
}

/// How long ago `ms` was, briefly: now, 5m, 3h, 2d.
pub fn ago(ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - ms).max(0) / 60_000;
    match minutes {
        0 => "now".to_owned(),
        m if m < 60 => format!("{m}m"),
        m if m < 1440 => format!("{}h", m / 60),
        m => format!("{}d", m / 1440),
    }
}

/// When a snooze ends, briefly: wakes in 5m, wakes in 3h, wakes in 2d.
pub fn wakes_in(at_ms: i64, now_ms: i64) -> String {
    if at_ms <= now_ms {
        return "waking".to_owned();
    }
    // Rounded up: "wakes in 1m" until it ends, never "now".
    let minutes = (at_ms - now_ms + 59_999) / 60_000;
    match minutes {
        m if m < 60 => format!("wakes in {m}m"),
        m if m < 1440 => format!("wakes in {}h", m / 60),
        m => format!("wakes in {}d", m / 1440),
    }
}

/// A part of a body under a heading, along its rail: the body is spaced
/// from the heading over it and from what follows, and its parts from one
/// another, with the rail running through.
fn body_part(edge: Edge) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .when(edge.first, |d| d.mt(style::r(4.)))
        .when(edge.last, |d| d.mb(style::r(10.)))
        .when(!edge.last, |d| d.pb(style::r(4.)))
        .ml(style::r(12.))
        .pl(style::r(7.))
        .border_l_1()
        .border_color(style::border())
}

/// A pull request's colour: its state's, or failing checks' while it is
/// open or a draft.
fn pr_color(pr: &PullRequest) -> Rgba {
    pr_state_color(pr.state, pr.checks)
}

/// [`pr_color`], from the pull request's state and checks alone.
pub(crate) fn pr_state_color(state: PrState, checks: Option<Checks>) -> Rgba {
    match state {
        PrState::Merged => style::merged(),
        _ if checks == Some(Checks::Failing) => style::fail(),
        PrState::Closed => style::faint(),
        PrState::Open => style::run(),
        PrState::Draft => style::draft(),
    }
}

/// The mark for how a pull request's checks stand.
pub(crate) fn checks_mark(checks: Checks) -> gpui::Svg {
    let (glyph, color) = pr_card::check_look(checks);
    icon(glyph, style::icon::I9).text_color(color)
}

/// A pull request's number, "#482", with a mark for its checks unless it
/// is merged.
fn pr_label(number: u64, state: PrState, checks: Option<Checks>) -> Div {
    let mark = (checks.filter(|_| state != PrState::Merged)).map(checks_mark);
    div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S4)
        .child(SharedString::from(format!("#{number}")))
        .children(mark)
}

/// The colour of a card's [`pr_label`]: plain unless merged or failing.
fn pr_label_color(state: PrState, checks: Option<Checks>) -> Rgba {
    if state == PrState::Merged || checks == Some(Checks::Failing) {
        pr_state_color(state, checks)
    } else {
        style::muted()
    }
}

/// A pull request's badge, "#482" with a mark for its checks unless it is
/// merged, which opens it in the browser. `pill` is the chat header's
/// and the chooser's: tinted in its state's colour. Otherwise it is the
/// sidebar card's, plain, coloured only when merged or failing.
pub fn pr_badge(id: impl Into<SharedString>, pr: &PullRequest, pill: bool) -> Stateful<Div> {
    let id: SharedString = id.into();
    let state_color = match pr.state {
        PrState::Open => style::run(),
        PrState::Draft => style::draft(),
        PrState::Merged => style::merged(),
        PrState::Closed => style::faint(),
    };
    let color = if pill {
        state_color
    } else {
        pr_label_color(pr.state, pr.checks)
    };
    let url = pr.url.clone();
    let pressed = id.clone();
    let badge = pr_label(pr.number, pr.state, pr.checks)
        .id(id.clone())
        .text_color(color)
        .cursor_pointer()
        .when(pill, |d| {
            d.h(style::height::H16)
                .px(style::space::S5)
                .rounded(style::radius::R4)
                .ty(style::ty::MICRO.mono())
                .bg(style::alpha(state_color, 0.11))
        })
        .when(!pill, |d| d.ty(style::ty::CAPTION.mono()))
        // Before a row that acts on the press, such as the chooser's.
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            pr_card::pressed(&pressed, window);
        })
        .on_click(move |_: &ClickEvent, _, cx| {
            cx.stop_propagation();
            crate::dev_control::open_url(&url, cx);
        })
        .children(crate::dev_control::maybe_target(|| id.clone()));
    pr_card::hook(badge, id, pr)
}

/// The badge of a worktree made for an issue, in the look of a sidebar
/// card's [`pr_badge`], which opens the issue in the browser.
fn issue_badge(id: SharedString, issue: &model::Issue) -> Stateful<Div> {
    let tip = SharedString::from(format!("Started from issue #{}", issue.number));
    div()
        .id(id.clone())
        .debug_selector({
            let id = id.clone();
            move || id.to_string()
        })
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S4)
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .when_some(issue.url.clone(), |d, url| {
            d.cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    crate::dev_control::open_url(&url, cx);
                })
        })
        .child(icon(Icon::Issue, style::icon::I10).text_color(style::muted()))
        .child(SharedString::from(format!("#{}", issue.number)))
        .children(crate::dev_control::maybe_target(|| id))
}

/// A card's frame: the same padding above its header and below what it
/// holds, so its header sits in one place however many rows follow it.
fn card_frame(on: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .py(style::space::S2)
        .rounded(style::radius::R8)
        .border_1()
        .border_color(if on {
            style::border()
        } else {
            gpui::transparent_black().into()
        })
        .when(on, |d| d.bg(style::alpha(style::text(), 0.03)))
}

/// The line at a card's top, which holds its branch.
fn card_header() -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .gap(style::r(7.))
        .h(style::r(24.))
        .pl(style::r(7.))
        .pr(style::r(8.))
        .rounded(style::radius::R6)
}

/// The branch in a card's header, cut short with an ellipsis.
fn card_name(name: String, color: Rgba) -> Div {
    div()
        .flex_initial()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::CAPTION.mono())
        .text_color(color)
        .child(SharedString::from(name))
}

fn card(card: &Card, cx: &Ctx) -> Div {
    let worktree = &card.worktree;
    let mut windows: Vec<WindowId> = card.lines.iter().filter_map(Line::window).collect();
    windows.dedup();
    let windows: Rc<[WindowId]> = windows.into();
    let group = card.group;
    let on = cx.props.worktree == Some(worktree);
    let quiet = card.lines.is_empty();
    let acts = cx.props.lists_current;
    let chosen = cx.props.chosen_worktrees.contains(worktree);
    let name_color = match () {
        // Its name alone tells the worktree in view among the chosen.
        _ if on && chosen => style::text(),
        _ if quiet => style::muted(),
        _ if on => style::text(),
        _ => style::text2(),
    };
    let op = cx.props.ops.get(worktree);
    // A card's sole lead counts its folded workers on the worktree's line,
    // else each lead does on its own.
    let header_badge = match &card.workers[..] {
        [w] if w.folded => Some(w),
        _ => None,
    };
    let stats_width = match header_badge {
        Some(_) => cx.props.width - BADGE_ROOM,
        None => cx.props.width,
    };
    let landed = (cx.props.landed.get(worktree))
        .filter(|_| op.is_none())
        .and_then(|count| merge::landed_tag(count, &group.path, cx));
    let carded: stats::Carded = {
        let (carded, worktree) = (cx.props.peek.carded.clone(), worktree.clone());
        Rc::new(move |cx| carded(&worktree, cx))
    };
    let room = stats::Room::heading(group, stats_width);
    let diff =
        stats::view(group, worktree, room, carded, cx).filter(|_| op.is_none() && landed.is_none());
    let group_name = SharedString::from(format!("wth-{}", group.path));
    let header_id = SharedString::from(format!("worktree-{}", group.path));
    let on_select = cx.on_event.clone();
    let on_more = cx.on_event.clone();
    let on_menu = cx.on_event.clone();
    let select = worktree.clone();
    let git = !group.folder;
    let more_target = menu::MenuTarget::Worktree(worktree.clone());
    // On one of the branch rows chosen together, the menu that acts on
    // them all.
    let menu_target = match chosen && cx.props.chosen_worktrees.len() > 1 {
        true => menu::MenuTarget::Worktrees(cx.props.chosen_worktrees.to_vec()),
        false => more_target.clone(),
    };
    let launch = |id: &str, glyph, tip, event: SidebarEvent| {
        let on_event = cx.on_event.clone();
        let id = SharedString::from(format!("{id}-{}", group.path));
        row_button(id, glyph, tip).on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_event(event.clone(), window, cx)
        })
    };
    // Opening it elsewhere is the app's own: it doesn't wait for chasmd.
    let more = row_button(
        SharedString::from(format!("worktree-menu-{}", group.path)),
        Icon::More,
        "Worktree actions",
    )
    .on_click(move |event: &ClickEvent, window, cx| {
        cx.stop_propagation();
        on_more(
            SidebarEvent::OpenMenu(more_target.clone(), chasm_ui::menu::press_position(event)),
            window,
            cx,
        )
    });
    // While hovered, the row makes room for the strip: its inset and
    // buttons, then the row's own gap, so the name truncates sooner and
    // the diff stats and tags stay clear of it. Those follow the name rather
    // than sit at the row's end, so they hold still unless it truncates.
    let strip_room = 4. + 20. + if acts { 2. * (1. + 20.) } else { 0. } + 7.;
    let strip = Hover::revealed(
        div()
            .absolute()
            .top(style::r(3.))
            .right(style::r(4.))
            .flex()
            .gap(style::r(1.)),
        &group_name,
    )
    .when(acts, |strip| {
        strip
            .child(launch(
                "new-agent",
                Icon::Agent,
                "New agent here",
                SidebarEvent::NewAgentIn(worktree.clone()),
            ))
            .child(launch(
                "new-shell",
                Icon::Terminal,
                "New shell here",
                SidebarEvent::NewShell(worktree.clone()),
            ))
    })
    .child(more);
    let strip = worktree_hover::controls(strip, &cx.props.peek.worktree);
    let header = card_header()
        .id(header_id.clone())
        .debug_selector(move || header_id.to_string())
        .group(group_name.clone())
        .child(Hover::probe(group_name.clone()))
        .children(reveal_worktree_mark(worktree, cx))
        .hover(|s| s.pr(style::r(strip_room)))
        .when(chosen, |d| d.bg(style::sel()))
        .cursor_pointer()
        .on_click(move |event: &ClickEvent, window, cx| {
            on_select(worktree_clicked(&select, git, event, cx), window, cx)
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_menu(
                    SidebarEvent::OpenMenu(menu_target.clone(), event.position),
                    window,
                    cx,
                )
            },
        )
        .child(match op.and_then(op_glyph) {
            Some(glyph) => div().flex_none().flex().child(glyph).into_any_element(),
            None => icon(
                if group.folder {
                    Icon::Folder
                } else if group.pr.is_some() {
                    Icon::Pr
                } else {
                    Icon::Branch
                },
                style::icon::I13,
            )
            .flex_none()
            .text_color(style::alpha(
                group.pr.as_ref().map_or(style::faint(), pr_color),
                if quiet { 0.7 } else { 1. },
            ))
            .into_any_element(),
        })
        .child(
            card_name(
                if group.detached && !group.folder {
                    format!("{} (detached)", group.label)
                } else {
                    group.label.clone()
                },
                name_color,
            )
            .group_hover(group_name, |s| s.text_color(style::text())),
        )
        // The badge's own card shows instead of the heading's.
        .children(
            // Its pull request says more than the issue it began with.
            match (&group.pr, &group.issue) {
                (Some(pr), _) => Some(pr_badge(format!("pr-{}", group.path), pr, false)),
                (None, Some(issue)) => {
                    Some(issue_badge(format!("issue-{}", group.path).into(), issue))
                }
                (None, None) => None,
            }
            .map(|badge| {
                worktree_hover::controls(
                    div().flex_none().flex().child(badge),
                    &cx.props.peek.worktree,
                )
            }),
        )
        .children(diff)
        .children(landed)
        .children(op.map(|op| {
            let tag = op_tag(op, worktree, cx);
            // The card tells of a merge; anything else has a tooltip.
            match op.merge {
                Some(_) => tag.into_any_element(),
                None => worktree_hover::controls(
                    div().flex_none().flex().child(tag),
                    &cx.props.peek.worktree,
                )
                .into_any_element(),
            }
        }))
        .child(strip);
    // Hover moves badges and actions across the header. Its leading icon stays put.
    let header = header.children(crate::dev_control::when_enabled(|| {
        let selected = on
            && group
                .agents
                .iter()
                .any(|a| cx.props.selected == Some(Selection::Agent(a.id)) && !a.titled);
        div()
            .absolute()
            .left(style::r(7.))
            .top_0()
            .h_full()
            .w(style::icon::I13)
            .children(group.agents.iter().filter_map(|a| {
                crate::dev_control::maybe_target(|| format!("worktree-agent-{}", a.id))
            }))
            .when(selected, |d| {
                d.children(group.agents.iter().filter_map(|a| {
                    crate::dev_control::maybe_target(|| {
                        format!("worktree-untitled-selected-{}", a.id)
                    })
                }))
            })
    }));
    // The main worktree stays first, so only the others drag; quiet ones
    // go by recency, so they don't; sorted by activity, none do.
    let drag =
        (!group.main && !group.folder && !card.quiet() && !cx.props.by_activity).then(|| {
            WorktreeDrag {
                worktree: worktree.clone(),
                name: SharedString::from(group.label.clone()),
            }
        });
    let header = match drag {
        Some(drag) => header.on_drag(drag, |drag, _, _, cx| {
            cx.new(|_| DragChip(drag.name.clone()))
        }),
        None => header,
    };
    let header = worktree_hover::hook(header, &cx.props.peek.worktree, worktree);
    let badge = header_badge.map(|w| folded_badge(w, cx));
    let lead_badges = header_badge.is_none();
    let card_id = format!("worktree-card-{}", group.path);
    // A chosen row's fill is its whole highlight: the outline around it
    // would read as a second box.
    card_frame(on && !chosen)
        .debug_selector(move || card_id)
        .child(match badge {
            Some(badge) => div()
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(header))
                .child(badge)
                .into_any_element(),
            None => header.into_any_element(),
        })
        .children(card_rows(
            (card.lines.iter().enumerate().zip(tab_ends(&card.lines)))
                .map(|((k, l), ends)| {
                    let element = match card.workers_at(k) {
                        Some(w) => lead_group(l, w, worktree, lead_badges, cx).into_any_element(),
                        None => line_styled(l, cx, |f| tab_drag_source(f, l, worktree, cx)),
                    };
                    tab_target(element, l, ends, worktree, windows.clone(), cx).into_any_element()
                })
                .chain(
                    (cx.props.strays.of_worktree(worktree).iter())
                        .map(|s| stray_line(s, cx).into_any_element()),
                ),
        ))
}

/// The glyph a worktree's line leads with during `op`; `None` to keep its
/// own.
fn op_glyph(op: &WorktreeOp) -> Option<AnyElement> {
    if let Some(merge) = &op.merge {
        return merge.glyph(style::icon::I13);
    }
    Some(match op.state {
        state if state.running() => {
            status_icon(Icon::StatusRunning, style::icon::I13, style::working())
        }
        WorktreeOpState::Review => icon(Icon::Warn, style::icon::I13)
            .text_color(style::wait())
            .into_any_element(),
        WorktreeOpState::Setup(Setup::Interrupted) => icon(Icon::StatusStopped, style::icon::I13)
            .text_color(style::wait())
            .into_any_element(),
        _ => icon(Icon::StatusFailed, style::icon::I13)
            .text_color(style::fail())
            .into_any_element(),
    })
}

/// What a worktree's line says its merge, setup or removal is at, and in
/// what colour.
fn op_text(op: &WorktreeOp, now_ms: i64) -> (String, Rgba) {
    match (&op.merge, op.state) {
        (Some(merge), _) => merge.tag(now_ms),
        (None, state) => {
            let (text, color) = match state {
                WorktreeOpState::Setup(Setup::Running) => (op.detail.as_str(), style::muted()),
                WorktreeOpState::Setup(Setup::Failed) => (op.detail.as_str(), style::fail()),
                WorktreeOpState::Setup(Setup::Interrupted) => (op.detail.as_str(), style::wait()),
                WorktreeOpState::Merging => ("merging…", style::muted()),
                WorktreeOpState::Removing => ("removing…", style::muted()),
                WorktreeOpState::Review => ("review", style::wait()),
                WorktreeOpState::MergeFailed => ("merge failed", style::fail()),
                WorktreeOpState::RemoveFailed => ("removal failed", style::fail()),
            };
            (text.to_owned(), color)
        }
    }
}

/// What a worktree's merge, setup or removal is at: a click opens the sheet
/// that runs it, when one does.
fn op_tag(op: &WorktreeOp, worktree: &WorktreeRef, cx: &Ctx) -> Stateful<Div> {
    let (text, color) = op_text(op, cx.now_ms);
    let id = format!("worktree-op-{}", worktree.path);
    let tip = match op.state {
        WorktreeOpState::Setup(Setup::Running) => "Its setup runs".into(),
        WorktreeOpState::Setup(Setup::Failed) => "A step of its setup failed".into(),
        WorktreeOpState::Setup(Setup::Interrupted) => "chasmd stopped during its setup".into(),
        _ => SharedString::from(op.detail.clone()),
    };
    let tag = div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .relative()
        .flex_none()
        .whitespace_nowrap()
        .text_color(color)
        .when(
            match &op.merge {
                Some(merge) => matches!(merge.row.state, chasm_protocol::MergeState::Failed(_)),
                None => !op.state.running(),
            },
            |d| d.font_weight(FontWeight::MEDIUM),
        )
        // Beside the worktree's branch.
        .child(
            div()
                .child(SharedString::from(text))
                .beside(style::ty::CAPTION, style::ty::CAPTION.mono()),
        )
        .children((op.merge.as_ref()).and_then(|m| crate::dev_control::maybe_target(|| m.target())))
        // The line's hover card says more of a merge.
        .when(op.merge.is_none(), |d| {
            d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        });
    if !op.sheet {
        return tag;
    }
    let on_event = cx.on_event.clone();
    let worktree = worktree.clone();
    tag.cursor_pointer()
        // Before a row that acts on the press.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_event(SidebarEvent::ShowWorktreeOp(worktree.clone()), window, cx)
        })
}

/// Lines outside every listed worktree, under `label`.
fn loose_card(label: &str, lines: &[Line], cx: &Ctx) -> Div {
    card_frame(false)
        .child(
            div()
                .flex()
                .items_center()
                .h(style::r(24.))
                .pl(style::r(7.))
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(label.to_owned())),
        )
        .children(card_rows(lines.iter().map(|l| line(l, cx))))
}

/// The glyph and semantic colour role of an agent's state: what it waits on,
/// else what it or a subagent of its does. A subagent at work shows its
/// session at work, or waiting for approval, even once its lead's turn has
/// finished.
pub(crate) fn agent_glyph_tone(row: Option<&AgentRow>) -> (Icon, style::GlyphTone) {
    use style::GlyphTone;

    let Some(row) = row else {
        return (Icon::StatusIdle, GlyphTone::Faint);
    };
    let cause = row.effective.as_ref().filter(|_| row.needs_attention());
    let finished = cause.is_some_and(|c| matches!(c.reason, AttentionReason::TurnCompleted {}));
    // A finished turn gives way to what follows it: subagents at work, or
    // a prompt chasmd holds.
    let follows =
        !row.subagents.is_empty() || (row.status == SessionStatus::Idle {} && row.queued > 0);
    // Nothing runs in a session whose worktree is still being set up.
    match row.setup {
        Some(Setup::Running) => return (Icon::StatusRunning, GlyphTone::Run),
        Some(Setup::Failed) => return (Icon::StatusFailed, GlyphTone::Fail),
        Some(Setup::Interrupted) => return (Icon::StatusStopped, GlyphTone::Wait),
        None => {}
    }
    if let Some(cause) = cause.filter(|_| !(finished && follows)) {
        return match cause.reason {
            AttentionReason::Approval { .. } => (Icon::StatusApproval, GlyphTone::Wait),
            AttentionReason::Secret {}
            | AttentionReason::Question {}
            | AttentionReason::UnsupportedRequest { .. } => (Icon::StatusAsk, GlyphTone::Ask),
            AttentionReason::RateLimited { .. } => (Icon::StatusLimited, GlyphTone::Wait),
            AttentionReason::TurnFailed { .. }
            | AttentionReason::SignedOut {}
            | AttentionReason::SpawnFailed { .. }
            | AttentionReason::RunLost { .. }
            | AttentionReason::SetupStopped { message: Some(_) } => {
                (Icon::StatusFailed, GlyphTone::Fail)
            }
            AttentionReason::SetupStopped { message: None } => {
                (Icon::StatusStopped, GlyphTone::Wait)
            }
            AttentionReason::TurnCompleted {} => (Icon::StatusDone, GlyphTone::Done),
        };
    }
    if row.last_turn_failed {
        return (Icon::StatusFailed, GlyphTone::Fail);
    }
    if row.subagents.iter().any(|s| s.needs_approval) {
        return (Icon::StatusApproval, GlyphTone::Wait);
    }
    if !row.subagents.is_empty() {
        return (Icon::StatusRunning, GlyphTone::Run);
    }
    match row.status {
        SessionStatus::Working {} => (Icon::StatusRunning, GlyphTone::Run),
        SessionStatus::Failed { .. } => (Icon::StatusFailed, GlyphTone::Fail),
        // A prompt sent to it starts its process again.
        SessionStatus::Ended { starting: true, .. } => (Icon::StatusRunning, GlyphTone::Run),
        // A dashed ring has no process, and is red when it died badly; a
        // solid one has.
        SessionStatus::Ended {
            ref outcome,
            stopped,
            ..
        } => match abnormal_exit(outcome, stopped) {
            Some(_) => (Icon::StatusStopped, GlyphTone::Fail),
            None => (Icon::StatusStopped, GlyphTone::Faint),
        },
        SessionStatus::New {} => (Icon::StatusIdle, GlyphTone::Faint),
        // chasmd holds the prompt, as while a merge rewrites its checkout;
        // the chat shows it sent.
        SessionStatus::Idle {} if row.queued > 0 => (Icon::StatusRunning, GlyphTone::Soft),
        SessionStatus::Idle {} if row.background.is_some() => {
            (Icon::StatusBackground, GlyphTone::Muted)
        }
        SessionStatus::Idle {} | SessionStatus::Blocked {} => (Icon::StatusIdle, GlyphTone::Muted),
    }
}

/// The glyph and color of an agent's state: what it waits on, else what
/// it or a subagent of its does. A subagent at work shows its session at
/// work, or waiting for approval, even once its lead's turn has finished.
pub fn agent_glyph(row: Option<&AgentRow>) -> (Icon, Rgba) {
    let (glyph, tone) = agent_glyph_tone(row);
    (glyph, tone.color())
}

/// `agents.idle_stop` in seconds, as chasmd last published it: how long an
/// agent waits for a prompt before Chasm stops its process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdleStop(pub Option<u64>);

impl gpui::Global for IdleStop {}

/// A period of `secs` in words, as in "after an hour idle".
fn period(secs: u64) -> String {
    let (n, unit) = match secs {
        s if s % 86_400 == 0 => (s / 86_400, "day"),
        s if s % 3_600 == 0 => (s / 3_600, "hour"),
        s if s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    match (n, unit) {
        (1, "hour") => "an hour".to_owned(),
        (1, unit) => format!("a {unit}"),
        (n, unit) => format!("{n} {unit}s"),
    }
}

/// How an agent's process died when that wasn't calm, as a few words: a
/// non-zero status, a signal or a crashed shim. A process the user stopped,
/// that Chasm stopped, or that a restart took, died calmly.
fn abnormal_exit(outcome: &RunOutcome, stopped: bool) -> Option<String> {
    if stopped {
        return None;
    }
    match outcome {
        RunOutcome::Exited {
            signal: Some(signal),
            ..
        } => Some(format!("signal {signal}")),
        RunOutcome::Exited {
            status: Some(status),
            ..
        } if *status != 0 => Some(format!("code {status}")),
        RunOutcome::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => Some("crashed".to_owned()),
        _ => None,
    }
}

/// Whether `row`'s agent has a process, or is about to.
pub fn has_process(row: &AgentRow) -> bool {
    match row.status {
        SessionStatus::Ended { starting, .. } => starting,
        SessionStatus::New {} | SessionStatus::Failed { .. } => false,
        _ => true,
    }
}

/// Whether `row`'s agent has a process, and why not if it hasn't, in a
/// sentence or two: its glyph's tooltip and its peek's call-out. `None`
/// before it ever ran and while it starts. A running process says the
/// `memory` it uses, where it is known.
pub fn process_tip(
    row: &AgentRow,
    now_ms: i64,
    idle_stop: IdleStop,
    memory: Option<&str>,
) -> Option<String> {
    let running = match memory {
        Some(m) => format!("The agent's process is running · {m}"),
        None => "The agent's process is running".to_owned(),
    };
    let at = |ms: i64| {
        chrono::Local
            .timestamp_millis_opt(ms)
            .single()
            .map_or_else(String::new, |t| t.format("%-H:%M").to_string())
    };
    let SessionStatus::Ended {
        outcome,
        at_ms,
        stopped,
        rebooted,
        lost,
        ..
    } = &row.status
    else {
        return match row.status {
            SessionStatus::New {} | SessionStatus::Failed { .. } => None,
            SessionStatus::Working {} | SessionStatus::Blocked {} => {
                Some(match subagents_busy(row) {
                    Some(what) => format!("{running} · {what}"),
                    None => running,
                })
            }
            _ => {
                let keeps = match (busy_with(row), idle_stop.0) {
                    (Some(what), _) => format!(" · Chasm keeps it running while {what}"),
                    (None, Some(secs)) => {
                        let idle = match ago(row.last_activity_ms, now_ms) {
                            now if now == "now"
                                || row.last_activity_ms <= 0
                                || row.status != (SessionStatus::Idle {}) =>
                            {
                                String::new()
                            }
                            ago => format!(" · idle for {ago}"),
                        };
                        format!("{idle} · Chasm stops it after {} idle", period(secs))
                    }
                    (None, None) => String::new(),
                };
                Some(format!("{running}{keeps}"))
            }
        };
    };
    if has_process(row) {
        return None;
    }
    let unexpectedly = |why: String| {
        let calm = if *lost {
            ""
        } else {
            " It was idle, so nothing was lost."
        };
        format!(
            "The agent's process exited unexpectedly at {} ({why}).{calm}",
            at(*at_ms)
        )
    };
    let why = match outcome {
        RunOutcome::Stopped {} => format!("You stopped the agent's process at {}.", at(*at_ms)),
        _ if *stopped => format!("You stopped the agent's process at {}.", at(*at_ms)),
        RunOutcome::IdleStopped {} => match idle_stop.0 {
            Some(secs) => format!(
                "Chasm stopped the agent after {} idle ({}) to free its memory.",
                period(secs),
                at(*at_ms)
            ),
            None => format!(
                "Chasm stopped the agent while it was idle ({}) to free its memory.",
                at(*at_ms)
            ),
        },
        RunOutcome::Interrupted {
            reason: InterruptReason::HostRestart,
        } => "The machine restarted, so the agent's process ended.".to_owned(),
        RunOutcome::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => unexpectedly("its chasm-shim crashed".to_owned()),
        RunOutcome::Exited {
            signal: Some(signal),
            ..
        } => unexpectedly(format!("killed by signal {signal}")),
        RunOutcome::Exited {
            status: Some(status),
            ..
        } if *status != 0 => unexpectedly(format!("exit status {status}")),
        RunOutcome::Exited { .. } => format!("The agent's process exited at {}.", at(*at_ms)),
        RunOutcome::Restarted {} => format!(
            "Chasm stopped the agent's process at {} to {}.",
            at(*at_ms),
            crate::harness::restarted_to(row.harness)
        ),
        RunOutcome::Rewound { .. } => format!(
            "Chasm stopped the agent's process at {} to rewind the conversation.",
            at(*at_ms)
        ),
        RunOutcome::SpawnFailed { .. } => return None,
    };
    let since = if *rebooted {
        " The machine has restarted since."
    } else {
        ""
    };
    Some(format!(
        "{why}{since} Sending a message starts it again with the whole conversation and \
         your permissions."
    ))
}

/// The background command `row`'s agent left running, on one line
/// whatever chasmd sent, so a status line that names it stays one line
/// tall.
pub(crate) fn background(row: &AgentRow) -> Option<String> {
    (row.background.as_deref()).map(chasm_model::one_line)
}

/// What keeps an idle agent's process up, as a clause: its subagents at
/// work and the background command it runs. `None` when nothing does.
fn busy_with(row: &AgentRow) -> Option<String> {
    let command = background(row).map(|cmd| format!("{cmd} runs"));
    match (subagents_busy(row), command) {
        (Some(agents), Some(command)) => Some(format!("{agents} and {command}")),
        (agents, command) => agents.or(command),
    }
}

/// What `row`'s subagents at work are doing, as a clause that starts
/// with who: "Sonnet 5.5 works on Run the lexer tests", "3 agents work".
/// `None` while none works.
pub(crate) fn subagents_busy(row: &AgentRow) -> Option<String> {
    match row.subagents.as_slice() {
        [] => None,
        [one] => {
            let name = crate::subagents::display_name(one.model.as_deref());
            let doing = match one.needs_approval {
                true => "waits for approval",
                false => "works",
            };
            Some(match one.title.trim() {
                "" => format!("{name} {doing}"),
                title => format!("{name} {doing} on {title}"),
            })
        }
        all => {
            let asking = all.iter().filter(|s| s.needs_approval).count();
            Some(match asking {
                0 => format!("{} agents work", all.len()),
                n => format!("{} agents work, {n} waiting for approval", all.len()),
            })
        }
    }
}

/// What an agent's state says in its pane's header: its glyph and the
/// glyph's color, its label and the label's color, then what is said
/// after the label, quieter, and the subagent a click on the label opens.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusLabel {
    pub glyph: Icon,
    pub tone: Rgba,
    pub text: String,
    pub color: Rgba,
    /// Said after `text`, quieter: "Fable 5.2 idle".
    pub also: Option<String>,
    pub opens: Option<chasm_model::TaskId>,
}

impl StatusLabel {
    fn plain((glyph, tone): (Icon, Rgba), text: String, color: Rgba) -> Self {
        Self {
            glyph,
            tone,
            text,
            color,
            also: None,
            opens: None,
        }
    }
}

/// What an agent's state says in its pane's header. What it waits on
/// comes first, else what it and its subagents do. `loaded` is false until
/// the sidebar first loads, while a missing row is still to come. `live`
/// is what an open chat's live state says of its subagents at work, which
/// names its lead better than the row can; without it the row's own
/// subagents are counted.
pub fn status_label(
    row: Option<&AgentRow>,
    loaded: bool,
    live: Option<crate::subagents::Status>,
) -> StatusLabel {
    let glyph = agent_glyph(row);
    let Some(row) = row else {
        let label = if loaded { "Starting…" } else { "Loading…" };
        return StatusLabel::plain(glyph, label.into(), style::faint());
    };
    if let Some(stop) = &row.stop {
        return match stop.state {
            StopState::Stopping {} => StatusLabel::plain(
                (Icon::StatusRunning, style::soft()),
                "Stopping…".into(),
                style::soft(),
            ),
            StopState::Failed { .. } => StatusLabel::plain(
                (Icon::StatusFailed, style::fail()),
                "Couldn't stop the agent".into(),
                style::fail(),
            ),
        };
    }
    let lifecycle = || match &row.status {
        SessionStatus::New {} => ("Idle".into(), style::soft()),
        SessionStatus::Idle {} if row.queued > 0 => ("Prompt queued".into(), style::soft()),
        SessionStatus::Idle {} => match background(row) {
            Some(cmd) => (format!("Idle · {cmd} running"), style::soft()),
            None => ("Idle".into(), style::soft()),
        },
        SessionStatus::Working {} => ("Working".into(), style::working_text()),
        SessionStatus::Blocked {} => ("Waiting".into(), style::soft()),
        SessionStatus::Ended { starting: true, .. } => {
            ("Starting the agent…".into(), style::working_text())
        }
        SessionStatus::Ended {
            outcome, stopped, ..
        } => match abnormal_exit(outcome, *stopped) {
            Some(how) => (format!("Exited · {how}"), style::fail()),
            None => ("Not running".into(), style::faint()),
        },
        SessionStatus::Failed { .. } => ("Couldn't start the agent".into(), style::fail()),
    };
    if row.archived() {
        return StatusLabel::plain(glyph, "Archived".into(), style::faint());
    }
    if row.snoozed() {
        let label = match row.disposition {
            Some(Disposition::Snoozed {
                until: SnoozeUntil::UntilWoken {},
                ..
            }) => "Snoozed until woken",
            _ => "Snoozed",
        };
        return StatusLabel::plain(glyph, label.into(), style::faint());
    }
    if let Some(setup) = row.setup {
        let (label, color) = match setup {
            Setup::Running => ("Setting up the worktree", style::working_text()),
            Setup::Failed => ("Setup failed", style::fail()),
            Setup::Interrupted => ("Setup interrupted", style::wait()),
        };
        return StatusLabel::plain(glyph, label.into(), color);
    }
    let cause = row.effective.as_ref().filter(|_| row.needs_attention());
    // The subagents speak for the session unless the lead itself waits on
    // something else: an approval may be theirs, a finished turn is the
    // lead's past.
    let crew = live.or_else(|| row.crew().status()).filter(|crew| {
        cause.is_none_or(|c| match c.reason {
            AttentionReason::TurnCompleted {} => true,
            AttentionReason::Approval { .. } => crew.tone == crate::subagents::status::Tone::Wait,
            _ => false,
        })
    });
    if let Some(crew) = crew {
        let (glyph, tone, color) = match crew.tone {
            crate::subagents::status::Tone::Run => {
                (Icon::StatusRunning, style::working(), style::working_text())
            }
            crate::subagents::status::Tone::Wait => {
                (Icon::StatusApproval, style::wait(), style::wait())
            }
        };
        return StatusLabel {
            glyph,
            tone,
            text: crew.text,
            color,
            also: crew.also,
            opens: crew.opens,
        };
    }
    let fixed = |label: &str, color| (label.to_owned(), color);
    let (label, color) = match cause {
        None if row.last_turn_failed => fixed("Last turn failed", style::fail()),
        None => lifecycle(),
        Some(cause) => match &cause.reason {
            AttentionReason::Approval { .. } => fixed("Waiting for approval", style::wait()),
            AttentionReason::Question {} if matches!(row.status, SessionStatus::Working {}) => {
                fixed("Working · Has a question", style::ask())
            }
            AttentionReason::Secret {} => fixed("Secret requested", style::ask()),
            AttentionReason::Question {} => fixed("Waiting for your answer", style::ask()),
            AttentionReason::UnsupportedRequest { .. } => fixed("Waiting for input", style::ask()),
            AttentionReason::RateLimited { resets_at_ms } => {
                let at =
                    resets_at_ms.and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single());
                let label = match at {
                    Some(at) => format!("Usage limit · resets at {}", at.format("%-H:%M")),
                    None => "Usage limit".into(),
                };
                return StatusLabel::plain(glyph, label, style::wait());
            }
            AttentionReason::TurnFailed { .. } => fixed("Last turn failed", style::fail()),
            AttentionReason::SpawnFailed { .. } => fixed("Couldn't start the agent", style::fail()),
            AttentionReason::RunLost { .. } => fixed("Stopped unexpectedly", style::fail()),
            AttentionReason::SignedOut {} => {
                let label = crate::harness::signed_out_label(row.harness);
                return StatusLabel::plain(glyph, label, style::fail());
            }
            AttentionReason::SetupStopped { message: Some(_) } => {
                fixed("Setup failed", style::fail())
            }
            AttentionReason::SetupStopped { message: None } => {
                fixed("Setup interrupted", style::wait())
            }
            // Finished: the glyph says so; the label says what it does now.
            AttentionReason::TurnCompleted {} => lifecycle(),
        },
    };
    StatusLabel::plain(glyph, label, color)
}

/// What an agent that needs the user waits on, in one line.
pub(crate) fn detail(row: &AgentRow) -> Option<String> {
    let cause = row.effective.as_ref().filter(|_| row.needs_attention())?;
    let request = || {
        row.open_request
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let text = match &cause.reason {
        AttentionReason::Approval { tool } => request().unwrap_or_else(|| format!("Run {tool}?")),
        AttentionReason::Secret {} => "Secret requested".into(),
        AttentionReason::Question {} => request().unwrap_or_else(|| "Asks a question".into()),
        AttentionReason::UnsupportedRequest { subtype } => {
            request().unwrap_or_else(|| format!("Waits on {subtype}"))
        }
        AttentionReason::RateLimited { resets_at_ms } => {
            match resets_at_ms.and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single()) {
                Some(at) => format!("Usage limit · resets {}", at.format("%-H:%M")),
                None => "Usage limit".into(),
            }
        }
        AttentionReason::SetupStopped { message: None } => "Setup interrupted".into(),
        AttentionReason::TurnFailed { message }
            if let Some(label) = crate::chat::error_label::error_label(message) =>
        {
            label
        }
        AttentionReason::TurnFailed { message }
        | AttentionReason::SpawnFailed { message }
        | AttentionReason::SetupStopped {
            message: Some(message),
        } => message
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("Failed")
            .to_owned(),
        AttentionReason::SignedOut {} => crate::harness::signed_out_label(row.harness),
        AttentionReason::RunLost { .. } => "The agent stopped unexpectedly".into(),
        AttentionReason::TurnCompleted {} => return None,
    };
    Some(text)
}

/// The label and color of a shell's lifecycle, or none while it runs.
pub fn shell_tag(lifecycle: &TerminalLifecycle) -> Option<(String, Rgba)> {
    match lifecycle {
        TerminalLifecycle::Running {} => None,
        TerminalLifecycle::Waiting {} => Some(("waiting".into(), style::faint())),
        TerminalLifecycle::Starting {} => Some(("starting".into(), style::faint())),
        TerminalLifecycle::Exited {
            signal: Some(signal),
            ..
        } => Some((format!("killed ({signal})"), style::wait())),
        TerminalLifecycle::Exited {
            status: Some(0) | None,
            ..
        } => Some(("exited".into(), style::faint())),
        TerminalLifecycle::Exited {
            status: Some(status),
            ..
        } => Some((format!("exited {status}"), style::wait())),
        TerminalLifecycle::Failed { .. } => Some(("failed".into(), style::fail())),
        TerminalLifecycle::Blocked { .. } => Some(("unreachable".into(), style::wait())),
    }
}

/// A terminal mark's flag: a bell, or a dot for a finished command.
pub fn mark_flag(mark: Mark) -> Option<AnyElement> {
    match mark {
        Mark::Bell => Some(
            icon(Icon::Bell, style::icon::I11)
                .text_color(style::wait())
                .into_any_element(),
        ),
        Mark::Command => Some(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .bg(style::muted())
                .into_any_element(),
        ),
        Mark::None => None,
    }
}

pub fn status_dot(color: Rgba, ring: bool) -> Div {
    div()
        .flex_none()
        .size(style::r(8.))
        .rounded_full()
        .bg(color)
        .when(ring, |d| d.border_1().border_color(style::text()))
}

#[cfg(test)]
mod subagent_tests;

#[cfg(test)]
mod tests {
    use chasm_model::{InterruptReason, RunOutcome};
    use chasm_protocol::{
        AttentionRank, AttentionReason, Disposition, EffectiveAttention, SessionStatus, SnoozeUntil,
    };

    use super::menu::tests::row;
    use super::{IdleStop, Setup, agent_glyph, process_tip, status_label};
    use super::{WorktreeDrag, folds::WorktreeDropAt, worktree_lands};
    use crate::icons::Icon;
    use crate::style;

    fn ended(outcome: RunOutcome) -> SessionStatus {
        SessionStatus::Ended {
            outcome,
            at_ms: 0,
            stopped: false,
            rebooted: false,
            starting: false,
            lost: false,
        }
    }

    fn summary_text(summary: super::HeadingSummary) -> String {
        match summary {
            super::HeadingSummary::Text(text, _) => text,
            super::HeadingSummary::NeedsYou(n) => panic!("unexpected attention count {n}"),
        }
    }

    #[test]
    fn a_worktree_lands_in_one_place_per_gap_after_main() {
        let wt = |path: &str| chasm_protocol::WorktreeRef {
            project: chasm_protocol::ProjectId("p".into()),
            path: path.into(),
        };
        let listed = [wt("/p"), wt("/p/b"), wt("/p/c"), wt("/p/d")];
        let drag = |path: &str| WorktreeDrag {
            worktree: wt(path),
            name: path.to_owned().into(),
        };
        let lands = |moving, card: &str, main, after| {
            worktree_lands(&(wt(card), false, main), &listed, &drag(moving), after)
        };
        let at = |path: &str, after| {
            Some(WorktreeDropAt {
                worktree: wt(path),
                after,
            })
        };
        // The halves either side of a gap name it the same.
        assert_eq!(lands("/p/d", "/p/b", false, true), at("/p/c", false));
        assert_eq!(lands("/p/d", "/p/c", false, false), at("/p/c", false));
        assert_eq!(lands("/p/b", "/p/d", false, true), at("/p/d", true));
        // Nothing goes before main: its upper half is after it.
        assert_eq!(lands("/p/d", "/p", true, false), at("/p/b", false));
        // Beside itself it stays.
        assert_eq!(lands("/p/c", "/p/b", false, true), None);
        assert_eq!(lands("/p/c", "/p/d", false, false), None);
        assert_eq!(lands("/p/b", "/p", true, false), None);
        // A quiet card, or another project's, takes none.
        assert_eq!(
            worktree_lands(&(wt("/p/c"), true, false), &listed, &drag("/p/b"), true),
            None
        );
        let other = chasm_protocol::WorktreeRef {
            project: chasm_protocol::ProjectId("q".into()),
            path: "/q".into(),
        };
        assert_eq!(
            worktree_lands(&(other, false, true), &listed, &drag("/p/b"), true),
            None
        );
    }

    #[test]
    fn seen_turn_failure_keeps_its_status_without_attention() {
        let mut agent = row(ended(RunOutcome::Exited {
            status: Some(0),
            signal: None,
        }));
        agent.last_turn_failed = true;
        assert!(!agent.needs_attention());
        assert_eq!(
            agent_glyph(Some(&agent)),
            (Icon::StatusFailed, style::fail())
        );
        assert_eq!(
            status_label(Some(&agent), true, None).text,
            "Last turn failed"
        );
    }

    #[test]
    fn folded_counts_distinguish_live_agents_from_stopped_ones() {
        let attention = super::focus::Summary::default();
        let text = |agents: &[&super::AgentRow], fits| {
            let summary = super::folded_summary(&attention, agents, 0, false, |_| fits);
            summary_text(summary.unwrap())
        };
        let idle = row(SessionStatus::Idle {});
        let evicted = row(ended(RunOutcome::IdleStopped {}));
        let exited = row(ended(RunOutcome::Exited {
            status: Some(0),
            signal: None,
        }));
        assert_eq!(text(&[&idle], true), "1 idle");
        assert_eq!(text(&[&evicted], true), "1 stopped");
        assert_eq!(text(&[&exited, &evicted], true), "2 stopped");
        let mixed = [&evicted, &idle, &exited];
        assert_eq!(text(&mixed, true), "1 idle · 2 stopped");
        assert_eq!(text(&mixed, false), "3 agents");

        let mut starting = evicted.clone();
        if let SessionStatus::Ended { starting, .. } = &mut starting.status {
            *starting = true;
        }
        let new = row(SessionStatus::New {});
        let blocked = row(SessionStatus::Blocked {});
        let failed = row(SessionStatus::Failed {
            message: "error".into(),
        });
        assert_eq!(text(&[&new], true), "1 new");
        assert_eq!(text(&[&starting], true), "1 starting");
        assert_eq!(text(&[&blocked], true), "1 waiting");
        assert_eq!(text(&[&failed], true), "1 failed");
        assert_eq!(text(&[&new, &idle, &evicted], true), "3 agents");

        let mut stopping = idle.clone();
        stopping.stop = Some(chasm_protocol::RunStop {
            run: chasm_model::RunSeq(1),
            since_ms: 0,
            state: chasm_protocol::StopState::Stopping {},
        });
        assert_eq!(text(&[&stopping], true), "1 stopping…");
    }

    #[test]
    fn folded_attention_outranks_work_and_agents_outrank_terminals() {
        use super::{HeadingSummary, focus::Summary, folded_summary};

        let idle = row(SessionStatus::Idle {});
        let working = row(SessionStatus::Working {});
        let stopped = row(ended(RunOutcome::IdleStopped {}));
        let agents = [&idle, &working, &stopped];
        let summary = |needs_you, unread, agents: &[&super::AgentRow], terminals, empty| {
            let attention = Summary {
                needs_you,
                unread,
                ..Default::default()
            };
            folded_summary(&attention, agents, terminals, empty, |_| true).unwrap()
        };
        assert!(matches!(
            summary(1, 2, &agents, 3, false),
            HeadingSummary::NeedsYou(1)
        ));
        assert_eq!(summary_text(summary(0, 2, &agents, 3, false)), "2 finished");
        assert_eq!(summary_text(summary(0, 0, &agents, 3, false)), "1 working");
        assert_eq!(
            summary_text(summary(0, 0, &[&stopped], 3, false)),
            "1 stopped"
        );
        assert_eq!(summary_text(summary(0, 0, &[], 3, false)), "3 terminals");
        assert_eq!(summary_text(summary(0, 0, &[], 1, false)), "1 terminal");
        assert_eq!(summary_text(summary(0, 0, &[], 0, false)), "no agents");
        assert!(folded_summary(&Summary::default(), &[], 0, true, |_| true).is_none());
    }

    #[test]
    fn an_inline_question_marks_the_row_while_work_continues() {
        let mut agent = row(SessionStatus::Working {});
        agent.effective = Some(EffectiveAttention {
            rank: AttentionRank::NeedsYou,
            reason: AttentionReason::Question {},
            cause_id: "inline:q".into(),
            cause_ms: 10,
        });
        assert_eq!(agent_glyph(Some(&agent)), (Icon::StatusAsk, style::ask()));
        assert_eq!(
            status_label(Some(&agent), true, None).text,
            "Working · Has a question"
        );
        agent.status = SessionStatus::Idle {};
        assert_eq!(agent_glyph(Some(&agent)), (Icon::StatusAsk, style::ask()));
        assert_eq!(
            status_label(Some(&agent), true, None).text,
            "Waiting for your answer"
        );
        agent.effective = None;
        assert_eq!(agent_glyph(Some(&agent)).0, Icon::StatusIdle);
    }

    #[test]
    fn a_dashed_ring_has_no_process_and_says_why() {
        let hour = IdleStop(Some(3600));
        let label = |r: &super::AgentRow| status_label(Some(r), true, None).text;
        let tip = |r: &super::AgentRow| process_tip(r, 0, hour, None).unwrap();

        let off = row(ended(RunOutcome::IdleStopped {}));
        assert_eq!(
            agent_glyph(Some(&off)),
            (Icon::StatusStopped, style::faint())
        );
        let shown = status_label(Some(&off), true, None);
        assert_eq!(
            (shown.text.as_str(), shown.color),
            ("Not running", style::faint())
        );
        assert!(tip(&off).starts_with("Chasm stopped the agent after an hour idle ("));
        assert!(tip(&off).ends_with("with the whole conversation and your permissions."));

        // The first reason stays across a reboot.
        let rebooted = row(SessionStatus::Ended {
            outcome: RunOutcome::IdleStopped {},
            at_ms: 0,
            stopped: false,
            rebooted: true,
            starting: false,
            lost: false,
        });
        assert!(tip(&rebooted).contains("idle (") && tip(&rebooted).contains("restarted since"));

        let killed = RunOutcome::Exited {
            status: None,
            signal: Some(15),
        };
        let quiet = row(ended(killed.clone()));
        assert!(tip(&quiet).contains("killed by signal 15). It was idle, so nothing"));
        let stopped = row(SessionStatus::Ended {
            outcome: killed,
            at_ms: 0,
            stopped: true,
            rebooted: false,
            starting: false,
            lost: false,
        });
        assert!(tip(&stopped).starts_with("You stopped the agent's process at "));

        let reboot = row(ended(RunOutcome::Interrupted {
            reason: InterruptReason::HostRestart,
        }));
        assert!(tip(&reboot).starts_with("The machine restarted, so"));

        // A lost turn needs the user, and doesn't say nothing was lost,
        // even with its attention set aside.
        let mut lost = row(SessionStatus::Ended {
            outcome: RunOutcome::Exited {
                status: None,
                signal: Some(9),
            },
            at_ms: 0,
            stopped: false,
            starting: false,
            lost: true,
            rebooted: false,
        });
        assert!(!tip(&lost).contains("nothing was lost"));
        lost.effective = Some(EffectiveAttention {
            rank: AttentionRank::NeedsYou,
            reason: AttentionReason::RunLost { interrupt: None },
            cause_id: "run:x:1:lost".into(),
            cause_ms: 0,
        });
        assert_eq!(agent_glyph(Some(&lost)).0, Icon::StatusFailed);
        assert_eq!(label(&lost), "Stopped unexpectedly");

        // A prompt sent to it starts it again.
        let starting = row(SessionStatus::Ended {
            outcome: RunOutcome::IdleStopped {},
            at_ms: 0,
            stopped: false,
            starting: true,
            lost: false,
            rebooted: false,
        });
        assert_eq!(agent_glyph(Some(&starting)).0, Icon::StatusRunning);
        assert_eq!(label(&starting), "Starting the agent…");
        assert_eq!(process_tip(&starting, 0, hour, None), None);
    }

    #[test]
    fn a_process_that_died_badly_says_how_in_the_failure_tone() {
        let exited = |status, signal| {
            row(ended(RunOutcome::Exited {
                status: Some(status).filter(|s| *s != -1),
                signal,
            }))
        };
        let shown = |r: &super::AgentRow| {
            let shown = status_label(Some(r), true, None);
            assert_eq!((shown.glyph, shown.tone), agent_glyph(Some(r)));
            (shown.glyph, shown.text, shown.color)
        };
        let fail = style::fail();

        assert_eq!(
            shown(&exited(1, None)),
            (Icon::StatusStopped, "Exited · code 1".into(), fail)
        );
        assert_eq!(agent_glyph(Some(&exited(1, None))).1, fail);
        assert_eq!(shown(&exited(-1, Some(9))).1, "Exited · signal 9");
        let crashed = row(ended(RunOutcome::Interrupted {
            reason: InterruptReason::ShimCrash,
        }));
        assert_eq!(shown(&crashed).1, "Exited · crashed");

        // A clean exit, a machine restart, Chasm's own stops and the user's
        // stop are calm, however the process ended.
        for calm in [
            exited(0, None),
            exited(-1, None),
            row(ended(RunOutcome::Interrupted {
                reason: InterruptReason::HostRestart,
            })),
            row(ended(RunOutcome::Restarted {})),
        ] {
            let (glyph, label, color) = shown(&calm);
            assert_eq!(
                (glyph, label.as_str(), color),
                (Icon::StatusStopped, "Not running", style::faint())
            );
        }
        let user_stopped = row(SessionStatus::Ended {
            outcome: RunOutcome::Exited {
                status: None,
                signal: Some(15),
            },
            at_ms: 0,
            stopped: true,
            rebooted: false,
            starting: false,
            lost: false,
        });
        assert_eq!(shown(&user_stopped).1, "Not running");

        // Never ran: idle, not stopped.
        let new = row(SessionStatus::New {});
        assert_eq!(agent_glyph(Some(&new)).0, Icon::StatusIdle);
        assert_eq!(status_label(Some(&new), true, None).text, "Idle");

        // The tip says what happens next.
        let hour = IdleStop(Some(3600));
        let tip = process_tip(&exited(1, None), 0, hour, None).unwrap();
        assert!(tip.contains("exited unexpectedly") && tip.contains("(exit status 1)"));
        assert!(tip.ends_with(
            "Sending a message starts it again with the whole conversation and your permissions."
        ));
    }

    #[test]
    fn a_live_agent_says_what_keeps_its_process() {
        let hour = IdleStop(Some(3600));
        let working = row(SessionStatus::Working {});
        assert_eq!(status_label(Some(&working), true, None).text, "Working");
        let mut idle = row(SessionStatus::Idle {});
        idle.last_activity_ms = 1;
        assert_eq!(
            process_tip(&idle, 3 * 60_000 + 1, hour, None).unwrap(),
            "The agent's process is running · idle for 3m · Chasm stops it after an hour idle"
        );
        idle.background = Some("pnpm dev".into());
        assert_eq!(agent_glyph(Some(&idle)).0, Icon::StatusBackground);
        assert_eq!(
            status_label(Some(&idle), true, None).text,
            "Idle · pnpm dev running"
        );
        assert_eq!(
            process_tip(&idle, 0, hour, None).unwrap(),
            "The agent's process is running · Chasm keeps it running while pnpm dev runs"
        );
        // A command of several lines stays on one.
        idle.background = Some("cd web\n  pnpm dev".into());
        assert_eq!(
            status_label(Some(&idle), true, None).text,
            "Idle · cd web pnpm dev running"
        );
        idle.background = Some("pnpm dev".into());
        // A prompt chasmd holds, as while a merge rewrites the checkout,
        // shows as waiting rather than idle.
        idle.queued = 1;
        assert_eq!(agent_glyph(Some(&idle)).0, Icon::StatusRunning);
        assert_eq!(status_label(Some(&idle), true, None).text, "Prompt queued");
        // Over the unseen turn before it too.
        idle.effective = Some(EffectiveAttention {
            rank: AttentionRank::NeedsYou,
            reason: AttentionReason::TurnCompleted {},
            cause_id: "done".into(),
            cause_ms: 0,
        });
        assert_eq!(
            agent_glyph(Some(&idle)),
            (Icon::StatusRunning, style::soft())
        );
        assert_eq!(status_label(Some(&idle), true, None).text, "Prompt queued");
        // What holds the prompt is said when it is the setup of the
        // session's new worktree, and once that stopped short.
        for (setup, glyph, text) in [
            (
                Setup::Running,
                Icon::StatusRunning,
                "Setting up the worktree",
            ),
            (Setup::Failed, Icon::StatusFailed, "Setup failed"),
            (Setup::Interrupted, Icon::StatusStopped, "Setup interrupted"),
        ] {
            idle.setup = Some(setup);
            assert_eq!(agent_glyph(Some(&idle)).0, glyph);
            assert_eq!(status_label(Some(&idle), true, None).text, text);
        }
        idle.setup = None;
        idle.queued = 0;
        // An unseen finished turn is green wherever the glyph shows: the
        // sidebar line, its tab, the chooser.
        assert_eq!(agent_glyph(Some(&idle)), (Icon::StatusDone, style::done()));
        // Once seen, the agent is just idle.
        idle.effective = None;
        idle.background = None;
        assert_eq!(agent_glyph(Some(&idle)), (Icon::StatusIdle, style::muted()));
        let mut archived = row(SessionStatus::Idle {});
        archived.disposition = Some(chasm_protocol::Disposition::Archived { since_ms: 0 });
        assert_eq!(status_label(Some(&archived), true, None).text, "Archived");
        let mut snoozed = row(SessionStatus::Idle {});
        let mut label = |until| {
            snoozed.disposition = Some(Disposition::Snoozed { until, since_ms: 0 });
            status_label(Some(&snoozed), true, None).text
        };
        assert_eq!(label(SnoozeUntil::UntilNeeded {}), "Snoozed");
        assert_eq!(label(SnoozeUntil::UntilWoken {}), "Snoozed until woken");
    }

    #[test]
    fn the_sidebar_grows_with_the_text_within_its_share_of_the_window() {
        use super::{WIDTH, width};
        // Drawn px, as the window has them.
        let drawn = |zoom: f32, window: f32| width(zoom, window) * zoom;
        // At the design's size, or smaller, it keeps its width anywhere.
        assert_eq!(width(1., 600.), WIDTH);
        assert_eq!(width(0.79, 600.), WIDTH);
        // Larger, it grows with the text in a wide window...
        assert!((drawn(1.57, 1600.) - WIDTH * 1.57).abs() < 0.01);
        // ...up to its share of a narrower one...
        assert!((drawn(1.57, 1000.) - 400.).abs() < 0.01);
        // ...and is never drawn narrower than at the design's size.
        assert!((drawn(1.57, 700.) - WIDTH).abs() < 0.01);
    }

    #[test]
    fn a_heading_counts_what_is_new_else_what_is_open() {
        use super::GithubCounts;
        let github = |new_issues, new_prs, open_issues, open_prs| chasm_protocol::ProjectGithub {
            url: "https://github.com/acme/app".into(),
            choice: None,
            level: None,
            new_issues,
            new_prs,
            open_issues,
            open_prs,
        };
        let of = |g| GithubCounts::of(Some(&g));
        let new = of(github(120, 1, 300, 4)).unwrap();
        assert_eq!(
            new,
            GithubCounts::New {
                issues: 120,
                prs: 1
            }
        );
        let open = of(github(0, 0, 300, 4)).unwrap();
        assert_eq!(
            open,
            GithubCounts::Open {
                issues: 300,
                prs: 4
            }
        );
        assert_eq!(of(github(0, 0, 0, 0)), None);
        assert_eq!(GithubCounts::of(None), None);
        // New ones are counted up to what GitHub is asked for; totals are
        // exact.
        assert_eq!(new.tip(), "50+ new issues, 1 new pull request");
        assert_eq!(open.tip(), "300 open issues, 4 open pull requests");
        // A character 7 px wide: sides, two icons with gaps, the gap
        // between, and the numbers.
        let width = |c: GithubCounts| c.width(|text, _| 7. * text.len() as f32);
        assert_eq!(width(new), 4. + 2. * 16. + 7. + 4. * 7.);
        let one = GithubCounts::New { issues: 0, prs: 3 };
        assert_eq!(width(one), 4. + 16. + 7.);
    }

    #[test]
    fn totals_cover_a_summary_but_never_what_acts_on_a_click() {
        use super::place_totals;
        let place = place_totals(60., 0., None).unwrap();
        assert!(place.over_summary && place.from_end == 0.);
        let beside = place_totals(60., 168., Some(100.)).unwrap();
        assert!(!beside.over_summary && beside.from_end == 108.);
        assert_eq!(place_totals(60., 167., Some(100.)), None);
    }

    #[test]
    fn a_focused_heading_keeps_its_name() {
        use super::{Focused, fit_focused};
        let fit = |name, counts, waiting: bool, room| {
            let parts = Focused {
                name,
                counts,
                waiting: waiting.then_some((100., 45.)),
            };
            let fit = fit_focused(&parts, room);
            (fit.counts, fit.brief)
        };
        let new = Some((60., true));
        assert_eq!(fit(40., new, true, 200.), (true, false));
        assert_eq!(fit(40., new, true, 199.), (true, true));
        assert_eq!(fit(40., new, true, 144.), (false, false));
        assert_eq!(fit(40., new, true, 139.), (false, true));
        // Of a long name, enough to tell it by.
        assert_eq!(fit(300., new, true, 232.), (true, false));
        assert_eq!(fit(300., new, false, 131.), (false, false));
        // Totals only take what is left over.
        let open = Some((60., false));
        assert_eq!(fit(40., open, true, 200.), (true, false));
        assert_eq!(fit(40., open, true, 199.), (false, false));
        assert_eq!(fit(40., None, false, 40.), (false, false));
    }

    #[test]
    fn a_tight_heading_drops_its_text_before_its_counts() {
        use super::{HeadingSummary, make_room};
        let text = || HeadingSummary::Text("2 stopped".into(), style::faint());
        let kept = |summary, new: bool, spare| {
            let (summary, new) = make_room(Some((summary, 50.)), new.then_some(40.), spare);
            (summary.is_some(), new)
        };
        assert_eq!(kept(text(), true, 90.), (true, true));
        assert_eq!(kept(text(), true, 89.), (false, true));
        assert_eq!(kept(text(), true, 39.), (true, false));
        assert_eq!(kept(text(), false, 10.), (true, false));
        // The agents that need the user outrank what is new.
        let needs = HeadingSummary::NeedsYou(1);
        assert_eq!(kept(needs, true, 89.), (true, false));
    }

    #[test]
    fn pips_that_dont_fit_leave_a_count_those_that_need_you_kept_first() {
        use super::fit_pips;
        // "+N" as wide as a pip.
        let marker = |_| 20.;
        let shown = |required: &[bool], room| {
            let mask = fit_pips(required, room, marker);
            let hidden = mask.iter().filter(|s| !**s).count();
            (mask, hidden)
        };
        let none = [false; 5];
        // Room for all five: 5 × 20 + 4 × 3.
        assert_eq!(shown(&none, 112.), (vec![true; 5], 0));
        // A pixel short: three and "+2", in order.
        assert_eq!(
            shown(&none, 111.),
            (vec![true, true, true, false, false], 2)
        );
        // An agent that needs the user shows ahead of others in the way.
        let mut late = none;
        late[4] = true;
        assert_eq!(
            shown(&late, 111.),
            (vec![true, true, false, false, true], 2)
        );
        // With room for one pip and the count, the one that needs the user.
        assert_eq!(
            shown(&late, 43.),
            (vec![false, false, false, false, true], 4)
        );
        // More that need the user than fit: those that fit, and the count.
        assert_eq!(
            shown(&[true; 5], 43.),
            (vec![true, false, false, false, false], 4)
        );
        assert_eq!(shown(&none, 42.), (vec![false; 5], 5));
        assert_eq!(shown(&late, 0.), (vec![false; 5], 5));
        assert_eq!(shown(&[], 0.), (vec![], 0));
        // The count is measured for what it leaves out: three pips and
        // "+9" take 89 px; one less, two pips and a wider "+10" fit.
        let wide = |n: usize| if n >= 10 { 40. } else { 20. };
        let twelve = [false; 12];
        let count = |room| fit_pips(&twelve, room, wide).iter().filter(|s| **s).count();
        assert_eq!(count(89.), 3);
        assert_eq!(count(88.), 2);
        assert_eq!(count(85.), 1);
    }
}
