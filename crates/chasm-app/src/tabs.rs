//! The tab strip over the main area: the selected worktree's tabs in
//! order, numbered as ⌃F 1–9 will pick them, with a new tab menu and a chip for the worktree's popup shell.

use std::cell::RefCell;
use std::rc::Rc;

use chasm_model::{PaneId, WindowId};
use chasm_protocol::{AttentionRank, WorktreeRef};
use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, DragMoveEvent, FontWeight, KeyBinding, MouseButton,
    MouseDownEvent, SharedString, Stateful, Window, actions, div, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::prefix::Cmd;
use crate::sidebar::folds::TabDropAt;
use crate::sidebar::{self, DragChip, Mark, TabDrag};
use crate::style;
use crate::style::Typed as _;
use crate::titlebar;
use crate::workspace::Tab;

actions!(tabs, [CommitRename, CancelRename]);

/// The key context around a tab's rename editor.
pub const RENAME_CONTEXT: &str = "TabRename";

pub fn init(cx: &mut App) {
    let ctx = format!("{RENAME_CONTEXT} > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", CommitRename, Some(ctx.as_str())),
        KeyBinding::new("escape", CancelRename, Some(ctx.as_str())),
    ]);
}

pub const HEIGHT: f32 = 34.;

/// What a click in the strip asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabEvent {
    Select(WindowId),
    /// Closes the tab with the panes it showed.
    Close(WindowId, Vec<PaneId>),
    Rename(WindowId),
    /// Opens the menu of the session the tab shows, at that point.
    Menu(WindowId, gpui::Point<gpui::Pixels>),
    NewTab(gpui::Point<gpui::Pixels>),
    TogglePopup,
    /// A tab dragged over where it would land, or over nowhere it can.
    DragOver(Option<TabDropAt>),
    /// A tab let go on another: it lands where the drag was last over,
    /// else at the place given, if any.
    Drop(WindowId, Option<TabDropAt>),
}

pub struct Props {
    /// The worktree whose tabs these are.
    pub worktree: WorktreeRef,
    pub tabs: Vec<Tab>,
    /// Where a tab dragged over the strip, or the sidebar, would land,
    /// once seen over a tab or line: `None` in it where it would stay.
    pub drop: Option<Option<TabDropAt>>,
    pub can_act: bool,
    /// The tab being renamed and its editor.
    pub renaming: Option<(WindowId, AnyElement)>,
    /// The worktree's popup shell: what it runs and whether it runs.
    pub popup: Option<(String, bool)>,
    /// The strip's empty space moves the window.
    pub drag: titlebar::Drag,
    /// What starts the strip while it is the window's top row, the
    /// sidebar hidden: the window's controls and the sidebar's button.
    pub lead: Option<AnyElement>,
    /// What ends the strip: the window's buttons the desktop puts at the
    /// right.
    pub trail: Option<AnyElement>,
    /// The strip is as tall as the sidebar's top row, to centre the
    /// window's buttons in it.
    pub title_bar: bool,
}

type OnEvent = Rc<dyn Fn(TabEvent, &mut Window, &mut App)>;

pub fn render(
    mut props: Props,
    on_event: impl Fn(TabEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_event: OnEvent = Rc::new(on_event);
    let mut strip = div()
        .id("tabs")
        .flex_none()
        .h(style::r(HEIGHT))
        .when(props.title_bar, |d| d.min_h(px(titlebar::ROW_HEIGHT)))
        .flex()
        .items_stretch()
        // The first tab starts at the sidebar's edge, or after the lead,
        // so a selected one leaves no sliver of strip beside it.
        .bg(style::panel())
        .border_b_1()
        .border_color(style::border())
        .overflow_hidden();
    strip = strip.children(props.lead.take());
    let renaming = props.renaming.take();
    let mut renaming = renaming.map(|(id, editor)| (id, Some(editor)));
    // The tabs scroll sideways once they outgrow the strip; the buttons
    // stay in reach.
    let mut tabs = div()
        .id("tab-list")
        .debug_selector(|| "tab-list".into())
        .flex()
        .items_stretch()
        .min_w_0()
        .overflow_x_scroll();
    for tab in &props.tabs {
        let editor = renaming
            .as_mut()
            .filter(|(id, _)| *id == tab.id)
            .and_then(|(_, e)| e.take());
        let element = tab_element(tab, &props.worktree, editor, props.can_act, &on_event);
        tabs = tabs.child(drop_target(element, tab.id, &props, &on_event));
    }
    strip = strip.child(chasm_ui::scroll_edges::shaded(tabs));
    let anchor = Rc::new(std::cell::Cell::new(gpui::Point::default()));
    let position = anchor.clone();
    let launch = on_event.clone();
    let button = div()
        .id("tab-new")
        .debug_selector(|| "tab-new".into())
        .children(crate::dev_control::maybe_target(|| {
            format!("new-tab-{}", crate::paths::basename(&props.worktree.path))
        }))
        .group("tab-new")
        .flex()
        .items_center()
        .px(style::r(10.))
        .tooltip_beside(|_, cx| crate::tooltip::text("New tab", cx))
        .when(props.can_act, |d| {
            use chasm_ui::menu::MenuTrigger as _;
            d.cursor_pointer().on_menu_click(
                sidebar::menu::MenuTarget::NewTab(props.worktree.clone()),
                move |_, window, cx| launch(TabEvent::NewTab(anchor.get()), window, cx),
            )
        })
        .child(
            icon(Icon::Plus, style::icon::I13)
                .text_color(style::faint())
                .when(props.can_act, |i| {
                    i.group_hover("tab-new", |s| s.text_color(style::text()))
                }),
        );
    strip = strip
        .child(
            div()
                .flex_none()
                .flex()
                .child(button)
                .on_children_prepainted(move |children, _, _| {
                    position.set(children[0].bottom_left());
                }),
        )
        // Room to drag the window by however many tabs there are.
        .child(
            props
                .drag
                .area("tab-strip-space")
                .flex_1()
                .min_w(style::r(32.)),
        );
    let trail = props.trail.take();
    if let Some((name, live)) = &props.popup {
        let on_event = on_event.clone();
        strip = strip.child(
            div()
                .id("tab-popup")
                .flex_none()
                .self_center()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .h(style::r(22.))
                .mr(style::r(8.))
                .px(style::r(8.))
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R5)
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.text_color(style::text()))
                .tooltip_beside(|_, cx| {
                    crate::tooltip::command("Show or hide the popup shell", Cmd::TogglePopup, cx)
                })
                // The window's own focus would otherwise land on the shell
                // before the popup records what to give focus back to.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_event(TabEvent::TogglePopup, window, cx)
                })
                .child(div().size(style::r(6.)).rounded_full().bg(if *live {
                    style::run()
                } else {
                    style::faint()
                }))
                .child(SharedString::from(format!("popup · {name}"))),
        );
    }
    strip.children(trail)
}

/// `element`, tab `tab`'s, made a place a dragged tab of the worktree
/// lands before or after it, settled among the strip's tabs, with the
/// line that shows where it would.
fn drop_target(element: AnyElement, target: WindowId, props: &Props, on_event: &OnEvent) -> Div {
    let indicator = (props.drop.as_ref().and_then(Option::as_ref))
        .filter(|d| d.worktree == props.worktree && d.window == target)
        .map(|d| drop_line(d.after));
    let now = props.drop.clone();
    let (on_over, on_drop) = (on_event.clone(), on_event.clone());
    let worktree = props.worktree.clone();
    let windows: Rc<[WindowId]> = props.tabs.iter().map(|t| t.id).collect();
    let lands = Rc::new(move |drag: &TabDrag, after| {
        (drag.worktree == worktree)
            .then(|| TabDropAt::settled(&worktree, &windows, drag.window, target, after))
    });
    // Where the drag would land on this tab, worked out from the drag and
    // the tab's bounds, then told only if the pointer is over the part of
    // the tab the strip shows: one scrolled past the strip's edge lies
    // under its buttons.
    let landing = Rc::new(RefCell::new(None));
    let told = landing.clone();
    let lands_over = lands.clone();
    div()
        .relative()
        .flex()
        .items_stretch()
        .child(element)
        .children(indicator)
        .on_drag_move(move |event: &DragMoveEvent<TabDrag>, _, cx| {
            let at = event.event.position;
            *landing.borrow_mut() = lands_over(event.drag(cx), at.x > event.bounds.center().x);
        })
        .on_mouse_move(move |_, window, cx| {
            let Some(to) = told.borrow_mut().take() else {
                return;
            };
            if now.as_ref() != Some(&to) {
                on_over(TabEvent::DragOver(to), window, cx);
            }
        })
        .on_drop(move |drag: &TabDrag, window, cx| {
            // Before the tab let go on, as a drag too quick to be seen
            // over it lands.
            let Some(fallback) = lands(drag, false) else {
                return;
            };
            on_drop(TabEvent::Drop(drag.window, fallback), window, cx);
        })
}

/// The line that shows where a dragged tab would land, along the left or
/// the right edge of the tab it is drawn on.
fn drop_line(right: bool) -> Div {
    div()
        .absolute()
        .top(style::r(4.))
        .bottom(style::r(4.))
        .when(right, |d| d.right_0())
        .when(!right, |d| d.left_0())
        .w(px(2.))
        .rounded(px(1.))
        .bg(style::accent())
}

fn tab_element(
    tab: &Tab,
    worktree: &WorktreeRef,
    editor: Option<AnyElement>,
    can_act: bool,
    on_event: &OnEvent,
) -> AnyElement {
    let id = tab.id;
    let renaming = editor.is_some();
    let tab_group = SharedString::from(format!("tab-group-{id}"));
    // An agent that needs the user underlines its tab, the active one too:
    // a split pane may be zoomed away. Only a hidden tab lights up.
    let urgent = tab.attention == Some(AttentionRank::NeedsYou);
    let attention = urgent && !tab.active;
    let unread = tab.attention == Some(AttentionRank::FinishedUnread);
    let fg = if tab.active {
        style::text()
    } else if attention {
        style::wait()
    } else if unread || tab.mark == Mark::Bell {
        style::text()
    } else {
        style::muted()
    };
    let mark = match &tab.agent {
        Some(agent) => {
            let (glyph, color) = sidebar::agent_glyph(Some(agent));
            crate::status_fade::status_glyph(agent.id, "tab", glyph, style::icon::I13, color)
        }
        None => icon(Icon::Terminal, style::icon::I13)
            .text_color(fg)
            .group_hover(tab_group.clone(), |s| s.text_color(style::text()))
            .into_any_element(),
    };
    let name = match editor {
        // Clicks in the editor are its own, not the tab's: a middle one
        // pastes there rather than closing the tab.
        Some(editor) => div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .w(style::r(130.))
            .px(style::r(5.))
            .py(px(1.))
            .bg(style::well())
            .border_1()
            .border_color(style::accent())
            .rounded(style::radius::R4)
            .child(editor)
            .into_any_element(),
        None => div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(SharedString::from(tab.name.clone()))
            .into_any_element(),
    };
    // Only an agent other than Claude marks its tab, so the usual tab
    // stays as quiet as a terminal's.
    let harness = tab
        .agent
        .as_ref()
        .map(|a| a.harness)
        .filter(|h| *h != chasm_model::Harness::Claude)
        .map(|h| {
            div()
                .id(SharedString::from(format!("tab-harness-{id}")))
                .flex_none()
                .flex()
                .tooltip_beside(move |_, cx| crate::tooltip::text(h.display_name(), cx))
                .child(crate::harness::mark(
                    h,
                    style::icon::I14,
                    if tab.active {
                        style::muted()
                    } else {
                        style::faint()
                    },
                    if tab.active { 1. } else { 0.7 },
                ))
        });
    let flag = sidebar::mark_flag(tab.mark);
    let panes = (tab.panes.len() > 1).then(|| {
        div()
            .flex_none()
            .px(style::r(3.))
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R3)
            .ty(style::ty::MICRO)
            .text_color(style::faint())
            .child(SharedString::from(tab.panes.len().to_string()))
    });
    let on_close = on_event.clone();
    let on_middle = on_event.clone();
    let shown = tab.panes.clone();
    let middle_shown = tab.panes.clone();
    let close_group = SharedString::from(format!("tab-close-{id}"));
    let closes_active = tab.active && can_act;
    let close = div()
        .id(close_group.clone())
        .group(close_group.clone())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(style::r(16.))
        .rounded(style::radius::R3)
        .when(!tab.active, |d| Hover::revealed(d, &tab_group))
        .tooltip_beside(move |_, cx| {
            if closes_active {
                crate::tooltip::command("Close tab", Cmd::CloseTab, cx)
            } else {
                crate::tooltip::text("Close tab", cx)
            }
        })
        // Disabled, it still isn't a click on the tab.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(can_act, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .active(|s| s.bg(style::press()))
                .on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    on_close(TabEvent::Close(id, shown.clone()), window, cx)
                })
        })
        .child(
            icon(Icon::X, style::icon::I12)
                .text_color(style::faint())
                .when(can_act, |i| {
                    i.group_hover(close_group.clone(), |s| s.text_color(style::text()))
                }),
        );
    let on_select = on_event.clone();
    let on_rename = on_event.clone();
    let on_menu = on_event.clone();
    div()
        .id(SharedString::from(format!("tab-{id}")))
        .debug_selector(move || format!("tab-{id}"))
        .group(tab_group.clone())
        .relative()
        .flex_none()
        .max_w(style::r(240.))
        .flex()
        .items_center()
        .gap(style::r(7.))
        .pl(style::r(12.))
        .pr(style::r(10.))
        .border_r_1()
        .border_color(style::border())
        .ty(style::ty::LABEL)
        .whitespace_nowrap()
        .cursor_pointer()
        .text_color(fg)
        .when(tab.active, |d| d.bg(style::bg()))
        .when(attention, |d| d.bg(style::alpha(style::wait(), 0.08)))
        .when(!tab.active, |d| {
            d.hover(|s| s.text_color(style::text()))
                .active(|s| s.bg(style::bg()).text_color(style::strong()))
        })
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, cx| {
                // The window's own focus would otherwise land on the
                // shell, over the rename editor or the selected pane.
                window.prevent_default();
                if event.click_count == 2 {
                    on_rename(TabEvent::Rename(id), window, cx);
                } else {
                    on_select(TabEvent::Select(id), window, cx);
                }
            },
        )
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
                on_menu(TabEvent::Menu(id, event.position), window, cx);
            },
        )
        // A middle click, pressed and released on it, closes it as its x
        // does; the press itself does nothing, as a browser's tab does.
        .on_mouse_down(MouseButton::Middle, |_, window, _| window.prevent_default())
        .when(can_act, |d| {
            d.on_aux_click(move |event: &ClickEvent, window, cx| {
                if event.is_middle_click() {
                    cx.stop_propagation();
                    on_middle(TabEvent::Close(id, middle_shown.clone()), window, cx)
                }
            })
        })
        // Dragged, it moves in the strip; not while its name is edited.
        .when(!renaming, |d| {
            let drag = TabDrag {
                worktree: worktree.clone(),
                window: id,
                name: SharedString::from(tab.name.clone()),
            };
            d.on_drag(drag, |drag, _, _, cx| {
                cx.new(|_| DragChip(drag.name.clone()))
            })
        })
        .child(Hover::probe(tab_group))
        .children(tab.active.then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(style::r(2.))
                .bg(style::accent())
        }))
        .children(urgent.then(|| {
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(style::r(2.))
                .bg(style::wait())
        }))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if tab.active {
                    style::accent()
                } else {
                    style::faint()
                })
                .child(SharedString::from(tab.number.to_string()))
                .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
        )
        .child(mark)
        .child(name)
        .children(harness)
        .children(flag)
        .children(panes)
        .child(close)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, Pixels, Point, TestAppContext, point, px};

    use super::*;

    fn w(n: u8) -> WindowId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn worktree() -> WorktreeRef {
        WorktreeRef {
            project: chasm_protocol::ProjectId("p".into()),
            path: "/p".into(),
        }
    }

    /// The strip's events, the tab whose name is being edited, and how
    /// wide the strip is.
    struct Strip(Rc<RefCell<Vec<TabEvent>>>, Option<u8>, f32);

    impl Render for Strip {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let tabs = (1..=3)
                .map(|n| Tab {
                    id: w(n),
                    number: n.into(),
                    name: format!("tab {n}"),
                    renamed: false,
                    active: n == 1,
                    attention: None,
                    agent: None,
                    mark: Mark::default(),
                    panes: vec![],
                })
                .collect();
            let props = Props {
                worktree: worktree(),
                tabs,
                drop: None,
                can_act: true,
                renaming: self.1.map(|n| {
                    let editor = div().debug_selector(|| "rename-editor".into()).h(px(14.));
                    (w(n), editor.into_any_element())
                }),
                popup: None,
                drag: titlebar::Drag::default(),
                lead: None,
                trail: None,
                title_bar: false,
            };
            let events = self.0.clone();
            div()
                .w(px(self.2))
                .h_full()
                .child(render(props, move |e, _, _| events.borrow_mut().push(e)))
        }
    }

    fn strip(
        cx: &mut TestAppContext,
    ) -> (Rc<RefCell<Vec<TabEvent>>>, &mut gpui::VisualTestContext) {
        strip_of(cx, None, 800.)
    }

    fn strip_of(
        cx: &mut TestAppContext,
        renaming: Option<u8>,
        width: f32,
    ) -> (Rc<RefCell<Vec<TabEvent>>>, &mut gpui::VisualTestContext) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let events = events.clone();
            move |_, _| Strip(events, renaming, width)
        });
        cx.run_until_parked();
        (events, cx)
    }

    fn bounds(cx: &mut gpui::VisualTestContext, n: u8) -> gpui::Bounds<gpui::Pixels> {
        let selector: &'static str = format!("tab-{}", w(n)).leak();
        cx.debug_bounds(selector).unwrap()
    }

    #[gpui::test]
    fn plus_opens_the_menu_below_the_button(cx: &mut TestAppContext) {
        let (events, cx) = strip(cx);
        let button = cx.debug_bounds("tab-new").unwrap();
        cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [TabEvent::NewTab(button.bottom_left())]);
    }

    #[gpui::test]
    fn middle_click_closes_the_tab(cx: &mut TestAppContext) {
        let (events, cx) = strip(cx);
        let at = bounds(cx, 2).center();
        cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [TabEvent::Close(w(2), vec![])]);
    }

    #[gpui::test]
    fn middle_press_on_one_tab_and_release_on_another_closes_neither(cx: &mut TestAppContext) {
        let (events, cx) = strip(cx);
        let (from, to) = (bounds(cx, 1).center(), bounds(cx, 2).center());
        cx.simulate_mouse_down(from, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*events.borrow(), []);
    }

    #[gpui::test]
    fn middle_click_in_the_rename_editor_keeps_the_tab(cx: &mut TestAppContext) {
        let (events, cx) = strip_of(cx, Some(2), 800.);
        let at = cx.debug_bounds("rename-editor").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*events.borrow(), []);
    }

    #[gpui::test]
    fn a_tab_cut_off_by_the_strip_takes_no_drag_past_its_edge(cx: &mut TestAppContext) {
        let (events, cx) = strip_of(cx, None, 200.);
        let list = cx.debug_bounds("tab-list").unwrap();
        let from = bounds(cx, 1).center();
        let past = point(list.right() + px(4.), from.y);
        let cut = (1..=3).map(|n| bounds(cx, n)).find(|b| b.contains(&past));
        assert!(cut.is_some(), "no tab runs past {list:?}");
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            from + point(px(10.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(past, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let events = events.borrow();
        let over = events
            .iter()
            .find(|e| matches!(e, TabEvent::DragOver(Some(_))));
        assert_eq!(over, None, "{events:?}");
    }

    #[gpui::test]
    fn dragging_a_tab_drops_it_beside_another(cx: &mut TestAppContext) {
        let (events, cx) = strip(cx);
        let from = bounds(cx, 1).center();
        let over = bounds(cx, 3);
        let to = point(over.right() - px(4.), over.center().y);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            from + point(px(10.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let at = TabDropAt {
            worktree: worktree(),
            window: w(3),
            after: true,
        };
        let fallback = TabDropAt {
            after: false,
            ..at.clone()
        };
        let events = events.borrow();
        assert_eq!(events.first(), Some(&TabEvent::Select(w(1))));
        assert!(events.contains(&TabEvent::DragOver(Some(at))), "{events:?}");
        assert_eq!(events.last(), Some(&TabEvent::Drop(w(1), Some(fallback))));
    }

    /// Drags tab `n` to `to`, in steps, and lets go there.
    fn drag_tab(cx: &mut gpui::VisualTestContext, n: u8, to: &[Point<Pixels>]) {
        let from = bounds(cx, n).center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            from + point(px(10.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        for &at in to {
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        }
        cx.simulate_mouse_up(*to.last().unwrap(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_gap_between_two_tabs_is_one_place(cx: &mut TestAppContext) {
        let (events, cx) = strip(cx);
        let (two, three) = (bounds(cx, 2), bounds(cx, 3));
        let end_of_two = point(two.right() - px(4.), two.center().y);
        let start_of_three = point(three.left() + px(4.), three.center().y);
        drag_tab(cx, 1, &[end_of_two, start_of_three]);
        let before_three = TabDropAt {
            worktree: worktree(),
            window: w(3),
            after: false,
        };
        let events = events.borrow();
        let over: Vec<_> = (events.iter())
            .filter(|e| matches!(e, TabEvent::DragOver(_)))
            .collect();
        // Both sides of the gap name it the same; the strip in the test
        // isn't told where it lands, so each move tells it again.
        assert_eq!(
            over,
            [&TabEvent::DragOver(Some(before_three.clone())); 2],
            "{events:?}"
        );
        assert_eq!(
            events.last(),
            Some(&TabEvent::Drop(w(1), Some(before_three)))
        );
    }

    #[gpui::test]
    fn beside_itself_a_tab_lands_nowhere(cx: &mut TestAppContext) {
        let (events, cx) = strip(cx);
        let (one, three) = (bounds(cx, 1), bounds(cx, 3));
        let end_of_one = point(one.right() - px(4.), one.center().y);
        let start_of_three = point(three.left() + px(4.), three.center().y);
        drag_tab(cx, 2, &[end_of_one, start_of_three]);
        let events = events.borrow();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, TabEvent::DragOver(Some(_)))),
            "{events:?}"
        );
        // Even unseen, let go there it stays.
        assert_eq!(events.last(), Some(&TabEvent::Drop(w(2), None)));
    }
}
