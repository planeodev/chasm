//! Projects as the sidebar's own list: kept while they have no live work,
//! in the user's order, and gone to from their headings; and the past
//! sessions a worktree without tabs offers to continue.
//!
//! The list is chasmd's (the `Workspace` topic's `sidebar_projects`); the
//! window asks it to keep a project when it first has live work, to move
//! one, and to remove one when it is closed or has no live work and the
//! user removes it.

use chasm_protocol::{FetchBody, FetchError, FetchReq, HistoryHit};

use super::*;
use crate::chat::launch::Prefill;
use crate::history::filter::{Filters, Place, ran_in};
use crate::prefix::Cmd;
use crate::search;
use crate::sidebar::folds::{DropAt, TabDropAt, WorktreeDropAt};
use crate::sidebar::model::ProjectGroup;
use chasm_protocol::{Action, ProjectIcon, ProjectKind, SidebarPlace};

/// The past sessions a worktree without tabs lists before it offers the
/// rest.
const RECENT: usize = 5;

/// How long the branch's commits wait for the past sessions listed over
/// them, so they don't move down once shown.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// The latest past sessions a worktree without tabs lists: a linked
/// worktree's own and those that mention it, or for the main one, the
/// whole project's.
pub(super) struct Recent {
    project: ProjectId,
    /// The linked worktree whose sessions these are; none for the
    /// project's.
    only: Option<String>,
    /// In the order History lists them; none until chasmd does.
    hits: Vec<HistoryHit>,
    /// History has more of them.
    more: bool,
    answered: bool,
    /// The commits showed before the answer came, so it goes under them.
    late: bool,
}

/// Whose sessions, how many, and [`Recent::answered`] and `late`.
pub(super) type RecentStamp = (ProjectId, Option<String>, usize, bool, bool);

impl Recent {
    /// What the pane draws of it.
    pub fn stamp(&self) -> RecentStamp {
        (
            self.project.clone(),
            self.only.clone(),
            self.hits.len(),
            self.answered,
            self.late,
        )
    }

    /// The commits can show: nothing will come over them.
    pub fn settled(&self) -> bool {
        self.answered || self.late
    }

    pub fn late(&self) -> bool {
        self.late
    }

    /// What History lists them by.
    fn place(&self) -> Place {
        match &self.only {
            Some(path) => Place::Worktree(WorktreeRef {
                project: self.project.clone(),
                path: path.clone(),
            }),
            None => Place::Project(self.project.clone()),
        }
    }

    fn of(&self, project: &ProjectId, only: Option<&str>) -> bool {
        self.project == *project && self.only.as_deref() == only
    }
}

/// The linked worktree whose own sessions `worktree`'s view lists: none
/// for the main worktree or a folder, which list the project's.
fn own_sessions(group: &ProjectGroup, worktree: &WorktreeRef) -> Option<String> {
    let w = group.worktrees.iter().find(|w| w.path == worktree.path)?;
    (!w.main && !w.folder && !group.kind.is_folder()).then(|| w.path.clone())
}

/// What a chat opened to give a project of `kind` an icon is filled in
/// with. Home's files are all of the user's, so no image is looked for
/// among them.
fn icon_prompt(kind: ProjectKind) -> &'static str {
    match kind {
        ProjectKind::Git => {
            "Give this project an icon in Chasm's sidebar. Use a fitting image from the repository, or make one."
        }
        ProjectKind::Folder => {
            "Give this project an icon in Chasm's sidebar. Use a fitting image from the folder, or make one."
        }
        ProjectKind::Home => "Make an icon for Home in Chasm's sidebar.",
    }
}

/// What a chat opened to ask for a status bar item is filled in with, for
/// the user to say what it shows.
const STATUS_ITEM_PROMPT: &str =
    "Read `chasm skill statusbar`, then add an item to my status bar in Chasm that shows ";

impl Shell {
    /// Gives `project` `icon`, or without one lets it follow its
    /// repository's images.
    pub(super) fn set_project_icon(
        &mut self,
        project: ProjectId,
        icon: Option<ProjectIcon>,
        cx: &mut Context<Self>,
    ) {
        if self.hub.read(cx).state().can_act() {
            self.hub.update(cx, |hub, _| {
                hub.act(Action::SetProjectIcon { project, icon })
            });
        }
    }

    /// Opens a chat in `project`'s main checkout whose prompt, left for
    /// the user to send, asks for an icon.
    pub(super) fn ask_for_icon(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; no agent can start now.", cx);
        }
        let Some(main) = self.main_worktree(&project) else {
            return self.hint("The project has no main checkout to start an agent in.", cx);
        };
        let Some(group) = self.model.projects.iter().find(|p| p.id == project) else {
            return;
        };
        let prefill = Prefill {
            harness: None,
            model: None,
            effort: None,
            prompt: icon_prompt(group.kind).into(),
            worktree: false,
            issue: None,
            pull: None,
            send: false,
        };
        self.place_agent_with_intent(main, AgentIntent::Prefill(Rc::new(prefill)), cx);
    }

    /// Opens a chat whose prompt, left for the user to finish and send,
    /// asks for a status bar item: in the worktree shown, or without one
    /// in Home.
    pub(super) fn ask_for_status_item(&mut self, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; no agent can start now.", cx);
        }
        let home = || {
            let home = (self.model.projects.iter()).find(|p| p.kind == ProjectKind::Home)?;
            Some(WorktreeRef {
                project: home.id.clone(),
                path: home.worktrees.first()?.path.clone(),
            })
        };
        let intent = AgentIntent::Prefill(Rc::new(Prefill {
            harness: None,
            model: None,
            effort: None,
            prompt: STATUS_ITEM_PROMPT.into(),
            worktree: false,
            issue: None,
            pull: None,
            send: false,
        }));
        // Where a new chat starts by itself, when none is shown.
        let default = || {
            let target = self.sidebar_agent_target(None, &intent, cx)?;
            let worktree = WorktreeRef {
                project: target.project?,
                path: target.cwd,
            };
            self.model.worktree(&worktree).map(|_| worktree)
        };
        let shown = self.shown_worktree().cloned();
        let Some(worktree) = shown.or_else(home).or_else(default) else {
            return self.hint("Open a project to start an agent in.", cx);
        };
        self.place_agent_with_intent(worktree, intent, cx);
    }

    /// Asks for an image file to be `project`'s icon.
    pub(super) fn choose_project_icon(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(chosen) = crate::folder_dialog::choose_file("Choose", cx) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let path = match chosen.await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(()) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = Some(Notice::Failed("The file chooser didn't open.".into()));
                        cx.notify();
                    });
                    return;
                }
            };
            let Ok(read) = this.update(cx, |_, cx| {
                crate::sidebar::project_icon::readable(path.clone(), cx)
            }) else {
                return;
            };
            let readable = read.await;
            let _ = this.update(cx, |this, cx| {
                let path = path.to_string_lossy().into_owned();
                if readable {
                    this.set_project_icon(project, Some(ProjectIcon::Image { path }), cx);
                } else {
                    let path = crate::paths::tilde(&path);
                    let why = format!("Chasm can't show {path} as an icon. Choose an SVG, PNG, JPEG, WebP or ICO image under 4 MB.");
                    this.notice = Some(Notice::Failed(why));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The IDs of the projects the sidebar lists out of focus mode, in
    /// its order.
    fn listed_projects(&self, cx: &App) -> Vec<ProjectId> {
        let listed = self.all_projects(cx);
        (listed.projects.iter())
            .map(|p| p.group.id.clone())
            .collect()
    }

    /// Whether the sidebar lists `project` with no live work.
    fn project_empty(&self, project: &ProjectId, cx: &App) -> bool {
        (self.all_projects(cx).projects.iter()).any(|p| p.group.id == *project && p.empty)
            && self.closing(project, cx).summary().is_none()
    }

    /// Asks chasmd to keep every project with live work in the sidebar from
    /// now on. chasmd lists a new one last, so
    /// what two windows ask for does not undo each other's order.
    pub(super) fn keep_live_projects(&mut self, cx: &mut Context<Self>) {
        if !self.workspace_loaded || !self.loaded || self.switch_pending() {
            return;
        }
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view.sidebar_projects.clone(),
            _ => return,
        };
        if !self.hub.read(cx).state().can_act() {
            self.keeping.clear();
            return;
        }
        let live: Vec<ProjectId> = (self.all_projects(cx).projects.iter())
            .filter(|p| !p.empty)
            .map(|p| p.group.id.clone())
            .collect();
        let missing: Vec<ProjectId> = live.into_iter().filter(|id| !view.contains(id)).collect();
        if missing.is_empty() {
            self.keeping.clear();
            return;
        }
        // Asked once for the current view of the project's work.
        if self.keeping == missing {
            return;
        }
        self.keeping = missing.clone();
        self.hub.update(cx, |hub, _| {
            hub.act(Action::KeepSidebarProjects { projects: missing })
        });
    }

    /// A click on `project`'s heading goes back to where the user was in
    /// it, as the project switcher does.
    pub(super) fn project_clicked(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.clicked = Some((project.clone(), std::time::Instant::now()));
        self.close_page(cx);
        self.switch_project(project, cx);
    }

    /// Whether `project`'s heading was clicked just now, the click that
    /// is taking the window there.
    pub(super) fn heading_clicked(&self, project: &ProjectId) -> bool {
        const WHILE_GOING: std::time::Duration = std::time::Duration::from_secs(1);
        self.clicked
            .as_ref()
            .is_some_and(|(id, at)| id == project && at.elapsed() < WHILE_GOING)
    }

    /// A double click on `project`'s heading folds it, or unfolds it, as
    /// it was before the click that went to it.
    pub(super) fn project_flipped(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        // Nothing is under a heading alone to fold.
        if self
            .all_projects(cx)
            .projects
            .iter()
            .any(|p| p.group.id == project && p.bare())
        {
            return;
        }
        self.clicked = None;
        let folded = self.folds.is_folded(&project);
        self.folds.set_folded(&project, !folded);
        self.ui_dirty = true;
        self.save_ui_state(cx);
        cx.notify();
    }

    /// Asks chasmd for the latest past sessions a worktree shown without
    /// tabs lists, once each time one does.
    pub(super) fn want_recent(&mut self, cx: &mut Context<Self>) {
        let worktree = match (&self.worktree, &self.tab, self.loose) {
            (Some(worktree), None, None) if !self.page_open() => worktree.clone(),
            _ => {
                self.recent = None;
                return;
            }
        };
        let project = worktree.project.clone();
        // Not before chasmd has listed the project, or an empty answer
        // would be kept for it.
        let Some(group) = self.model.projects.iter().find(|p| p.id == project) else {
            return;
        };
        let only = own_sessions(group, &worktree);
        if self
            .recent
            .as_ref()
            .is_some_and(|r| r.of(&project, only.as_deref()))
        {
            return;
        }
        let recent = Recent {
            project: project.clone(),
            only: only.clone(),
            hits: Vec::new(),
            more: false,
            answered: false,
            late: false,
        };
        let mut filter = Filters {
            place: recent.place(),
            ..Filters::default()
        }
        .request(&self.all, sidebar::local_now());
        filter.profile = self.profile.clone();
        let what = FetchReq::BrowseHistory {
            query: String::new(),
            filter,
            after: None,
            limit: RECENT as u32 + 1,
            order: Default::default(),
        };
        self.recent = Some(recent);
        let this = cx.weak_entity();
        let (asked, asked_only) = (project.clone(), only.clone());
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, this, move |this: &mut Self, _, body, cx| {
                let logged = this.worktree_log_read();
                let Some(recent) =
                    (this.recent.as_mut()).filter(|r| r.of(&asked, asked_only.as_deref()))
                else {
                    return;
                };
                match body {
                    Ok(FetchBody::BrowseHistory { mut hits, .. }) => {
                        recent.more = hits.len() > RECENT;
                        hits.truncate(RECENT);
                        recent.hits = hits;
                    }
                    // Another view's request took its place: asked again.
                    Err(FetchError::Superseded {}) => {
                        this.recent = None;
                        return cx.notify();
                    }
                    _ => {}
                }
                recent.answered = true;
                // Nothing showed yet that they would push down.
                recent.late &= logged;
                cx.notify();
            })
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(recent) = (this.recent.as_mut())
                    .filter(|r| r.of(&project, only.as_deref()) && !r.answered)
                {
                    recent.late = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The past sessions `worktree`, shown without tabs, lists: a linked
    /// worktree's own and those that mention it, or the project's. One that
    /// ran in another worktree names it. Nothing until chasmd lists some.
    pub(super) fn recent_sessions(
        &self,
        worktree: &WorktreeRef,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let project = &worktree.project;
        let group = self.model.projects.iter().find(|p| p.id == *project)?;
        let only = own_sessions(group, worktree);
        let recent = (self.recent.as_ref())
            .filter(|r| r.of(project, only.as_deref()) && !r.hits.is_empty())?;
        let now = sidebar::now_ms();
        let faint = |text: String| {
            div()
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(style::faint())
                .child(SharedString::from(text))
        };
        let lines = recent.hits.iter().enumerate().map(|(n, hit)| {
            let title = match hit.title.trim() {
                "" => sidebar::model::UNTITLED.to_owned(),
                t => t.lines().next().unwrap_or_default().to_owned(),
            };
            let elsewhere = match &only {
                Some(path) => !ran_in(&self.all, path, hit),
                None => true,
            };
            let ran = || {
                let cwd = hit.cwd.as_deref()?;
                Some(match search::worktree_holding(&self.all, cwd) {
                    Some((w, _, label)) if w.project == *project => label,
                    Some((_, name, label)) => format!("{name} › {label}"),
                    None => crate::paths::tilde(cwd),
                })
            };
            let place = elsewhere.then(ran).flatten();
            let tip = place.as_ref().filter(|_| only.is_some()).map(|place| {
                SharedString::from(format!("Ran in {place} and mentions this worktree"))
            });
            let hit = hit.clone();
            div()
                .id(SharedString::from(format!("recent-session-{n}")))
                .children(crate::dev_control::maybe_target(|| {
                    format!("recent-session-{n}")
                }))
                .debug_selector(move || format!("recent-session-{n}"))
                .relative()
                .h(super::worktree_log::ROW)
                .px(style::r(10.))
                .flex()
                .items_center()
                .gap(style::r(12.))
                .rounded(style::radius::R6)
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .when_some(tip, |row, tip| {
                    row.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                })
                .child(crate::harness::mark(
                    hit.harness,
                    style::icon::I13,
                    style::faint(),
                    1.,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .ty(style::ty::UI)
                        .text_color(style::text2())
                        .child(SharedString::from(title)),
                )
                .children(place.map(|place| {
                    faint(place)
                        .max_w(style::r(160.))
                        .beside(style::ty::CAPTION.mono(), style::ty::UI)
                }))
                .child(
                    div()
                        .flex_none()
                        .w(style::r(32.))
                        .flex()
                        .justify_end()
                        .child(
                            faint(super::worktree_log::age(hit.last_ms, now))
                                .beside(style::ty::CAPTION, style::ty::UI),
                        ),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.continue_hit(&hit, None, window, cx)
                }))
        });
        let heading = match &only {
            Some(_) => "PAST SESSIONS".to_owned(),
            None => format!("PAST SESSIONS IN {}", group.name.to_uppercase()),
        };
        let place = recent.place();
        let rest = recent.more.then(|| {
            div()
                .id("recent-sessions-all")
                .debug_selector(|| "recent-sessions-all".to_owned())
                .children(crate::dev_control::maybe_target(|| "recent-sessions-all"))
                .relative()
                .h(super::worktree_log::ROW)
                .px(style::r(10.))
                .flex()
                .items_center()
                .rounded(style::radius::R6)
                .cursor_pointer()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .hover(|s| s.bg(style::hover()).text_color(style::text2()))
                .child("Show all")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_history_of(place.clone(), window, cx)
                }))
        });
        Some(
            super::worktree_log::section(heading)
                .debug_selector(|| "recent-sessions".to_owned())
                .child(super::worktree_log::card().children(lines).children(rest)),
        )
    }

    /// Moves `project` a place up the sidebar, or down.
    pub(super) fn step_project(&mut self, project: &ProjectId, down: bool, cx: &mut Context<Self>) {
        let listed = self.listed_projects(cx);
        if let Some(to) = crate::sidebar::folds::step_place(&listed, project, down) {
            self.move_in_sidebar(project.clone(), to, cx);
        }
    }

    /// A dragged project is over where `at` says it would land.
    pub(super) fn project_dragged(&mut self, at: Option<DropAt>, cx: &mut Context<Self>) {
        if self.project_drop.as_ref() != Some(&at) {
            self.project_drop = Some(at);
            cx.notify();
        }
    }

    /// `project` was let go: it lands where the drag was last over, else
    /// at `fallback`, if anywhere.
    pub(super) fn project_dropped(
        &mut self,
        project: ProjectId,
        fallback: Option<DropAt>,
        cx: &mut Context<Self>,
    ) {
        let at = self.project_drop.take().unwrap_or(fallback);
        if let Some(at) = at.filter(|at| project != at.project) {
            self.move_in_sidebar(project, at.place(), cx);
        }
        cx.notify();
    }

    /// `worktree`'s card was let go among its project's: it lands where
    /// the drag was last over, else at `fallback`, and its project keeps
    /// that order.
    pub(super) fn worktree_dropped(
        &mut self,
        worktree: WorktreeRef,
        fallback: Option<WorktreeDropAt>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(at) = (self.worktree_drop.take().unwrap_or(fallback))
            .filter(|at| at.worktree.project == worktree.project)
        else {
            return;
        };
        let Some(group) = self
            .model
            .projects
            .iter()
            .find(|g| g.id == worktree.project)
        else {
            return;
        };
        let mut paths: Vec<(String, bool)> = (group.worktrees.iter())
            .map(|w| (w.path.clone(), w.main))
            .collect();
        let order = self
            .folds
            .worktrees
            .get(&worktree.project)
            .map(Vec::as_slice);
        crate::sidebar::folds::arrange(&mut paths, |(p, main)| (p, *main), order);
        if let Some(order) =
            crate::sidebar::folds::moved(&paths, &worktree.path, &at.worktree.path, at.after)
        {
            self.folds.worktrees.insert(worktree.project, order);
            self.ui_dirty = true;
            self.save_ui_state(cx);
        }
    }

    /// The line of `worktree`'s tab `window` was let go on its card, or
    /// its tab on the strip: the tab moves where the drag was last over,
    /// else to `fallback`.
    pub(super) fn tab_dropped(
        &mut self,
        worktree: WorktreeRef,
        window: WindowId,
        fallback: Option<TabDropAt>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(at) =
            (self.tab_drop.take().unwrap_or(fallback)).filter(|at| at.worktree == worktree)
        else {
            return;
        };
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; the tab can't be moved now.", cx);
        }
        let windows: Vec<WindowId> = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => (view.layouts.get(&worktree))
                .map(|l| l.windows.iter().map(|w| w.id).collect())
                .unwrap_or_default(),
            _ => return,
        };
        if let Some(before) = at.before(&windows, window) {
            let target = workspace::target(&worktree);
            self.layout(
                LayoutAction::MoveTab {
                    target,
                    window,
                    before,
                },
                cx,
            );
        }
    }

    /// Asks chasmd to move `project` in the sidebar's list.
    fn move_in_sidebar(&mut self, project: ProjectId, to: SidebarPlace, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint(
                "chasmd isn't connected; the project can't be moved now.",
                cx,
            );
        }
        self.hub.update(cx, |hub, _| {
            hub.act(Action::MoveSidebarProject { project, to })
        });
    }

    /// Closes `project`; one with no live work has nothing to stop, so it
    /// is only taken out of the sidebar.
    pub(super) fn close_or_remove(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        match self.project_empty(&project, cx) {
            true => self.remove_from_sidebar(project, cx),
            false => self.close_project(project, cx),
        }
    }

    /// Stops listing `project`, which has no live work, and goes to the
    /// project visited before it if it was the one in view.
    pub(super) fn remove_from_sidebar(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return self.hint(
                "chasmd isn't connected; the project can't be removed now.",
                cx,
            );
        }
        if !self.project_empty(&project, cx) {
            return self.hint("Close the project first: it has agents or shells.", cx);
        }
        self.submit_project_close(project, None, cx);
    }

    /// Why a command on the project in view can't run.
    pub(super) fn project_blocked(&self, cmd: Cmd, cx: &App) -> Option<&'static str> {
        let Some(project) = self.current_project() else {
            return Some("No project is in view.");
        };
        if !self.listed_projects(cx).contains(&project) {
            return Some("The sidebar doesn't list the project in view.");
        }
        match cmd {
            Cmd::StepProject { .. } if self.focus_model(cx).focused => {
                Some("Show all projects to reorder them.")
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::tests::{acted, id, last_acted};
    use super::super::worktree_tests::{Start, check_form, created, facts, sent, shown};
    use super::*;
    use crate::sidebar::model::tests::{project, worktree};

    /// The draft of the chat that asking for an icon of a project of
    /// `kind` opens.
    fn asked_for_icon(cx: &mut TestAppContext, kind: ProjectKind) -> String {
        let (shell, cx) = shown(cx, Start::Placed);
        let mut row = project("p", "Repo", "/repo");
        if let Row::Project(p) = &mut row {
            p.kind = kind;
        }
        let rows = [row, worktree("p", "/repo", Some("main"), true)];
        shell.update(cx, |shell, cx| {
            shell.model = Rc::new(SidebarModel::build(&rows));
            shell.ask_for_icon(ProjectId("p".into()), cx);
        });
        cx.run_until_parked();
        let launch = sent(cx, Start::Placed);
        let (_, place) = last_acted(cx, |a| matches!(a, Action::Layout(_))).unwrap();
        assert!(
            matches!(&place, Action::Layout(LayoutAction::Place { target, .. })
                if target.worktree.path == "/repo"),
            "{place:?}"
        );
        created(cx, Start::Placed, launch);
        facts(cx);
        check_form(&shell, cx, 2, false);
        assert!(!starts(cx));
        shell.read_with(cx, |shell, _| assert!(shell.pending_prefills.is_empty()));
        cx.update(|_, cx| {
            let actions = crate::actions::Actions::global(cx);
            (actions.read(cx).draft(id(2))).map_or(String::new(), |d| d.text().to_owned())
        })
    }

    /// Whether a prompt was sent or a worktree made.
    fn starts(cx: &mut VisualTestContext) -> bool {
        (acted(cx).iter())
            .any(|(_, a)| matches!(a, Action::Send { .. } | Action::CreateWorktree { .. }))
    }

    #[gpui::test]
    fn asking_for_an_icon_fills_in_a_chat_in_the_main_checkout(cx: &mut TestAppContext) {
        assert_eq!(
            asked_for_icon(cx, ProjectKind::Git),
            "Give this project an icon in Chasm's sidebar. Use a fitting image from the repository, or make one."
        );
    }

    #[gpui::test]
    fn asking_for_homes_icon_looks_for_no_image(cx: &mut TestAppContext) {
        assert_eq!(
            asked_for_icon(cx, ProjectKind::Home),
            "Make an icon for Home in Chasm's sidebar."
        );
    }

    /// The prompt waits in a chat where the user is, for them to say what
    /// the item shows.
    #[gpui::test]
    fn asking_for_a_status_item_fills_in_a_chat_and_sends_nothing(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, Start::Placed);
        shell.update(cx, |shell, cx| shell.ask_for_status_item(cx));
        cx.run_until_parked();
        let launch = sent(cx, Start::Placed);
        created(cx, Start::Placed, launch);
        facts(cx);
        check_form(&shell, cx, 2, false);
        assert!(!starts(cx));
        let draft = cx.update(|_, cx| {
            let actions = crate::actions::Actions::global(cx);
            (actions.read(cx).draft(id(2))).map_or(String::new(), |d| d.text().to_owned())
        });
        assert_eq!(draft, STATUS_ITEM_PROMPT);
    }

    #[gpui::test]
    fn with_nothing_shown_a_status_item_is_asked_for_in_an_open_project(cx: &mut TestAppContext) {
        let (shell, cx) = shown(cx, Start::Placed);
        shell.update(cx, |shell, cx| {
            shell.worktree = None;
            shell.ask_for_status_item(cx);
            assert!(shell.hint.is_none());
        });
        cx.run_until_parked();
        sent(cx, Start::Placed);
    }
}
