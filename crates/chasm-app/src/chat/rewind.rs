//! The rewind dock: what a chat shows in its composer's place while the
//! user chooses the prompt to rewind the session to before, which goes
//! back to the composer. Its prompts are a timeline, oldest first, that
//! ends at now. The one chosen is where the conversation would end: the
//! prompts after it are drawn as going, as the transcript above draws its
//! rows from the same prompt on ([`super::rewinding`]). Under the
//! timeline, what going back there does to the chat, the agent, the files
//! changed since and the agent's background tasks, from chasmd's preview,
//! with the choice to restore the files.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

use chasm_model::{ActionId, Attachment, ItemId, SessionId};
use chasm_protocol::{ActResult, Action, FetchBody, FetchId, FetchReq, RewindFiles, RewindPreview};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, ScrollStrategy, SharedString, Task, UniformListScrollHandle, Window, actions,
    div, prelude::*, px, relative, uniform_list,
};

use super::attachments;
use crate::actions::draft::describe;
use crate::dev_control::maybe_target;
use crate::fmt::plural;
use crate::icons::Icon;
use crate::sheet::{
    Look, button, button_off, checkbox, fetch_error, inline_error, kbd, note, small_action, title,
};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};

/// Paths or tasks a line names before counting the rest.
const NAMED: usize = 3;

/// Gap between the detail's lines, in design px.
const DETAIL_GAP: f32 = 4.;

/// The detail's height, at least: the chat's line, the agent's and the
/// files', which is what a prompt takes until its files are to be
/// restored. Now takes less and leaves the rest empty.
const DETAIL_MIN: f32 = 3. * 18. + 2. * DETAIL_GAP;

/// One prompt row's height, in design px.
const ROW_HEIGHT: f32 = 30.;

/// Vertical gap between prompt rows, in design px.
const ROW_GAP: f32 = 2.;

/// Each uniform-list slot holds one row and half a gap above and below it.
const ROW_PITCH: f32 = ROW_HEIGHT + ROW_GAP;

/// The rows the timeline shows at once, at least and at most: as many as
/// [`LIST_SHARE`] of the window's height holds.
const LIST_ROWS: (f32, f32) = (3., 7.);

/// The share of the window's height the timeline takes at most, so the
/// transcript above the dock keeps most of it.
const LIST_SHARE: f32 = 0.19;

/// Characters kept from a prompt's first non-blank line; wider than a row
/// fits, so truncation happens at the row's edge without cloning or
/// shaping arbitrarily long single-line prompts.
const LABEL_MAX_CHARS: usize = 200;

/// The attachments a row shows before counting the rest.
const CHIPS: usize = 3;

/// How long selection rests on a prompt before asking chasmd for its preview.
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(120);

/// Time on one selection before a pending preview needs visible feedback.
const CHECKING_DELAY: Duration = Duration::from_millis(500);

const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];

actions!(
    rewind,
    [
        Dismiss,
        Confirm,
        ConfirmWithFiles,
        ToggleFiles,
        Previous,
        Next,
        Oldest,
        Now
    ]
);

const KEY_CONTEXT: &str = "RewindDock";

pub fn init(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("enter", Confirm, ctx),
        KeyBinding::new("shift-enter", ConfirmWithFiles, ctx),
        KeyBinding::new("tab", ToggleFiles, ctx),
        KeyBinding::new("up", Previous, ctx),
        KeyBinding::new("ctrl-p", Previous, ctx),
        KeyBinding::new("down", Next, ctx),
        KeyBinding::new("ctrl-n", Next, ctx),
        KeyBinding::new("home", Oldest, ctx),
        KeyBinding::new("end", Now, ctx),
    ]);
}

/// A prompt the session can be rewound to before.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: ItemId,
    /// Its first non-blank line; empty for a prompt of attachments alone.
    pub label: SharedString,
    /// What it carried beside its text.
    pub attachments: Vec<Attachment>,
    /// What the agent did for it, in a sentence such as "Edited 2 files
    /// and ran a command"; empty where it ran nothing.
    pub work: SharedString,
    pub at_ms: i64,
}

impl Prompt {
    /// A timeline entry from a user message's text and attachments, and
    /// what its turn did.
    pub fn from_message(
        id: ItemId,
        text: &str,
        attachments: &[Attachment],
        work: String,
        at_ms: i64,
    ) -> Self {
        Self {
            id,
            label: prompt_label(text),
            attachments: attachments.to_vec(),
            work: work.into(),
            at_ms,
        }
    }
}

fn prompt_label(text: &str) -> SharedString {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    match line {
        Some(line) => match line.char_indices().nth(LABEL_MAX_CHARS) {
            Some((end, _)) => format!("{}…", &line[..end]).into(),
            None => line.to_owned().into(),
        },
        None => SharedString::default(),
    }
}

/// Open at the requested prompt if present, otherwise at now.
fn start_at(prompts: &[Prompt], to: Option<&ItemId>) -> usize {
    to.and_then(|id| prompts.iter().rposition(|p| p.id == *id))
        .unwrap_or(prompts.len())
}

/// What the dock tells the chat it is in.
pub enum RewindEvent {
    /// Another prompt, or now, is chosen.
    Moved,
    /// It is to close, nothing rewound.
    Dismissed,
    /// It is to close, the session rewound.
    Rewound,
}

/// What chasmd says rewinding to before a prompt would do.
enum Preview {
    Checking(FetchId),
    Ready(Box<RewindPreview>),
    /// There was no preview.
    Unavailable(String),
}

pub struct Rewind {
    hub: Entity<SyncHub>,
    session: SessionId,
    /// The agent's name, as its harness is called.
    agent: &'static str,
    /// Oldest first.
    prompts: Vec<Prompt>,
    /// The row after the last prompt is now.
    selected: usize,
    /// Whether rewinding restores the files too.
    files: bool,
    previews: HashMap<ItemId, Preview>,
    /// Fetch IDs currently in flight, mapping back to their prompt.
    in_flight: HashMap<FetchId, ItemId>,
    /// Fetch and feedback timers belong to the current selection.
    preview_timer: Option<Task<()>>,
    show_checking: bool,
    /// Shift+Enter pressed on the chosen prompt before its preview came,
    /// which it waits for: restoring files needs what the preview says.
    queued: bool,
    /// The rewind sent, until chasmd answers it.
    rewinding: Option<ActionId>,
    /// Why the last rewind didn't go ahead.
    error: Option<String>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<RewindEvent> for Rewind {}

impl Focusable for Rewind {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Rewind {
    /// The dock over `prompts`, which aren't empty, at `to` or now, with
    /// the keys.
    pub fn new(
        session: SessionId,
        agent: &'static str,
        prompts: Vec<Prompt>,
        to: Option<&ItemId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let selected = start_at(&prompts, to);
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(selected, ScrollStrategy::Nearest);
        let mut this = Self {
            hub,
            session,
            agent,
            selected,
            prompts,
            files: false,
            previews: HashMap::new(),
            in_flight: HashMap::new(),
            preview_timer: None,
            show_checking: false,
            queued: false,
            rewinding: None,
            error: None,
            scroll,
            focus,
        };
        this.schedule_check(Duration::ZERO, cx);
        // At now, the first key is most likely Up to the latest prompt:
        // its preview is asked for at once, to be there when it is chosen.
        if this.chosen().is_none()
            && let Some(latest) = this.prompts.last().map(|p| p.id.clone())
        {
            this.check_prompt(latest, cx);
        }
        this
    }

    fn chosen(&self) -> Option<&Prompt> {
        self.prompts.get(self.selected)
    }

    /// The prompt the conversation would end before; `None` at now.
    pub fn cut(&self) -> Option<&ItemId> {
        self.chosen().map(|p| &p.id)
    }

    /// The prompts it can go back to, oldest first.
    pub fn prompts(&self) -> impl Iterator<Item = &ItemId> {
        self.prompts.iter().map(|p| &p.id)
    }

    /// The prompts that go with the one chosen, it among them: chasmd's
    /// count once it has said, which takes prompts Chasm didn't send.
    pub fn going(&self) -> usize {
        self.ready()
            .map_or(self.prompts.len() - self.selected, |p| p.prompts as usize)
    }

    /// Takes the session's prompts anew, as chasmd lists those on pages the
    /// transcript hasn't loaded or the pages load. The choice stays on its
    /// prompt, or at now; a chosen prompt no longer listed moves it to now.
    /// While a rewind is on its way, nothing changes.
    pub fn set_prompts(&mut self, prompts: Vec<Prompt>, cx: &mut Context<Self>) {
        if self.rewinding.is_some() || prompts.is_empty() || prompts == self.prompts {
            return;
        }
        let chosen = self.cut().cloned();
        let at = match &chosen {
            Some(id) => prompts.iter().position(|p| p.id == *id),
            None => Some(prompts.len()),
        };
        self.prompts = prompts;
        match at {
            Some(at) => self.selected = at,
            None => {
                self.selected = self.prompts.len();
                self.files = false;
                self.error = None;
                self.schedule_check(Duration::ZERO, cx);
                cx.emit(RewindEvent::Moved);
            }
        }
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Chooses the prompt `id`, if it is one of them.
    pub fn pick(&mut self, id: &ItemId, cx: &mut Context<Self>) {
        if let Some(at) = self.prompts.iter().position(|p| p.id == *id) {
            self.select(at, cx);
        }
    }

    fn preview(&self) -> Option<&Preview> {
        self.chosen().and_then(|p| self.previews.get(&p.id))
    }

    fn preview_pending(&self) -> bool {
        self.chosen().is_some() && matches!(self.preview(), None | Some(Preview::Checking(_)))
    }

    /// The chosen prompt's preview, when it can go ahead.
    fn ready(&self) -> Option<&RewindPreview> {
        match self.preview()? {
            Preview::Ready(p) if p.refused.is_none() => Some(p),
            _ => None,
        }
    }

    /// Asks for the chosen prompt's preview, unless it is had or asked.
    fn check(&mut self, cx: &mut Context<Self>) {
        if let Some(to) = self.chosen().map(|p| p.id.clone()) {
            self.check_prompt(to, cx);
        }
    }

    /// Asks for the preview of the prompt `to`, unless it is had or asked.
    fn check_prompt(&mut self, to: ItemId, cx: &mut Context<Self>) {
        if self.rewinding.is_some() || self.previews.contains_key(&to) {
            return;
        }
        let what = FetchReq::RewindPreview {
            session: self.session,
            to: to.clone(),
        };
        let me = cx.weak_entity();
        let req = (self.hub).update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched));
        self.in_flight.insert(req, to.clone());
        self.previews.insert(to, Preview::Checking(req));
        cx.notify();
    }

    fn schedule_check(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.preview_timer = None;
        self.show_checking = false;
        if !self.preview_pending() {
            return;
        }
        if delay.is_zero() {
            self.check(cx);
        }
        self.preview_timer = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |this, cx| this.check(cx));
            }
            cx.background_executor()
                .timer(CHECKING_DELAY.saturating_sub(delay))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.show_checking = true;
                cx.notify();
            });
        }));
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Some(id) = self.in_flight.remove(&fetched.req) else {
            return;
        };
        let Some(preview) = self.previews.get_mut(&id) else {
            return;
        };
        if !matches!(preview, Preview::Checking(req) if *req == fetched.req) {
            return;
        }
        *preview = match &fetched.body {
            Ok(FetchBody::RewindPreview { preview }) => Preview::Ready(Box::new(preview.clone())),
            Ok(_) => Preview::Unavailable("chasmd answered something else.".into()),
            Err(e) => Preview::Unavailable(format!("It can't be rewound: {}", fetch_error(e))),
        };
        if self.chosen().is_some_and(|p| p.id == id) {
            self.preview_timer = None;
            if std::mem::take(&mut self.queued) {
                self.confirm(true, cx);
            }
            cx.notify();
        }
    }

    fn check_again(&mut self, cx: &mut Context<Self>) {
        if let Some(to) = self.chosen().map(|p| p.id.clone())
            && let Some(Preview::Checking(req)) = self.previews.remove(&to)
        {
            self.in_flight.remove(&req);
        }
        self.schedule_check(Duration::ZERO, cx);
    }

    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.rewinding.is_some() || at > self.prompts.len() || at == self.selected {
            return;
        }
        self.selected = at;
        // Restoring files is chosen for one prompt's files at a time.
        self.files = false;
        self.queued = false;
        self.error = None;
        self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        self.schedule_check(PREVIEW_DEBOUNCE, cx);
        cx.emit(RewindEvent::Moved);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = self.selected.saturating_add_signed(by);
        self.select(at.min(self.prompts.len()), cx);
    }

    /// A digit picks that prompt, counting from the oldest.
    fn digit_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.modified() {
            return;
        }
        if let Some(n @ 1..=9) = key.key.parse::<usize>().ok().filter(|_| key.key.len() == 1) {
            cx.stop_propagation();
            if n <= self.prompts.len() {
                self.select(n - 1, cx);
            }
        }
    }

    fn toggle_files(&mut self, cx: &mut Context<Self>) {
        if self.rewinding.is_none() && self.ready().is_some_and(restorable) {
            self.files = !self.files;
            cx.notify();
        }
    }

    /// Whether Enter and the Rewind button can go ahead: a prompt is
    /// chosen whose preview didn't say no, or hasn't said yet.
    fn can_confirm(&self) -> bool {
        self.rewinding.is_none() && (self.ready().is_some() || self.preview_pending())
    }

    /// Rewinds to before the chosen prompt, restoring the files too if
    /// `files` and they differ. Asked to restore files that can't be, it
    /// doesn't rewind. Before the preview comes, a rewind that keeps the
    /// files goes ahead at once, chasmd refusing it if it can't, and one
    /// that restores them waits for the preview.
    fn confirm(&mut self, files: bool, cx: &mut Context<Self>) {
        if !self.can_confirm() {
            return;
        }
        let Some(preview) = self.ready() else {
            match files {
                true => {
                    self.queued = true;
                    self.error = None;
                    self.schedule_check(Duration::ZERO, cx);
                    cx.notify();
                }
                false => self.send(false, cx),
            }
            return;
        };
        if files && !matches!(preview.files, RewindFiles::Available { .. }) {
            return;
        }
        let files = files && restorable(preview);
        // Show the shared worktree warning before Shift+Enter can restore files.
        if files
            && !self.files
            && matches!(&preview.files, RewindFiles::Available { sharing, .. } if !sharing.is_empty())
        {
            self.toggle_files(cx);
            return;
        }
        self.send(files, cx);
    }

    /// Sends the rewind to before the chosen prompt.
    fn send(&mut self, files: bool, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            self.error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        let Some(to) = self.chosen().map(|p| p.id.clone()) else {
            return;
        };
        let action = Action::Rewind {
            session: self.session,
            to,
            files,
        };
        self.error = None;
        self.rewinding = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if self.rewinding != Some(acked.id) {
            return;
        }
        match &acked.result {
            ActResult::Done { .. } => cx.emit(RewindEvent::Rewound),
            ActResult::Rejected { reason } => {
                self.rewinding = None;
                self.error = Some(format!("Not rewound: {}", describe(reason)));
            }
        }
        cx.notify();
    }

    fn list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.prompts.len() + 1;
        // In design px, as the rows are.
        let room =
            window.viewport_size().height / window.rem_size() * f32::from(chasm_ui::tokens::REM);
        let rows = (room * LIST_SHARE / ROW_PITCH)
            .floor()
            .clamp(LIST_ROWS.0, LIST_ROWS.1);
        div()
            .debug_selector(|| "rewind-list".into())
            .relative()
            .px(style::r(4.))
            .py(style::r(3.))
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::bg())
            .child(
                uniform_list(
                    "rewind-list",
                    count,
                    cx.processor(|this, range: Range<usize>, window, cx| {
                        let now = crate::sidebar::now_ms();
                        range
                            .map(|at| this.timeline_row(at, now, window, cx))
                            .collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .w_full()
                .h(style::r(ROW_PITCH * rows.min(count as f32))),
            )
            .child(chasm_ui::scroll_edges::scroll_edges(
                "chat-rewind-edges",
                &self.scroll,
            ))
    }

    /// Row `at` of the timeline: a prompt, or now after the last of them.
    fn timeline_row(
        &self,
        at: usize,
        now: i64,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let prompt = self.prompts.get(at);
        let selected = at == self.selected;
        // It goes with the one chosen above it.
        let going = prompt.is_some() && at > self.selected;
        let rail = rail(
            match at {
                0 => Line::None,
                at if at <= self.selected => Line::Kept,
                _ => Line::Going,
            },
            match (selected, going || prompt.is_none()) {
                (true, _) => Node::Chosen,
                (false, true) => Node::Open,
                (false, false) => Node::Kept,
            },
            match prompt {
                None => Line::None,
                Some(_) if at < self.selected => Line::Kept,
                Some(_) => Line::Going,
            },
        );
        let ink = match (selected, prompt) {
            (true, _) => style::strong(),
            (false, Some(_)) => style::text(),
            (false, None) => style::muted(),
        };
        let content = match prompt {
            Some(prompt) => self.prompt_content(at, prompt, now, window, cx),
            None => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::r(10.))
                .child(div().flex_none().w(style::r(10.)))
                .child(div().flex_none().ty(style::ty::LABEL).child("Now"))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(style::faint())
                        .child("The conversation as it is")
                        .beside(style::ty::CAPTION, style::ty::LABEL),
                ),
        };
        div()
            .w_full()
            .h(style::r(ROW_PITCH))
            .relative()
            .py(style::r(ROW_GAP / 2.))
            .child(
                div()
                    .id(("rewind-prompt", at))
                    .when(prompt.is_none(), |row| {
                        row.debug_selector(|| "rewind-now-row".to_owned())
                    })
                    .relative()
                    .size_full()
                    .pl(style::r(26.))
                    .pr(style::r(8.))
                    .flex()
                    .items_center()
                    .rounded(style::radius::R7)
                    .cursor_pointer()
                    .text_color(ink)
                    .when(selected, |d| d.bg(style::sel()))
                    .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(at, cx)))
                    .child(content.when(going, |c| c.opacity(0.5)))
                    .children(maybe_target(|| match prompt {
                        Some(_) => format!("rewind-prompt-{}", at + 1),
                        None => "rewind-now".to_owned(),
                    })),
            )
            .child(rail)
            .into_any_element()
    }

    /// A prompt's row: its digit, what it carried, its first line, what
    /// its turn did and when it was sent.
    fn prompt_content(
        &self,
        at: usize,
        prompt: &Prompt,
        now: i64,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let attachments = &prompt.attachments;
        // Alone, they are what the row has to tell the prompt by.
        let named = prompt.label.is_empty();
        let chips: Vec<AnyElement> = (attachments.iter().take(CHIPS).enumerate())
            .map(|(n, a)| {
                attachments::inline_chip(a, named, window, cx)
                    .debug_selector(move || format!("rewind-chip-{}-{}", at + 1, n + 1))
                    .into_any_element()
            })
            .collect();
        let more = attachments.len().saturating_sub(CHIPS);
        let label = match (named, attachments.is_empty()) {
            (false, _) => Some(div().child(prompt.label.clone())),
            (true, true) => Some(
                div()
                    .debug_selector(move || format!("rewind-no-text-{}", at + 1))
                    .text_color(style::faint())
                    .child("No text"),
            ),
            (true, false) => None,
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(style::r(10.))
            .child(
                div()
                    .flex_none()
                    .w(style::r(10.))
                    .flex()
                    .justify_end()
                    .text_color(style::faint())
                    .child(SharedString::new_static(
                        DIGITS.get(at).copied().unwrap_or(""),
                    ))
                    .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
            )
            .child(
                div()
                    .debug_selector(move || format!("rewind-label-{}", at + 1))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .overflow_hidden()
                    .children(chips)
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .debug_selector(move || format!("rewind-more-{}", at + 1))
                                .flex_none()
                                .text_color(style::faint())
                                .child(SharedString::from(format!("+{more}")))
                                .beside(style::ty::CAPTION, style::ty::LABEL),
                        )
                    })
                    .children(label.map(|l| l.min_w_0().truncate().ty(style::ty::LABEL))),
            )
            .when(!prompt.work.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .max_w(relative(0.42))
                        .truncate()
                        .text_color(style::faint())
                        .child(prompt.work.clone())
                        .beside(style::ty::CAPTION, style::ty::LABEL),
                )
            })
            .child(
                div()
                    .flex_none()
                    .min_w(style::r(44.))
                    .flex()
                    .justify_end()
                    .text_color(style::faint())
                    .child(SharedString::from(
                        match crate::sidebar::ago(prompt.at_ms, now) {
                            ago if ago == "now" => ago,
                            ago => format!("{ago} ago"),
                        },
                    ))
                    .beside(style::ty::CAPTION, style::ty::LABEL),
            )
    }

    /// What rewinding to the chosen prompt does, or why it can't: under
    /// the timeline and at least [`DETAIL_MIN`] tall, so the timeline above
    /// it, the buttons below it and the transcript over the dock stay
    /// where they are as selection moves.
    fn detail(&self, cx: &mut Context<Self>) -> gpui::Div {
        let col = div()
            .debug_selector(|| "rewind-detail".into())
            .min_h(style::r(DETAIL_MIN))
            .flex()
            .flex_col()
            .gap(style::r(DETAIL_GAP));
        if self.chosen().is_none() {
            return col
                .child(div().debug_selector(|| "rewind-at-now".into()).child(note(
                    "Nothing is rewound yet. ↑ steps back through your prompts.",
                    style::muted(),
                )))
                .child(note(
                    "The conversation ends before the one you stop at, and that prompt \
                     returns to the composer.",
                    style::faint(),
                ));
        }
        let ready = match self.preview() {
            Some(Preview::Unavailable(message)) => {
                return col.child(inline_error(message)).child(
                    div().flex().child(
                        small_action(("rewind-again", 0), "Check again")
                            .on_click(cx.listener(|this, _, _, cx| this.check_again(cx))),
                    ),
                );
            }
            // Refused, what it would do doesn't apply: only why.
            Some(Preview::Ready(preview)) if preview.refused.is_some() => {
                return col.child(div().debug_selector(|| "rewind-refused".into()).child(note(
                    &format!(
                        "It can't be rewound: {}",
                        preview.refused.as_deref().unwrap_or_default()
                    ),
                    style::fail(),
                )));
            }
            Some(Preview::Ready(preview)) => Some(preview),
            None | Some(Preview::Checking(_)) => None,
        };
        let col = col.child(
            consequence(
                "Chat",
                note(&removed_line(self.going()), style::muted()).truncate(),
            )
            .debug_selector(|| "rewind-removed".into()),
        );
        if self.rewinding.is_some() {
            return col.child(consequence("", busy("Rewinding…", cx)));
        }
        let Some(preview) = ready else {
            return col
                .when(self.queued || self.show_checking, |col| {
                    col.child(consequence(
                        "Files",
                        busy("Looking at what changed since…", cx),
                    ))
                })
                .when_some(self.error.clone(), |col, e| col.child(inline_error(&e)));
        };
        col.child(
            consequence(
                "Agent",
                note(&agent_line(self.agent, preview), style::muted()).truncate(),
            )
            .debug_selector(|| "rewind-agent".into()),
        )
        .when(!preview.tasks.is_empty(), |col| {
            col.child(
                consequence("", note(&tasks_line(&preview.tasks), style::wait()))
                    .debug_selector(|| "rewind-tasks".into()),
            )
        })
        .child(
            consequence("Files", files_part(preview, self.files))
                .debug_selector(|| "rewind-files".into()),
        )
        .when_some(self.error.clone(), |col, e| col.child(inline_error(&e)))
    }
}

/// A stretch of the timeline's rail above or below a row's node.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    None,
    /// Between prompts that stay.
    Kept,
    /// From the chosen prompt on, which goes.
    Going,
}

/// A row's mark on the rail.
#[derive(Clone, Copy, PartialEq)]
enum Node {
    /// A prompt that stays.
    Kept,
    /// Where the conversation would end.
    Chosen,
    /// A prompt that goes, or now while a prompt is chosen.
    Open,
}

/// The rail through a row's slot, at its left: unbroken from row to row,
/// solid down to the chosen prompt and dashed after it.
fn rail(above: Line, node: Node, below: Line) -> gpui::Div {
    let line = |line: Line| {
        let stretch = div().flex_1().w(px(0.));
        match line {
            Line::None => stretch,
            Line::Kept => stretch.border_l_1().border_color(style::stripe()),
            Line::Going => stretch
                .border_l_1()
                .border_dashed()
                .border_color(style::stripe()),
        }
    };
    let dot = |size: f32| div().flex_none().size(style::r(size)).rounded_full();
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(style::r(8.))
        .w(style::r(9.))
        .flex()
        .flex_col()
        .items_center()
        .child(line(above))
        .child(match node {
            Node::Kept => dot(5.).bg(style::faint()),
            Node::Chosen => dot(9.).bg(style::accent()),
            Node::Open => dot(5.).border_1().border_color(style::faint()),
        })
        .child(line(below))
}

/// One line of the detail: what it is about, then what happens to it.
fn consequence(about: &'static str, what: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(style::r(10.))
        .child(
            div()
                .flex_none()
                .w(style::r(38.))
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child(about),
        )
        .child(div().flex_1().min_w_0().child(what))
}

/// A spinner and what it waits for, one text line tall.
fn busy(what: &'static str, cx: &App) -> gpui::Div {
    let ty = style::ty::LABEL;
    div()
        .h(ty.line)
        .flex()
        .items_center()
        .gap(style::r(7.))
        .ty(ty)
        .whitespace_nowrap()
        .text_color(style::muted())
        .child(crate::icons::beside_text(
            crate::icons::status_icon(Icon::StatusRunning, style::icon::I12, style::working()),
            ty,
            cx,
        ))
        .child(what)
}

/// "3 prompts and their replies go; this one returns to the composer."
fn removed_line(after: usize) -> String {
    match after {
        1 => "This prompt and its reply go; the prompt returns to the composer.".into(),
        _ => format!("{after} prompts and their replies go; this one returns to the composer."),
    }
}

/// How `agent` goes on from before the prompt: in its own session as it
/// was then, or, where it can't go back into one, in a new session that
/// gets the conversation kept as `context`.
fn agent_line(agent: &str, preview: &RewindPreview) -> String {
    if preview.joined_turn {
        return format!(
            "{agent} goes back to before the turn this prompt joined; your next prompt \
             carries that turn up to here."
        );
    }
    match preview.context {
        true => {
            format!("{agent} starts a new session; your next prompt carries the conversation kept.")
        }
        false => format!("{agent} continues from before this prompt, with no memory of what goes."),
    }
}

/// "Stopping the agent ends 4 background tasks: a, b, c and 1 more."
fn tasks_line(tasks: &[String]) -> String {
    let (names, rest) = named(tasks.iter().map(String::as_str), tasks.len());
    format!(
        "Stopping the agent ends {}: {names}{rest}.",
        plural(tasks.len(), "background task", "background tasks")
    )
}

/// The files changed since, which stay unless restored, and what restoring
/// them would also touch.
fn files_part(preview: &RewindPreview, restore: bool) -> gpui::Div {
    let col = div().flex().flex_col();
    match &preview.files {
        RewindFiles::Available { changed: 0, .. } => {
            col.child(note("None changed since this prompt.", style::faint()))
        }
        RewindFiles::Unavailable { reason } if reason.is_empty() => {
            col.child(note("Kept as they are.", style::faint()))
        }
        RewindFiles::Unavailable { reason } => col.child(note(
            &format!("Kept as they are; they can't be restored: {reason}"),
            style::faint(),
        )),
        RewindFiles::Available {
            paths,
            changed,
            commits_since,
            sharing,
        } => {
            // One line whatever the names' length: the names give way, the
            // counts and what becomes of the files don't.
            let (names, rest) = changed_line(paths, *changed);
            let line = div()
                .flex()
                .child(note(&names, style::muted()).min_w_0().truncate())
                .child(note(&rest, style::muted()).flex_none().whitespace_nowrap());
            if !restore {
                return col.child(
                    line.child(
                        note("They stay as they are.", style::faint())
                            .flex_none()
                            .ml(style::r(6.))
                            .whitespace_nowrap(),
                    ),
                );
            }
            col.child(line)
                .child(
                    note(&restored_line(*commits_since), style::text())
                        .debug_selector(|| "rewind-restoring".into()),
                )
                .when(!sharing.is_empty(), |col| {
                    col.child(
                        note(
                            &format!(
                                "Restoring can also undo edits by {} in this worktree.",
                                sharing.join(", ")
                            ),
                            style::wait(),
                        )
                        .debug_selector(|| "rewind-sharing-warning".into()),
                    )
                })
        }
    }
}

/// What restoring the files does to them, and to the commits made since.
fn restored_line(commits_since: u64) -> String {
    match commits_since {
        0 => "Restored to how they were before this prompt.".into(),
        n => format!(
            "Restored to before this prompt; the branch keeps its {}.",
            plural(n as usize, "commit", "commits")
        ),
    }
}

/// "a, b, c" and " and 2 more": the first few of `total` names, and how
/// many more there are, if any.
fn named<'a>(names: impl Iterator<Item = &'a str>, total: usize) -> (String, String) {
    let named: Vec<&str> = names.take(NAMED).collect();
    let rest = match total.saturating_sub(named.len()) {
        0 => String::new(),
        rest => format!(" and {rest} more"),
    };
    (named.join(", "), rest)
}

/// "5 files changed since: a, b, c" and " and 2 more."
fn changed_line(paths: &[(char, String)], changed: u32) -> (String, String) {
    let names = paths.iter().map(|(_, p)| crate::paths::basename(p));
    let (names, rest) = named(names, changed as usize);
    (
        format!(
            "{} changed since: {names}",
            plural(changed as usize, "file", "files")
        ),
        format!("{rest}."),
    )
}

/// Whether the preview's files can be restored and differ.
fn restorable(preview: &RewindPreview) -> bool {
    matches!(preview.files, RewindFiles::Available { changed, .. } if changed > 0)
}

impl Render for Rewind {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A prompt whose preview didn't say no offers to, or one not said yet.
        let can_rewind = self.can_confirm();
        let ready = self.ready();
        let restore = ready.is_some_and(restorable);
        let files = self.files && restore;
        let (label, look) = if files {
            ("Rewind and restore files", Look::Danger)
        } else {
            ("Rewind", Look::Plain)
        };
        let head = div()
            .flex()
            .items_center()
            .gap(style::r(9.))
            .child(title("Rewind", "", cx).flex_none())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .ty_beside(style::ty::CAPTION, crate::sheet::TITLE, cx)
                    .text_color(style::faint())
                    .child(
                        "Choose where the conversation ends. You can undo it until you send \
                         another prompt.",
                    ),
            );
        // Cancel and Rewind are always there, Rewind dimmed while there is
        // nothing to rewind to, so neither moves as selection does.
        let foot = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(restore, |foot| {
                foot.child(
                    checkbox("rewind-files-too", "Also restore files", Some("⇥"), files)
                        .relative()
                        .children(maybe_target(|| "rewind-files-too"))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_files(cx))),
                )
            })
            .child(div().flex_1())
            .child(
                button("rewind-cancel", "Cancel", Look::Quiet)
                    .debug_selector(|| "rewind-cancel".into())
                    .relative()
                    .child(kbd("esc", Look::Quiet))
                    .children(maybe_target(|| "rewind-cancel"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RewindEvent::Dismissed))),
            )
            .child(
                if can_rewind {
                    button("rewind-confirm", label, look)
                        .debug_selector(|| "rewind-confirm".into())
                        .relative()
                        .children(maybe_target(|| "rewind-confirm"))
                        .on_click(cx.listener(move |this, _, _, cx| this.confirm(files, cx)))
                } else {
                    button_off("rewind-confirm", label, look)
                        .debug_selector(|| "rewind-confirm-off".into())
                }
                .child(kbd("↵", look)),
            );
        let focused = self.focus.is_focused(window);
        div()
            .id("rewind-dock")
            .debug_selector(|| "rewind-dock".into())
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(style::r(10.))
            .px(style::r(14.))
            .pt(style::r(11.))
            .pb(style::r(12.))
            .rounded(style::radius::R10)
            .border_1()
            .border_color(if focused {
                style::accent()
            } else {
                style::edge()
            })
            .bg(style::panel())
            .when(focused, |dock| {
                dock.child(chasm_ui::focus_ring(
                    style::radius::R10,
                    px(1.),
                    px(3.),
                    style::ring().into(),
                ))
            })
            .on_key_down(cx.listener(Self::digit_key))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RewindEvent::Dismissed)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(this.files, cx)))
            .on_action(cx.listener(|this, _: &ConfirmWithFiles, _, cx| this.confirm(true, cx)))
            .on_action(cx.listener(|this, _: &ToggleFiles, _, cx| this.toggle_files(cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Oldest, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &Now, _, cx| this.select(this.prompts.len(), cx)))
            .child(head)
            .child(self.list(window, cx))
            .child(self.detail(cx))
            .child(foot)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    fn preview(refused: Option<&str>) -> RewindPreview {
        RewindPreview {
            prompts: 2,
            refused: refused.map(str::to_owned),
            files: RewindFiles::Unavailable {
                reason: String::new(),
            },
            tasks: Vec::new(),
            context: false,
            joined_turn: false,
        }
    }

    fn changed(n: u32) -> RewindPreview {
        RewindPreview {
            files: RewindFiles::Available {
                paths: vec![('M', "src/a.rs".into())],
                changed: n,
                commits_since: 0,
                sharing: Vec::new(),
            },
            ..preview(None)
        }
    }

    fn id(n: usize) -> ItemId {
        ItemId::message_block(chasm_model::RunSeq(n as u32), "m", 0)
    }

    fn prompt(n: usize) -> Prompt {
        Prompt::from_message(id(n), &format!("prompt {n}"), &[], String::new(), 0)
    }

    fn pasted() -> Attachment {
        Attachment::Text {
            blob: "a".repeat(64).parse().unwrap(),
            bytes: 6,
            lines: 1,
        }
    }

    fn frames(cx: &mut VisualTestContext) {
        for _ in 0..8 {
            cx.run_until_parked();
            if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
                break;
            }
        }
    }

    fn shows(cx: &mut VisualTestContext, selector: &'static str) -> bool {
        cx.debug_bounds(selector).is_some()
    }

    fn mount(cx: &mut TestAppContext, prompts: usize) -> (Entity<Rewind>, &mut VisualTestContext) {
        mount_at(cx, prompts, Some(prompt(prompts).id))
    }

    fn mount_at(
        cx: &mut TestAppContext,
        prompts: usize,
        to: Option<ItemId>,
    ) -> (Entity<Rewind>, &mut VisualTestContext) {
        mount_with(cx, (1..=prompts).map(prompt).collect(), to)
    }

    fn mount_with(
        cx: &mut TestAppContext,
        prompts: Vec<Prompt>,
        to: Option<ItemId>,
    ) -> (Entity<Rewind>, &mut VisualTestContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            init(cx);
        });
        cx.add_window_view(|window, cx| {
            Rewind::new(
                format!("{:026}", 1).parse().unwrap(),
                "Claude Code",
                prompts,
                to.as_ref(),
                window,
                cx,
            )
        })
    }

    /// What the dock told the chat, oldest first.
    fn events(dock: &Entity<Rewind>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<&'static str>>> {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let told = seen.clone();
        cx.update(|_, cx| {
            cx.subscribe(dock, move |_, event: &RewindEvent, _| {
                told.borrow_mut().push(match event {
                    RewindEvent::Moved => "moved",
                    RewindEvent::Dismissed => "dismissed",
                    RewindEvent::Rewound => "rewound",
                });
            })
            .detach();
        });
        seen
    }

    /// Gives the chosen prompt `preview`, as chasmd's answer would.
    fn answer(dock: &Entity<Rewind>, preview: RewindPreview, cx: &mut VisualTestContext) {
        dock.update(cx, |dock, cx| {
            let id = dock.chosen().unwrap().id.clone();
            dock.previews.insert(id, Preview::Ready(Box::new(preview)));
            cx.notify();
        });
        frames(cx);
    }

    /// Gives the chosen prompt `preview` as chasmd's answer to the fetch
    /// the dock sent for it.
    fn arrive(dock: &Entity<Rewind>, preview: RewindPreview, cx: &mut VisualTestContext) {
        dock.update(cx, |dock, cx| {
            let id = dock.chosen().unwrap().id.clone();
            let Some(Preview::Checking(req)) = dock.previews.get(&id) else {
                panic!("no fetch in flight for the chosen prompt");
            };
            let fetched = Fetched {
                req: *req,
                body: Ok(FetchBody::RewindPreview { preview }),
            };
            dock.fetched(&fetched, cx);
        });
        frames(cx);
    }

    /// ⇧↵ before the preview has come waits for it, then goes ahead as
    /// it would have: offline here, so it says chasmd isn't connected.
    /// Moving on meanwhile drops it.
    #[gpui::test]
    fn shift_enter_before_the_preview_waits_for_it(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 2);
        let error = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.error.clone());
        frames(cx);
        cx.simulate_keystrokes("shift-enter");
        assert!(dock.read_with(cx, |d, _| d.queued));
        assert_eq!(error(cx), None);
        arrive(&dock, changed(2), cx);
        assert!(!dock.read_with(cx, |d, _| d.queued));
        assert_eq!(error(cx).as_deref(), Some("chasmd isn't connected."));

        cx.simulate_keystrokes("up");
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-enter");
        assert!(dock.read_with(cx, |d, _| d.queued));
        cx.simulate_keystrokes("down");
        assert!(!dock.read_with(cx, |d, _| d.queued));
    }

    /// A refused rewind says only why: not what it would do.
    #[gpui::test]
    fn a_refused_rewind_says_only_why(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 1);
        answer(
            &dock,
            preview(Some("the agent can't go back to an earlier prompt")),
            cx,
        );
        assert!(shows(cx, "rewind-refused"));
        assert!(!shows(cx, "rewind-removed"));
        assert!(!shows(cx, "rewind-confirm"));

        answer(&dock, preview(None), cx);
        assert!(!shows(cx, "rewind-refused"));
        assert!(shows(cx, "rewind-removed"));
        assert!(shows(cx, "rewind-agent"));
        assert!(shows(cx, "rewind-confirm"));

        // Files that can't be restored say why, in one line.
        let mut p = preview(None);
        p.files = RewindFiles::Unavailable {
            reason: "the session's directory isn't in a git repository".into(),
        };
        answer(&dock, p, cx);
        assert!(shows(cx, "rewind-files"));
        assert!(shows(cx, "rewind-confirm"));

        // Nor with no preview at all.
        dock.update(cx, |dock, cx| {
            let id = dock.chosen().unwrap().id.clone();
            let gone = Preview::Unavailable("It can't be rewound: gone".into());
            dock.previews.insert(id, gone);
            cx.notify();
        });
        frames(cx);
        assert!(!shows(cx, "rewind-confirm"));
    }

    /// Open at now, nothing is chosen: no prompt is asked about, Rewind
    /// is off and Enter does nothing. One step up chooses the latest
    /// prompt, and one down is back at now.
    #[gpui::test]
    fn now_rewinds_nothing_and_one_up_chooses_the_latest_prompt(cx: &mut TestAppContext) {
        let (dock, cx) = mount_at(cx, 3, None);
        let seen = events(&dock, cx);
        frames(cx);
        assert!(shows(cx, "rewind-at-now"));
        assert!(shows(cx, "rewind-confirm-off"));
        assert!(!shows(cx, "rewind-confirm"));
        assert!(!shows(cx, "rewind-removed"));
        cx.simulate_keystrokes("down enter shift-enter tab");
        dock.read_with(cx, |d, _| {
            assert!(d.chosen().is_none());
            assert!(d.cut().is_none());
            assert!(d.preview_timer.is_none());
            // Only the latest prompt is asked about, ahead of Up.
            assert_eq!(d.previews.keys().collect::<Vec<_>>(), [&id(3)]);
            assert!(d.rewinding.is_none());
            assert!(!d.files);
        });
        assert!(seen.borrow().is_empty(), "nothing moved or closed");
        cx.simulate_keystrokes("up");
        assert_eq!(dock.read_with(cx, |d, _| d.selected), 2);
        assert_eq!(dock.read_with(cx, |d, _| d.cut().cloned()), Some(id(3)));
        frames(cx);
        assert!(!shows(cx, "rewind-at-now"));
        assert!(shows(cx, "rewind-removed"));
        cx.simulate_keystrokes("4");
        assert_eq!(dock.read_with(cx, |d, _| d.selected), 2);
        cx.simulate_keystrokes("down");
        assert!(dock.read_with(cx, |d, _| d.chosen().is_none()));
        frames(cx);
        assert!(shows(cx, "rewind-at-now"));
        assert_eq!(*seen.borrow(), ["moved", "moved"]);
    }

    /// The keys move through the prompts, the latest first chosen; each
    /// prompt chosen is checked once selection rests on it.
    #[gpui::test]
    fn the_keys_choose_a_prompt(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 3);
        let at = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.selected);
        let asked = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.previews.len());
        frames(cx);
        assert_eq!((at(cx), asked(cx)), (2, 1));
        cx.simulate_keystrokes("up");
        assert_eq!((at(cx), asked(cx)), (1, 1));
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!((at(cx), asked(cx)), (1, 2));
        cx.simulate_keystrokes("ctrl-p up");
        assert_eq!(at(cx), 0, "past the oldest");
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(asked(cx), 3);
        cx.simulate_keystrokes("down");
        assert_eq!(at(cx), 1);
        cx.simulate_keystrokes("3");
        assert_eq!((at(cx), asked(cx)), (2, 3));
        cx.simulate_keystrokes("9");
        assert_eq!(at(cx), 2, "a digit past the list");
        cx.simulate_keystrokes("home");
        assert_eq!(at(cx), 0, "the oldest prompt");
        cx.simulate_keystrokes("end");
        assert_eq!(at(cx), 3, "now");
        cx.simulate_keystrokes("ctrl-n");
        assert_eq!(at(cx), 3, "past now");
    }

    /// A click chooses a row, now too, and tells the chat each time the
    /// choice moves; the row already chosen tells it nothing.
    #[gpui::test]
    fn a_click_chooses_a_row(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 3);
        let seen = events(&dock, cx);
        frames(cx);
        let click = |cx: &mut VisualTestContext, row: &'static str| {
            let at = cx.debug_bounds(row).unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
        };
        click(cx, "rewind-label-1");
        assert_eq!(dock.read_with(cx, |d, _| d.cut().cloned()), Some(id(1)));
        assert_eq!(dock.read_with(cx, |d, _| d.going()), 3);
        frames(cx);
        click(cx, "rewind-label-1");
        assert_eq!(*seen.borrow(), ["moved"]);
        click(cx, "rewind-now-row");
        assert!(dock.read_with(cx, |d, _| d.cut().is_none()));
        assert_eq!(*seen.borrow(), ["moved", "moved"]);
        // The chat picks by ID, as a click on a prompt in its transcript.
        dock.update(cx, |d, cx| {
            d.pick(&id(9), cx);
            d.pick(&id(2), cx);
        });
        assert_eq!(dock.read_with(cx, |d, _| d.selected), 1);
        assert_eq!(*seen.borrow(), ["moved", "moved", "moved"]);
    }

    /// Esc and Cancel close with nothing rewound; neither sends a rewind.
    #[gpui::test]
    fn esc_and_cancel_close_without_rewinding(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 2);
        let seen = events(&dock, cx);
        answer(&dock, preview(None), cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(*seen.borrow(), ["dismissed"]);
        let cancel = cx.debug_bounds("rewind-cancel").unwrap().center();
        cx.simulate_click(cancel, gpui::Modifiers::none());
        assert_eq!(*seen.borrow(), ["dismissed", "dismissed"]);
        assert!(dock.read_with(cx, |d, _| d.rewinding.is_none()));
    }

    /// Enter rewinds to before the chosen prompt, as the button does, even
    /// before chasmd has said what it would do: offline here, so each says
    /// chasmd isn't connected and the dock stays.
    #[gpui::test]
    fn enter_and_the_button_rewind_to_the_chosen_prompt(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 2);
        let seen = events(&dock, cx);
        let error = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.error.clone());
        frames(cx);
        assert!(shows(cx, "rewind-confirm"));
        cx.simulate_keystrokes("enter");
        assert_eq!(error(cx).as_deref(), Some("chasmd isn't connected."));
        frames(cx);
        answer(&dock, preview(None), cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(error(cx).as_deref(), Some("chasmd isn't connected."));
        // Moving on forgets why the last one didn't go ahead.
        cx.simulate_keystrokes("up");
        assert_eq!(error(cx), None);
        answer(&dock, preview(None), cx);
        let confirm = cx.debug_bounds("rewind-confirm").unwrap().center();
        cx.simulate_click(confirm, gpui::Modifiers::none());
        assert_eq!(error(cx).as_deref(), Some("chasmd isn't connected."));
        assert_eq!(*seen.borrow(), ["moved"], "it stays open");
    }

    /// A prompt of attachments alone is told by them: its row names each
    /// in a chip instead of a line of text. Beside text, the chips only
    /// show; past [`CHIPS`] the rest are counted.
    #[gpui::test]
    fn a_prompt_of_attachments_alone_shows_them(cx: &mut TestAppContext) {
        let alone = Prompt::from_message(id(1), "  \n", &[pasted()], String::new(), 0);
        assert!(alone.label.is_empty());
        let both = Prompt::from_message(
            id(2),
            "see this",
            &vec![pasted(); 5],
            "Ran a command".into(),
            0,
        );
        let neither = Prompt::from_message(id(3), "", &[], String::new(), 0);
        let (_dock, cx) = mount_with(cx, vec![alone, both, neither], None);
        frames(cx);
        let width = |cx: &mut VisualTestContext, chip: &'static str| {
            cx.debug_bounds(chip).map(|b| b.size.width)
        };
        let named = width(cx, "rewind-chip-1-1").expect("the prompt's attachment");
        let bare = width(cx, "rewind-chip-2-1").expect("the attachments beside text");
        assert!(named > bare, "alone, the chip carries its name");
        assert!(shows(cx, "rewind-chip-2-3"));
        assert!(!shows(cx, "rewind-chip-2-4"), "the rest are counted");
        assert!(shows(cx, "rewind-more-2"));
        assert!(!shows(cx, "rewind-more-1"));
        assert!(!shows(cx, "rewind-chip-3-1"));
        assert!(shows(cx, "rewind-no-text-3"));
        assert!(!shows(cx, "rewind-no-text-1"));
    }

    /// Stepping across prompts before the debounce elapses asks chasmd only
    /// for the prompt selection rests on, and returning to one already
    /// checked cancels any pending fetch.
    #[gpui::test]
    fn rapid_movement_fetches_only_where_selection_rests(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 5);
        let asked = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.previews.len());
        frames(cx);
        assert_eq!(asked(cx), 1, "initial selection fetches at once");

        let step = PREVIEW_DEBOUNCE / 3;
        for _ in 0..4 {
            cx.simulate_keystrokes("up");
            cx.executor().advance_clock(step);
            cx.run_until_parked();
        }
        assert_eq!(asked(cx), 1, "intermediate rows aren't fetched");

        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(asked(cx), 2, "final row is fetched once selection rests");
        assert!(
            dock.read_with(cx, |d, _| d.previews.contains_key(&d.prompts[0].id)),
            "preview is for the resting prompt"
        );

        // Moving onto an unchecked row and back onto a checked one cancels
        // the pending fetch.
        cx.simulate_keystrokes("down");
        cx.executor().advance_clock(step);
        cx.simulate_keystrokes("up");
        cx.executor().advance_clock(PREVIEW_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(asked(cx), 2);
    }

    /// Tab restores the files too, only when there are files to.
    #[gpui::test]
    fn tab_restores_the_files_too_only_when_they_changed(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 1);
        let files = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.files);
        answer(&dock, changed(0), cx);
        cx.simulate_keystrokes("tab");
        assert!(!files(cx));
        assert!(!shows(cx, "rewind-restoring"));

        answer(&dock, changed(2), cx);
        cx.simulate_keystrokes("tab");
        assert!(files(cx));
        cx.simulate_keystrokes("tab");
        assert!(!files(cx));
    }

    #[gpui::test]
    fn shared_worktree_warning_follows_restore_choice(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 1);
        let mut p = changed(2);
        if let RewindFiles::Available { sharing, .. } = &mut p.files {
            sharing.push("Other session".into());
        }
        answer(&dock, p, cx);
        assert!(!shows(cx, "rewind-sharing-warning"));
        cx.simulate_keystrokes("shift-enter");
        frames(cx);
        assert!(shows(cx, "rewind-sharing-warning"));
        assert!(dock.read_with(cx, |d, _| d.error.is_none()));
        cx.simulate_keystrokes("tab");
        frames(cx);
        assert!(!shows(cx, "rewind-sharing-warning"));
    }

    /// Moving to another prompt doesn't carry the choice to restore files.
    #[gpui::test]
    fn moving_unchooses_restoring_files(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 2);
        answer(&dock, changed(2), cx);
        cx.simulate_keystrokes("tab");
        assert!(dock.read_with(cx, |d, _| d.files));
        cx.simulate_keystrokes("up");
        answer(&dock, changed(5), cx);
        assert!(!dock.read_with(cx, |d, _| d.files));
    }

    /// ⇧↵ asks to restore files: where they can't be, it doesn't rewind
    /// at all. Where none changed, it rewinds (offline here, so it says
    /// chasmd isn't connected).
    #[gpui::test]
    fn shift_enter_rewinds_only_if_files_can_be_restored(cx: &mut TestAppContext) {
        let (dock, cx) = mount(cx, 1);
        let error = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.error.clone());
        let mut p = preview(None);
        p.files = RewindFiles::Unavailable {
            reason: "not in git".into(),
        };
        answer(&dock, p, cx);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(error(cx), None);

        answer(&dock, changed(0), cx);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(error(cx).as_deref(), Some("chasmd isn't connected."));
    }

    /// What goes is counted from the chosen prompt to the last, until
    /// chasmd says how many go, which takes prompts Chasm didn't list.
    #[gpui::test]
    fn what_goes_is_chasmds_count_once_it_has_said(cx: &mut TestAppContext) {
        let (dock, cx) = mount_at(cx, 4, None);
        let going = |cx: &mut VisualTestContext| dock.read_with(cx, |d, _| d.going());
        assert_eq!(going(cx), 0, "nothing at now");
        cx.simulate_keystrokes("2");
        assert_eq!(going(cx), 3);
        let mut said = preview(None);
        said.prompts = 5;
        answer(&dock, said, cx);
        assert_eq!(going(cx), 5);
        // A refusal counts nothing.
        answer(&dock, preview(Some("no")), cx);
        assert_eq!(going(cx), 3);
    }

    #[test]
    fn the_files_line_names_a_few_and_counts_the_rest() {
        let paths = |names: &[&str]| -> Vec<(char, String)> {
            names.iter().map(|n| ('M', format!("src/{n}"))).collect()
        };
        let line = |names: &[&str], changed| {
            let (names, rest) = changed_line(&paths(names), changed);
            names + &rest
        };
        assert_eq!(line(&["a.rs"], 1), "1 file changed since: a.rs.");
        assert_eq!(
            line(&["a.rs", "b.rs", "c.rs", "d.rs"], 6),
            "6 files changed since: a.rs, b.rs, c.rs and 3 more."
        );
    }

    #[test]
    fn the_lines_count_what_goes_and_what_ends() {
        assert_eq!(
            removed_line(1),
            "This prompt and its reply go; the prompt returns to the composer."
        );
        assert_eq!(
            removed_line(3),
            "3 prompts and their replies go; this one returns to the composer."
        );
        let tasks: Vec<String> = ["a", "b", "c", "d"].map(str::to_owned).into();
        assert_eq!(
            tasks_line(&tasks[..1]),
            "Stopping the agent ends 1 background task: a."
        );
        assert_eq!(
            tasks_line(&tasks),
            "Stopping the agent ends 4 background tasks: a, b, c and 1 more."
        );
        assert_eq!(
            restored_line(0),
            "Restored to how they were before this prompt."
        );
        assert_eq!(
            restored_line(2),
            "Restored to before this prompt; the branch keeps its 2 commits."
        );
    }

    /// The agent goes on in its session as it was before the prompt, or,
    /// where it can't go back into one, in a new one given what is kept.
    #[test]
    fn the_agent_line_says_how_it_goes_on() {
        assert_eq!(
            agent_line("Claude Code", &preview(None)),
            "Claude Code continues from before this prompt, with no memory of what goes."
        );
        let afresh = RewindPreview {
            context: true,
            ..preview(None)
        };
        assert_eq!(
            agent_line("Pi", &afresh),
            "Pi starts a new session; your next prompt carries the conversation kept."
        );
        let joined = RewindPreview {
            joined_turn: true,
            ..preview(None)
        };
        assert_eq!(
            agent_line("Codex", &joined),
            "Codex goes back to before the turn this prompt joined; your next prompt \
             carries that turn up to here."
        );
    }

    /// The timeline, the detail and both buttons keep their place and
    /// size whatever is chosen and whatever chasmd says of it, so the
    /// transcript over the dock stays put; only what the detail says
    /// changes. Choosing to restore files adds what that does under the
    /// files' line, and nothing above it moves.
    #[gpui::test]
    fn the_choice_moves_nothing_but_the_highlight(cx: &mut TestAppContext) {
        let (dock, cx) = mount_at(cx, 4, None);
        frames(cx);
        let layout = |cx: &mut VisualTestContext| {
            let confirm = cx
                .debug_bounds("rewind-confirm")
                .or_else(|| cx.debug_bounds("rewind-confirm-off"));
            (
                cx.debug_bounds("rewind-list").unwrap(),
                cx.debug_bounds("rewind-detail").unwrap(),
                cx.debug_bounds("rewind-cancel").unwrap(),
                confirm.expect("Rewind is always drawn"),
                cx.debug_bounds("rewind-dock").unwrap(),
            )
        };
        let now = layout(cx);
        assert!(!shows(cx, "rewind-confirm"), "now has nothing to rewind");

        let same = |what: &str, cx: &mut VisualTestContext| {
            frames(cx);
            assert_eq!(layout(cx), now, "{what}");
        };
        cx.simulate_keystrokes("up");
        same("a prompt whose preview is pending", cx);
        dock.update(cx, |dock, cx| {
            dock.show_checking = true;
            cx.notify();
        });
        same("a preview that is taking a while", cx);

        answer(&dock, changed(0), cx);
        assert!(shows(cx, "rewind-confirm"));
        same("a prompt with no files changed", cx);

        let mut files = changed(6);
        if let RewindFiles::Available { paths, .. } = &mut files.files {
            *paths = (0..4)
                .map(|n| ('M', format!("src/a_rather_long_module_name_{n}.rs")))
                .collect();
        }
        answer(&dock, files.clone(), cx);
        assert!(shows(cx, "rewind-files"));
        same("a prompt with files changed", cx);

        cx.simulate_keystrokes("1");
        same("another prompt, pending", cx);
        answer(&dock, preview(Some("it was compacted away")), cx);
        assert!(shows(cx, "rewind-refused"));
        same("a refused prompt", cx);

        cx.simulate_keystrokes("2");
        dock.update(cx, |dock, cx| {
            let id = dock.chosen().unwrap().id.clone();
            let gone = Preview::Unavailable("It can't be rewound: gone".into());
            dock.previews.insert(id, gone);
            cx.notify();
        });
        same("a prompt with no preview", cx);

        cx.simulate_keystrokes("down down down");
        assert!(dock.read_with(cx, |d, _| d.chosen().is_none()));
        same("back at now", cx);

        cx.simulate_keystrokes("up");
        answer(&dock, files, cx);
        cx.simulate_keystrokes("tab");
        frames(cx);
        assert!(shows(cx, "rewind-restoring"));
        let restoring = layout(cx);
        assert_eq!(restoring.0, now.0);
        assert_eq!(restoring.1.origin, now.1.origin);
        assert!(restoring.1.size.height > now.1.size.height);
    }

    /// The timeline shows as many rows as a share of the window holds,
    /// between three and seven, and no more than it has.
    #[gpui::test]
    fn the_timeline_leaves_the_window_to_the_transcript(cx: &mut TestAppContext) {
        let (_dock, cx) = mount_at(cx, 12, None);
        let rows = |height: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(900.), px(height)));
            frames(cx);
            let list = cx.debug_bounds("rewind-list").unwrap().size.height;
            // Less its padding and border.
            ((list - px(8.)) / px(ROW_PITCH)).round() as usize
        };
        assert_eq!(rows(400., cx), 3);
        assert_eq!(rows(860., cx), 5);
        assert_eq!(rows(1600., cx), 7);
    }

    #[gpui::test]
    fn a_short_timeline_is_as_tall_as_its_rows(cx: &mut TestAppContext) {
        let (_dock, cx) = mount_at(cx, 1, None);
        cx.simulate_resize(gpui::size(px(900.), px(1600.)));
        frames(cx);
        let list = cx.debug_bounds("rewind-list").unwrap().size.height;
        assert_eq!(list, px(2. * ROW_PITCH + 8.));
    }

    #[test]
    fn the_list_starts_at_the_prompt_asked_for() {
        let prompts: Vec<Prompt> = (1..=3).map(prompt).collect();
        assert_eq!(start_at(&prompts, Some(&prompts[0].id)), 0);
        assert_eq!(start_at(&prompts, Some(&prompt(9).id)), 3);
        assert_eq!(start_at(&prompts, None), 3);
    }

    #[test]
    fn prompt_label_takes_first_non_blank_line_and_caps_length() {
        assert_eq!(
            prompt_label("\n  \n  hello world  \nsecond line"),
            "hello world"
        );
        assert_eq!(prompt_label("   \n\t"), "");
        assert_eq!(prompt_label(""), "");
        let long = "a".repeat(LABEL_MAX_CHARS + 50);
        let capped = prompt_label(&long);
        assert_eq!(capped.chars().count(), LABEL_MAX_CHARS + 1);
        assert!(capped.ends_with('…'));
    }
}
