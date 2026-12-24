//! A session before its first run: where it runs and the agent it starts,
//! which can change until then, on its composer. And, for one whose harness can't run now,
//! why, over its transcript.

use chasm_model::{Harness, ItemBody, Notice, ScopeId};
use chasm_protocol::{Action, Availability};
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use chasm_ui::tip::Beside as _;
use gpui::{AnyElement, App, Context, Div, SharedString, div, prelude::*};

use super::ChatView;
use super::facts::{Facts, Place};
use super::ui::{Cap, kbd};
use crate::harness::{CHOICES, mark, next_choice, offered, pick, unavailable};
use crate::icons::{Icon, icon};
use crate::prefix::Cmd;
use crate::style;
use crate::style::Typed as _;

/// A pull request's title and number, or a branch's name, over who wrote it
/// and when.
fn branch_about(about: &crate::branch_picker::About, cx: &App) -> Div {
    let age = about.at_ms.map(|at| {
        let ago = crate::shell::ago(at, crate::sidebar::now_ms());
        match about.commit {
            true => format!("last commit {ago}"),
            false => format!("updated {ago}"),
        }
    });
    let by: Vec<String> = (Some(about.author.clone())
        .filter(|a| !a.is_empty())
        .into_iter())
    .chain(age)
    .collect();
    let pull = about.number.is_some();
    div()
        .w_full()
        .max_w(style::column::MAX_WIDTH)
        .pt(style::space::S16)
        .flex()
        .flex_col()
        .gap(style::space::S4)
        .debug_selector(|| "branch-about".into())
        .child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .ty(style::ty::UI)
                .child(crate::icons::beside_text(
                    icon(if pull { Icon::Pr } else { Icon::Branch }, style::icon::I14)
                        .text_color(if pull { style::run() } else { style::muted() }),
                    style::ty::UI,
                    cx,
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(style::strong())
                        .child(SharedString::from(about.title.clone())),
                )
                .children(about.number.map(|n| {
                    div()
                        .flex_none()
                        .ty_beside(style::ty::CAPTION.mono(), style::ty::UI, cx)
                        .text_color(style::run())
                        .child(format!("#{n}"))
                })),
        )
        .when(!by.is_empty(), |d| {
            d.child(
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::muted())
                    .child(by.join(" · ")),
            )
        })
}

impl ChatView {
    /// The pane of a session that never ran and shows nothing yet: one
    /// line over the composer saying where its agent works. While the
    /// composer is choosing a new worktree or a pull request, the head
    /// says where, and the line is left out.
    pub(super) fn blank_caption(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let facts = self.blank_facts(cx)?;
        let place = match facts.place {
            Some(Place::Main) => "The agent works in the main checkout.".to_owned(),
            Some(Place::Worktree) => "The agent works in this branch's worktree.".to_owned(),
            Some(Place::Folder) => format!(
                "The agent works in {}, which isn't a git repository.",
                crate::paths::tilde(&facts.cwd)
            ),
            Some(Place::Home) => "The agent works in your home folder.".to_owned(),
            None => format!("The agent works in {}.", crate::paths::tilde(&facts.cwd)),
        };
        let choosing = self.starts_worktree();
        let new_worktree = (facts.place == Some(Place::Main) && !choosing)
            .then(|| crate::keymap::shortcut(Cmd::NewWorktree, cx))
            .flatten();
        let about = self.about.as_ref().filter(|_| !choosing);
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .px(style::column::GUTTER)
                .pb(style::space::S12)
                .children(about.map(|about| branch_about(about, cx)))
                .child(div().flex_1())
                .child(
                    div()
                        .max_w(style::column::MAX_WIDTH)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap_x(style::space::S6)
                        .gap_y(style::space::S4)
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .when(!choosing, |d| d.child(SharedString::from(place)))
                        .when_some(new_worktree, |d, key| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(style::space::S6)
                                    .child(kbd(key, Cap::Outline))
                                    .child("starts in a new worktree instead."),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    /// Says what it was opened on while it never ran.
    pub(crate) fn set_about(&mut self, about: crate::branch_picker::About) {
        self.about = Some(about);
    }

    /// Whether anything is written for its agent that wasn't sent: a
    /// draft, or a prompt that waits.
    pub(crate) fn written(&self, cx: &App) -> bool {
        !self.editor.read(cx).text().trim().is_empty()
            || !self.draft_text(cx).trim().is_empty()
            || self.live_ref(cx).is_some_and(|l| !l.queued.is_empty())
    }

    /// The composer's first rows while the session never ran: why it
    /// can't start its agent or the project's last one, if so, then the
    /// agent it starts, which can change until then, and where it runs.
    pub(super) fn launch_rows(&self, can_act: bool, cx: &Context<Self>) -> Option<Div> {
        let facts = self.blank_facts(cx)?;
        let can_act = can_act && self.mode == super::Mode::Active && !self.launching();
        let own_unavailable = facts.unavailable().is_some();
        let order = self.agent_order(cx);
        // The agents offered that can run, and its own even if it can't
        // or isn't offered.
        let shown: Vec<_> = offered(order.as_deref())
            .iter()
            .copied()
            .filter(|h| *h == facts.harness || facts.availability(*h).ready())
            .collect();
        let agent = if shown.len() > 1 {
            let chip = div()
                .id("blank-harness")
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .h(style::height::H26)
                .px(style::space::S8)
                .rounded(style::radius::R5)
                .bg(style::sel())
                .text_color(style::text())
                .child(mark(facts.harness, style::icon::I14, style::text(), 1.))
                .child(facts.harness.display_name())
                .child(
                    icon(Icon::ChevronDown, style::icon::I10)
                        .flex_none()
                        .text_color(style::faint()),
                )
                .when(own_unavailable, |d| d.opacity(0.4))
                .when(can_act && !self.agent_menu, |d| {
                    let step = crate::keymap::composer_shortcut("cycle-agent", cx);
                    d.tooltip_beside(move |_, cx| {
                        let key = crate::keymap::shortcut(crate::prefix::Cmd::ChooseAgent, cx);
                        let tip = match &step {
                            Some(step) => format!("Choose the agent. {step} steps to the next."),
                            None => "Choose the agent.".to_owned(),
                        };
                        crate::tooltip::keyed(tip, key, cx)
                    })
                })
                .when(can_act, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(style::hover()))
                        .on_menu_click(
                            (cx.entity_id(), "agent-menu"),
                            cx.listener(|this, _, _, cx| {
                                this.agent_menu = !this.agent_menu;
                                this.close_launch_picker();
                                cx.notify();
                            }),
                        )
                });
            let menu = (can_act && self.agent_menu).then(|| {
                let items: Vec<_> = shown
                    .iter()
                    .map(|&h| {
                        let ready = facts.availability(h).ready();
                        MenuItem::action(h.display_name(), h.as_str().to_owned())
                            .checked(h == facts.harness)
                            .enabled(ready)
                            .icon(glyph(h).path(), 14.)
                            .icon_color(match h {
                                Harness::Claude => style::claude(),
                                _ => style::text(),
                            })
                            .icon_image(h == Harness::Agy)
                            .when_some(
                                unavailable(h, &facts.availability(h))
                                    .map(|(reason, _)| reason)
                                    .or_else(|| default_why(facts, h, order.as_deref())),
                                MenuItem::subtitle,
                            )
                    })
                    .collect();
                let this = cx.entity().downgrade();
                let dismiss = this.clone();
                let owner = cx.entity_id();
                anchored_menu(
                    menu_panel(
                        &items,
                        move |name: String, _, cx| {
                            if let Some(h) = Harness::parse(&name) {
                                this.update(cx, |this, cx| {
                                    this.agent_menu = false;
                                    this.set_harness(h, cx);
                                })
                                .ok();
                            }
                        },
                        move |_, cx| {
                            dismiss
                                .update(cx, |this, cx| {
                                    this.agent_menu = false;
                                    cx.notify();
                                })
                                .ok();
                        },
                    )
                    .filterable("Filter agents")
                    .owner((owner, "agent-menu"))
                    .described(96.),
                )
                .id("agent-menu")
                .anchor(gpui::Anchor::TopLeft)
                .offset_y(style::r(4.))
            });
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(
                    div()
                        .relative()
                        .child(chip)
                        .children(menu.map(|m| div().absolute().bottom_0().left_0().child(m))),
                )
        } else if !CHOICES.into_iter().any(|h| facts.availability(h).ready()) {
            // The setup note above lists every agent instead.
            div()
        } else {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .pl(style::space::S8)
                .text_color(style::text2())
                .when(own_unavailable, |d| d.opacity(0.4))
                .child(mark(facts.harness, style::icon::I14, style::text2(), 1.))
                .child(facts.harness.display_name())
        };
        let (icon_kind, kind) = match facts.place {
            Some(Place::Main) => (Icon::Branch, Some("main checkout")),
            Some(Place::Worktree) => (Icon::Branch, Some("worktree")),
            Some(Place::Folder) => (Icon::Folder, Some("folder, no git")),
            Some(Place::Home) => (Icon::Folder, Some("~")),
            None => (Icon::Folder, None),
        };
        let name = match (&facts.project_name, &facts.worktree) {
            (Some(project), Some((_, Some(branch)))) => format!("{project} › {branch}"),
            (Some(project), _) => project.clone(),
            (None, _) => crate::paths::tilde(&facts.cwd),
        };
        let new_location = self.new_worktree_location(cx);
        let location = new_location.unwrap_or_else(|| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_end()
                .gap(style::space::S6)
                .child(
                    icon(icon_kind, style::icon::I12)
                        .flex_none()
                        .text_color(style::muted()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .ty(style::ty::CODE)
                        .text_color(style::text2())
                        .child(name),
                )
                .when_some(kind, |d, kind| {
                    // It gives way before the name does.
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .map(|mut d| {
                                d.style().flex_shrink = Some(1000.);
                                d
                            })
                            .text_color(style::faint())
                            .child(format!("· {kind}"))
                            .beside(style::ty::CAPTION, style::ty::CODE),
                    )
                })
                .into_any_element()
        });
        Some(
            div()
                .flex()
                .flex_col()
                .children(self.setup_note(facts, can_act, cx).or_else(|| {
                    let (note, harness) = own_note(facts)
                        .map(|n| (n, facts.harness))
                        .or_else(|| fallback_note(facts, order.as_deref()))?;
                    let signed_out =
                        matches!(facts.availability(harness), Availability::SignedOut { .. });
                    Some(note.when(signed_out, |n| {
                        n.child(self.sign_in_button("note-sign-in", harness, None, cx))
                    }))
                }))
                .child(
                    div()
                        .flex()
                        .overflow_hidden()
                        .items_center()
                        .gap(style::space::S8)
                        .min_h(style::r(38.))
                        .pl(style::space::S6)
                        .pr(style::space::S12)
                        .border_b_1()
                        .border_color(style::border())
                        .ty(style::ty::LABEL)
                        .whitespace_nowrap()
                        // The new worktree's fields wrap under the agents
                        // when the pane is too narrow for both.
                        .when(self.starts_worktree(), |d| {
                            d.flex_wrap().py(style::space::S4)
                        })
                        .child(agent)
                        .child(location),
                )
                .children(self.new_worktree_error(cx)),
        )
    }

    /// Why the session's harness can't run, over a transcript it can't go
    /// on from until it can.
    pub(super) fn unavailable_banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.blank_facts(cx).is_some() {
            return None;
        }
        let (reason, fix) = self.facts.as_ref()?.unavailable()?;
        let running = self
            .live_ref(cx)
            .is_some_and(|l| matches!(l.state.run, chasm_model::RunState::Running { .. }));
        if running {
            return None;
        }
        let then = if fix.is_empty() {
            String::new()
        } else {
            format!(" {fix}, then send a message.")
        };
        let harness = self.harness();
        let signed_out = matches!(
            self.facts.as_ref()?.availability(harness),
            Availability::SignedOut { .. }
        );
        Some(
            note_row()
                .border_b_1()
                .child(div().flex_1().min_w_0().child(SharedString::from(format!(
                    "{reason}, so this session can't continue.{then}"
                ))))
                .when(signed_out, |row| {
                    row.child(self.sign_in_button("banner-sign-in", harness, None, cx))
                })
                .into_any_element(),
        )
    }

    /// Says the session runs with another profile's accounts than its
    /// project's, which a message resumes it with.
    pub(super) fn other_account_banner(&self) -> Option<AnyElement> {
        let facts = self.facts.as_ref()?;
        let (mine, project, owner) = facts.other_account.as_ref()?;
        let text = match facts.blank {
            true => format!(
                "This session is {mine}'s, in {project}, a {owner} project, so it's listed in \
                 {mine}. It starts with {mine}'s accounts."
            ),
            false => format!(
                "This session ran with {mine}'s accounts in {project}, a {owner} project, so \
                 it's listed in {mine}. Sending a message resumes it with {mine}'s accounts."
            ),
        };
        Some(
            note_row()
                .border_b_1()
                .child(div().flex_1().min_w_0().child(SharedString::from(text)))
                .into_any_element(),
        )
    }

    /// Whether the session never ran and more than one agent can start it.
    pub(super) fn agents_choosable(&self, cx: &App) -> bool {
        let order = self.agent_order(cx);
        self.blank_facts(cx).is_some_and(|f| {
            offered(order.as_deref())
                .iter()
                .filter(|&&h| h == f.harness || f.availability(h).ready())
                .count()
                > 1
        })
    }

    /// Whether the session never ran and its harness can't start it, so
    /// its composer offers none of that harness's settings and doesn't
    /// send.
    pub(crate) fn harness_cant_start(&self, cx: &App) -> bool {
        self.blank_facts(cx)
            .is_some_and(|f| f.unavailable().is_some())
    }

    /// The session's facts while it never ran, shows nothing and holds no
    /// prompt, so it shows where it runs and the agent it starts.
    pub(super) fn blank_facts(&self, cx: &App) -> Option<&Facts> {
        self.facts
            .as_ref()
            .filter(|f| f.blank && self.unstarted(cx) && !self.rows.iter().any(|r| r.key.is_item()))
    }

    /// Whether the session never ran and holds no prompt.
    fn unstarted(&self, cx: &App) -> bool {
        self.live_ref(cx).is_none_or(|l| {
            matches!(l.state.run, chasm_model::RunState::NotStarted {})
                && l.state.open_requests.is_empty()
                && l.queued.is_empty()
                && l.outbox.is_empty()
        })
    }

    /// The harness a handed over session came from while it never ran and
    /// shows nothing after the note saying so: its own harness can still
    /// change, to any other.
    fn handed_from(&self, cx: &App) -> Option<Harness> {
        if !self.facts.as_ref().is_some_and(|f| f.blank) || !self.unstarted(cx) {
            return None;
        }
        let hub = self.hub.read(cx);
        let last = self
            .view(hub, &ScopeId::Main {})?
            .rows
            .values()
            .next_back()?;
        match &last.item.body {
            ItemBody::Notice {
                notice: Notice::HandedOver { harness, .. },
            } => Some(*harness),
            _ => None,
        }
    }

    /// Makes the never-run session start `harness` instead, shown, and
    /// stepped on from by ⇧⇥, until chasmd answers.
    pub(super) fn set_harness(&mut self, harness: Harness, cx: &mut Context<Self>) {
        let action = Action::SetHarness {
            session: self.session,
            harness,
        };
        let choice = super::settings::Choice::Harness {
            harness,
            defaults: self
                .start_defaults
                .get(&harness)
                .cloned()
                .unwrap_or_default(),
            mode: (self.app_config(cx)).and_then(|c| c.default_modes.get(&harness).copied()),
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.unanswered.push((id, choice));
        self.index_changed(cx);
    }

    /// The next harness a never-run session can start, after its own, for
    /// ⇧⇥: any for a blank one, any but the one it came from for one
    /// handed over. Whether there was a harness to change.
    pub(super) fn cycle_harness(&mut self, cx: &mut Context<Self>) -> bool {
        let from = match self.blank_facts(cx) {
            Some(_) => None,
            None => match self.handed_from(cx) {
                Some(from) => Some(from),
                None => return false,
            },
        };
        let Some(facts) = &self.facts else {
            return false;
        };
        if self.mode != super::Mode::Active
            || !self.hub.read(cx).state().can_act()
            || self.launching()
        {
            return true;
        }
        let ready = |h: Harness| Some(h) != from && facts.availability(h).ready();
        let order = self.agent_order(cx);
        if let Some(next) = next_choice(facts.harness, order.as_deref(), ready) {
            self.set_harness(next, cx);
        }
        true
    }
}

/// Why a new session in the project starts `harness`, if it does: the
/// project's last harness, or the first that can run when that can't.
fn default_why(facts: &Facts, harness: Harness, order: Option<&[Harness]>) -> Option<String> {
    if pick(&facts.harnesses, facts.last_harness, order).0 != harness {
        return None;
    }
    Some(match (facts.last_harness, &facts.project_name) {
        (Some(last), Some(project)) if last == harness => format!("last used in {project}"),
        (Some(last), None) if last == harness => "last used".to_owned(),
        _ => "the default".to_owned(),
    })
}

/// The session's own harness can't run, so it can't start, though
/// another can.
fn own_note(facts: &Facts) -> Option<Div> {
    let (reason, fix) = facts.unavailable()?;
    let then = if fix.is_empty() {
        String::new()
    } else {
        format!(" {fix}, or choose another agent.")
    };
    Some(launch_note(format!(
        "{reason}, so this session can't start.{then}"
    )))
}

/// The project's last harness can't run, so the session starts the first
/// that can; with the harness that can't.
fn fallback_note(facts: &Facts, order: Option<&[Harness]>) -> Option<(Div, Harness)> {
    let (first, last) = pick(&facts.harnesses, facts.last_harness, order);
    let last = last.filter(|_| facts.harness == first)?;
    let (reason, fix) = unavailable(last, &facts.availability(last))?;
    let name = last.as_str();
    let fix = if fix.is_empty() {
        String::new()
    } else {
        format!(" {fix} to use {name}.")
    };
    let note = launch_note(format!(
        "{name} was last used here, but {reason}, so this starts {}.{fix}",
        first.display_name()
    ));
    Some((note, last))
}

/// A warning at the top of the composer.
fn launch_note(text: String) -> Div {
    note_row()
        .border_b_1()
        .rounded_t(style::radius::R9)
        .child(div().flex_1().min_w_0().child(SharedString::from(text)))
}

/// A warning's row (`.lnote`): 12px text in the waiting tone.
fn note_row() -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S8)
        .min_h(style::r(30.))
        .px(style::space::S16)
        .py(style::space::S6)
        .border_color(style::border())
        .bg(style::mix(style::wait(), 0.05, style::panel()))
        .ty(style::ty::LABEL)
        .text_color(style::wait())
        .child(
            icon(Icon::Warn, style::icon::I13)
                .flex_none()
                .text_color(style::wait()),
        )
}

/// The glyph that stands for `harness` in a menu, drawn in one colour.
/// Antigravity's coloured mark is drawn as an image instead, which
/// `MenuItem::icon_image` asks for.
fn glyph(harness: Harness) -> Icon {
    match harness {
        Harness::Claude => Icon::Claude,
        Harness::Agy => Icon::Agy,
        Harness::OpenCode => Icon::OpenCode,
        Harness::Pi => Icon::Pi,
        Harness::Codex => Icon::Codex,
    }
}
