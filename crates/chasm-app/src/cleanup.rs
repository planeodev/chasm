//! The sheet that cleans up worktrees: the candidates chasmd lists, grouped
//! by why they could go, the merged ones selected, each checked in full
//! before it can be removed, and the removals a few at a time.
//!
//! Opened for worktrees chosen together in the sidebar, it lists only
//! those, each selected and checked unless something holds it.
//!
//! One that is held starts out unselected, with what holds it on its row.
//! Selecting it is the user's decision to remove it as shown, so it goes
//! by the policy of a worktree reviewed alone, the others by cleanup's.
//! One chasmd would refuse, or couldn't snapshot, can't be selected.

use crate::style::Pressable;
use chasm_ui::float::Floats as _;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chasm_client::View;
use chasm_protocol::{
    ActResult, Action, CleanupCandidate, CleanupReason, Created, FetchBody, FetchId, FetchReq,
    Hold, Key, ProjectId, Rejection, RemovalPolicy, RemovedBranch, Row as IndexRow, Topic,
    WorktreeFailure, WorktreeInspection, WorktreeOpRow, WorktreeProcess, WorktreeRef, WorktreeSize,
    WorktreeStage,
};
use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    KeyDownEvent, Pixels, Rems, ScrollHandle, SharedString, Window, actions, div, prelude::*, px,
};

use crate::actions::draft::describe;
use crate::fmt::{bytes, plural};
use crate::icons::{Icon, icon};
use crate::paths::basename;
use crate::sheet::{
    Look, button, button_off, checking, fetch_error, inline_error, kbd, small_action,
};
use crate::sidebar::now_ms;
use crate::style;
use crate::style::Typed as _;
use crate::style::modal_shadow;
use crate::sync::{Acked, Fetched, Lease, SyncHub};

actions!(cleanup, [Dismiss]);

pub fn init(cx: &mut App) {
    // Enter is read where it is pressed: a key held isn't told from one
    // pressed again by an action.
    cx.bind_keys([KeyBinding::new("escape", Dismiss, Some("CleanupSheet"))]);
}

/// The worktrees the sheet lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every project's candidates.
    All,
    /// One project's candidates.
    Project(ProjectId),
    /// These worktrees, chosen together in the sidebar: each is selected
    /// unless something holds it.
    Picked(Vec<WorktreeRef>),
}

/// Removals running at once, of one project's worktrees too: chasmd has the
/// steps that can't overlap take turns.
const REMOVING_AT_ONCE: usize = 4;
/// How long the result of the removals shows before Enter or a click on
/// Done closes it: a second press meant for Remove must not.
const RESULT_SEEN: Duration = Duration::from_millis(700);
/// Fetches the sheet keeps in flight on chasmd's shared pool of two.
const FETCHING_AT_ONCE: usize = 2;

/// The inset of the sheet's content, and the columns of its rows; the
/// worktree's name takes what these leave.
const INSET: Rems = style::r(18.);
const GAP: Rems = style::r(12.);
const MARK_W: Rems = style::r(16.);
const BRANCH_W: Rems = style::r(118.);
const ACTIVE_W: Rems = style::r(44.);
const SIZE_W: Rems = style::r(68.);
/// A row's one line, and the room an open list keeps while it loads.
const LINE_H: Rems = style::r(32.);
const LOADING_ROWS: usize = 5;

/// What the sheet asks of the shell.
pub enum CleanupEvent {
    /// Closed, or hidden while removals go on.
    Dismissed,
    /// Open the single remove sheet for this worktree.
    Review(WorktreeRef),
    /// Open the project's Recently removed.
    Restore(ProjectId),
    /// The removals ended, as this says; `failed` if any didn't.
    Finished { summary: String, failed: bool },
}

enum Load<T> {
    Idle,
    Pending(FetchId),
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(t) => Some(t),
            _ => None,
        }
    }

    fn is(&self, req: FetchId) -> bool {
        matches!(self, Load::Pending(r) if *r == req)
    }
}

#[derive(Clone)]
enum Status {
    Idle,
    /// Waiting its turn.
    Queued,
    Removing(chasm_model::ActionId),
    /// Removed; with why its branch stayed if asked to go.
    Removed {
        kept: Option<String>,
    },
    /// chasmd found it changed since it was checked, and kept it.
    Changed(Vec<String>),
    /// Why; and the operation and attempt chasmd keeps for it, if it ran.
    Failed(
        String,
        Option<(chasm_model::ActionId, chasm_model::ActionId)>,
    ),
}

struct Row {
    c: CleanupCandidate,
    project: String,
    inspection: Load<Box<WorktreeInspection>>,
    size: Load<WorktreeSize>,
    selected: bool,
    /// The user chose: a later check doesn't change the selection.
    touched: bool,
    delete_branch: bool,
    status: Status,
}

impl Row {
    fn new(c: CleanupCandidate, project: String) -> Self {
        let merged = c.merge.as_ref().is_some_and(|m| m.merged_at_head());
        Row {
            selected: c.preselect(),
            delete_branch: merged,
            touched: false,
            c,
            project,
            inspection: Load::Idle,
            size: Load::Idle,
            status: Status::Idle,
        }
    }

    /// What holds it, by the full check if it had one, else by the light
    /// pass; none for a worktree that wasn't checked.
    fn holds(&self) -> &[Hold] {
        match self.inspection.ready() {
            Some(i) => &i.holds,
            None => self.c.holds.as_deref().unwrap_or_default(),
        }
    }

    fn held(&self) -> bool {
        self.holds().iter().any(Hold::is_hard)
    }

    fn token(&self) -> Option<&str> {
        self.inspection.ready()?.token.as_deref()
    }

    fn group(&self) -> Group {
        match self.c.reasons.first() {
            None => Group::Other,
            Some(_) if self.held() => Group::Held,
            Some(reason) => Group::Reason(*reason),
        }
    }

    /// It can be selected. One that is held can once its full check says
    /// all that goes with it.
    fn selectable(&self) -> bool {
        matches!(self.status, Status::Idle)
            && match &self.inspection {
                Load::Ready(_) => self.removable(),
                Load::Failed(_) => false,
                Load::Idle | Load::Pending(_) => self.c.holds.is_some() && !self.held(),
            }
    }

    /// chasmd would remove it as its full check found it, if the user says
    /// so.
    fn removable(&self) -> bool {
        self.inspection
            .ready()
            .is_some_and(|i| crate::remove_worktree::removable(i) && !i.holds.iter().any(refused))
    }

    /// The full check found that it can't be removed as it is.
    fn stuck(&self) -> bool {
        self.inspection.ready().is_some() && !self.removable()
    }

    /// Its full check is still to come.
    fn unchecked(&self) -> bool {
        matches!(self.inspection, Load::Idle | Load::Pending(_))
    }

    /// What its removal may remove: held, what its row showed the user who
    /// selected it. The processes listed there were shown to keep running;
    /// one that starts after is a change chasmd refuses the removal over.
    fn policy(&self) -> RemovalPolicy {
        match self.inspection.ready() {
            Some(i) if self.held() => RemovalPolicy::Manual {
                allow_processes: !i.processes.is_empty(),
            },
            _ => RemovalPolicy::Cleanup {},
        }
    }

    fn running(&self) -> bool {
        matches!(self.status, Status::Queued | Status::Removing(_))
    }

    /// Whether its commits are in the base branch or a merged pull request,
    /// by the full check.
    fn published(&self) -> bool {
        let merge = self.inspection.ready().and_then(|i| i.merge.as_ref());
        merge.is_some_and(|m| m.published())
    }

    /// Whether some of its commits are known not to be: its pull request
    /// isn't merged, HEAD isn't in the base branch, or only its own branch
    /// has them.
    fn unmerged(&self) -> bool {
        let Some(check) = self.inspection.ready() else {
            return false;
        };
        let known = |m: &chasm_protocol::MergeEvidence| m.pr.is_some() || m.in_base == Some(false);
        !self.published() && (check.unpushed_count > 0 || check.merge.as_ref().is_some_and(known))
    }

    /// Whether its branch may be chosen to go with all the others: it has
    /// one, and its full check says what goes with it.
    fn branch_known(&self) -> bool {
        self.c.branch.is_some() && self.inspection.ready().is_some()
    }

    /// What it is called: its branch, or its folder without one.
    fn name(&self) -> &str {
        let folder = || basename(&self.c.worktree.path);
        self.c.branch.as_deref().unwrap_or_else(folder)
    }
}

/// Whether chasmd refuses to remove a worktree `hold` holds, whatever the
/// policy.
fn refused(hold: &Hold) -> bool {
    match hold {
        Hold::Conflicts { .. } | Hold::NoCommit {} | Hold::Locked { .. } | Hold::Operation {} => {
            true
        }
        Hold::Changes { .. }
        | Hold::SetAside { .. }
        | Hold::Unpushed { .. }
        | Hold::AgentBusy { .. }
        | Hold::Queued { .. }
        | Hold::TerminalRunning { .. }
        | Hold::Processes { .. }
        | Hold::ScanIncomplete {}
        | Hold::IgnoredFiles { .. }
        | Hold::RecentActivity { .. }
        | Hold::Unseen { .. } => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Reason(CleanupReason),
    Held,
    Other,
}

impl Group {
    const ORDER: [Group; 7] = [
        Group::Reason(CleanupReason::PrMerged),
        Group::Reason(CleanupReason::NothingBeyondBase),
        Group::Reason(CleanupReason::PrClosed),
        Group::Reason(CleanupReason::RemoteGone),
        Group::Reason(CleanupReason::Idle),
        Group::Held,
        Group::Other,
    ];

    fn title(self) -> String {
        match self {
            Group::Reason(CleanupReason::PrMerged) => "PR merged".into(),
            Group::Reason(CleanupReason::NothingBeyondBase) => "Nothing beyond base".into(),
            Group::Reason(CleanupReason::PrClosed) => "PR closed".into(),
            Group::Reason(CleanupReason::RemoteGone) => "Remote branch gone".into(),
            Group::Reason(CleanupReason::Idle) => "Idle".into(),
            Group::Held => "Held".into(),
            Group::Other => "Other worktrees".into(),
        }
    }

    fn folds(self) -> bool {
        matches!(self, Group::Held | Group::Other)
    }
}

/// Where the worktrees of the sheet's scope are.
#[derive(Debug, PartialEq, Eq)]
enum List<'a> {
    Loading,
    Failed(&'a str),
    Shown,
}

/// The removals the user confirmed, from Remove until the last ends.
struct Run {
    /// When the last ended.
    ended: Option<Instant>,
    /// How tall the list was, which it stays at least while rows drop out
    /// of it and lose their notes.
    height: Pixels,
}

pub struct Cleanup {
    hub: Entity<SyncHub>,
    /// The index, for each removal's step while it runs.
    index: Lease,
    /// Project names, by ID.
    names: HashMap<ProjectId, String>,
    scope: Option<ProjectId>,
    /// The worktrees chosen in the sidebar, in their order, when it lists
    /// only those.
    picked: Option<Vec<WorktreeRef>>,
    scope_open: bool,
    /// What was asked of chasmd: a project's worktrees, or with None every
    /// project's. A scope asks for no more than it shows, so another
    /// project that is slow or can't be read doesn't hold it up. Each
    /// answer is the projects it couldn't list, with why.
    lists: HashMap<Option<ProjectId>, Load<Vec<(ProjectId, String)>>>,
    rows: Vec<Row>,
    open: HashSet<Group>,
    run: Option<Run>,
    error: Option<String>,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<CleanupEvent> for Cleanup {}

impl Focusable for Cleanup {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Cleanup {
    pub fn new(
        scope: Scope,
        names: HashMap<ProjectId, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        cx.observe(index.cell(), |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut sheet = Self {
            hub,
            index,
            names,
            scope: None,
            picked: None,
            scope_open: false,
            lists: HashMap::new(),
            rows: Vec::new(),
            open: HashSet::new(),
            run: None,
            error: None,
            scroll: ScrollHandle::new(),
            focus,
        };
        sheet.set_scope(scope);
        sheet.ask(cx);
        sheet
    }

    /// Shows the sheet again: for `scope`, unless removals still run.
    pub fn show(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.run.is_none() {
            self.set_scope(scope);
            self.ask(cx);
            self.pump(cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn set_scope(&mut self, scope: Scope) {
        (self.scope, self.picked) = match scope {
            Scope::All => (None, None),
            Scope::Project(p) => (Some(p), None),
            Scope::Picked(worktrees) => (None, Some(worktrees)),
        };
        if self.picked.is_some() {
            for row in &mut self.rows {
                row.selected = false;
            }
            self.add_unlisted();
            self.pick();
        }
    }

    /// The projects the scope shows worktrees of; None is all of them.
    fn projects(&self) -> Vec<Option<ProjectId>> {
        let Some(picked) = &self.picked else {
            return vec![self.scope.clone()];
        };
        let mut projects = Vec::new();
        for w in picked {
            let project = Some(w.project.clone());
            if !projects.contains(&project) {
                projects.push(project);
            }
        }
        projects
    }

    /// Whether `project`'s worktrees were listed, by themselves or with
    /// every project's. That list leaves out a project whose folder is
    /// missing, so one without a row in it is asked for by itself.
    fn listed(&self, project: &Option<ProjectId>) -> bool {
        let ready = |p| self.lists.get(p).is_some_and(|l| l.ready().is_some());
        ready(project)
            || (ready(&None)
                && self
                    .rows
                    .iter()
                    .any(|r| Some(&r.c.worktree.project) == project.as_ref()))
    }

    /// Asks chasmd for the worktrees of the scope not listed yet.
    fn ask(&mut self, cx: &mut Context<Self>) {
        for project in self.projects() {
            self.ask_for(project, cx);
        }
    }

    fn ask_for(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.listed(&project) || matches!(self.lists.get(&project), Some(Load::Pending(_))) {
            return;
        }
        let me = cx.weak_entity();
        let what = FetchReq::CleanupCandidates {
            project: project.clone(),
        };
        let req = (self.hub).update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched));
        self.lists.insert(project, Load::Pending(req));
    }

    fn list(&self) -> List<'_> {
        let mut list = List::Shown;
        for project in self.projects() {
            if self.listed(&project) {
                continue;
            }
            match self.lists.get(&project) {
                Some(Load::Failed(why)) => return List::Failed(why),
                _ => list = List::Loading,
            }
        }
        list
    }

    /// Takes in the worktrees listed. One listed before keeps its row,
    /// with its checks and selection.
    fn add(&mut self, rows: &[CleanupCandidate]) {
        let known: HashSet<ProjectId> = (self.rows.iter())
            .map(|r| r.c.worktree.project.clone())
            .collect();
        for c in rows.iter().filter(|c| !known.contains(&c.worktree.project)) {
            let mut row = Row::new(c.clone(), self.name(&c.worktree.project));
            if let Some(picked) = &self.picked {
                row.selected = picked.contains(&c.worktree) && !row.held();
            }
            self.rows.push(row);
        }
        self.sort();
    }

    fn sort(&mut self) {
        self.rows.sort_by(|a, b| {
            let key = |r: &Row| (r.project.to_lowercase(), r.c.worktree.project.0.clone());
            key(a).cmp(&key(b))
        });
    }

    /// Adds a row for each worktree picked that its project's list left
    /// out, as it does a locked one: its full check says why it can't go.
    fn add_unlisted(&mut self) {
        let Some(picked) = &self.picked else { return };
        let missing: Vec<WorktreeRef> = (picked.iter())
            .filter(|w| {
                let project = Some(w.project.clone());
                let failed = [&project, &None].into_iter().any(|p| {
                    let list = self.lists.get(p).and_then(Load::ready);
                    list.is_some_and(|failed| failed.iter().any(|(p, _)| *p == w.project))
                });
                self.listed(&project) && !failed && !self.rows.iter().any(|r| r.c.worktree == **w)
            })
            .cloned()
            .collect();
        for worktree in missing {
            let project = self.name(&worktree.project);
            let c = CleanupCandidate {
                worktree,
                branch: None,
                reasons: Vec::new(),
                merge: None,
                last_activity_ms: None,
                unpushed_count: 0,
                agents: 0,
                terminals: 0,
                holds: None,
            };
            self.rows.push(Row::new(c, project));
        }
        self.sort();
    }

    fn name(&self, project: &ProjectId) -> String {
        let name = self.names.get(project).cloned();
        name.unwrap_or_else(|| "Project".into())
    }

    /// What to say of each project of the scope that couldn't be listed;
    /// for worktrees picked, which of them that leaves out.
    fn failures(&self) -> Vec<String> {
        (self.projects().iter())
            .filter_map(|project| self.lists.get(project)?.ready())
            .flatten()
            .map(|(p, why)| {
                let name = self.name(p);
                let Some(picked) = &self.picked else {
                    return format!("{name}: {why}.");
                };
                let worktrees: Vec<&str> = (picked.iter())
                    .filter(|w| w.project == *p)
                    .map(|w| basename(&w.path))
                    .collect();
                format!(
                    "{} in {name} can't be removed: {why}.",
                    worktrees.join(", ")
                )
            })
            .collect()
    }

    /// Selects the worktrees picked that nothing found holds.
    fn pick(&mut self) {
        let Some(picked) = &self.picked else { return };
        for row in &mut self.rows {
            if picked.contains(&row.c.worktree) {
                row.selected = !row.held() && matches!(row.status, Status::Idle);
            }
        }
    }

    /// Whether `group` shows folded until opened: never for worktrees
    /// picked, which all show.
    fn folds(&self, group: Group) -> bool {
        self.picked.is_none() && group.folds()
    }

    /// Removals are queued or running.
    pub fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.ended.is_none())
    }

    fn in_scope(&self, row: &Row) -> bool {
        match &self.picked {
            Some(picked) => picked.contains(&row.c.worktree),
            None => (self.scope.as_ref()).is_none_or(|p| *p == row.c.worktree.project),
        }
    }

    fn shown(&self) -> impl Iterator<Item = (usize, &Row)> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| self.in_scope(r))
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let asked = (self.lists.iter())
            .find(|(_, l)| l.is(fetched.req))
            .map(|(project, _)| project.clone());
        if let Some(project) = asked {
            let load = match &fetched.body {
                Ok(FetchBody::CleanupCandidates { rows, failed }) => {
                    self.add(rows);
                    Load::Ready(failed.clone())
                }
                Ok(_) => Load::Failed("chasmd answered something else.".into()),
                Err(e) => Load::Failed(fetch_error(e)),
            };
            self.lists.insert(project, load);
            self.add_unlisted();
            self.pump(cx);
            cx.notify();
            return;
        }
        let req = fetched.req;
        let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| r.inspection.is(req) || r.size.is(req))
        else {
            return;
        };
        match &fetched.body {
            Ok(FetchBody::InspectWorktree { inspection }) if row.inspection.is(req) => {
                let ignored =
                    |holds: &[Hold]| holds.iter().any(|h| matches!(h, Hold::IgnoredFiles { .. }));
                let newly_ignored = ignored(&inspection.holds) && !ignored(row.holds());
                let merged = (inspection.merge.as_ref()).is_some_and(|m| m.merged_at_head());
                row.inspection = Load::Ready(inspection.clone());
                // A row the list left out has these from its check alone.
                if row.c.branch.is_none() {
                    row.c.branch = inspection.branch.clone();
                }
                if row.c.last_activity_ms.is_none() {
                    row.c.last_activity_ms = inspection.last_activity_ms;
                }
                // The removal is by this check: its branch goes only if
                // it shows the branch merged and nothing else to lose.
                if !merged || row.held() {
                    row.delete_branch = false;
                }
                // Selected before what holds it was shown isn't a decision
                // to remove it so.
                if row.held() || !row.selectable() || (newly_ignored && !row.touched) {
                    row.selected = false;
                }
            }
            Ok(FetchBody::WorktreeSize { size }) if row.size.is(req) => {
                row.size = Load::Ready(size.clone())
            }
            Ok(_) => {
                let failed = "chasmd answered something else.".to_string();
                if row.size.is(req) {
                    row.size = Load::Failed(failed);
                } else {
                    row.inspection = Load::Failed(failed);
                    row.selected = false;
                }
            }
            Err(e) if row.size.is(req) => row.size = Load::Failed(fetch_error(e)),
            Err(e) => {
                row.inspection = Load::Failed(fetch_error(e));
                row.selected = false;
            }
        }
        self.pump(cx);
        cx.notify();
    }

    /// Starts the next checks: full inspections of what can be removed,
    /// the selected first, then sizes; no more than chasmd's pool runs.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.run.is_some() || self.list() != List::Shown {
            return;
        }
        let pending = |r: &Row| {
            usize::from(matches!(r.inspection, Load::Pending(_)))
                + usize::from(matches!(r.size, Load::Pending(_)))
        };
        let mut busy: usize = self.rows.iter().map(pending).sum();
        let open = |this: &Self, r: &Row| {
            let g = r.group();
            !this.folds(g) || this.open.contains(&g)
        };
        // Full checks: rows of the open groups, the selected first and
        // those held last.
        let mut inspect: Vec<usize> = self
            .shown()
            .filter(|(_, r)| {
                matches!(r.inspection, Load::Idle)
                    && matches!(r.status, Status::Idle)
                    && open(self, r)
            })
            .map(|(i, _)| i)
            .collect();
        inspect.sort_by_key(|i| (!self.rows[*i].selected, self.rows[*i].held()));
        let mut sizes: Vec<usize> = self
            .shown()
            .filter(|(_, r)| {
                matches!(r.size, Load::Idle) && matches!(r.status, Status::Idle) && open(self, r)
            })
            .map(|(i, _)| i)
            .collect();
        sizes.sort_by_key(|i| !self.rows[*i].selected);
        let sizing = |rows: &[Row]| {
            rows.iter()
                .filter(|r| matches!(r.size, Load::Pending(_)))
                .count()
        };
        let checking = |rows: &[Row]| {
            rows.iter()
                .any(|r| matches!(r.inspection, Load::Pending(_)))
        };
        let mut inspect = inspect.into_iter();
        let mut sizes = sizes.into_iter();
        while busy < FETCHING_AT_ONCE {
            // A walk can take seconds: one at a time while rows wait for
            // their check, keeping a slot for it.
            let size_ok = sizing(&self.rows) == 0 || (inspect.len() == 0 && !checking(&self.rows));
            if let Some(i) = inspect.next() {
                let worktree = self.rows[i].c.worktree.clone();
                let me = cx.weak_entity();
                let req = self.hub.update(cx, |hub, _| {
                    hub.fetch_to(FetchReq::InspectWorktree { worktree }, me, Self::fetched)
                });
                self.rows[i].inspection = Load::Pending(req);
            } else if let Some(i) = sizes.next().filter(|_| size_ok) {
                let worktree = self.rows[i].c.worktree.clone();
                let me = cx.weak_entity();
                let req = self.hub.update(cx, |hub, _| {
                    let what = FetchReq::WorktreeSize {
                        worktree,
                        fresh: false,
                    };
                    hub.fetch_to(what, me, Self::fetched)
                });
                self.rows[i].size = Load::Pending(req);
            } else {
                break;
            }
            busy += 1;
        }
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(i) else {
            return;
        };
        if self.run.is_some() || (!row.selected && !row.selectable()) {
            return;
        }
        row.selected = !row.selected;
        row.touched = true;
        self.pump(cx);
        cx.notify();
    }

    fn toggle_group(&mut self, group: Group, cx: &mut Context<Self>) {
        if self.run.is_some() {
            return;
        }
        let mut rows: Vec<usize> = (self.shown())
            .filter(|(_, r)| r.group() == group)
            .map(|(i, _)| i)
            .collect();
        if self.folds(group) {
            if self.open.remove(&group) {
                // What is selected is always in sight.
                for i in rows {
                    self.rows[i].selected = false;
                }
            } else {
                self.open.insert(group);
            }
            self.pump(cx);
            cx.notify();
            return;
        }
        // Nobody chose these one by one: a held one takes its own click.
        rows.retain(|i| !self.rows[*i].held());
        self.toggle_rows(rows, cx);
    }

    /// Selects those of `rows` that can go, or none of them if all were.
    fn toggle_rows(&mut self, rows: Vec<usize>, cx: &mut Context<Self>) {
        if self.run.is_some() {
            return;
        }
        let all = (rows.iter().map(|i| &self.rows[*i]))
            .filter(|r| r.selectable())
            .all(|r| r.selected);
        for i in rows {
            let row = &mut self.rows[i];
            if row.selectable() {
                row.selected = !all;
                row.touched = true;
            }
        }
        self.pump(cx);
        cx.notify();
    }

    fn selected(&self) -> impl Iterator<Item = (usize, &Row)> {
        self.shown().filter(|(_, r)| r.selected)
    }

    /// How many branches go with the selected worktrees, and of how many
    /// that can be chosen together: one still being checked counts only if
    /// it goes.
    fn branches(&self) -> (usize, usize) {
        let goes = |r: &Row| r.c.branch.is_some() && r.delete_branch;
        let count = |f: &dyn Fn(&Row) -> bool| self.selected().filter(|(_, r)| f(r)).count();
        (count(&goes), count(&|r| goes(r) || r.branch_known()))
    }

    /// Deletes the branches of all the selected worktrees, merged or not, or
    /// keeps them all if all would go. One still being checked is left out:
    /// what goes with it isn't known yet.
    fn toggle_branches(&mut self, cx: &mut Context<Self>) {
        if self.run.is_some() {
            return;
        }
        let (going, of) = self.branches();
        let delete = going < of;
        let rows: Vec<usize> = self.selected().map(|(i, _)| i).collect();
        for i in rows {
            let row = &mut self.rows[i];
            row.delete_branch = match delete {
                true => row.delete_branch || row.branch_known(),
                false => false,
            };
        }
        cx.notify();
    }

    /// What happens to the branches of the selected worktrees, and whether
    /// commits that aren't merged go with them.
    fn branches_words(&self) -> (String, bool) {
        let going = || {
            self.selected()
                .map(|(_, r)| r)
                .filter(|r| r.c.branch.is_some() && r.delete_branch)
        };
        let unmerged = going().filter(|r| r.unmerged()).count();
        let words = match (going().count(), unmerged) {
            (0, _) => "keeps every branch".to_owned(),
            (n, 0) => format!("deletes {}", plural(n, "branch", "branches")),
            (1, _) => "deletes 1 branch, not merged".to_owned(),
            (n, m) => format!(
                "deletes {}, {m} not merged",
                plural(n, "branch", "branches")
            ),
        };
        (words, unmerged > 0)
    }

    /// Every selected row was checked and can go.
    fn ready(&self) -> bool {
        let mut any = false;
        for (_, r) in self.selected() {
            if !r.removable() {
                return false;
            }
            any = true;
        }
        any
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        if self.run.is_some() || !self.ready() {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            self.error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        self.start(cx);
    }

    /// Queues the selected rows and sends the first removals.
    fn start(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<usize> = self.selected().map(|(i, _)| i).collect();
        for i in chosen {
            self.rows[i].status = Status::Queued;
        }
        self.error = None;
        self.scope_open = false;
        self.run = Some(Run {
            ended: None,
            height: self.scroll.bounds().size.height,
        });
        self.next_removals(cx);
        cx.notify();
    }

    /// Sends the next removals, as many as may run at once.
    fn next_removals(&mut self, cx: &mut Context<Self>) {
        loop {
            let removing = (self.rows.iter())
                .filter(|r| matches!(r.status, Status::Removing(_)))
                .count();
            if removing >= REMOVING_AT_ONCE {
                break;
            }
            let next = (self.rows.iter()).position(|r| matches!(r.status, Status::Queued));
            let Some(i) = next else { break };
            let row = &mut self.rows[i];
            let Some(token) = row.token().map(str::to_owned) else {
                row.status = Status::Failed("it wasn't checked".into(), None);
                continue;
            };
            let action = Action::RemoveWorktree {
                worktree: row.c.worktree.clone(),
                token,
                delete_branch: row.delete_branch,
                policy: row.policy(),
            };
            row.status = Status::Removing(self.hub.update(cx, |hub, _| hub.act(action)));
        }
        let Some(run) = &mut self.run else { return };
        if run.ended.is_some() || self.rows.iter().any(Row::running) {
            return;
        }
        run.ended = Some(cx.background_executor().now());
        let summary = self.summary();
        let failed = (self.rows.iter()).any(|r| matches!(r.status, Status::Failed(..)));
        self.forget_failed(cx);
        cx.emit(CleanupEvent::Finished { summary, failed });
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| matches!(r.status, Status::Removing(id) if id == acked.id))
        else {
            return;
        };
        row.selected = false;
        row.status = match &acked.result {
            ActResult::Done { created, .. } => Status::Removed {
                kept: match created {
                    Some(Created::Removed {
                        branch: RemovedBranch::NotDeleted { reason, .. },
                        ..
                    }) => Some(reason.clone()),
                    _ => None,
                },
            },
            ActResult::Rejected {
                reason:
                    Rejection::WorktreeChanged {
                        changes,
                        inspection,
                        ..
                    },
            } => {
                row.inspection = match inspection {
                    Some(i) => Load::Ready(i.clone()),
                    None => Load::Idle,
                };
                Status::Changed(changes.clone())
            }
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => Status::Failed(failed_words(failure), Some((acked.id, acked.id))),
            ActResult::Rejected { reason } => Status::Failed(describe(reason), None),
        };
        self.next_removals(cx);
        cx.notify();
    }

    /// Dismisses the failed removals chasmd still keeps as operations, so
    /// they don't linger once the sheet has told the user. One a retry
    /// from elsewhere replaced is left to that run.
    fn forget_failed(&mut self, cx: &mut Context<Self>) {
        let failed: Vec<_> = (self.rows.iter())
            .filter_map(|r| match r.status {
                Status::Failed(_, Some(ids)) => Some(ids),
                _ => None,
            })
            .collect();
        for (op, attempt) in failed {
            if self.op_attempt(op, cx) == Some(attempt) {
                self.hub.update(cx, |hub, _| {
                    hub.act(Action::DismissWorktreeOp { op, attempt })
                });
            }
        }
    }

    fn op_attempt(&self, op: chasm_model::ActionId, cx: &App) -> Option<chasm_model::ActionId> {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id: op }) {
                Some(IndexRow::WorktreeOp(row)) => Some(row.attempt),
                _ => None,
            },
            _ => None,
        }
    }

    /// What Enter does: removes what is selected, or closes the result.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        match self.run {
            None => self.remove(cx),
            Some(_) => self.done(cx),
        }
    }

    /// Closes the result of the removals once it could be seen.
    fn done(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let ended = self.run.as_ref().and_then(|r| r.ended);
        if ended.is_some_and(|at| now.duration_since(at) >= RESULT_SEEN) {
            self.dismiss(cx);
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.running() {
            self.forget_failed(cx);
        }
        cx.emit(CleanupEvent::Dismissed);
    }

    /// "Removed 7 · freed about 12.3 GB · 1 changed since you looked".
    fn summary(&self) -> String {
        let (mut removed, mut kept, mut changed, mut failed) = (0, 0, 0, 0);
        let (mut freed, mut partial) = (0u64, false);
        for r in &self.rows {
            match &r.status {
                Status::Removed { kept: k } => {
                    removed += 1;
                    kept += usize::from(k.is_some());
                    match r.size.ready() {
                        Some(s) => {
                            freed += s.bytes;
                            partial |= s.partial;
                        }
                        None => partial = true,
                    }
                }
                Status::Changed(_) => changed += 1,
                Status::Failed(..) => failed += 1,
                _ => {}
            }
        }
        let mut parts = vec![format!(
            "Removed {}",
            plural(removed, "worktree", "worktrees")
        )];
        if freed > 0 {
            let more = if partial { "at least" } else { "about" };
            parts.push(format!("freed {more} {}", bytes(freed)));
        }
        if kept > 0 {
            parts.push(format!("{} kept", plural(kept, "branch", "branches")));
        }
        if changed > 0 {
            parts.push(format!("{changed} changed since you looked"));
        }
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        parts.join(" · ")
    }

    fn op<'a>(&self, id: chasm_model::ActionId, cx: &'a App) -> Option<&'a WorktreeOpRow> {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id }) {
                Some(IndexRow::WorktreeOp(row)) => Some(row),
                _ => None,
            },
            _ => None,
        }
    }

    /// One line on what is selected and what that frees, or how the
    /// removals go. Its height is the same for all of them.
    fn header(&self, cx: &App) -> gpui::AnyElement {
        let line = div()
            .h(style::r(18.))
            .flex()
            .items_center()
            .gap(style::r(6.))
            .whitespace_nowrap()
            .overflow_hidden()
            .ty(style::ty::LABEL)
            .text_color(style::muted());
        if let Some(run) = &self.run {
            if run.ended.is_some() {
                return line
                    .text_color(style::text())
                    .child(cut(self.summary()))
                    .into_any_element();
            }
            let left = self.rows.iter().filter(|r| r.running()).count();
            let all = (self.rows.iter())
                .filter(|r| !matches!(r.status, Status::Idle))
                .count();
            return line
                .child(spinner(cx))
                .child(SharedString::from(format!(
                    "Removing {}: {left} to go",
                    plural(all, "worktree", "worktrees")
                )))
                .into_any_element();
        }
        match self.list() {
            List::Loading => {
                return line
                    .child(spinner(cx))
                    .child("Listing worktrees…")
                    .into_any_element();
            }
            List::Failed(_) => return line.into_any_element(),
            List::Shown if self.shown().next().is_none() => {
                // A project that couldn't be read may have some.
                let none = self.failures().is_empty();
                return line
                    .when(none, |d| d.child("No worktrees besides the main ones."))
                    .into_any_element();
            }
            List::Shown => {}
        }
        let selected: Vec<&Row> = self.selected().map(|(_, r)| r).collect();
        let picked = match &self.picked {
            Some(_) => format!("{} of {} selected", selected.len(), self.shown().count()),
            None => {
                let listed = self.shown().filter(|(_, r)| !r.c.reasons.is_empty());
                let listed = plural(listed.count(), "candidate", "candidates");
                format!("{listed}, {} selected", selected.len())
            }
        };
        let left = |r: &Row| !r.selected && (r.held() || r.stuck());
        let held = match &self.picked {
            Some(_) => self.shown().filter(|(_, r)| left(r)).count(),
            None => 0,
        };
        let (mut sized, mut any, mut partial) = (0u64, false, false);
        let mut linked: HashMap<&str, u64> = HashMap::new();
        for r in &selected {
            match r.size.ready() {
                Some(s) => {
                    any = true;
                    sized += s.bytes;
                    partial |= s.partial;
                    for l in &s.linked {
                        linked.insert(&l.target, l.bytes);
                    }
                }
                None => partial = true,
            }
        }
        let linked: u64 = linked.values().sum();
        let frees = match (any, partial) {
            (false, _) => "measuring size…".to_owned(),
            (true, true) => format!("frees at least {}", bytes(sized)),
            (true, false) => format!("frees about {}", bytes(sized)),
        };
        let (branches, unmerged) = self.branches_words();
        let dot = || div().text_color(style::faint()).child("·");
        line.child(SharedString::from(picked))
            .when(!selected.is_empty(), |d| {
                d.child(dot())
                    .child(
                        div()
                            .id("cleanup-frees")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::text())
                            .child(SharedString::from(frees))
                            .when(linked > 0, |d| {
                                let tip = format!(
                                    "{} more in linked folders isn't touched or counted",
                                    bytes(linked)
                                );
                                d.tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                            }),
                    )
                    .child(dot())
                    .child(
                        div()
                            .when(unmerged, |d| d.text_color(style::wait()))
                            .child(SharedString::from(branches)),
                    )
            })
            .when(held > 0, |d| {
                d.child(dot())
                    .child(cut(format!("{held} held")).text_color(style::wait()))
            })
            .into_any_element()
    }

    fn scope_label(&self) -> String {
        match &self.scope {
            None => "All projects".into(),
            Some(p) => self
                .names
                .get(p)
                .cloned()
                .unwrap_or_else(|| "Project".into()),
        }
    }

    fn scope_menu(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let count = |p: Option<&ProjectId>| {
            self.rows
                .iter()
                .filter(|r| !r.c.reasons.is_empty())
                .filter(|r| p.is_none_or(|p| *p == r.c.worktree.project))
                .count()
        };
        let mut projects: Vec<(&ProjectId, &String)> = self.names.iter().collect();
        projects.sort_by(|a, b| a.1.cmp(b.1));
        // Until every project is listed, how many there are isn't known.
        let all = self.listed(&None).then(|| count(None));
        let mut items = vec![(None, "All projects".to_owned(), all)];
        for (id, name) in projects {
            if self.rows.iter().any(|r| r.c.worktree.project == *id) {
                items.push((Some(id.clone()), name.clone(), Some(count(Some(id)))));
            }
        }
        let listing = matches!(self.lists.get(&None), Some(Load::Pending(_)));
        // Deferred, so it draws over the rows and headings after it, and
        // occluding, so none of them takes its pointer.
        gpui::deferred(
            div()
                .absolute()
                .top(style::r(30.))
                .left_0()
                .min_w(style::r(200.))
                .occlude()
                .py(style::r(4.))
                .rounded(style::radius::R8)
                .floats()
                .border_1()
                .border_color(style::edge())
                .bg(style::panel2())
                .shadow(modal_shadow())
                .children(items.into_iter().enumerate().map(|(n, (id, name, count))| {
                    let chosen = id == self.scope;
                    div()
                        .id(("cleanup-scope", n))
                        .flex()
                        .justify_between()
                        .gap(style::r(16.))
                        .px(style::r(10.))
                        .py(style::r(4.))
                        .ty(style::ty::LABEL)
                        .text_color(if chosen {
                            style::strong()
                        } else {
                            style::text2()
                        })
                        .cursor_pointer()
                        .tinted()
                        .child(SharedString::from(name))
                        .children(count.map(|count| {
                            div()
                                .text_color(style::faint())
                                .child(SharedString::from(count.to_string()))
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.scope = id.clone();
                            this.scope_open = false;
                            this.ask(cx);
                            this.pump(cx);
                            cx.notify();
                        }))
                }))
                .when(listing, |d| {
                    d.child(
                        div()
                            .px(style::r(10.))
                            .child(checking("Listing other projects…", cx)),
                    )
                }),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// `group`'s heading over `rows`; one of `several` says how much they
    /// take, which for a single one the sheet's summary does.
    fn group_header(
        &self,
        group: Group,
        rows: &[usize],
        several: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let idle = self.run.is_none();
        let selectable = || {
            (rows.iter())
                .map(|i| &self.rows[*i])
                .filter(|r| r.selectable())
        };
        let mark = if !idle {
            None
        } else if self.folds(group) {
            let chevron = if self.open.contains(&group) {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            Some(
                icon(chevron, style::icon::I12)
                    .text_color(style::muted())
                    .into_any_element(),
            )
        } else {
            let (chosen, of) = (
                selectable().filter(|r| r.selected).count(),
                selectable().count(),
            );
            Some(tick(Tick::of(chosen, of), of == 0))
        };
        let hint = match group {
            Group::Held if idle => Some("tick the ones to remove anyway"),
            Group::Other if idle && !self.open.contains(&group) => {
                Some("not checked until you unfold it")
            }
            _ => None,
        };
        let subtotal: u64 = (rows.iter())
            .filter_map(|i| self.rows[*i].size.ready())
            .map(|s| s.bytes)
            .sum();
        div()
            .id(("cleanup-group", group_index(group)))
            .flex_none()
            .h(LINE_H)
            .flex()
            .items_center()
            .gap(GAP)
            .px(INSET)
            .when(idle, |d| {
                d.cursor_pointer()
                    .tinted()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(group, cx)))
            })
            .child(mark_cell(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::LABEL)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::text())
                            .child(SharedString::from(group.title())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                            .text_color(style::faint())
                            .child(SharedString::from(rows.len().to_string())),
                    )
                    .children(hint.map(|h| {
                        cut(h)
                            .ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                            .text_color(style::faint())
                    })),
            )
            .when(several && rows.len() >= 2 && subtotal > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(style::faint())
                        .child(SharedString::from(bytes(subtotal)))
                        .beside(style::ty::CAPTION, style::ty::LABEL),
                )
            })
    }

    /// A worktree: a line of columns, and under its name a second one if
    /// there is something to note.
    fn row(&self, i: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let r = &self.rows[i];
        let idle = self.run.is_none();
        let can_tick = idle && (r.selectable() || r.selected);
        let mark = match &r.status {
            Status::Removing(_) => Some(
                crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::run())
                    .into_any_element(),
            ),
            Status::Removed { .. } => Some(glyph(Icon::Check, style::run())),
            Status::Changed(_) => Some(glyph(Icon::Warn, style::wait())),
            Status::Failed(..) => Some(glyph(Icon::Warn, style::fail())),
            Status::Idle if can_tick => {
                Some(tick(if r.selected { Tick::On } else { Tick::Off }, false))
            }
            // Its box, dimmed until its check says whether it can go.
            Status::Idle if idle && r.held() && r.unchecked() => Some(tick(Tick::Off, true)),
            Status::Idle | Status::Queued => None,
        };
        let line = div()
            .h(LINE_H)
            .flex()
            .items_center()
            .gap(GAP)
            .child(mark_cell(mark))
            .child(self.name_cell(i, r, cx))
            .child(if idle {
                self.branch_cell(i, r, cx)
            } else {
                self.status_cell(i, r, cx)
            })
            .child(active_cell(i, r, idle))
            .child(size_cell(i, r));
        div()
            .id(("cleanup-row", i))
            .flex_none()
            .px(INSET)
            .when(can_tick, |d| {
                d.cursor_pointer()
                    .tinted()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(i, cx)))
            })
            .child(line)
            .children(self.notes(i, r, cx))
            .into_any_element()
    }

    /// The project if there are several, the branch, and before a run
    /// where its commits are.
    fn name_cell(&self, i: usize, r: &Row, cx: &App) -> Div {
        let caption = |d: Div| {
            d.ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                .text_color(style::faint())
        };
        let color = if r.selected {
            style::strong()
        } else if matches!(r.status, Status::Idle) && (r.held() || r.stuck()) {
            style::muted()
        } else if self.run.is_some() {
            style::strong()
        } else {
            style::text2()
        };
        let name = r.name().to_owned();
        let tip = format!("{name}\n{}", r.c.worktree.path);
        let grouped = self.picked.is_none() && matches!(r.group(), Group::Reason(_));
        let (before, pr, after) = match self.run {
            None => evidence(r, grouped),
            Some(_) => Default::default(),
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(style::r(6.))
            .when(self.many_projects() && !r.project.is_empty(), |d| {
                d.child(
                    cut(r.project.clone())
                        .flex_none()
                        .max_w(style::r(120.))
                        .ty_beside(style::ty::CAPTION.mono(), style::ty::LABEL.mono(), cx)
                        .text_color(style::faint()),
                )
                .child(caption(div().flex_none()).child("›"))
            })
            .child(
                cut(name)
                    .id(("cleanup-name", i))
                    .ty(style::ty::LABEL.mono())
                    .text_color(color)
                    .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx)),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(gpui::relative(0.6))
                    .pl(style::r(4.))
                    .flex()
                    .items_center()
                    .gap(style::r(4.))
                    .when(!before.is_empty(), |d| d.child(caption(cut(before))))
                    .children(pr.map(|(n, url, color)| {
                        caption(div().flex_none())
                            .id(("cleanup-pr", i))
                            .text_color(color)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(SharedString::from(format!("#{n}")))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::dev_control::open_url(&url, cx)
                            })
                    }))
                    .when(!after.is_empty(), |d| d.child(caption(cut(after)))),
            )
    }

    fn review(&self, i: usize, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let worktree = self.rows[i].c.worktree.clone();
        small_action(("cleanup-review", i), "Review…")
            .border_1()
            .border_color(style::edge())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(CleanupEvent::Review(worktree.clone()))
            }))
    }

    /// The quiet form of [`Self::review`], at the end of a note.
    fn look(&self, i: usize, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let worktree = self.rows[i].c.worktree.clone();
        div()
            .id(("cleanup-look", i))
            .flex_none()
            .text_color(style::muted())
            .cursor_pointer()
            .hover(|s| s.text_color(style::text()).underline())
            .child("Review…")
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(CleanupEvent::Review(worktree.clone()))
            }))
    }

    /// Before a run: whether a selected worktree's branch goes too.
    fn branch_cell(&self, i: usize, r: &Row, cx: &mut Context<Self>) -> gpui::AnyElement {
        let cell = div()
            .id(("cleanup-branch", i))
            .w(BRANCH_W)
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(7.))
            .ty(style::ty::CAPTION);
        if !r.selected {
            return cell.into_any_element();
        }
        if r.c.branch.is_none() {
            return cell
                .text_color(style::faint())
                .child("no branch")
                .into_any_element();
        }
        let on = r.delete_branch;
        let unmerged = r.unmerged();
        let tip = match (on, unmerged) {
            (true, true) => "Deletes the branch, though its commits aren't merged",
            (true, false) => "Deletes the branch",
            (false, _) => "Keeps the branch",
        };
        cell.cursor_pointer()
            .child(tick(if on { Tick::On } else { Tick::Off }, false))
            .when(unmerged, |d| {
                d.text_color(if on { style::wait() } else { style::faint() })
                    .child("not merged")
            })
            .tooltip(move |_, cx| crate::tooltip::text(tip, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if let Some(row) = this.rows.get_mut(i) {
                    row.delete_branch = !row.delete_branch;
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// Once removals started: where this one is.
    fn status_cell(&self, i: usize, r: &Row, cx: &mut Context<Self>) -> gpui::AnyElement {
        let cell = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(style::r(8.))
            .ty(style::ty::LABEL);
        let cell = match &r.status {
            Status::Idle => cell.text_color(style::faint()).child(cut("Not removed")),
            Status::Queued => cell
                .text_color(style::faint())
                .child(cut("Waiting its turn")),
            Status::Removing(id) => {
                let (words, hook) = self
                    .op(*id, cx)
                    .map_or(("Removing…", None), |op| step_words(op));
                let cell = cell
                    .text_color(style::text2())
                    .child(cut(words).when(hook.is_some(), |d| d.flex_none()));
                match hook {
                    None => cell,
                    Some(command) => {
                        let tip = broken(command);
                        let first = command.trim().lines().next().unwrap_or_default();
                        return cell
                            .id(("cleanup-hook", i))
                            .child(
                                cut(first.to_owned())
                                    .ty_beside(style::ty::CAPTION.mono(), style::ty::LABEL, cx)
                                    .text_color(style::faint()),
                            )
                            .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                            .into_any_element();
                    }
                }
            }
            Status::Removed { kept: None } => cell.text_color(style::muted()).child(cut("Removed")),
            Status::Removed { kept: Some(_) } => cell
                .text_color(style::wait())
                .child(cut("Removed, branch kept")),
            Status::Changed(_) => cell
                .text_color(style::wait())
                .child(cut("Changed, not removed"))
                .child(self.review(i, cx)),
            Status::Failed(..) => cell
                .text_color(style::fail())
                .child(cut("Failed"))
                .child(self.review(i, cx)),
        };
        cell.into_any_element()
    }

    /// The second line: what a run found, what holds it, the ignored files
    /// deleted for good, and what removal stops. It ends in an ellipsis,
    /// and is whole in its tooltip. Before a run, one that is held or can't
    /// be removed has a way to look closer after it.
    fn notes(&self, i: usize, r: &Row, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (alert, color, rest) = note_text(r)?;
        let tip = [&alert, &rest]
            .into_iter()
            .filter(|t| !t.is_empty())
            .map(|t| broken(t))
            .collect::<Vec<_>>()
            .join("\n");
        let line = div()
            .id(("cleanup-note", i))
            .mt(style::r(-5.))
            .pb(style::r(7.))
            .pl(MARK_W + GAP)
            .flex()
            .items_center()
            .gap(style::r(8.))
            .ty(style::ty::CAPTION)
            .when(!alert.is_empty(), |d| {
                d.child(cut(alert).text_color(color.unwrap_or_else(style::wait)))
            })
            .when(!rest.is_empty(), |d| {
                d.child(cut(rest).text_color(style::faint()))
            })
            .when(
                self.run.is_none()
                    && (r.held() || r.stuck() || matches!(r.inspection, Load::Failed(_))),
                |d| d.child(self.look(i, cx)),
            )
            .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx));
        Some(line.into_any_element())
    }
}

/// What `r`'s second line says: what needs a look, with its colour if it
/// isn't the one of what waits on the user, and what is only worth knowing.
fn note_text(r: &Row) -> Option<(String, Option<gpui::Rgba>, String)> {
    let mut alerts = Vec::new();
    let mut color = None;
    let mut rest = Vec::new();
    match &r.status {
        Status::Changed(changes) => {
            alerts.push(format!("Changed since you looked: {}", changes.join(", ")))
        }
        Status::Failed(why, _) => {
            color = Some(style::fail());
            alerts.push(why.clone());
        }
        Status::Removed { kept } => {
            let kept = kept.as_ref()?;
            return Some((String::new(), None, format!("Branch kept: {kept}")));
        }
        _ => {}
    }
    if let Load::Failed(why) = &r.inspection {
        color = Some(style::fail());
        alerts.push(format!("couldn't be checked: {why}"));
    }
    let check = r.inspection.ready();
    if let Some(i) = check {
        if !i.submodules.is_empty() {
            let paths = i.submodules.join(", ");
            alerts.push(format!("changes in {paths} can't be kept by a snapshot"));
        }
        if !i.nested.is_empty() {
            let paths = i.nested.join(", ");
            alerts.push(format!(
                "untracked repository {paths} can't be kept by a snapshot"
            ));
        }
    }
    for hold in r.holds() {
        alerts.push(match hold {
            // The Active column shows it.
            Hold::RecentActivity { .. } => continue,
            Hold::Locked { .. } => format!("{}; unlock it first", hold.label()),
            Hold::Operation {} => format!("{}; wait for it to end", hold.label()),
            Hold::NoCommit {} => format!("{}, so it couldn't be restored", hold.label()),
            Hold::Conflicts { .. } => format!("{} a snapshot can't keep", hold.label()),
            Hold::SetAside { .. } => format!("{}, not in the snapshot", hold.label()),
            Hold::AgentBusy { agents: 1 } => "stops an agent at work".into(),
            Hold::AgentBusy { agents } => format!("stops {agents} agents at work"),
            Hold::Queued { .. } => format!("drops {}", hold.label()),
            Hold::TerminalRunning { commands } => {
                format!("stops {} in a terminal", commands.join(", "))
            }
            Hold::Processes { count } => leaves_running(
                check.map(|i| i.processes.as_slice()).unwrap_or_default(),
                *count as usize,
            ),
            Hold::ScanIncomplete {} => format!("{} and may keep running", hold.label()),
            Hold::IgnoredFiles { paths } => {
                let shown: Vec<&str> = paths.iter().take(2).map(String::as_str).collect();
                let more = match paths.len() - shown.len() {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                format!("deletes ignored {}{more} for good", shown.join(", "))
            }
            hold => hold.label(),
        });
    }
    let (agents, terminals) = match r.inspection.ready() {
        Some(i) => (i.agents.len(), i.terminals.len()),
        None => (r.c.agents as usize, r.c.terminals as usize),
    };
    if agents > 0 {
        rest.push(format!("archives {}", plural(agents, "agent", "agents")));
    }
    if terminals > 0 {
        let terminals = plural(terminals, "terminal", "terminals");
        rest.push(format!("closes {terminals}"));
    }
    if alerts.is_empty() && rest.is_empty() {
        return None;
    }
    Some((capital(alerts.join(" · ")), color, capital(rest.join(", "))))
}

/// That the `count` processes chasm didn't start, `processes`, outlive the
/// worktree they work in: "leaves vite and 2 more running in a deleted
/// folder".
fn leaves_running(processes: &[WorktreeProcess], count: usize) -> String {
    let what = match processes {
        [] => format!(
            "{} chasm didn't start",
            plural(count, "process", "processes")
        ),
        [one] => one.name.clone(),
        [one, two] => format!("{} and {}", one.name, two.name),
        [one, rest @ ..] => format!("{} and {} more", one.name, rest.len()),
    };
    format!("leaves {what} running in a deleted folder")
}

/// What goes with the held worktrees `rows` selected for removal, and that
/// it can be restored: only what their snapshots keep. None if they lose
/// nothing of the kind.
fn loss<'a>(rows: impl Iterator<Item = &'a Row>) -> Option<String> {
    let (mut files, mut commits) = (false, false);
    for r in rows.filter(|r| r.held()) {
        if let Some(i) = r.inspection.ready() {
            files |= !i.changed.is_empty() || !i.untracked.is_empty();
            commits |= i.commits_lost(r.delete_branch) > 0;
        }
    }
    let what = match (files, commits) {
        (true, true) => "Uncommitted files and unpushed commits",
        (true, false) => "Uncommitted files",
        (false, true) => "Unpushed commits",
        (false, false) => return None,
    };
    Some(format!(
        "{what} go too. Recently removed can restore them for 30 days, but not ignored files."
    ))
}

fn mark_cell(mark: Option<gpui::AnyElement>) -> Div {
    div()
        .w(MARK_W)
        .flex_none()
        .flex()
        .justify_center()
        .children(mark)
}

fn glyph(glyph: Icon, color: gpui::Rgba) -> gpui::AnyElement {
    icon(glyph, style::icon::I12)
        .text_color(color)
        .into_any_element()
}

/// How long ago something happened in it, in the colour of what needs a
/// look when that holds it, until removals start.
fn active_cell(i: usize, r: &Row, idle: bool) -> gpui::Stateful<Div> {
    let ago = |at| crate::sidebar::ago(at, now_ms());
    let ago = r.c.last_activity_ms.map_or_else(|| "—".to_owned(), ago);
    let recent = (r.holds().iter()).find(|h| idle && matches!(h, Hold::RecentActivity { .. }));
    div()
        .id(("cleanup-active", i))
        .w(ACTIVE_W)
        .flex_none()
        .text_right()
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(SharedString::from(ago))
        .when_some(recent, |d, hold| {
            let tip = capital(hold.label());
            d.text_color(style::wait())
                .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        })
}

/// `text` with its first letter a capital.
fn capital(text: String) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

fn size_cell(i: usize, r: &Row) -> Div {
    let cell = div()
        .w(SIZE_W)
        .flex_none()
        .flex()
        .justify_end()
        .whitespace_nowrap()
        .ty(style::ty::LABEL);
    match &r.size {
        Load::Ready(s) => {
            let tip = size_tip(s);
            let more = if s.partial { "+" } else { "" };
            cell.text_color(style::text2()).child(
                div()
                    .id(("cleanup-size", i))
                    .child(SharedString::from(format!("{}{more}", bytes(s.bytes))))
                    .tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx)),
            )
        }
        Load::Pending(_) => cell.text_color(style::faint()).child("…"),
        Load::Idle | Load::Failed(_) => cell.text_color(style::faint()).child("—"),
    }
}

fn group_index(group: Group) -> usize {
    Group::ORDER.iter().position(|g| *g == group).unwrap_or(0)
}

/// Where its commits live: text, the pull request to link by number, URL
/// and colour, and text after it. Under a group's heading (`grouped`),
/// only what that doesn't say.
fn evidence(r: &Row, grouped: bool) -> (String, Option<(u64, String, gpui::Rgba)>, String) {
    let merge = r.c.merge.as_ref();
    let pr = merge.and_then(|m| m.pr.as_ref());
    let link = pr.map(|p| {
        let color = match p.state {
            chasm_protocol::PrState::Merged => style::merged(),
            chasm_protocol::PrState::Closed => style::fail(),
            chasm_protocol::PrState::Open => style::run(),
            chasm_protocol::PrState::Draft => style::draft(),
        };
        (p.number, p.url.clone(), color)
    });
    let commits = match r.c.unpushed_count {
        0 => String::new(),
        n => plural(n as usize, "commit", "commits"),
    };
    let then = |more: &str| match commits.as_str() {
        "" => more.to_owned(),
        commits => format!("{commits}, {more}"),
    };
    let plain = |text: String| (text, None, String::new());
    match (r.c.reasons.first(), grouped) {
        (Some(CleanupReason::PrMerged), true) => (String::new(), link, commits),
        (Some(CleanupReason::PrMerged), false) => (then("in merged PR"), link, String::new()),
        (Some(CleanupReason::NothingBeyondBase), true) => plain(String::new()),
        (Some(CleanupReason::NothingBeyondBase), false) => {
            let base = merge.and_then(|m| m.base_ref.as_deref());
            plain(format!("nothing beyond {}", base.unwrap_or("base")))
        }
        (Some(CleanupReason::PrClosed), true) => (String::new(), link, commits),
        (Some(CleanupReason::PrClosed), false) => {
            ("PR".into(), link, "closed without merging".into())
        }
        (Some(CleanupReason::RemoteGone), true) => plain(then("no PR")),
        (Some(CleanupReason::RemoteGone), false) => plain(then("remote branch deleted, no PR")),
        // The Active column says for how long.
        (Some(CleanupReason::Idle), _) => plain(String::new()),
        (None, _) => match pr {
            Some(p) => ("PR".into(), link, pr_state(p.state).into()),
            None => plain(String::new()),
        },
    }
}

fn pr_state(state: chasm_protocol::PrState) -> &'static str {
    match state {
        chasm_protocol::PrState::Open => "open",
        chasm_protocol::PrState::Draft => "draft",
        chasm_protocol::PrState::Merged => "merged",
        chasm_protocol::PrState::Closed => "closed",
    }
}

/// One line of text that ends in an ellipsis where its room does.
fn cut(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}

/// `text` for a tooltip, its long lines broken so it stays on the screen.
fn broken(text: &str) -> String {
    const COLUMNS: usize = 80;
    let mut out = String::with_capacity(text.len());
    for (n, line) in text.trim().lines().enumerate() {
        if n > 0 {
            out.push('\n');
        }
        let mut column = 0;
        for word in line.split_inclusive(' ') {
            if column > 0 && column + word.trim_end().chars().count() > COLUMNS {
                out.push('\n');
                column = 0;
            }
            for c in word.chars() {
                if column == COLUMNS {
                    out.push('\n');
                    column = 0;
                }
                out.push(c);
                column += 1;
            }
        }
    }
    out
}

/// What a removal at `op`'s step is doing, in words, and the whole command
/// if it is a hook of the project's.
fn step_words(op: &WorktreeOpRow) -> (&'static str, Option<&str>) {
    if let Some(hook) = &op.hook {
        return ("Running cleanup hook", Some(hook));
    }
    let words = match op.steps.get(op.step as usize).map(String::as_str) {
        None => "Finishing…",
        Some("Stop agents and terminals") => "Stopping agents and terminals…",
        Some("Check for changes" | "Check again") => "Checking for changes…",
        Some("Snapshot") => "Saving a snapshot…",
        Some("Delete branch") => "Deleting the branch…",
        Some(_) => "Removing…",
    };
    (words, None)
}

/// Why a removal failed. A hook's message starts with its command, which
/// may be all a row has room for, so how it ended comes first.
fn failed_words(failure: &WorktreeFailure) -> String {
    let message = &failure.message;
    match (failure.stage, failure.exit_code) {
        (WorktreeStage::Hook, Some(code)) => {
            format!("The cleanup hook failed with exit code {code}: {message}")
        }
        (WorktreeStage::Hook, None) => format!("The cleanup hook failed: {message}"),
        _ => message.clone(),
    }
}

fn spinner(cx: &App) -> Div {
    crate::icons::beside_text(
        crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::run()),
        style::ty::LABEL,
        cx,
    )
}

/// The size's tooltip: what it counts, and what its links point to.
fn size_tip(s: &WorktreeSize) -> String {
    let mut tip = String::from("Checkout disk usage");
    if s.partial {
        tip.push_str(", not all of it counted");
    }
    for l in &s.linked {
        tip.push_str(&format!(
            "\n{} → {}: {}{}, not touched or counted",
            l.links.join(", "),
            l.target,
            bytes(l.bytes),
            if l.partial { "+" } else { "" }
        ));
    }
    tip
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tick {
    Off,
    Some,
    On,
}

impl Tick {
    /// The tick for `chosen` of `of` things.
    fn of(chosen: usize, of: usize) -> Self {
        match chosen {
            0 => Tick::Off,
            n if n == of => Tick::On,
            _ => Tick::Some,
        }
    }
}

/// A checkbox's box: ticked, dashed for a group partly selected, or empty.
fn tick(state: Tick, disabled: bool) -> gpui::AnyElement {
    div()
        .size(style::r(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .border_1()
        .when(disabled, |d| d.opacity(0.4))
        .map(|b| match state {
            Tick::On => b
                .border_color(style::accent())
                .bg(style::accent())
                .child(icon(Icon::Check, style::icon::I10).text_color(style::on_accent())),
            Tick::Some => b
                .border_color(style::accent())
                .bg(style::accent())
                .child(div().w(style::r(7.)).h(px(1.5)).bg(style::on_accent())),
            Tick::Off => b.border_color(style::edge()).bg(style::bg()),
        })
        .into_any_element()
}

impl Cleanup {
    /// The sheet's title and the scope picker beside it.
    fn title_row(&self, cx: &mut Context<Self>) -> Div {
        if self.picked.is_some() {
            let project = (!self.many_projects())
                .then(|| self.projects().into_iter().flatten().next())
                .flatten();
            return div()
                .h(style::r(24.))
                .flex()
                .items_center()
                .gap(style::r(8.))
                .child(crate::sheet::title("Remove worktrees", "", cx))
                .children(project.map(|p| {
                    cut(format!("in {}", self.name(&p)))
                        .ty_beside(style::ty::LABEL, crate::sheet::TITLE, cx)
                        .text_color(style::muted())
                }));
        }
        div()
            .relative()
            .flex()
            .items_center()
            .gap(style::r(10.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .ty(style::ty::BODY)
                    .text_color(style::strong())
                    .child("Clean up worktrees"),
            )
            .child(
                div()
                    .id("cleanup-scope")
                    .flex()
                    .items_center()
                    .gap(style::r(5.))
                    .px(style::r(8.))
                    .h(style::r(24.))
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::edge())
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .when(self.run.is_none(), |d| {
                        d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                            this.scope_open = !this.scope_open;
                            if this.scope_open {
                                // The menu offers every project's.
                                this.ask_for(None, cx);
                            }
                            cx.notify();
                        }))
                    })
                    .child(SharedString::from(self.scope_label()))
                    .child(icon(Icon::ChevronDown, style::icon::I10).text_color(style::faint())),
            )
            .when(self.scope_open, |d| d.child(self.scope_menu(cx)))
    }

    /// Whether the worktrees shown are of several projects, so each says
    /// which it is of.
    fn many_projects(&self) -> bool {
        self.projects() == [None] || self.projects().len() > 1
    }

    /// The column headings over the rows. Those of worktrees picked, which
    /// have no groups, select them all; the one over the branches decides
    /// for all of them.
    fn column_heads(&self, cx: &mut Context<Self>) -> Div {
        let row = div()
            .flex_none()
            .h(style::r(26.))
            .border_b_1()
            .border_color(style::border())
            .flex()
            .items_center()
            .gap(GAP)
            .px(INSET)
            .ty(style::ty::CAPTION)
            .text_color(style::faint());
        if self.list() != List::Shown {
            return row;
        }
        if self.shown().next().is_none() {
            // Only failures can follow, which need a line above them.
            return match self.failures().is_empty() {
                true => div(),
                false => row.h(px(1.)),
            };
        }
        let idle = self.run.is_none();
        let selectable = || self.shown().filter(|(_, r)| r.selectable());
        let all = self.picked.is_some() && idle && selectable().count() > 1;
        let mark = div()
            .id("cleanup-all")
            .w(MARK_W)
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when(all, |d| {
                let chosen = selectable().filter(|(_, r)| r.selected).count();
                d.cursor_pointer()
                    .child(tick(Tick::of(chosen, selectable().count()), false))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let rows = this.shown().map(|(i, _)| i).collect();
                        this.toggle_rows(rows, cx)
                    }))
            });
        let status = if !idle {
            div().flex_1().min_w_0().child("Status").into_any_element()
        } else {
            self.branch_head(cx)
        };
        row.child(mark)
            .child(div().flex_1().min_w_0().child("Worktree"))
            .child(status)
            .child(div().w(ACTIVE_W).flex_none().text_right().child("Active"))
            .child(div().w(SIZE_W).flex_none().text_right().child("Size"))
    }

    /// The heading of the branch column: the choice for every selected
    /// worktree's branch.
    fn branch_head(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (deleted, of) = self.branches();
        let pending = (self.selected()).any(|(_, r)| r.c.branch.is_some() && !r.branch_known());
        let any = (self.selected()).any(|(_, r)| r.c.branch.is_some());
        div()
            .id("cleanup-branches")
            .w(BRANCH_W)
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(7.))
            .when(any, |d| {
                let tip = match pending {
                    false => "Deletes the branch of every selected worktree, merged or not",
                    true => {
                        "Deletes the branch of every selected worktree, merged or not, \
                         but for those still being checked"
                    }
                };
                d.child(tick(Tick::of(deleted, of), of == 0))
                    .child("Delete branch")
                    .tooltip(move |_, cx| crate::tooltip::text(tip, cx))
            })
            .when(of > 0, |d| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(style::text2()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_branches(cx)))
            })
            .into_any_element()
    }

    /// The rows by group, or what stands in for them while the list loads
    /// or when it failed.
    fn list_body(&self, cx: &mut Context<Self>) -> Div {
        let body = div().flex().flex_col().pb(style::r(6.));
        let line = || div().px(INSET).py(style::r(8.)).ty(style::ty::LABEL);
        match self.list() {
            List::Loading => {
                // The rows to come take this room.
                let rows = self.picked.as_ref().map_or(LOADING_ROWS, Vec::len);
                body.min_h(LINE_H * rows as f32 + style::r(6.))
            }
            List::Failed(why) => {
                let why = format!("Worktrees can't be listed: {why}");
                body.child(line().child(inline_error(&why)))
            }
            List::Shown => {
                let failures = self.failures();
                let rows = match &self.picked {
                    Some(_) => {
                        let rows: Vec<usize> = self.shown().map(|(i, _)| i).collect();
                        rows.into_iter().map(|i| self.row(i, cx)).collect()
                    }
                    None => self.grouped(cx),
                };
                body.when_some(self.run.as_ref(), |d, run| d.min_h(run.height))
                    .children(rows)
                    .children(
                        (failures.iter()).map(|failure| line().child(self.failure_line(failure))),
                    )
            }
        }
    }

    /// A project that couldn't be listed. Its name stays as it is written,
    /// which [`inline_error`] would capitalise.
    fn failure_line(&self, failure: &str) -> Div {
        let ty = style::ty::LABEL;
        div()
            .flex()
            .items_start()
            .gap(GAP)
            .text_color(style::mix(style::fail(), 0.55, style::muted()))
            .child(
                mark_cell(Some(glyph(Icon::Warn, style::fail())))
                    .h(ty.line)
                    .items_center(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(SharedString::from(failure.to_owned())),
            )
    }

    /// The groups' headings, each over its rows unless folded.
    fn grouped(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut groups: HashMap<Group, Vec<usize>> = HashMap::new();
        for (i, r) in self.shown() {
            // During a run only what it removes shows.
            if self.run.is_none() || !matches!(r.status, Status::Idle) {
                groups.entry(r.group()).or_default().push(i);
            }
        }
        let mut body = Vec::new();
        for group in Group::ORDER {
            let Some(rows) = groups.get(&group) else {
                continue;
            };
            let heading = self.group_header(group, rows, groups.len() > 1, cx);
            body.push(match body.is_empty() {
                true => heading.into_any_element(),
                false => (heading.border_t_1())
                    .border_color(style::border())
                    .into_any_element(),
            });
            if self.folds(group) && !self.open.contains(&group) && self.run.is_none() {
                continue;
            }
            body.extend(rows.iter().map(|i| self.row(*i, cx)));
        }
        body
    }

    /// Once a run ended, the way to what it removed.
    fn restore_button(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.run.as_ref()?.ended?;
        let project = (self.rows.iter())
            .find(|r| matches!(r.status, Status::Removed { .. }))
            .map(|r| r.c.worktree.project.clone())?;
        let button = button("cleanup-restore", "Recently removed…", Look::Quiet)
            // Its label, not its box, starts where the rows do.
            .ml(style::r(-12.))
            .on_click(
                cx.listener(move |_, _, _, cx| cx.emit(CleanupEvent::Restore(project.clone()))),
            );
        Some(div().flex_1().flex().child(button))
    }

    /// Cancel or Hide, then Remove; only Done once a run ended.
    fn action_buttons(&self, cx: &mut Context<Self>) -> Div {
        let running = self.running();
        let buttons = div().flex_none().flex().items_center().gap(style::r(8.));
        if self.run.is_some() && !running {
            return buttons.child(
                button("cleanup-done", "Done", Look::Plain)
                    .child(kbd("↵", Look::Plain))
                    .on_click(cx.listener(|this, _, _, cx| this.done(cx))),
            );
        }
        let n = self.selected().count();
        let checking_selected = self
            .selected()
            .any(|(_, r)| matches!(r.inspection, Load::Idle | Load::Pending(_)));
        let label = if running {
            "Removing…".to_owned()
        } else if checking_selected {
            format!("Checking {}…", plural(n, "worktree", "worktrees"))
        } else if n == 0 {
            "Remove".to_owned()
        } else {
            format!("Remove {}", plural(n, "worktree", "worktrees"))
        };
        buttons
            .child(
                button(
                    "cleanup-cancel",
                    if running { "Hide" } else { "Cancel" },
                    Look::Quiet,
                )
                .child(kbd("esc", Look::Quiet))
                .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
            )
            .child(if running || !self.ready() {
                button_off("cleanup-remove", label, Look::Danger).child(kbd("↵", Look::Danger))
            } else {
                button("cleanup-remove", label, Look::Danger)
                    .child(kbd("↵", Look::Danger))
                    .on_click(cx.listener(|this, _, _, cx| this.remove(cx)))
            })
    }
}

impl Render for Cleanup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let title = self.title_row(cx);
        let columns = self.column_heads(cx);
        let body = self.list_body(cx);
        let buttons = self.action_buttons(cx);
        let restore = self.restore_button(cx);
        let loss = match self.run {
            None => loss(self.selected().map(|(_, r)| r)),
            Some(_) => None,
        };
        let max_h = viewport.height * 0.84;
        let header = self.header(cx);
        crate::sheet::modal_shell(
            crate::sheet::ModalShell {
                backdrop_id: "cleanup-backdrop".into(),
                panel_id: "cleanup-panel".into(),
                key_context: "CleanupSheet",
                focus: &self.focus,
                width: style::r(760.),
                align: crate::sheet::ModalAlign::Top(0.1),
                clip: false,
                stop_panel_click: false,
            },
            window,
            |panel| {
                panel
                    .max_h(max_h)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap(style::r(6.))
                            .px(INSET)
                            .pt(style::r(14.))
                            .pb(style::r(10.))
                            .child(title)
                            .child(header),
                    )
                    .child(columns)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("cleanup-rows")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .child(body),
                            )
                            .child(
                                chasm_ui::scroll_edges::scroll_edges("cleanup-edges", &self.scroll)
                                    .vertical(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .flex_none()
                            .gap(style::r(12.))
                            .px(INSET)
                            .py(style::r(12.))
                            .border_t_1()
                            .border_color(style::border())
                            .children(
                                self.error
                                    .clone()
                                    .map(|e| inline_error(&e).flex_1().min_w_0()),
                            )
                            .children(loss.filter(|_| self.error.is_none()).map(|loss| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::muted())
                                    .child(SharedString::from(loss))
                            }))
                            .children(restore)
                            .child(buttons),
                    )
                    .into_any_element()
            },
        )
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            let key = &event.keystroke;
            if key.key == "enter" && !key.modifiers.modified() {
                cx.stop_propagation();
                if !event.is_held {
                    this.confirm(cx);
                }
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use chasm_model::ActionId;
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    fn worktree(project: &str, path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        }
    }

    /// A selected row of `project` at `path`, checked in full, whose
    /// token is its path.
    fn row(project: &str, path: &str, delete_branch: bool) -> Row {
        let c = serde_json::from_value(serde_json::json!({
            "worktree": worktree(project, path),
        }))
        .unwrap();
        let inspection = serde_json::from_value(serde_json::json!({
            "path": path,
            "unpushed_count": 0,
            "upstream": {"None": {}},
            "token": path,
        }))
        .unwrap();
        Row {
            inspection: Load::Ready(Box::new(inspection)),
            selected: true,
            delete_branch,
            ..Row::new(c, project.into())
        }
    }

    /// The sheet over `rows` for `scope`, and the summaries it finished
    /// with.
    fn mount(
        scope: Scope,
        rows: Vec<Row>,
        cx: &mut TestAppContext,
    ) -> (
        Entity<Cleanup>,
        Rc<RefCell<Vec<String>>>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        let (sheet, cx) = cx.add_window_view(|window, cx| {
            let mut sheet = Cleanup::new(scope, HashMap::new(), window, cx);
            sheet.lists = HashMap::from([(None, Load::Ready(Vec::new()))]);
            sheet.rows = rows;
            sheet
        });
        let finished = Rc::new(RefCell::new(Vec::new()));
        let seen = finished.clone();
        cx.update(|_, cx| {
            cx.subscribe(&sheet, move |_, event: &CleanupEvent, _| {
                if let CleanupEvent::Finished { summary, .. } = event {
                    seen.borrow_mut().push(summary.clone());
                }
            })
            .detach();
        });
        (sheet, finished, cx)
    }

    /// The removals sent, in order: worktree, token and whether the branch
    /// goes, by action.
    fn sent(cx: &mut VisualTestContext) -> Vec<(ActionId, WorktreeRef, String, bool)> {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).acted().iter())
                .map(|(id, action)| match action {
                    Action::RemoveWorktree {
                        worktree,
                        token,
                        delete_branch,
                        policy: RemovalPolicy::Cleanup {},
                    } => (*id, worktree.clone(), token.clone(), *delete_branch),
                    other => panic!("sent {other:?}"),
                })
                .collect()
        })
    }

    fn ack(id: ActionId, result: ActResult, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            SyncHub::global(cx).update(cx, |hub, cx| {
                hub.apply_events(
                    vec![chasm_client::Event::Ack {
                        action_id: id,
                        result,
                    }],
                    cx,
                )
            })
        });
        cx.run_until_parked();
    }

    fn done() -> ActResult {
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    }

    fn statuses(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<String> {
        sheet.read_with(cx, |sheet, _| {
            (sheet.rows.iter())
                .map(|r| match &r.status {
                    Status::Idle => "idle".to_owned(),
                    Status::Queued => "queued".to_owned(),
                    Status::Removing(_) => "removing".to_owned(),
                    Status::Removed { .. } => "removed".to_owned(),
                    Status::Changed(_) => "changed".to_owned(),
                    Status::Failed(why, _) => format!("failed: {why}"),
                })
                .collect()
        })
    }

    #[gpui::test]
    fn a_scoped_cleanup_removes_only_its_projects_selection(cx: &mut TestAppContext) {
        let rows = vec![row("b", "/w/b1", false), row("a", "/w/a1", true)];
        let (sheet, _, cx) = mount(Scope::Project(ProjectId("a".into())), rows, cx);
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let sent = sent(cx);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (&sent[0].1, sent[0].2.as_str(), sent[0].3),
            (&worktree("a", "/w/a1"), "/w/a1", true)
        );
        // The other project's row, out of scope, is left as it was.
        assert_eq!(statuses(&sheet, cx), ["idle", "removing"]);
    }

    #[gpui::test]
    fn worktrees_picked_are_the_only_rows_and_go_unless_held(cx: &mut TestAppContext) {
        let unpicked = row("a", "/w/a1", false);
        let free = Row {
            selected: false,
            ..row("a", "/w/a2", false)
        };
        let mut held = Row {
            selected: false,
            inspection: Load::Idle,
            ..row("b", "/w/b1", false)
        };
        held.c.holds = Some(vec![Hold::Changes {
            changed: 2,
            untracked: 0,
        }]);
        let (sheet, _, cx) = mount(Scope::All, vec![unpicked, free, held], cx);
        let picked = vec![worktree("b", "/w/b1"), worktree("a", "/w/a2")];
        sheet.update_in(cx, |sheet, window, cx| {
            sheet.show(Scope::Picked(picked), window, cx)
        });
        let (shown, selected) = sheet.read_with(cx, |sheet, _| {
            let paths = |rows: Vec<(usize, &Row)>| -> Vec<String> {
                rows.iter()
                    .map(|(_, r)| r.c.worktree.path.clone())
                    .collect()
            };
            (
                paths(sheet.shown().collect()),
                paths(sheet.selected().collect()),
            )
        });
        assert_eq!(shown, ["/w/a2", "/w/b1"]);
        // Changes hold the one with them: it is listed, for the user to
        // select.
        assert_eq!(selected, ["/w/a2"]);
        assert!(sheet.read_with(cx, |sheet, _| sheet.ready()));
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let sent = sent(cx);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].1, worktree("a", "/w/a2"));
        assert_eq!(statuses(&sheet, cx), ["idle", "removing", "idle"]);
    }

    #[gpui::test]
    fn removals_run_together_in_one_project_too_a_few_at_a_time(cx: &mut TestAppContext) {
        let rows = vec![
            row("a", "/w/a1", false),
            row("a", "/w/a2", true),
            row("a", "/w/a3", true),
            row("b", "/w/b1", true),
            row("a", "/w/a4", false),
        ];
        let (sheet, finished, cx) = mount(Scope::All, rows, cx);
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let sends = |cx: &mut VisualTestContext| {
            (sent(cx).into_iter())
                .map(|(_, w, token, branch)| (w.path, token, branch))
                .collect::<Vec<_>>()
        };
        let send = |path: &str, branch| (path.to_owned(), path.to_owned(), branch);
        let first = sent(cx);
        assert_eq!(
            sends(cx),
            [
                send("/w/a1", false),
                send("/w/a2", true),
                send("/w/a3", true),
                send("/w/b1", true),
            ]
        );
        let four = ["removing", "removing", "removing", "removing", "queued"];
        assert_eq!(statuses(&sheet, cx), four);

        // Another action's result frees no slot.
        ack("01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(), done(), cx);
        assert_eq!(sent(cx).len(), 4);
        assert_eq!(statuses(&sheet, cx), four);

        // A worktree found changed is kept, listed, and frees its slot for
        // the next in order.
        let changed = ActResult::Rejected {
            reason: Rejection::WorktreeChanged {
                changes: vec!["a new commit".into()],
                inspection: None,
                snapshot: None,
            },
        };
        ack(first[1].0, changed, cx);
        assert_eq!(sends(cx)[4..], [send("/w/a4", false)]);
        assert_eq!(
            statuses(&sheet, cx),
            ["removing", "changed", "removing", "removing", "removing"]
        );

        let all = sent(cx);
        for n in [3, 0, 4] {
            ack(all[n].0, done(), cx);
            assert!(finished.borrow().is_empty());
        }
        ack(all[2].0, done(), cx);
        assert_eq!(
            statuses(&sheet, cx),
            ["removed", "changed", "removed", "removed", "removed"]
        );
        assert_eq!(
            *finished.borrow(),
            ["Removed 4 worktrees · 1 changed since you looked"]
        );
        // A late repeat of a result finishes nothing again.
        ack(all[2].0, done(), cx);
        assert_eq!(finished.borrow().len(), 1);
        assert_eq!(sent(cx).len(), 5);
    }

    fn press(key: &'static str, is_held: bool, cx: &mut VisualTestContext) {
        cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held,
            prefer_character_input: false,
        });
    }

    #[gpui::test]
    fn enter_removes_then_closes_the_result_only_once_it_was_seen(cx: &mut TestAppContext) {
        let (sheet, _, cx) = mount(Scope::All, vec![row("a", "/w/a1", false)], cx);
        let dismissed = Rc::new(RefCell::new(0));
        let seen = dismissed.clone();
        cx.update(|window, cx| {
            // Offline, Remove only says so: the run starts by hand below.
            window.focus(&sheet.focus_handle(cx), cx);
            cx.subscribe(&sheet, move |_, event: &CleanupEvent, _| {
                *seen.borrow_mut() += usize::from(matches!(event, CleanupEvent::Dismissed));
            })
            .detach();
        });
        cx.run_until_parked();
        press("enter", true, cx);
        assert!(sheet.read_with(cx, |sheet, _| sheet.error.is_none()));
        press("enter", false, cx);
        assert!(sheet.read_with(cx, |sheet, _| sheet.error.is_some()));

        sheet.update(cx, |sheet, cx| sheet.start(cx));
        // While it runs, Enter does nothing.
        press("enter", false, cx);
        assert_eq!((sent(cx).len(), *dismissed.borrow()), (1, 0));
        let op = sent(cx)[0].0;
        ack(op, done(), cx);
        // The second press of two, and the repeats of one held.
        press("enter", false, cx);
        assert_eq!(*dismissed.borrow(), 0);
        cx.executor().advance_clock(RESULT_SEEN);
        press("enter", true, cx);
        assert_eq!(*dismissed.borrow(), 0);
        press("enter", false, cx);
        assert_eq!(*dismissed.borrow(), 1);
    }

    #[gpui::test]
    fn escape_closes_the_result_at_once(cx: &mut TestAppContext) {
        let (sheet, _, cx) = mount(Scope::All, vec![row("a", "/w/a1", false)], cx);
        let dismissed = Rc::new(RefCell::new(0));
        let seen = dismissed.clone();
        cx.update(|window, cx| {
            window.focus(&sheet.focus_handle(cx), cx);
            cx.subscribe(&sheet, move |_, event: &CleanupEvent, _| {
                *seen.borrow_mut() += usize::from(matches!(event, CleanupEvent::Dismissed));
            })
            .detach();
        });
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        let op = sent(cx)[0].0;
        ack(op, done(), cx);
        press("escape", false, cx);
        assert_eq!(*dismissed.borrow(), 1);
    }

    /// The sheet for `scope`, asking chasmd for its worktrees.
    fn open(scope: Scope, cx: &mut TestAppContext) -> (Entity<Cleanup>, &mut VisualTestContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        cx.add_window_view(|window, cx| {
            let names = [("a", "acme"), ("b", "buoy"), ("gone", "gasm")]
                .map(|(id, name)| (ProjectId(id.into()), name.to_owned()));
            Cleanup::new(scope, names.into(), window, cx)
        })
    }

    /// The projects whose worktrees were asked for, None for all.
    fn asked(cx: &mut VisualTestContext) -> Vec<(FetchId, Option<String>)> {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).asked().iter())
                .filter_map(|(id, req)| match req {
                    FetchReq::CleanupCandidates { project } => {
                        Some((*id, project.as_ref().map(|p| p.0.clone())))
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// Answers the last list asked for of `project`.
    fn answer(
        sheet: &Entity<Cleanup>,
        project: Option<&str>,
        worktrees: &[(&str, &str)],
        failed: &[(&str, &str)],
        cx: &mut VisualTestContext,
    ) {
        let (req, _) = (asked(cx).into_iter())
            .rfind(|(_, p)| p.as_deref() == project)
            .expect("asked");
        let rows = (worktrees.iter())
            .map(|(project, path)| row(project, path, false).c)
            .collect();
        let failed = (failed.iter())
            .map(|(p, why)| (ProjectId((*p).into()), (*why).to_owned()))
            .collect();
        let body = Ok(FetchBody::CleanupCandidates { rows, failed });
        sheet.update(cx, |sheet, cx| sheet.fetched(&Fetched { req, body }, cx));
    }

    fn paths(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<String> {
        sheet.read_with(cx, |sheet, _| {
            assert_eq!(sheet.list(), List::Shown);
            (sheet.shown())
                .map(|(_, r)| r.c.worktree.path.clone())
                .collect()
        })
    }

    fn failures(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<String> {
        sheet.read_with(cx, |sheet, _| sheet.failures())
    }

    #[gpui::test]
    fn all_projects_say_which_couldnt_be_listed(cx: &mut TestAppContext) {
        let (sheet, cx) = open(Scope::All, cx);
        let projects: Vec<_> = asked(cx).into_iter().map(|(_, p)| p).collect();
        assert_eq!(projects, [None]);
        let failed = [("b", "git took too long to read /b")];
        answer(&sheet, None, &[("a", "/w/a1")], &failed, cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        assert_eq!(
            failures(&sheet, cx),
            ["buoy: git took too long to read /b."]
        );

        // For one project, another's failure isn't said.
        sheet.update_in(cx, |sheet, window, cx| {
            sheet.show(Scope::Project(ProjectId("a".into())), window, cx)
        });
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        assert!(failures(&sheet, cx).is_empty());
        assert_eq!(asked(cx).len(), 1, "listed already");
    }

    #[gpui::test]
    fn a_project_waits_for_no_other_until_the_menu_offers_them(cx: &mut TestAppContext) {
        let a = || Scope::Project(ProjectId("a".into()));
        let (sheet, cx) = open(a(), cx);
        let projects = |cx: &mut VisualTestContext| -> Vec<_> {
            asked(cx).into_iter().map(|(_, p)| p).collect()
        };
        assert_eq!(projects(cx), [Some("a".to_owned())]);
        answer(&sheet, Some("a"), &[("a", "/w/a1")], &[], cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        sheet.update(cx, |sheet, _| sheet.rows[0].selected = true);

        sheet.update(cx, |sheet, cx| sheet.ask_for(None, cx));
        assert_eq!(projects(cx)[1..], [None]);
        // Listing the others leaves this one's rows in sight.
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        let all = [("b", "/w/b1"), ("a", "/w/a1")];
        answer(&sheet, None, &all, &[("gone", "why")], cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1"]);
        assert!(failures(&sheet, cx).is_empty());
        sheet.update_in(cx, |sheet, window, cx| sheet.show(Scope::All, window, cx));
        assert_eq!(paths(&sheet, cx), ["/w/a1", "/w/b1"]);
        assert_eq!(failures(&sheet, cx), ["gasm: why."]);
        // The row listed first was kept, as the user left it.
        assert!(sheet.read_with(cx, |sheet, _| sheet.rows[0].selected));
    }

    #[gpui::test]
    fn a_picked_worktrees_own_project_failing_is_said(cx: &mut TestAppContext) {
        let picked = vec![
            worktree("a", "/w/a1"),
            worktree("gone", "/w/topic"),
            worktree("a", "/w/a2"),
            worktree("gone", "/w/fix"),
        ];
        let (sheet, cx) = open(Scope::Picked(picked), cx);
        let projects: Vec<_> = asked(cx).into_iter().map(|(_, p)| p).collect();
        assert_eq!(projects, [Some("a".to_owned()), Some("gone".to_owned())]);
        let of_a = [("a", "/w/a1"), ("a", "/w/a2"), ("a", "/w/a3")];
        answer(&sheet, Some("a"), &of_a, &[], cx);
        // Removing now would leave out what isn't listed yet.
        sheet.read_with(cx, |sheet, _| assert_eq!(sheet.list(), List::Loading));
        let why = "the project's folder /gasm is missing";
        answer(&sheet, Some("gone"), &[], &[("gone", why)], cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1", "/w/a2"]);
        assert_eq!(
            failures(&sheet, cx),
            ["topic, fix in gasm can't be removed: the project's folder /gasm is missing."]
        );
        let selected = sheet.read_with(cx, |sheet, _| sheet.selected().count());
        assert_eq!(selected, 2, "the others still go");
    }

    fn merged(project: &str, path: &str, state: &str) -> Row {
        let mut row = row(project, path, false);
        row.c.branch = Some(path.trim_start_matches("/w/").to_owned());
        let merge = serde_json::from_value(serde_json::json!({
            "in_base": state == "merged",
        }));
        if let Load::Ready(i) = &mut row.inspection {
            i.merge = Some(merge.unwrap());
        }
        row
    }

    fn deletes(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<bool> {
        sheet.read_with(cx, |sheet, _| {
            sheet.rows.iter().map(|r| r.delete_branch).collect()
        })
    }

    #[gpui::test]
    fn the_choice_for_all_branches_takes_unmerged_ones_too(cx: &mut TestAppContext) {
        let rows = vec![
            merged("a", "/w/a1", "merged"),
            merged("a", "/w/a2", "open"),
            // Without a branch there is none to delete.
            Row {
                c: row("a", "/w/a3", false).c,
                ..merged("a", "/w/a3", "merged")
            },
            Row {
                selected: false,
                ..merged("a", "/w/a4", "merged")
            },
        ];
        let (sheet, _, cx) = mount(Scope::All, rows, cx);
        let toggle =
            |cx: &mut VisualTestContext| sheet.update(cx, |sheet, cx| sheet.toggle_branches(cx));
        let says = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.branches_words());
        assert_eq!(says(cx), ("keeps every branch".to_owned(), false));
        toggle(cx);
        assert_eq!(deletes(&sheet, cx), [true, true, false, false]);
        assert_eq!(sheet.read_with(cx, |sheet, _| sheet.branches()), (2, 2));
        assert_eq!(says(cx), ("deletes 2 branches, 1 not merged".into(), true));
        toggle(cx);
        assert_eq!(deletes(&sheet, cx), [false; 4]);

        // With some of them ticked, it ticks the rest.
        sheet.update(cx, |sheet, _| sheet.rows[1].delete_branch = true);
        assert_eq!(says(cx), ("deletes 1 branch, not merged".into(), true));
        toggle(cx);
        assert_eq!(deletes(&sheet, cx), [true, true, false, false]);

        // Once removing, it changes nothing.
        sheet.update(cx, |sheet, cx| {
            sheet.start(cx);
            sheet.toggle_branches(cx)
        });
        let gone: Vec<bool> = sent(cx).iter().map(|(.., branch)| *branch).collect();
        assert_eq!(gone, [true, true, false]);
    }

    #[gpui::test]
    fn the_choice_for_all_branches_leaves_one_still_being_checked(cx: &mut TestAppContext) {
        let unchecked = |path, delete_branch| Row {
            inspection: Load::Pending(FetchId(1)),
            delete_branch,
            ..merged("a", path, "open")
        };
        let rows = vec![
            merged("a", "/w/a1", "open"),
            unchecked("/w/a2", false),
            // The list said it is merged, so it opened ticked.
            unchecked("/w/a3", true),
        ];
        let (sheet, _, cx) = mount(Scope::All, rows, cx);
        let toggle =
            |cx: &mut VisualTestContext| sheet.update(cx, |sheet, cx| sheet.toggle_branches(cx));
        toggle(cx);
        assert_eq!(deletes(&sheet, cx), [true, false, true]);
        assert_eq!(sheet.read_with(cx, |sheet, _| sheet.branches()), (2, 2));
        toggle(cx);
        assert_eq!(deletes(&sheet, cx), [false; 3]);
        // With none checked, there is nothing to choose.
        sheet.update(cx, |sheet, _| sheet.rows[0].selected = false);
        assert_eq!(sheet.read_with(cx, |sheet, _| sheet.branches()), (0, 0));
    }

    #[test]
    fn a_branch_is_called_unmerged_only_when_known() {
        assert!(merged("a", "/w/a1", "open").unmerged());
        assert!(!merged("a", "/w/a1", "merged").unmerged());
        let mut known = row("a", "/w/a1", false);
        assert!(!known.unmerged(), "nothing is known");
        if let Load::Ready(i) = &mut known.inspection {
            i.unpushed_count = 1;
        }
        assert!(known.unmerged(), "only its branch has a commit");
    }

    #[test]
    fn a_row_has_a_second_line_only_with_something_to_say() {
        let mut r = row("a", "/w/a1", false);
        assert!(note_text(&r).is_none());
        let hold = |r: &mut Row, holds| {
            if let Load::Ready(i) = &mut r.inspection {
                i.holds = holds;
            }
        };
        hold(&mut r, vec![Hold::RecentActivity { at_ms: 0 }]);
        assert!(note_text(&r).is_none(), "the Active column says it");
        let paths = [".env", "a.db", "b.db"].map(str::to_owned).to_vec();
        let changes = Hold::Changes {
            changed: 2,
            untracked: 0,
        };
        hold(&mut r, vec![changes, Hold::IgnoredFiles { paths }]);
        r.status = Status::Idle;
        let (alert, _, rest) = note_text(&r).unwrap();
        assert_eq!(
            alert,
            "2 changed files · deletes ignored .env, a.db and 1 more for good"
        );
        assert_eq!(rest, "");
        r.status = Status::Removed { kept: None };
        assert!(note_text(&r).is_none());
        r.status = Status::Removed {
            kept: Some("it is checked out elsewhere".into()),
        };
        let (_, _, rest) = note_text(&r).unwrap();
        assert_eq!(rest, "Branch kept: it is checked out elsewhere");
    }

    #[test]
    fn a_removals_step_is_said_in_words_and_a_hooks_command_apart() {
        let mut op: WorktreeOpRow = serde_json::from_value(serde_json::json!({
            "id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "kind": "Remove",
            "project": "a",
            "path": "/w/a1",
            "steps": ["Snapshot", "scripts/stop …"],
            "step": 0,
            "state": {"Running": {}},
            "attempt": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "started_ms": 0,
        }))
        .unwrap();
        assert_eq!(step_words(&op), ("Saving a snapshot…", None));
        op.step = 1;
        op.hook = Some("scripts/stop\nsleep 1".into());
        assert_eq!(
            step_words(&op),
            ("Running cleanup hook", Some("scripts/stop\nsleep 1"))
        );
        op.step = 2;
        op.hook = None;
        assert_eq!(step_words(&op), ("Finishing…", None));
    }

    #[test]
    fn a_failed_hook_says_how_it_ended_before_its_command() {
        let mut failure = WorktreeFailure {
            stage: WorktreeStage::Hook,
            message: "`scripts/stop` failed (exit status: 3)".into(),
            exit_code: Some(3),
            output: String::new(),
            truncated: false,
        };
        assert_eq!(
            failed_words(&failure),
            "The cleanup hook failed with exit code 3: \
             `scripts/stop` failed (exit status: 3)"
        );
        failure.stage = WorktreeStage::Remove;
        assert_eq!(failed_words(&failure), failure.message);
    }

    #[test]
    fn a_long_tooltip_line_is_broken() {
        let word = "x".repeat(50);
        assert_eq!(
            broken(&format!("{word} {word}")),
            format!("{word} \n{word}")
        );
        let lines = broken(&"y".repeat(200));
        assert!(lines.lines().all(|l| l.len() <= 80), "{lines}");
        assert_eq!(lines.replace('\n', "").len(), 200);
        assert_eq!(broken("a\nb"), "a\nb");
    }

    #[gpui::test]
    fn a_project_the_whole_list_left_out_is_asked_for_itself(cx: &mut TestAppContext) {
        let (sheet, cx) = open(Scope::All, cx);
        answer(&sheet, None, &[("a", "/w/a1")], &[], cx);
        assert!(failures(&sheet, cx).is_empty());
        sheet.update_in(cx, |sheet, window, cx| {
            sheet.show(Scope::Picked(vec![worktree("gone", "/w/fix")]), window, cx)
        });
        answer(&sheet, Some("gone"), &[], &[("gone", "why")], cx);
        assert_eq!(failures(&sheet, cx), ["fix in gasm can't be removed: why."]);
        // Every project's list says no more than it did.
        sheet.update_in(cx, |sheet, window, cx| sheet.show(Scope::All, window, cx));
        assert!(failures(&sheet, cx).is_empty());
    }

    /// A row checked in full, not selected, with `holds` and the other
    /// facts of `more`.
    fn held(project: &str, path: &str, holds: Vec<Hold>, more: serde_json::Value) -> Row {
        let mut facts = serde_json::json!({
            "path": path,
            "unpushed_count": 0,
            "upstream": {"None": {}},
            "token": path,
            "holds": holds,
        });
        for (key, value) in more.as_object().unwrap() {
            facts[key] = value.clone();
        }
        Row {
            inspection: Load::Ready(serde_json::from_value(facts).unwrap()),
            selected: false,
            ..row(project, path, false)
        }
    }

    fn changes() -> Hold {
        Hold::Changes {
            changed: 1,
            untracked: 1,
        }
    }

    fn dirty(project: &str, path: &str) -> Row {
        let files = serde_json::json!({"changed": ["a.rs"], "untracked": ["b.rs"]});
        held(project, path, vec![changes()], files)
    }

    fn process(name: &str) -> serde_json::Value {
        serde_json::json!({"pid": 7, "start_us": 1, "name": name, "cwd": "/w"})
    }

    /// The path and policy of each removal sent, in order.
    fn policies(cx: &mut VisualTestContext) -> Vec<(String, RemovalPolicy)> {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).acted().iter())
                .filter_map(|(_, action)| match action {
                    Action::RemoveWorktree {
                        worktree, policy, ..
                    } => Some((worktree.path.clone(), *policy)),
                    _ => None,
                })
                .collect()
        })
    }

    fn chosen(sheet: &Entity<Cleanup>, cx: &mut VisualTestContext) -> Vec<String> {
        sheet.read_with(cx, |sheet, _| {
            (sheet.selected())
                .map(|(_, r)| r.c.worktree.path.clone())
                .collect()
        })
    }

    #[test]
    fn a_hold_can_be_overruled_unless_chasmd_refuses_or_cant_snapshot() {
        let none = || serde_json::json!({});
        let agents = |state: &str| {
            serde_json::json!({"agents": [{
                "session": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
                "state": {state: {}},
            }]})
        };
        let vite = serde_json::json!({"processes": [process("vite")]});
        let set_aside = serde_json::json!({"set_aside": ["a.rs", "b.rs"]});
        for (hold, more, says) in [
            (changes(), none(), "1 changed file, 1 untracked file"),
            (
                Hold::SetAside { files: 2 },
                set_aside,
                "2 files set aside by a rebase, not in the snapshot",
            ),
            (Hold::Unpushed { count: 2 }, none(), "2 unpushed commits"),
            (
                Hold::AgentBusy { agents: 1 },
                agents("Working"),
                "Stops an agent at work",
            ),
            (
                Hold::Queued { prompts: 2 },
                none(),
                "Drops 2 queued prompts",
            ),
            (
                Hold::TerminalRunning {
                    commands: vec!["make".into()],
                },
                none(),
                "Stops make in a terminal",
            ),
            (
                Hold::Processes { count: 1 },
                vite,
                "Leaves vite running in a deleted folder",
            ),
            (
                Hold::ScanIncomplete {},
                none(),
                "Some processes couldn't be checked and may keep running",
            ),
        ] {
            let r = held("a", "/w/a1", vec![hold.clone()], more);
            assert!(r.held() && r.selectable() && !r.stuck(), "{hold:?}");
            assert_eq!(note_text(&r).unwrap().0, says);
            assert!(matches!(r.policy(), RemovalPolicy::Manual { .. }));
        }
        let reason = "in use".to_owned();
        let conflicts = serde_json::json!({"token": null, "conflicted": ["a", "b"]});
        for (hold, more, says) in [
            (
                Hold::Locked { reason },
                serde_json::json!({"locked": "in use"}),
                "Locked: in use; unlock it first",
            ),
            (
                Hold::Operation {},
                none(),
                "An operation is running on it; wait for it to end",
            ),
            (
                Hold::NoCommit {},
                none(),
                "No commit yet, so it couldn't be restored",
            ),
            (
                Hold::Conflicts { count: 2 },
                conflicts,
                "2 merge conflicts a snapshot can't keep",
            ),
        ] {
            let r = held("a", "/w/a1", vec![hold.clone()], more);
            assert!(!r.selectable() && r.stuck(), "{hold:?}");
            assert_eq!(note_text(&r).unwrap().0, says);
        }
        // No hold stands for these: only the missing token does.
        for (more, says) in [
            (
                serde_json::json!({"token": null, "submodules": ["dep"]}),
                "Changes in dep can't be kept by a snapshot",
            ),
            (
                serde_json::json!({"token": null, "nested": ["tmp/x"]}),
                "Untracked repository tmp/x can't be kept by a snapshot",
            ),
        ] {
            let r = held("a", "/w/a1", Vec::new(), more);
            assert!(!r.selectable() && r.stuck());
            assert_eq!(note_text(&r).unwrap().0, says);
        }
    }

    #[test]
    fn a_held_row_waits_for_its_full_check() {
        let mut r = dirty("a", "/w/a1");
        r.inspection = Load::Idle;
        r.c.holds = Some(vec![changes()]);
        assert!(r.held() && !r.selectable() && !r.stuck());
    }

    #[gpui::test]
    fn a_held_row_ticked_goes_with_the_others_by_its_own_policy(cx: &mut TestAppContext) {
        let busy = held(
            "c",
            "/w/c1",
            vec![Hold::Processes { count: 1 }],
            serde_json::json!({"processes": [process("vite")]}),
        );
        let rows = vec![
            row("a", "/w/a1", false),
            dirty("b", "/w/b1"),
            busy,
            dirty("d", "/w/d1"),
        ];
        let picked = (rows.iter()).map(|r| r.c.worktree.clone()).collect();
        let (sheet, finished, cx) = mount(Scope::Picked(picked), rows, cx);
        sheet.update(cx, |sheet, cx| {
            sheet.toggle(1, cx);
            sheet.toggle(2, cx);
            assert!(sheet.ready());
            sheet.start(cx);
        });
        let ids = |cx: &mut VisualTestContext| -> Vec<ActionId> {
            cx.update(|_, cx| {
                (SyncHub::global(cx).read(cx).acted().iter())
                    .map(|(id, _)| *id)
                    .collect()
            })
        };
        let first = ids(cx);
        ack(first[0], done(), cx);
        // Written to after it was ticked: chasmd refuses, the others go on.
        let changed = ActResult::Rejected {
            reason: Rejection::WorktreeChanged {
                changes: vec!["files changed".into()],
                inspection: None,
                snapshot: None,
            },
        };
        ack(first[1], changed, cx);
        ack(ids(cx)[2], done(), cx);
        let manual = |allow_processes| RemovalPolicy::Manual { allow_processes };
        assert_eq!(
            policies(cx),
            [
                ("/w/a1".to_owned(), RemovalPolicy::Cleanup {}),
                ("/w/b1".to_owned(), manual(false)),
                ("/w/c1".to_owned(), manual(true)),
            ]
        );
        assert_eq!(
            statuses(&sheet, cx),
            ["removed", "changed", "removed", "idle"]
        );
        assert_eq!(
            *finished.borrow(),
            ["Removed 2 worktrees · 1 changed since you looked"]
        );
    }

    #[gpui::test]
    fn the_checkbox_over_picked_worktrees_takes_the_held_ones(cx: &mut TestAppContext) {
        let locked = held(
            "a",
            "/w/a3",
            vec![Hold::Locked { reason: "".into() }],
            serde_json::json!({"locked": ""}),
        );
        let rows = vec![row("a", "/w/a1", false), dirty("a", "/w/a2"), locked];
        let picked = (rows.iter()).map(|r| r.c.worktree.clone()).collect();
        let (sheet, _, cx) = mount(Scope::Picked(picked), rows, cx);
        let all = |cx: &mut VisualTestContext| {
            sheet.update(cx, |sheet, cx| {
                let rows = sheet.shown().map(|(i, _)| i).collect();
                sheet.toggle_rows(rows, cx)
            })
        };
        all(cx);
        assert_eq!(chosen(&sheet, cx), ["/w/a1", "/w/a2"]);
        all(cx);
        assert!(chosen(&sheet, cx).is_empty());
    }

    #[gpui::test]
    fn a_groups_checkbox_leaves_the_held_ones(cx: &mut TestAppContext) {
        let merged = |r: Row| Row {
            c: CleanupCandidate {
                reasons: vec![CleanupReason::PrMerged],
                ..r.c.clone()
            },
            selected: false,
            ..r
        };
        let rows = vec![
            merged(row("a", "/w/a1", false)),
            merged(row("a", "/w/a2", false)),
            merged(dirty("a", "/w/a3")),
        ];
        let (sheet, _, cx) = mount(Scope::All, rows, cx);
        let group = Group::Reason(CleanupReason::PrMerged);
        sheet.update(cx, |sheet, cx| sheet.toggle_group(group, cx));
        assert_eq!(chosen(&sheet, cx), ["/w/a1", "/w/a2"]);
        // Opening the held ones selects none; each takes its own click,
        // and none stays selected out of sight.
        sheet.update(cx, |sheet, cx| sheet.toggle_group(Group::Held, cx));
        assert_eq!(chosen(&sheet, cx), ["/w/a1", "/w/a2"]);
        sheet.update(cx, |sheet, cx| sheet.toggle(2, cx));
        assert_eq!(chosen(&sheet, cx), ["/w/a1", "/w/a2", "/w/a3"]);
        sheet.update(cx, |sheet, cx| sheet.toggle_group(Group::Held, cx));
        assert_eq!(chosen(&sheet, cx), ["/w/a1", "/w/a2"]);
    }

    #[gpui::test]
    fn a_full_check_that_finds_a_hold_takes_the_tick_away(cx: &mut TestAppContext) {
        let req = FetchId(1);
        let mut unchecked = row("a", "/w/a1", true);
        unchecked.inspection = Load::Pending(req);
        unchecked.touched = true;
        let (sheet, _, cx) = mount(Scope::All, vec![unchecked], cx);
        let Load::Ready(inspection) = dirty("a", "/w/a1").inspection else {
            unreachable!()
        };
        let body = Ok(FetchBody::InspectWorktree { inspection });
        sheet.update(cx, |sheet, cx| {
            sheet.fetched(&Fetched { req, body }, cx);
            let r = &sheet.rows[0];
            assert!(!r.selected && !r.delete_branch && r.selectable());
        });
    }

    #[gpui::test]
    fn a_picked_worktree_the_list_leaves_out_still_shows(cx: &mut TestAppContext) {
        let picked = vec![worktree("a", "/w/a1"), worktree("a", "/w/locked")];
        let (sheet, cx) = open(Scope::Picked(picked), cx);
        answer(&sheet, Some("a"), &[("a", "/w/a1")], &[], cx);
        assert_eq!(paths(&sheet, cx), ["/w/a1", "/w/locked"]);
        assert_eq!(chosen(&sheet, cx), ["/w/a1"]);
    }

    #[test]
    fn what_goes_is_said_only_of_what_a_snapshot_keeps() {
        let says = |rows: &[Row]| loss(rows.iter());
        assert_eq!(says(&[row("a", "/w/a1", false)]), None);
        let restore = "Recently removed can restore them for 30 days, but not ignored files.";
        assert_eq!(
            says(&[dirty("a", "/w/a1")]),
            Some(format!("Uncommitted files go too. {restore}"))
        );
        // Its commits go only with its branch.
        let unpushed = |delete_branch| Row {
            delete_branch,
            ..held(
                "a",
                "/w/a2",
                vec![Hold::Unpushed { count: 1 }],
                serde_json::json!({"unpushed_count": 1, "branch": "a2"}),
            )
        };
        assert_eq!(says(&[unpushed(false)]), None);
        assert_eq!(
            says(&[unpushed(true)]),
            Some(format!("Unpushed commits go too. {restore}"))
        );
        assert_eq!(
            says(&[dirty("a", "/w/a1"), unpushed(true)]),
            Some(format!(
                "Uncommitted files and unpushed commits go too. {restore}"
            ))
        );
        let aside = serde_json::json!({"set_aside": ["a.rs"]});
        let aside = held("a", "/w/a3", vec![Hold::SetAside { files: 1 }], aside);
        assert_eq!(says(&[aside]), None, "no snapshot has it");
    }
}
