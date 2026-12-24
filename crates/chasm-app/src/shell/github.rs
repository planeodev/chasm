//! The popover of a project's open issues and pull requests, beside the
//! sidebar: what is new since the user last looked, then the rest. Closing
//! it marks what it listed as seen.

use std::cell::Cell;
use std::rc::Rc;

use chasm_model::Harness;
use chasm_model::config::{GithubAction, GithubLevel};
use chasm_protocol::{
    Action, FetchBody, FetchError, FetchId, FetchReq, GithubItem, Involves, PrState, ProjectGithub,
    ProjectId, SeenItem, WorktreeRef,
};
use chasm_ui::fade::Hover;
use chasm_ui::float::Floats as _;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle, SharedString, Stateful, Window,
    anchored, canvas, deferred, div, point, prelude::*, px,
};

use super::Shell;
use crate::chat::launch::{Issue, Prefill, Pull};
use crate::fmt::plural;
use crate::icons::{Icon, icon};
use crate::resources::view as res;
use crate::sidebar;
use crate::sidebar::menu::{self, MenuTarget, github_action_label, github_level_label};
use crate::sidebar::model::{ProjectGroup, WorktreeGroup};
use crate::style::{self, Typed as _};
use crate::workspace::AgentIntent;

/// An element's bounds in the window, once drawn.
type Placed = Rc<Cell<Option<Bounds<Pixels>>>>;

const WIDTH: f32 = 376.;
/// The height its rows scroll past.
const ROWS_HEIGHT: f32 = 392.;
const BUTTON: f32 = 20.;
/// The column of ages, as wide as those up to `999d`, so the numbers
/// before them line up.
const AGE: f32 = 32.;

/// The open popover.
pub(super) struct Open {
    project: ProjectId,
    /// The press that opened it, which it opens at the height of.
    at: Point<Pixels>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// Where the control that sets the level was last drawn.
    level: Placed,
    /// The fetch on its way.
    req: Option<FetchId>,
    /// As fetched, so rows don't move under the pointer, except that one
    /// seen since is no longer `new`.
    items: Vec<GithubItem>,
    /// How many of the first `items` were new when fetched.
    fresh: usize,
    /// New items listed before another level's took their place.
    replaced: Vec<SeenItem>,
    /// Why the items couldn't be had.
    error: Option<String>,
    /// The project's summary at the last fetch or change since.
    summary: Option<ProjectGithub>,
}

impl Open {
    pub(super) fn project(&self) -> &ProjectId {
        &self.project
    }
}

/// What a press that closes the popover is noted under, so its click on
/// the project's counts doesn't open it again.
fn owner(project: &ProjectId) -> (&'static str, &ProjectId) {
    ("github", project)
}

fn seen_item(item: &GithubItem) -> SeenItem {
    SeenItem {
        number: item.number,
        involved: item.involves.is_some(),
    }
}

/// What a row offers when the config names no actions.
fn default_action(pr: bool) -> GithubAction {
    let (name, prompt) = match pr {
        true => ("Review", "Review {url}"),
        false => ("Look into", "Look into {url}"),
    };
    GithubAction {
        name: name.into(),
        prompt: prompt.into(),
        main: false,
        send: false,
        harness: None,
        model: None,
        effort: None,
    }
}

/// What a chat started by `action` on `item` is filled in with. Titles are
/// other people's text, so the prompt never has them.
fn prefill(item: &GithubItem, action: &GithubAction) -> Prefill {
    // The config checks a preset's model and effort as Claude's when it
    // names no harness.
    let chosen = action.model.is_some() || action.effort.is_some();
    Prefill {
        harness: (action.harness).or(chosen.then_some(Harness::Claude)),
        model: action.model.clone(),
        effort: action.effort.clone(),
        prompt: action.prompt_for(&item.url, item.number),
        worktree: !action.main,
        issue: (!item.pr).then(|| Issue {
            number: item.number,
            title: item.title.clone(),
        }),
        pull: (item.pr && !action.main).then(|| Pull {
            url: item.url.clone(),
            number: item.number,
            title: item.title.clone(),
        }),
        send: action.send,
    }
}

/// The worktree of `group` that `item` is in: the one that has the pull
/// request checked out, or was made for the issue.
fn worktree_of<'a>(group: &'a ProjectGroup, item: &GithubItem) -> Option<&'a WorktreeGroup> {
    group.worktrees.iter().find(|w| match item.pr {
        false => w.issue.as_ref().is_some_and(|i| i.number == item.number),
        // By its URL: its base doesn't say the host.
        true => (w.pr.as_ref()).is_some_and(|pr| pr.url.eq_ignore_ascii_case(&item.url)),
    })
}

impl Shell {
    /// Opens the popover of `project` for the press at `at`, or closes it.
    pub(super) fn open_github(
        &mut self,
        project: ProjectId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The press that would open it closed it.
        if chasm_ui::menu::closed_by(&owner(&project), at, cx) {
            return;
        }
        let was = self.github.as_ref().map(|open| open.project.clone());
        self.close_github(cx);
        if was.as_ref() == Some(&project) {
            return;
        }
        self.close_processes(cx);
        self.worktree_hover.update(cx, |h, cx| h.dismiss(false, cx));
        self.peek.update(cx, |p, cx| p.dismiss(false, cx));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.github = Some(Open {
            summary: self.github_of(&project).cloned(),
            project,
            at,
            focus,
            scroll: ScrollHandle::new(),
            level: Placed::default(),
            req: None,
            items: Vec::new(),
            fresh: 0,
            replaced: Vec::new(),
            error: None,
        });
        self.fetch_github(cx);
        cx.notify();
    }

    fn github_of(&self, project: &ProjectId) -> Option<&ProjectGithub> {
        let group = self.model.projects.iter().find(|p| p.id == *project)?;
        group.github.as_ref()
    }

    /// Closes the popover, which marks the items it listed as seen.
    pub(super) fn close_github(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.github.take() else {
            return;
        };
        let mut items = open.replaced;
        items.extend(open.items.iter().filter(|i| i.new).map(seen_item));
        self.act_seen(open.project, items, cx);
        self.focus_selected = true;
        cx.notify();
    }

    /// Gives the keys back to the popover after a menu over it closed, by
    /// a press that may have given them to what was pressed.
    pub(super) fn refocus_github(&mut self) {
        if let Some(open) = &self.github {
            self.refocus = Some(open.focus.clone());
        }
    }

    fn act_seen(&self, project: ProjectId, items: Vec<SeenItem>, cx: &mut Context<Self>) {
        if !items.is_empty() {
            let action = Action::MarkGithubSeen { project, items };
            self.hub.update(cx, |hub, _| hub.act(action));
        }
    }

    /// Marks one listed item as seen, leaving its row in place.
    pub(super) fn see_github(&mut self, number: u64, cx: &mut Context<Self>) {
        let Some(open) = &mut self.github else {
            return;
        };
        let Some(item) = (open.items.iter_mut()).find(|i| i.number == number && i.new) else {
            return;
        };
        item.new = false;
        let (project, seen) = (open.project.clone(), seen_item(item));
        self.act_seen(project, vec![seen], cx);
        cx.notify();
    }

    /// Closes the popover to show something else, which takes the keys.
    pub(super) fn leave_github(&mut self, cx: &mut Context<Self>) {
        self.close_github(cx);
        self.refocus = None;
    }

    fn github_item(&self, number: u64) -> Option<&GithubItem> {
        (self.github.as_ref()?.items.iter()).find(|i| i.number == number)
    }

    /// The configured actions for a pull request, or an issue, the row's
    /// button's first.
    fn github_actions(&self, pr: bool, cx: &App) -> Vec<GithubAction> {
        let actions = self.app_config(cx).map(|c| match pr {
            true => c.github_pr_actions,
            false => c.github_issue_actions,
        });
        actions
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| vec![default_action(pr)])
    }

    /// The menu of a listed item.
    pub(super) fn github_item_menu(
        &self,
        project: &ProjectId,
        number: u64,
        cx: &App,
    ) -> Option<Vec<chasm_ui::menu::MenuItem<menu::Pick>>> {
        let group = self.model.projects.iter().find(|p| p.id == *project)?;
        self.github
            .as_ref()
            .filter(|open| open.project == *project)?;
        let item = self.github_item(number)?;
        let worktree = worktree_of(group, item).map(|w| {
            let at = WorktreeRef {
                project: project.clone(),
                path: w.path.clone(),
            };
            (at, w.label.as_str())
        });
        let can_act = self.hub.read(cx).state().can_act();
        let actions = self.github_actions(item.pr, cx);
        Some(menu::github_item_menu(item, worktree, actions, can_act))
    }

    /// Opens a listed item on GitHub, which sees it.
    pub(super) fn open_github_item(&mut self, number: u64, cx: &mut Context<Self>) {
        let Some(url) = self.github_item(number).map(|i| i.url.clone()) else {
            return;
        };
        self.see_github(number, cx);
        crate::dev_control::open_url(&url, cx);
    }

    /// Starts an agent on a listed item, closing the popover, which sees
    /// it: a blank one in the project's main checkout, whose chat `action`
    /// fills in once it shows.
    pub(super) fn start_on_github_item(
        &mut self,
        number: u64,
        action: &GithubAction,
        cx: &mut Context<Self>,
    ) {
        let (Some(open), Some(item)) = (&self.github, self.github_item(number)) else {
            return;
        };
        if !self.hub.read(cx).state().can_act() {
            return self.hint("chasmd isn't connected; no agent can start now.", cx);
        }
        let Some(main) = self.main_worktree(&open.project) else {
            return self.hint("The project has no main checkout to start an agent in.", cx);
        };
        let intent = AgentIntent::Prefill(Rc::new(prefill(item, action)));
        self.leave_github(cx);
        self.place_agent_with_intent(main, intent, cx);
    }

    fn fetch_github(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.github else {
            return;
        };
        let what = FetchReq::GithubInbox {
            project: open.project.clone(),
        };
        let this = cx.weak_entity();
        open.req = Some(self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, this, Self::github_fetched)
        }));
    }

    fn github_fetched(
        &mut self,
        req: FetchId,
        body: Result<FetchBody, FetchError>,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.github.as_mut().filter(|o| o.req == Some(req)) else {
            return;
        };
        open.req = None;
        open.error = None;
        match body {
            Ok(FetchBody::GithubInbox { mut items }) => {
                items.sort_by_key(|i| !i.new);
                open.fresh = items.iter().filter(|i| i.new).count();
                let before = std::mem::replace(&mut open.items, items);
                (open.replaced).extend(before.iter().filter(|i| i.new).map(seen_item));
                let items = &open.items;
                (open.replaced).retain(|s| items.iter().all(|i| i.number != s.number));
            }
            Ok(_) => open.error = Some("chasmd answered something else".into()),
            Err(e) => open.error = Some(crate::sheet::fetch_error(&e)),
        }
        cx.notify();
    }

    /// Closes the popover when its project or the sidebar goes or an
    /// overlay opens, and lists its items again once a changed level or an
    /// empty list may have others to show. Items of a repository that is no
    /// longer the project's aren't marked: their numbers would be taken for
    /// the new one's.
    pub(super) fn reconcile_github(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.github else { return };
        let now = self.github_of(&open.project).cloned();
        let url = |g: &Option<ProjectGithub>| g.as_ref().map(|g| g.url.clone());
        if url(&open.summary) != url(&now) {
            if let Some(open) = &mut self.github {
                open.items.clear();
                open.replaced.clear();
            }
            return self.close_github(cx);
        }
        if now.is_none() || self.sidebar_hidden || self.overlays_panes() {
            return self.close_github(cx);
        }
        if open.summary == now {
            return;
        }
        let level = |g: &Option<ProjectGithub>| g.as_ref().map(|g| (g.choice, g.level));
        let again = open.items.is_empty() || level(&open.summary) != level(&now);
        if let Some(open) = &mut self.github {
            open.summary = now;
        }
        if again {
            self.fetch_github(cx);
        }
    }

    /// The popover, beside the sidebar.
    pub(super) fn github_popover(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.github.as_ref()?;
        let group = (self.model.projects.iter()).find(|p| p.id == open.project)?;
        let github = group.github.as_ref()?;
        let actions = [false, true].map(|pr| self.github_actions(pr, cx));
        let rem = window.rem_size();
        let content = crate::titlebar::content_bounds(window);
        let me = cx.entity().downgrade();
        let outside = move |e: &MouseDownEvent, _: &mut Window, cx: &mut App| {
            let _ = me.update(cx, |this, cx| {
                // The press is the menu's, which closes alone.
                if this.menu.is_some() {
                    return;
                }
                if let Some(open) = &this.github {
                    chasm_ui::menu::note_press_closed(&owner(&open.project), e, cx);
                }
                this.close_github(cx);
            });
        };
        let panel = res::frame(WIDTH)
            .id("github-popover")
            .debug_selector(|| "github-popover".into())
            .children(crate::dev_control::maybe_target(|| "github-popover"))
            .track_focus(&open.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_github(cx);
                }
            }))
            .on_mouse_down_out(outside)
            .max_h(content.size.height - px(16.))
            .max_w(content.size.width - px(16.))
            .p(style::r(4.))
            .gap(px(0.))
            .occlude()
            .floats()
            .child(github_head(group, github, &open.level, cx))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_shrink(1.)
                    .child(
                        div()
                            .id("github-rows")
                            .min_h_0()
                            .max_h(style::r(ROWS_HEIGHT))
                            .overflow_y_scroll()
                            .track_scroll(&open.scroll)
                            .children(sections(open, group, github, &actions, cx)),
                    )
                    .child(
                        chasm_ui::scroll_edges::scroll_edges("github-edges", &open.scroll)
                            .vertical(),
                    ),
            )
            .children(footer(github));
        // Its head lines up with the heading pressed.
        let at = point(
            content.left() + style::r(self.sidebar_width + 8.).to_pixels(rem),
            open.at.y - style::r(19.).to_pixels(rem),
        );
        Some(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// The project's name and the control that sets its level.
fn github_head(
    group: &ProjectGroup,
    github: &ProjectGithub,
    placed: &Placed,
    cx: &mut Context<Shell>,
) -> Div {
    let level = github.level.or(github.choice);
    let label = level.map_or("Use default", |l| github_level_label(l).0);
    let target = MenuTarget::GithubLevel(group.id.clone());
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(8.))
        .h(style::r(28.))
        .px(style::r(8.))
        .ty(style::ty::CAPTION)
        .child(
            cut(group.name.clone())
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style::text2()),
        )
        .child(
            link("github-level", label.into(), Icon::ChevronDown)
                .tooltip_beside(|_, cx| {
                    crate::tooltip::text("Choose what counts as new in this project", cx)
                })
                .child(
                    canvas(
                        {
                            let placed = placed.clone();
                            move |bounds, _, _| placed.set(Some(bounds))
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .on_click({
                    let placed = placed.clone();
                    cx.listener(move |this, e: &ClickEvent, _, cx| {
                        let press = chasm_ui::menu::press_position(e);
                        // The press that would open it closed it.
                        if chasm_ui::menu::closed_by(&target, press, cx) {
                            return;
                        }
                        // Under the control, which stays in view.
                        let at = placed.get().map_or(press, |b| b.bottom_left());
                        this.open_menu_at(target.clone(), at + point(px(0.), px(3.)), cx);
                    })
                }),
        )
}

/// The rows under their labels, or why there are none. `actions` are an
/// issue's, then a pull request's.
fn sections(
    open: &Open,
    group: &ProjectGroup,
    github: &ProjectGithub,
    actions: &[Vec<GithubAction>; 2],
    cx: &mut Context<Shell>,
) -> Vec<AnyElement> {
    if let Some(error) = &open.error {
        let text = format!("Couldn't list issues and pull requests: {error}");
        return vec![label(text).into_any_element()];
    }
    if open.items.is_empty() {
        let text = match github.level {
            _ if open.req.is_some() => {
                let line = label("Loading…");
                return vec![
                    chasm_ui::fade::after_loading_delay("github-loading", line).into_any_element(),
                ];
            }
            Some(GithubLevel::Off) => "Not checked",
            Some(GithubLevel::ForMe) => "Nothing open involves you",
            _ => "Nothing open",
        };
        return vec![label(text).into_any_element()];
    }
    let now = sidebar::now_ms();
    let (fresh, rest) = open.items.split_at(open.fresh.min(open.items.len()));
    let rest_label = match fresh.is_empty() {
        true => "Open, nothing new",
        false => "Also open",
    };
    let mut out = Vec::new();
    for (text, items) in [("New", fresh), (rest_label, rest)] {
        if !items.is_empty() {
            out.push(label(text).into_any_element());
        }
        for item in items {
            let worktree = worktree_of(group, item);
            let actions = &actions[usize::from(item.pr)];
            out.push(row(group, item, worktree, actions, now, cx).into_any_element());
        }
    }
    out
}

/// An issue or pull request. A click opens it on GitHub, or goes to the
/// worktree it is in. Its button runs the first of `actions`, and its
/// menu lists them all.
fn row(
    group: &ProjectGroup,
    item: &GithubItem,
    worktree: Option<&WorktreeGroup>,
    actions: &[GithubAction],
    now_ms: i64,
    cx: &mut Context<Shell>,
) -> Stateful<Div> {
    let number = item.number;
    let (glyph, color, kind) = match (item.pr, item.draft) {
        (false, _) => (Icon::Issue, style::faint(), "Issue"),
        (true, draft) => {
            let (state, kind) = match draft {
                true => (PrState::Draft, "Draft pull request"),
                false => (PrState::Open, "Pull request"),
            };
            let color = sidebar::pr_state_color(state, item.checks);
            (Icon::Pr, color, kind)
        }
    };
    let tip = {
        let by = match item.author.as_str() {
            "" => String::new(),
            author => format!(" by {author}"),
        };
        SharedString::from(format!("{kind} #{number}{by}: {}", item.title))
    };
    let involves = item.involves.map(|i| match i {
        Involves::Review => ("review", style::wait()),
        Involves::Assigned => ("assigned", style::faint()),
        Involves::Mentioned => ("mentioned", style::faint()),
    });
    let hover = SharedString::from(format!("github-item-{number}"));
    let mut buttons = Vec::new();
    if worktree.is_some() {
        buttons.push(
            button("github-open", number, Icon::ArrowUpRight, "Open on GitHub").on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_github_item(number, cx);
                }),
            ),
        );
    } else if let Some(action) = actions.first() {
        let more = match actions.len() {
            1 => "",
            _ => " (right-click the row for more)",
        };
        let tip = format!("{}{more}", github_action_label(action));
        let action = action.clone();
        buttons.push(
            button("github-start", number, Icon::Agent, tip).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.start_on_github_item(number, &action, cx);
                },
            )),
        );
    }
    if item.new {
        buttons.push(
            button("github-seen", number, Icon::Check, "Mark as seen").on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.see_github(number, cx);
                },
            )),
        );
    }
    let acts = !buttons.is_empty();
    // The number and age give way to the buttons, which take no other
    // room: the title keeps its width.
    let end = div()
        .relative()
        .flex_none()
        .min_w(style::r(if worktree.is_some() && !item.new {
            BUTTON
        } else {
            2. * BUTTON
        }))
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(style::r(7.))
                .when(acts, |d| d.group_hover(hover.clone(), |s| s.invisible()))
                .child(
                    div()
                        .child(SharedString::from(format!("#{number}")))
                        .beside(style::ty::CAPTION.mono(), style::ty::UI),
                )
                .when(worktree.is_none(), |d| {
                    d.child(
                        div().min_w(style::r(AGE)).flex().justify_end().child(
                            div()
                                .child(SharedString::from(sidebar::ago(item.created_ms, now_ms)))
                                .beside(style::ty::CAPTION, style::ty::UI),
                        ),
                    )
                }),
        )
        .when(acts, |d| {
            let buttons = div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .flex()
                .items_center()
                .children(buttons);
            d.child(Hover::revealed(buttons, &hover))
        });
    let tail = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(7.))
        .text_color(style::faint())
        .children(involves.map(|(text, color)| {
            div()
                .text_color(color)
                .child(text)
                .beside(style::ty::CAPTION, style::ty::UI)
        }))
        .children(worktree.map(|w| {
            div()
                .debug_selector(move || format!("github-worktree-{number}"))
                .max_w(style::r(112.))
                .flex()
                .items_center()
                .gap(style::r(4.))
                .text_color(style::text2())
                .child(icon(Icon::Branch, style::icon::I11).text_color(style::muted()))
                .child(cut(w.label.clone()).beside(style::ty::CAPTION.mono(), style::ty::UI))
        }))
        .children(item.checks.map(sidebar::checks_mark))
        .child(end);
    let goes_to = worktree.map(|w| WorktreeRef {
        project: group.id.clone(),
        path: w.path.clone(),
    });
    let target_menu = MenuTarget::GithubItem(group.id.clone(), number);
    let name = SharedString::from(format!("github-row-{number}"));
    let target = name.clone();
    div()
        .id(name.clone())
        .debug_selector(move || name.to_string())
        .children(crate::dev_control::maybe_target(|| target))
        .group(hover.clone())
        .child(Hover::probe(hover))
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(7.))
        .h(style::r(26.))
        .pl(style::r(6.))
        .pr(style::r(8.))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .ty(style::ty::UI)
        .map(|d| match item.new {
            true => d.text_color(style::strong()).hover(|s| s.bg(style::sel())),
            false => d
                .text_color(style::muted())
                .hover(|s| s.bg(style::sel()).text_color(style::text())),
        })
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(worktree) = &goes_to {
                this.close_github(cx);
                return this.select_worktree(worktree.clone(), cx);
            }
            this.open_github_item(number, cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_menu_at(target_menu.clone(), e.position, cx);
            }),
        )
        .child(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .when(item.new, |d| d.bg(style::accent())),
        )
        .child(icon(glyph, style::icon::I13).text_color(color))
        .child(cut(item.title.clone()).flex_1())
        .child(tail)
}

/// Links to the repository's lists, with how many it has open.
fn footer(github: &ProjectGithub) -> Option<Div> {
    let part = |id: &'static str, n: u32, one: &str, many: &str, path: &str| {
        let url = format!("{}/{path}", github.url.trim_end_matches('/'));
        (n > 0).then(|| {
            link(id, plural(n as usize, one, many).into(), Icon::ArrowUpRight).on_click(
                move |_: &ClickEvent, _, cx| {
                    crate::dev_control::open_url(&url, cx);
                },
            )
        })
    };
    let links: Vec<_> = [
        part(
            "github-issues",
            github.open_issues,
            "issue",
            "issues",
            "issues",
        ),
        part(
            "github-pulls",
            github.open_prs,
            "pull request",
            "pull requests",
            "pulls",
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!links.is_empty()).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(14.))
            .h(style::r(28.))
            .mt(style::r(4.))
            .px(style::r(8.))
            .border_t_1()
            .border_color(style::border())
            .children(links)
    })
}

/// Text cut short with an ellipsis.
fn cut(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text.into())
}

fn label(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .min_h(style::r(24.))
        .px(style::r(8.))
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(text.into())
}

/// A quiet text button with a small glyph after its text.
fn link(id: &'static str, text: SharedString, glyph: Icon) -> Stateful<Div> {
    let size = match glyph {
        Icon::ChevronDown => style::icon::I9,
        _ => style::icon::I10,
    };
    div()
        .id(id)
        .debug_selector(move || id.into())
        .relative()
        .children(crate::dev_control::maybe_target(|| id))
        .group(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(4.))
        .cursor_pointer()
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .hover(|s| s.text_color(style::text()))
        .child(text)
        .child(
            icon(glyph, size)
                .text_color(style::muted())
                .group_hover(id, |s| s.text_color(style::text())),
        )
}

/// A row's button, over its number and age.
fn button(
    id: &'static str,
    number: u64,
    glyph: Icon,
    tip: impl Into<SharedString>,
) -> Stateful<Div> {
    let tip = tip.into();
    let name = SharedString::from(format!("{id}-{number}"));
    let target = name.clone();
    div()
        .id(name.clone())
        .debug_selector(move || name.to_string())
        .relative()
        .children(crate::dev_control::maybe_target(|| target))
        .flex_none()
        .size(style::r(BUTTON))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .hover(|s| s.bg(style::stripe()))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .child(icon(glyph, style::icon::I12).text_color(style::muted()))
}

#[cfg(test)]
mod tests {
    use chasm_model::ActionId;
    use chasm_protocol::layout::{LayoutAction, PlaceResource};
    use chasm_protocol::{ActResult, Checks, PrBase, PullRequest, Rejection, Row};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::{mount, rows};
    use super::super::tests::{ack, acted, id, last_acted};
    use super::super::worktree_tests::{Start, check_form, created, facts, sent, shown};
    use super::*;
    use crate::sidebar::{SidebarEvent, SidebarModel};
    use crate::sync::SyncHub;

    fn summary(new_issues: u32, new_prs: u32, level: GithubLevel) -> ProjectGithub {
        ProjectGithub {
            url: "https://github.com/acme/app".into(),
            choice: None,
            level: Some(level),
            new_issues,
            new_prs,
            open_issues: 121,
            open_prs: 14,
        }
    }

    fn item(number: u64, new: bool, involves: Option<Involves>) -> GithubItem {
        GithubItem {
            pr: false,
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
            title: format!("Item {number} with a title longer than its row has room to show"),
            author: "mira".into(),
            created_ms: 0,
            draft: false,
            checks: None,
            involves,
            new,
        }
    }

    /// Lists the project of [`rows`], named `name`, with `github`.
    fn list(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        name: &str,
        github: Option<ProjectGithub>,
    ) {
        let mut rows = rows(6, 1);
        let Some(Row::Project(project)) = rows.first_mut() else {
            unreachable!()
        };
        project.github = github;
        project.name = name.into();
        shell.update(cx, |shell, cx| {
            shell.model = Rc::new(SidebarModel::build_placed(rows.iter()));
            shell.loaded = true;
            shell.sidebar_rev += 1;
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn mount_with(
        cx: &mut TestAppContext,
        github: ProjectGithub,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| chasm_ui::menu::init(cx));
        list(&shell, cx, "acme", Some(github));
        (shell, cx)
    }

    #[track_caller]
    fn bounds(cx: &mut VisualTestContext, name: &'static str) -> Bounds<Pixels> {
        cx.debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} isn't drawn"))
    }

    #[track_caller]
    fn click(cx: &mut VisualTestContext, name: &'static str) {
        let at = bounds(cx, name).center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    fn fetches(cx: &mut VisualTestContext) -> Vec<FetchId> {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter(|(_, what)| matches!(what, FetchReq::GithubInbox { .. }))
                .map(|(id, _)| *id)
                .collect()
        })
    }

    fn answer(cx: &mut VisualTestContext, req: FetchId, items: Vec<GithubItem>) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            hub.answer(req, Ok(FetchBody::GithubInbox { items }), cx)
        });
        cx.run_until_parked();
    }

    /// The items each `MarkGithubSeen` sent, in order.
    fn marked(cx: &mut VisualTestContext) -> Vec<Vec<(u64, bool)>> {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(_, action)| match action {
                    Action::MarkGithubSeen { items, .. } => {
                        Some(items.iter().map(|i| (i.number, i.involved)).collect())
                    }
                    _ => None,
                })
                .collect()
        })
    }

    fn is_open(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |shell, _| shell.github.is_some())
    }

    #[gpui::test]
    fn closing_marks_only_the_new_items_listed(cx: &mut TestAppContext) {
        let (shell, cx) = mount_with(cx, summary(2, 0, GithubLevel::Everything));
        click(cx, "github-p");
        assert!(is_open(&shell, cx));
        let popover = bounds(cx, "github-popover");
        let counts = bounds(cx, "github-p");
        assert!(popover.left() > counts.right(), "beside the sidebar");

        let req = *fetches(cx).last().unwrap();
        let new = [
            item(9, true, None),
            item(8, true, Some(Involves::Mentioned)),
        ];
        let items = new.into_iter().chain([item(7, false, None)]).collect();
        answer(cx, req, items);
        assert_eq!(marked(cx), Vec::<Vec<_>>::new());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!is_open(&shell, cx));
        assert_eq!(marked(cx), [vec![(9, false), (8, true)]]);
    }

    #[gpui::test]
    fn the_press_on_the_counts_and_one_outside_close_it(cx: &mut TestAppContext) {
        let (shell, cx) = mount_with(cx, summary(1, 0, GithubLevel::Everything));
        click(cx, "github-p");
        assert!(is_open(&shell, cx));
        click(cx, "github-p");
        assert!(!is_open(&shell, cx), "the same press opened it again");
        click(cx, "github-p");
        assert!(is_open(&shell, cx));
        let popover = bounds(cx, "github-popover");
        let outside = popover.bottom_right() + point(px(20.), px(20.));
        cx.simulate_click(outside, Modifiers::none());
        cx.run_until_parked();
        assert!(!is_open(&shell, cx));
    }

    #[gpui::test]
    fn an_answer_after_closing_does_nothing(cx: &mut TestAppContext) {
        let (shell, cx) = mount_with(cx, summary(1, 0, GithubLevel::Everything));
        click(cx, "github-p");
        let late = *fetches(cx).last().unwrap();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        answer(cx, late, vec![item(9, true, None)]);
        assert!(!is_open(&shell, cx));

        // Nor does it fill the popover opened since.
        click(cx, "github-p");
        shell.update(cx, |shell, cx| {
            let body = FetchBody::GithubInbox {
                items: vec![item(9, true, None)],
            };
            shell.github_fetched(late, Ok(body), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("github-row-9").is_none());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(marked(cx), Vec::<Vec<_>>::new());
    }

    #[gpui::test]
    fn the_tick_marks_one_item_and_keeps_its_row_in_place(cx: &mut TestAppContext) {
        let (_, cx) = mount_with(cx, summary(2, 0, GithubLevel::Everything));
        click(cx, "github-p");
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, vec![item(9, true, None), item(8, true, None)]);
        let before = bounds(cx, "github-row-9");
        cx.simulate_mouse_move(before.center(), None, Modifiers::none());
        cx.run_until_parked();
        click(cx, "github-seen-9");
        assert_eq!(marked(cx), [vec![(9, false)]]);
        assert_eq!(bounds(cx, "github-row-9"), before);
        assert!(cx.debug_bounds("github-seen-9").is_none());

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(marked(cx), [vec![(9, false)], vec![(8, false)]]);
    }

    #[gpui::test]
    fn the_level_s_menu_keeps_it_open_and_a_new_level_lists_again(cx: &mut TestAppContext) {
        let (shell, cx) = mount_with(cx, summary(1, 0, GithubLevel::Everything));
        click(cx, "github-p");
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, vec![item(9, true, None)]);

        click(cx, "github-level");
        assert!(shell.read_with(cx, |shell, _| shell.menu.is_some()));
        // The press on the control that opened it closes it again.
        click(cx, "github-level");
        assert!(shell.read_with(cx, |shell, _| shell.menu.is_none()));
        click(cx, "github-level");
        let control = bounds(cx, "github-level");
        let menu_at = shell.read_with(cx, |shell, _| shell.menu.as_ref().unwrap().at);
        assert!(menu_at.y > control.bottom(), "the menu covers its control");
        // A press outside both closes the menu alone.
        let outside = bounds(cx, "github-popover").bottom_right() + point(px(200.), px(200.));
        cx.simulate_click(outside, Modifiers::none());
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.menu.is_none()));
        assert!(is_open(&shell, cx));

        // Counts alone leave the rows where they are.
        list(
            &shell,
            cx,
            "acme",
            Some(summary(2, 0, GithubLevel::Everything)),
        );
        assert_eq!(fetches(cx).len(), 1);
        list(&shell, cx, "acme", Some(summary(0, 0, GithubLevel::ForMe)));
        assert_eq!(fetches(cx).len(), 2);
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, Vec::new());
        assert!(cx.debug_bounds("github-row-9").is_none());

        // The menu gave the keys back.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!is_open(&shell, cx));
    }

    #[gpui::test]
    fn it_closes_with_its_project_s_repository(cx: &mut TestAppContext) {
        let (shell, cx) = mount_with(cx, summary(1, 0, GithubLevel::Everything));
        click(cx, "github-p");
        assert!(is_open(&shell, cx));
        list(&shell, cx, "acme", None);
        assert!(!is_open(&shell, cx));
        assert!(cx.debug_bounds("github-p").is_none());
    }

    #[gpui::test]
    fn another_repository_drops_it_and_marks_nothing(cx: &mut TestAppContext) {
        let (shell, cx) = mount_with(cx, summary(1, 0, GithubLevel::Everything));
        click(cx, "github-p");
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, vec![item(9, true, None)]);
        let moved = ProjectGithub {
            url: "https://github.com/acme/other".into(),
            ..summary(1, 0, GithubLevel::Everything)
        };
        list(&shell, cx, "acme", Some(moved));
        assert!(!is_open(&shell, cx));
        assert_eq!(marked(cx), Vec::<Vec<_>>::new());
    }

    /// chasmd says nothing of GitHub as it starts, or while `gh` can't
    /// answer.
    #[gpui::test]
    fn a_summary_that_goes_and_comes_back_marks_nothing(cx: &mut TestAppContext) {
        let github = || Some(summary(1, 0, GithubLevel::Everything));
        let (shell, cx) = mount_with(cx, github().unwrap());
        click(cx, "github-p");
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, vec![item(9, true, None)]);
        list(&shell, cx, "acme", None);
        list(&shell, cx, "acme", github());
        assert!(!is_open(&shell, cx));
        assert_eq!(marked(cx), Vec::<Vec<_>>::new());

        click(cx, "github-p");
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, vec![item(9, true, None)]);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(marked(cx), [vec![(9, false)]]);
    }

    #[gpui::test]
    fn closing_marks_what_a_level_before_listed(cx: &mut TestAppContext) {
        let (shell, cx) = mount_with(cx, summary(3, 0, GithubLevel::Everything));
        click(cx, "github-p");
        let req = *fetches(cx).last().unwrap();
        let mine = || item(8, true, Some(Involves::Assigned));
        let listed = vec![item(9, true, None), mine(), item(7, false, None)];
        answer(cx, req, listed);
        list(&shell, cx, "acme", Some(summary(1, 0, GithubLevel::ForMe)));
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, vec![mine()]);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(marked(cx), [vec![(9, false), (8, true)]]);
    }

    #[gpui::test]
    fn a_new_item_in_a_worktree_has_room_for_both_buttons(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let mut rows = rows(6, 1);
        for row in &mut rows {
            match row {
                Row::Project(p) => p.github = Some(summary(1, 0, GithubLevel::Everything)),
                Row::Worktree(w) if !w.main => w.issue = Some(7),
                _ => {}
            }
        }
        shell.update(cx, |shell, cx| {
            shell.model = Rc::new(SidebarModel::build_placed(rows.iter()));
            shell.loaded = true;
            shell.sidebar_rev += 1;
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "github-p");
        let req = *fetches(cx).last().unwrap();
        answer(cx, req, vec![item(7, true, None)]);
        let row = bounds(cx, "github-row-7").center();
        cx.simulate_mouse_move(row, None, Modifiers::none());
        cx.run_until_parked();
        let worktree = bounds(cx, "github-worktree-7");
        let open = bounds(cx, "github-open-7");
        assert!(bounds(cx, "github-seen-7").left() >= open.right());
        assert!(open.left() >= worktree.right(), "{open:?} {worktree:?}");
    }

    #[gpui::test]
    fn counts_fit_the_heading_and_totals_dont_shift_it(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let long = "a-project-with-a-name-much-longer-than-its-heading";
        let fold = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.update(cx, |shell, cx| {
                shell.sidebar_event(SidebarEvent::ToggleFold(ProjectId("p".into())), cx)
            });
            cx.run_until_parked();
        };
        list(
            &shell,
            cx,
            long,
            Some(summary(120, 120, GithubLevel::Everything)),
        );
        fold(&shell, cx);
        // Large text in a small window narrows the sidebar the most.
        for (zoom, size) in [(1., 1100.), (20. / 13., 700.)] {
            cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
            cx.simulate_resize(gpui::size(px(size), px(700.)));
            shell.update(cx, |shell, cx| {
                shell.sidebar_rev += 1;
                cx.notify();
            });
            cx.run_until_parked();
            let width = shell.read_with(cx, |shell, _| shell.sidebar_width) * zoom;
            let counts = bounds(cx, "github-p");
            assert!(counts.right() < px(width), "{counts:?} in {width}");
            if let Some(summary) = cx.debug_bounds("summary-p") {
                assert!(counts.right() <= summary.left(), "{counts:?} {summary:?}");
                assert!(summary.right() < px(width), "{summary:?} in {width}");
            }
        }

        cx.update(|_, cx| chasm_ui::theme::set_zoom(1., cx));
        cx.simulate_resize(gpui::size(px(1100.), px(700.)));
        list(
            &shell,
            cx,
            long,
            Some(summary(0, 0, GithubLevel::Everything)),
        );
        let rest = bounds(cx, "summary-p");
        let totals = bounds(cx, "github-p");
        assert_eq!(rest.right(), totals.right() - px(3.), "at the same end");
        cx.simulate_mouse_move(totals.center(), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(bounds(cx, "github-p"), totals);
        assert_eq!(bounds(cx, "summary-p"), rest);
        click(cx, "github-p");
        assert!(is_open(&shell, cx));
    }

    /// Both show on hover, at the same end.
    #[gpui::test]
    fn totals_show_beside_the_button_that_opens_a_branch(cx: &mut TestAppContext) {
        use super::super::sidebar_view::tests::index_events;
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};
        let (shell, cx) = mount(cx);
        // The button needs chasmd, with every view current.
        let hub = cx.update(|_, cx| crate::sync::SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let index = hub.handle(&Topic::Index {}).unwrap();
            let mut events = index_events(index, true, 0, Vec::new());
            let (handle, sub) = (hub.handle(&Topic::Workspace {}).unwrap(), SubId(2));
            let body = TopicSnapshot::Workspace {
                ui_state: None,
                display: None,
                config: None,
                profile: None,
                sidebar_projects: Vec::new(),
                rows: Vec::new(),
            };
            let msg = ServerMsg::Snapshot { sub, seq: 0, body };
            events.extend([
                Event::Resubscribed { handle, sub },
                Event::Topic { handle, msg },
            ]);
            hub.apply_events(events, cx);
            assert!(hub.state().can_act());
        });
        cx.run_until_parked();
        let none_new = Some(summary(0, 0, GithubLevel::Everything));
        list(&shell, cx, "acme", none_new);
        for folded in [false, true] {
            if folded {
                shell.update(cx, |shell, cx| {
                    shell.sidebar_event(SidebarEvent::ToggleFold(ProjectId("p".into())), cx)
                });
                cx.run_until_parked();
            }
            let at = bounds(cx, "github-p").center();
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.run_until_parked();
            let (totals, branch) = (bounds(cx, "github-p"), bounds(cx, "open-branch-p"));
            assert!(totals.right() <= branch.left(), "{totals:?} {branch:?}");
            click(cx, "github-p");
            assert!(is_open(&shell, cx));
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn a_focused_heading_shows_its_name_beside_agents_waiting_elsewhere(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let mut listed = rows(1, 0);
        let waiting = chasm_protocol::SessionStatus::Blocked {};
        listed.extend(rows(1, 0).into_iter().filter_map(|row| match row {
            Row::Project(mut p) => {
                (p.id, p.name) = (ProjectId("q".into()), "zeta".into());
                p.root = "/v/0".into();
                Some(Row::Project(p))
            }
            Row::Session(mut s) => {
                let end = &s.id.to_string()[24..];
                s.id = format!("01JEB6Q8Z3M4N5P6Q7R8S9T9{end}").parse().unwrap();
                (s.project, s.cwd) = (Some(ProjectId("q".into())), "/v/0".into());
                s.status = waiting.clone();
                s.effective_attention = Some(chasm_protocol::EffectiveAttention {
                    rank: chasm_protocol::AttentionRank::NeedsYou,
                    reason: chasm_protocol::AttentionReason::Approval {
                        tool: "Bash".into(),
                    },
                    cause_id: "ask".into(),
                    cause_ms: 0,
                });
                Some(Row::Session(s))
            }
            Row::Worktree(mut w) => {
                (w.project, w.path) = (ProjectId("q".into()), "/v/0".into());
                Some(Row::Worktree(w))
            }
            _ => None,
        }));
        for (zoom, size) in [(1., 1100.), (20. / 13., 700.)] {
            for (new, name) in [
                (2, "lumen"),
                (0, "lumen"),
                (2, "a-much-longer-project-name"),
            ] {
                let Some(Row::Project(p)) = listed.first_mut() else {
                    unreachable!()
                };
                p.name = name.into();
                p.github = Some(summary(new, new, GithubLevel::Everything));
                cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
                cx.simulate_resize(gpui::size(px(size), px(860.)));
                shell.update(cx, |shell, cx| {
                    shell.model = Rc::new(SidebarModel::build_placed(listed.iter()));
                    shell.loaded = true;
                    shell.folds.focused = true;
                    shell.worktree = Some(WorktreeRef {
                        project: ProjectId("p".into()),
                        path: "/w/0".into(),
                    });
                    shell.sidebar_rev += 1;
                    cx.notify();
                });
                cx.run_until_parked();
                let width = shell.read_with(cx, |shell, _| shell.sidebar_width);
                let shown = bounds(cx, "focused-name");
                let least = if name == "lumen" { 28. } else { 70. };
                assert!(shown.size.width >= px(least), "{name}: {shown:?}");
                let elsewhere = bounds(cx, "elsewhere");
                assert!(shown.right() <= elsewhere.left());
                let all = bounds(cx, "all-projects");
                assert!(all.right() <= px(width), "{all:?} in {width}");
            }
        }
    }

    #[test]
    fn a_pull_request_is_found_by_its_url() {
        let pr = |repo: &str| PullRequest {
            watch: None,
            number: 12,
            url: format!("https://{repo}/pull/12"),
            state: PrState::Open,
            checks: Some(Checks::Passing),
            review: None,
            head_sha: None,
            base: Some(PrBase {
                owner: "acme".into(),
                name: "app".into(),
                branch: "main".into(),
            }),
            title: None,
            head_branch: None,
            updated_ms: None,
            mergeable: None,
            check_counts: None,
            check_runs: Vec::new(),
            reviewers: Vec::new(),
        };
        let found = |repo: &str, listed: GithubItem| {
            let mut rows = rows(2, 0);
            let mut last = rows.iter_mut().rev().filter_map(|r| match r {
                Row::Worktree(w) => Some(w),
                _ => None,
            });
            last.next().unwrap().pr = Some(pr(repo));
            drop(last);
            let model = SidebarModel::build_placed(rows.iter());
            worktree_of(&model.projects[0], &listed).map(|w| w.path.clone())
        };
        assert_eq!(
            found("github.com/Acme/app", pull(12)).as_deref(),
            Some("/w/1")
        );
        assert_eq!(found("github.com/acme/app", pull(13)), None);
        assert_eq!(found("github.com/fork/app", pull(12)), None);
        assert_eq!(found("github.example.com/acme/app", pull(12)), None);
        assert_eq!(found("github.com/acme/app", item(12, false, None)), None);
    }

    fn action(name: &str, main: bool, send: bool) -> GithubAction {
        GithubAction {
            name: name.into(),
            prompt: "/fix {url} ({number})".into(),
            main,
            send,
            harness: Some(Harness::Codex),
            model: Some("gpt-5.6".into()),
            effort: Some("high".into()),
        }
    }

    fn pull(number: u64) -> GithubItem {
        GithubItem {
            pr: true,
            url: format!("https://github.com/acme/app/pull/{number}"),
            ..item(number, true, None)
        }
    }

    /// The popover of project `p`, open over the chat of its main
    /// checkout, listing issue 9 and pull request 12.
    fn open_popover(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = shown(cx, Start::Placed);
        cx.update(|_, cx| chasm_ui::menu::init(cx));
        shell.update_in(cx, |shell, window, cx| {
            let project = ProjectId("p".into());
            shell.open_github(project, point(px(20.), px(100.)), window, cx);
            let req = shell.github.as_ref().unwrap().req.unwrap();
            let items = vec![item(9, true, None), pull(12)];
            shell.github_fetched(req, Ok(FetchBody::GithubInbox { items }), cx);
        });
        cx.run_until_parked();
        (shell, cx)
    }

    fn start(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        number: u64,
        action: &GithubAction,
    ) {
        shell.update(cx, |shell, cx| {
            shell.start_on_github_item(number, action, cx)
        });
        cx.run_until_parked();
    }

    /// The new agent's chat shows.
    fn show_chat(cx: &mut VisualTestContext) {
        let launch = sent(cx, Start::Placed);
        created(cx, Start::Placed, launch);
        facts(cx);
    }

    fn draft(cx: &mut VisualTestContext) -> String {
        let session: chasm_model::SessionId = id(2);
        cx.update(|_, cx| {
            let actions = crate::actions::Actions::global(cx);
            (actions.read(cx).draft(session)).map_or(String::new(), |d| d.text().to_owned())
        })
    }

    /// What the new chat says above its composer.
    fn notice(cx: &mut VisualTestContext) -> String {
        let session: chasm_model::SessionId = id(2);
        cx.update(|_, cx| {
            let actions = crate::actions::Actions::global(cx);
            (actions.read(cx).notice(session))
                .unwrap_or_default()
                .to_owned()
        })
    }

    fn placed_harness(cx: &mut VisualTestContext) -> Harness {
        let (_, action) = last_acted(cx, |a| {
            matches!(a, Action::Layout(LayoutAction::Place { .. }))
        })
        .unwrap();
        match action {
            Action::Layout(LayoutAction::Place {
                target,
                resource: PlaceResource::Agent { harness, .. },
                ..
            }) => {
                assert_eq!(target.worktree.path, "/repo", "not the main checkout");
                harness
            }
            other => panic!("{other:?}"),
        }
    }

    /// The prompts and worktrees sent.
    fn starts(cx: &mut VisualTestContext) -> Vec<Action> {
        let is_start =
            |a: &Action| matches!(a, Action::Send { .. } | Action::CreateWorktree { .. });
        (acted(cx).into_iter())
            .map(|(_, a)| a)
            .filter(is_start)
            .collect()
    }

    #[gpui::test]
    fn the_button_fills_in_a_new_chat_and_sees_the_item(cx: &mut TestAppContext) {
        let (shell, cx) = open_popover(cx);
        let row = bounds(cx, "github-row-9").center();
        cx.simulate_mouse_move(row, None, Modifiers::none());
        cx.run_until_parked();
        click(cx, "github-start-9");
        assert!(!is_open(&shell, cx));
        assert_eq!(marked(cx), [vec![(9, false), (12, false)]]);
        assert_eq!(placed_harness(cx), Harness::Claude);
        show_chat(cx);
        check_form(&shell, cx, 2, true);
        assert_eq!(draft(cx), "Look into https://github.com/acme/app/issues/9");
        assert_eq!(starts(cx), []);
        shell.read_with(cx, |shell, _| assert!(shell.pending_prefills.is_empty()));
    }

    #[gpui::test]
    fn an_action_that_sends_does_once_and_a_refused_one_keeps_its_prompt(cx: &mut TestAppContext) {
        let (shell, cx) = open_popover(cx);
        start(&shell, cx, 9, &action("Fix it", false, true));
        assert_eq!(placed_harness(cx), Harness::Codex);
        show_chat(cx);
        let prompt = "/fix https://github.com/acme/app/issues/9 (9)";
        match &starts(cx)[..] {
            [
                Action::CreateWorktree {
                    prompt: Some(sent),
                    model: Some(model),
                    effort: Some(effort),
                    issue: Some(9),
                    issue_title: Some(title),
                    name,
                    pr: None,
                    agent: true,
                    ..
                },
            ] => {
                assert_eq!(
                    (sent.as_str(), model.as_str(), effort.as_str()),
                    (prompt, "gpt-5.6", "high")
                );
                // chasmd makes the title a branch name.
                assert_eq!((name.as_str(), title), ("", &item(9, true, None).title));
            }
            other => panic!("{other:?}"),
        }

        let (create, _) = last_acted(cx, |a| matches!(a, Action::CreateWorktree { .. })).unwrap();
        let reason = Rejection::NotFound {};
        ack(cx, create, ActResult::Rejected { reason });
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        check_form(&shell, cx, 2, true);
        assert_eq!(draft(cx), prompt);
        assert_eq!(starts(cx).len(), 1);
    }

    /// Starts an action that sends in the main checkout, and returns what
    /// its prompt waits on: its model's and its effort's choice.
    fn hold(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext, [ActionId; 2]) {
        let (shell, cx) = open_popover(cx);
        start(&shell, cx, 12, &action("Ask", true, true));
        show_chat(cx);
        check_form(&shell, cx, 2, false);
        let chosen = |a: &Action| match a {
            Action::SetModel { model, .. } => Some(model.clone()),
            Action::SetEffort { effort, .. } => Some(effort.clone()),
            _ => None,
        };
        let asked: Vec<_> = (acted(cx).into_iter())
            .filter_map(|(id, a)| Some((id, chosen(&a)?)))
            .collect();
        let [(model, m), (effort, e)] = &asked[..] else {
            panic!("{asked:?}")
        };
        assert_eq!((m.as_str(), e.as_str()), ("gpt-5.6", "high"));
        assert_eq!(starts(cx), [], "sent before its model was taken");
        let choices = [*model, *effort];
        (shell, cx, choices)
    }

    /// [`hold`], its model and effort answered with `model` and `effort`.
    fn start_in_main(
        cx: &mut TestAppContext,
        model: ActResult,
        effort: ActResult,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx, [set_model, set_effort]) = hold(cx);
        ack(cx, set_model, model);
        assert_eq!(starts(cx), [], "sent before its effort was taken");
        ack(cx, set_effort, effort);
        (shell, cx)
    }

    const ASKED: &str = "/fix https://github.com/acme/app/pull/12 (12)";

    fn taken() -> ActResult {
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    }

    fn refused() -> ActResult {
        let reason = Rejection::Unsupported {};
        ActResult::Rejected { reason }
    }

    #[gpui::test]
    fn an_action_in_the_main_checkout_sends_once_its_choices_are_taken(cx: &mut TestAppContext) {
        let (_, cx) = start_in_main(cx, taken(), taken());
        match &starts(cx)[..] {
            [Action::Send { text, .. }] => assert_eq!(text, ASKED),
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_refused_model_keeps_the_prompt_and_says_why(cx: &mut TestAppContext) {
        let (_, cx) = start_in_main(cx, refused(), taken());
        assert_eq!(starts(cx), []);
        assert_eq!(draft(cx), ASKED);
        assert!(notice(cx).contains("the model"), "{}", notice(cx));
    }

    #[gpui::test]
    fn a_refused_effort_doesnt_hide_a_refused_model(cx: &mut TestAppContext) {
        let (_, cx) = start_in_main(cx, refused(), refused());
        assert_eq!(starts(cx), []);
        assert_eq!(draft(cx), ASKED);
        let said = notice(cx);
        assert!(
            said.contains("the model") && said.contains("the effort"),
            "{said}"
        );
    }

    /// Once its choices are taken, a held prompt the user did `touch` to
    /// isn't sent, and the draft is `left`.
    #[track_caller]
    fn stays_after(
        cx: &mut TestAppContext,
        touch: impl FnOnce(&Entity<Shell>, &mut VisualTestContext),
        left: &str,
    ) {
        let (shell, cx, choices) = hold(cx);
        touch(&shell, cx);
        for id in choices {
            ack(cx, id, taken());
        }
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(starts(cx), []);
        assert_eq!(draft(cx), left);
    }

    fn with_actions(
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut crate::actions::Actions, &mut Context<crate::actions::Actions>),
    ) {
        cx.update(|_, cx| crate::actions::Actions::global(cx).update(cx, f));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_prompt_edited_before_its_choices_are_taken_stays(cx: &mut TestAppContext) {
        let edit = |_: &Entity<Shell>, cx: &mut VisualTestContext| {
            with_actions(cx, |a, cx| a.edited(id(2), "Wait", cx));
        };
        stays_after(cx, edit, "Wait");
    }

    /// Presses the key that recalls an earlier prompt.
    fn recall(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> FetchId {
        shell.update_in(cx, |shell, window, cx| {
            let chat = shell.selected_chat().unwrap().clone();
            chat.update(cx, |chat, cx| chat.focus_composer(window, cx));
        });
        cx.run_until_parked();
        cx.dispatch_action(crate::chat::composer::RecallBack);
        cx.run_until_parked();
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .find(|(_, what)| matches!(what, FetchReq::PromptHistory { .. }))
                .map(|(id, _)| *id)
                .expect("earlier prompts asked for")
        })
    }

    #[gpui::test]
    fn a_prompt_recalled_over_a_held_one_isnt_sent(cx: &mut TestAppContext) {
        let recalled = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            let req = recall(shell, cx);
            let hub = cx.update(|_, cx| SyncHub::global(cx));
            hub.update(cx, |hub, cx| {
                let prompts = vec!["Drop the database".to_owned()];
                hub.answer(req, Ok(FetchBody::PromptHistory { prompts }), cx)
            });
            cx.run_until_parked();
        };
        stays_after(cx, recalled, ASKED);
    }

    #[gpui::test]
    fn a_file_attached_to_a_held_prompt_isnt_sent(cx: &mut TestAppContext) {
        let attach = |_: &Entity<Shell>, cx: &mut VisualTestContext| {
            let image = chasm_model::Attachment::Image {
                blob: "a".repeat(64).parse().unwrap(),
                media_type: "image/png".into(),
                width: 1,
                height: 1,
                bytes: 1,
                name: None,
                layout: None,
                callouts: None,
            };
            with_actions(cx, |a, cx| a.set_attachments(id(2), vec![image], cx));
        };
        stays_after(cx, attach, ASKED);
    }

    /// The config checks a preset without a harness as Claude's.
    #[test]
    fn a_model_without_a_harness_starts_claude() {
        let preset = GithubAction {
            harness: None,
            ..action("Fix it", true, true)
        };
        let harness = |action: &GithubAction| prefill(&item(9, true, None), action).harness;
        assert_eq!(harness(&preset), Some(Harness::Claude));
        assert_eq!(harness(&default_action(false)), None);
    }

    #[gpui::test]
    fn a_pull_request_is_checked_out(cx: &mut TestAppContext) {
        let (shell, cx) = open_popover(cx);
        start(&shell, cx, 12, &action("Review", false, true));
        show_chat(cx);
        match &starts(cx)[..] {
            [
                Action::CreateWorktree {
                    pr: Some(pr),
                    issue: None,
                    ..
                },
            ] => assert_eq!(pr, "https://github.com/acme/app/pull/12"),
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_rejected_start_leaves_nothing_behind(cx: &mut TestAppContext) {
        let (shell, cx) = open_popover(cx);
        start(&shell, cx, 9, &action("Fix it", false, true));
        let launch = sent(cx, Start::Placed);
        let reason = Rejection::NotFound {};
        ack(cx, launch, ActResult::Rejected { reason });
        shell.update(cx, |shell, cx| {
            assert!(shell.notice.is_some());
            assert!(shell.pending_prefills.is_empty());
            let main = shell.main_worktree(&ProjectId("p".into())).unwrap();
            shell.place_agent(main, cx);
        });
        cx.run_until_parked();
        show_chat(cx);
        check_form(&shell, cx, 2, false);
        assert_eq!(draft(cx), "");
        assert_eq!(starts(cx), []);
    }

    #[gpui::test]
    fn a_right_click_lists_what_the_config_names(cx: &mut TestAppContext) {
        let (shell, cx) = open_popover(cx);
        let row = bounds(cx, "github-row-9").center();
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            let target = &shell.menu.as_ref().unwrap().target;
            let project = ProjectId("p".into());
            assert_eq!(*target, MenuTarget::GithubItem(project, 9));
        });
        assert!(is_open(&shell, cx));

        let labels = |listed: &GithubItem, worktree| {
            let actions = vec![
                action("Triage", false, false),
                action("Fix it", false, true),
            ];
            menu::github_item_menu(listed, worktree, actions, true)
                .iter()
                .map(|i| i.label.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&item(9, true, None), None),
            [
                "Open on GitHub",
                "",
                "Triage…",
                "Fix it",
                "",
                "Mark as seen"
            ]
        );
        let at = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/1".into(),
        };
        assert_eq!(
            labels(&item(9, false, None), Some((at, "issue-9"))),
            ["Open on GitHub", "Go to issue-9", "", "Triage…", "Fix it"]
        );
    }

    #[test]
    fn an_issue_is_found_in_the_worktree_made_for_it() {
        let mut rows = rows(2, 0);
        for row in &mut rows {
            match row {
                Row::Project(p) => p.github = Some(summary(0, 0, GithubLevel::Everything)),
                Row::Worktree(w) if !w.main => w.issue = Some(9),
                _ => {}
            }
        }
        let model = SidebarModel::build_placed(rows.iter());
        let group = &model.projects[0];
        let found = |listed: GithubItem| worktree_of(group, &listed).map(|w| w.path.clone());
        assert_eq!(found(item(9, false, None)).as_deref(), Some("/w/1"));
        assert_eq!(found(item(8, false, None)), None);
        assert_eq!(found(pull(9)), None);
        let issue = group.worktrees[1].issue.as_ref().unwrap();
        assert_eq!(
            issue.url.as_deref(),
            Some("https://github.com/acme/app/issues/9")
        );
    }
}
