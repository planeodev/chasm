//! AppKit-style pop-up and context menus, drawn in the window.

use crate::tip::Beside as _;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    Anchor, AnyElement, App, ClickEvent, ElementId, FocusHandle, FontWeight, Hsla, IntoElement,
    MouseButton, MouseDownEvent, Pixels, Point, Rems, RenderOnce, ScrollHandle, SharedString,
    Window, anchored, deferred, div, ease_out_quint, img, point, prelude::*, px, svg,
};

use crate::assets::CHEVRON_RIGHT_ICON;
use crate::emoji::{Emoji, is_emoji};
use crate::in_view::{in_view, width_of};
use crate::shadow;
use crate::tokens::ty::{self, Typed};
use crate::tokens::{REM, border, color, motion, r, radius};

#[derive(Clone)]
pub struct MenuItem<A> {
    pub label: SharedString,
    pub checked: bool,
    /// Disabled items are drawn dimmed and can't be picked.
    pub enabled: bool,
    /// `None` draws a separator, or a heading with `heading`.
    pub action: Option<A>,
    /// Faint text at the row's end, such as a time.
    pub detail: Option<SharedString>,
    /// Muted text after the label, such as where it belongs: a long label
    /// is cut short to leave it room.
    pub aside: Option<SharedString>,
    /// Draws the label as a section heading; it has no action.
    pub heading: bool,
    /// An icon before the label: an asset path and its size in pixels.
    pub icon: Option<(SharedString, f32)>,
    /// The icon's color, where it stands for a state; muted otherwise.
    pub icon_color: Option<Hsla>,
    /// A second, smaller line under the label, which makes the row tall.
    pub subtitle: Option<SharedString>,
    /// Draws the label in the fail colour: the item ends something.
    pub danger: bool,
    /// Draws the icon as an image in its own colours, not as a one-colour
    /// glyph in `icon_color`.
    pub icon_image: bool,
    /// A bitmap before the label.
    pub picture: Option<Picture>,
    /// An animated spinner preview before the label: style, SVG asset path,
    /// and size in pixels.
    pub spinner: Option<(chasm_config::SpinnerStyle, &'static str, f32)>,
    /// A solid 8 px colour swatch dot before the label.
    pub swatch: Option<Hsla>,
    /// An emoji before the label, in a column of its own.
    pub emoji: Option<SharedString>,
    /// Lowercase words, spaces between, that a filter finds the row by,
    /// each from its start, in place of its label.
    pub words: Option<SharedString>,
    /// Leaves the row out until a filter finds it, by [`UNLISTED_MIN`]
    /// characters or more.
    pub unlisted: bool,
    /// The item opens another menu in this one's place, or goes back to it.
    pub leads: Option<Leads>,
}

/// Which way an item that opens another menu goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leads {
    /// A level deeper: the row ends in a chevron, and Right picks it.
    In,
    /// Back a level: Left and Escape pick it.
    Back,
}

/// A bitmap in a row's leading column.
#[derive(Clone)]
pub struct Picture {
    pub image: Arc<gpui::RenderImage>,
    /// Whether it is lost against the menu without a plate behind it.
    pub plate: bool,
}

impl<A> MenuItem<A> {
    /// An enabled action row with `label` and `action`.
    pub fn action(label: impl Into<SharedString>, action: A) -> Self {
        Self {
            label: label.into(),
            checked: false,
            enabled: true,
            action: Some(action),
            detail: None,
            aside: None,
            heading: false,
            icon: None,
            icon_color: None,
            subtitle: None,
            danger: false,
            icon_image: false,
            picture: None,
            spinner: None,
            swatch: None,
            emoji: None,
            words: None,
            unlisted: false,
            leads: None,
        }
    }

    /// A section heading row with no action.
    pub fn heading(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            checked: false,
            enabled: false,
            action: None,
            detail: None,
            aside: None,
            heading: true,
            icon: None,
            icon_color: None,
            subtitle: None,
            danger: false,
            icon_image: false,
            picture: None,
            spinner: None,
            swatch: None,
            emoji: None,
            words: None,
            unlisted: false,
            leads: None,
        }
    }

    /// A horizontal separator rule.
    pub fn separator() -> Self {
        Self {
            label: SharedString::default(),
            checked: false,
            enabled: false,
            action: None,
            detail: None,
            aside: None,
            heading: false,
            icon: None,
            icon_color: None,
            subtitle: None,
            danger: false,
            icon_image: false,
            picture: None,
            spinner: None,
            swatch: None,
            emoji: None,
            words: None,
            unlisted: false,
            leads: None,
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn aside(mut self, aside: impl Into<SharedString>) -> Self {
        self.aside = Some(aside.into());
        self
    }

    pub fn icon(mut self, path: impl Into<SharedString>, size: f32) -> Self {
        self.icon = Some((path.into(), size));
        self
    }

    pub fn icon_color(mut self, color: impl Into<Hsla>) -> Self {
        self.icon_color = Some(color.into());
        self
    }

    pub fn icon_image(mut self, icon_image: bool) -> Self {
        self.icon_image = icon_image;
        self
    }

    pub fn picture(mut self, picture: Option<Picture>) -> Self {
        self.picture = picture;
        self
    }

    pub fn spinner(
        mut self,
        style: chasm_config::SpinnerStyle,
        path: &'static str,
        size: f32,
    ) -> Self {
        self.spinner = Some((style, path, size));
        self
    }

    pub fn swatch(mut self, color: impl Into<Hsla>) -> Self {
        self.swatch = Some(color.into());
        self
    }

    pub fn emoji(mut self, emoji: impl Into<SharedString>) -> Self {
        self.emoji = Some(emoji.into());
        self
    }

    pub fn words(mut self, words: impl Into<SharedString>) -> Self {
        self.words = Some(words.into());
        self
    }

    pub fn unlisted(mut self, unlisted: bool) -> Self {
        self.unlisted = unlisted;
        self
    }

    /// Marks the item as opening another menu in this one's place. The host
    /// opens that menu at the same position when the item is picked, its
    /// first item marked `Leads::Back`, and coming back starts this menu on
    /// the item with [`MenuPanel::start`].
    pub fn leads(mut self, leads: Leads) -> Self {
        self.leads = Some(leads);
        self
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }
}

impl<A> gpui::prelude::FluentBuilder for MenuItem<A> {}

gpui::actions!(menu, [Previous, Next, Confirm, Cancel, GoIn, GoBack]);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("up", Previous, Some("Menu")),
        gpui::KeyBinding::new("down", Next, Some("Menu")),
        gpui::KeyBinding::new("enter", Confirm, Some("Menu")),
        // A filterable menu takes a space as text.
        gpui::KeyBinding::new("space", Confirm, Some("Menu && !Filterable")),
        gpui::KeyBinding::new("escape", Cancel, Some("Menu")),
        gpui::KeyBinding::new("right", GoIn, Some("Menu")),
        gpui::KeyBinding::new("left", GoBack, Some("Menu")),
    ]);
}

struct MenuState {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    selected: Option<usize>,
    reveal_selected: bool,
    scroll: ScrollHandle,
    closed: bool,
    opened: Instant,
    /// What a filterable menu's keys have typed.
    query: String,
    /// The text a searching menu asked for changed: the first row found is
    /// selected once its rows are here.
    select_found: bool,
    /// The tallest a searching menu's rows have been, in design px, which
    /// it stays as they narrow so its field keeps its place.
    tallest: f32,
}

impl MenuState {
    fn select(&mut self, selected: Option<usize>) {
        self.selected = selected;
        self.reveal_selected = selected.is_some();
    }

    fn restore(&mut self, window: &mut Window, cx: &mut App) {
        if !self.closed {
            self.closed = true;
            if self.focus.is_focused(window) {
                if let Some(previous) = &self.previous {
                    previous.focus(window, cx);
                } else {
                    window.blur(cx);
                }
            }
        }
    }
}

fn next_enabled(enabled: &[bool], current: Option<usize>, backwards: bool) -> Option<usize> {
    let len = enabled.len();
    let start = current.unwrap_or(if backwards { 0 } else { len.saturating_sub(1) });
    (1..=len)
        .map(|step| {
            if backwards {
                (start + len - step) % len
            } else {
                (start + step) % len
            }
        })
        .find(|&ix| enabled[ix])
}

/// An item's height.
pub const ROW_HEIGHT: f32 = 28.;
/// An item's height with a subtitle (`.mrow.tall`).
const TALL_ROW_HEIGHT: f32 = 40.;
/// A heading's height: its line and the padding above and below it.
const HEADING_HEIGHT: f32 = HEADING_LINE + 5. + 4.;
const HEADING_LINE: f32 = 16.;
/// A separator's height: its rule and the space above and below it.
const SEPARATOR_HEIGHT: f32 = 1. + 2. * 4.;
/// The space a menu keeps from the window's edges, on each side, in
/// pixels.
pub const WINDOW_MARGIN: gpui::Pixels = px(8.);

/// The tallest a popover placed in `window` can be, keeping
/// [`WINDOW_MARGIN`] from its top and bottom.
pub fn room(window: &Window) -> gpui::Pixels {
    window.viewport_size().height - WINDOW_MARGIN * 2.
}

/// An item's label, on lines tight enough for an item and its subtitle to
/// fit a tall row.
const ITEM: ty::Type = ty::Type {
    line: r(16.),
    ..ty::LABEL
};

/// The height each row is drawn at, which places a popup's checked row.
/// A described menu draws a subtitle on its item's line.
fn row_height<A>(item: &MenuItem<A>, described: bool) -> f32 {
    if item.action.is_some() && item.subtitle.is_some() && !described {
        TALL_ROW_HEIGHT
    } else if item.action.is_some() {
        ROW_HEIGHT
    } else if item.heading {
        HEADING_HEIGHT
    } else {
        SEPARATOR_HEIGHT
    }
}

/// What a plain row draws in the leading column every row of its menu
/// shares, so all labels start at one edge.
#[derive(Debug, PartialEq)]
enum Lead<'a> {
    Blank,
    Check,
    /// An asset path and its size in pixels.
    Icon(&'a SharedString, f32),
    /// A live spinner preview.
    Spinner(chasm_config::SpinnerStyle, &'static str, f32),
    /// A solid 8 px colour swatch dot.
    Swatch(Hsla),
    Picture,
}

/// A checked row shows its check in place of its icon.
fn lead<A>(item: &MenuItem<A>, checks: bool) -> Lead<'_> {
    if checks && item.checked {
        return Lead::Check;
    }
    if let Some((style, path, size)) = item.spinner {
        return Lead::Spinner(style, path, size);
    }
    if let Some(swatch) = item.swatch {
        return Lead::Swatch(swatch);
    }
    if item.picture.is_some() {
        return Lead::Picture;
    }
    match &item.icon {
        Some((path, size)) => Lead::Icon(path, *size),
        None => Lead::Blank,
    }
}

/// A menu of more rows than this builds only those in view. Building one
/// takes far more memory than its text, which GPUI and the allocator keep
/// once the menu has closed.
const IN_VIEW_ONLY: usize = 50;

/// How many of the rows with the longest text are measured for the width
/// of a menu that builds only those in view.
const WIDTH_ROWS: usize = 3;

/// The characters an item's row draws on its line.
fn text_len<A>(item: &MenuItem<A>) -> usize {
    let len = |text: &SharedString| text.chars().count();
    len(&item.label).max(item.subtitle.as_ref().map_or(0, len))
        + item.detail.as_ref().map_or(0, len)
}

/// How many characters a filter needs to find unlisted rows: one alone
/// would draw a large part of a long list.
const UNLISTED_MIN: usize = 2;

/// How well `query` matches `item`, if it does: by the item's words, or
/// its label as a fuzzy subsequence.
fn rank<A>(item: &MenuItem<A>, query: &str) -> Option<i32> {
    if item.unlisted && query.trim().chars().count() < UNLISTED_MIN {
        return None;
    }
    match &item.words {
        Some(words) => rank_words(words, query),
        None => chasm_core::fuzzy::score(query, &item.label),
    }
}

/// Every word of `query`, punctuation aside, has to start one of `words`;
/// whole words rank higher.
fn rank_words(words: &str, query: &str) -> Option<i32> {
    let query = query.to_lowercase();
    let mut typed = (query.split(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .peekable();
    if typed.peek().is_none() && !query.trim().is_empty() {
        return None;
    }
    typed
        .map(|typed| {
            (words.split_whitespace())
                .filter(|word| word.starts_with(typed))
                .map(|word| if word == typed { 2 } else { 1 })
                .max()
        })
        .sum()
}

/// Whether a menu filtered by `query` draws `item`.
fn shown<A>(item: &MenuItem<A>, query: &str) -> bool {
    if query.is_empty() {
        !item.unlisted
    } else {
        item.action.is_some() && rank(item, query).is_some()
    }
}

/// The enabled row `query` matches best, the first of equals: rows keep
/// their order, under their headings, so the best match is selected.
fn best_match<A>(items: &[MenuItem<A>], query: &str) -> Option<usize> {
    (items.iter().enumerate())
        .filter(|(_, item)| item.enabled && item.action.is_some())
        .filter_map(|(ix, item)| Some((rank(item, query)?, ix)))
        .max_by_key(|&(score, ix)| (score, std::cmp::Reverse(ix)))
        .map(|(_, ix)| ix)
}

/// The rows of a searching menu that its text found: those before its last
/// separator, which the rows it always shows follow.
fn found<A>(items: &[MenuItem<A>]) -> &[MenuItem<A>] {
    let end = (items.iter()).rposition(|item| item.action.is_none() && !item.heading);
    &items[..end.unwrap_or(items.len())]
}

/// `query` after a key: with its text, or less its last character for
/// Backspace; `None` when the key types nothing.
fn typed(query: &str, keystroke: &gpui::Keystroke) -> Option<String> {
    let held =
        keystroke.modifiers.control || keystroke.modifiers.platform || keystroke.modifiers.alt;
    let mut query = query.to_owned();
    match keystroke.key_char.as_deref() {
        _ if keystroke.key == "backspace" => {
            query.pop()?;
        }
        Some(text) if !held && !text.is_empty() && !text.chars().any(char::is_control) => {
            query.push_str(text);
        }
        _ => return None,
    }
    Some(query)
}

/// The leading column's cell for `item`: its check or icon, or nothing.
fn lead_slot<A>(item: &MenuItem<A>, checks: bool, width: f32, enabled: bool) -> gpui::Div {
    let slot = div().w(r(width)).flex_none().flex().justify_center();
    match lead(item, checks) {
        Lead::Check => slot.child("✓"),
        Lead::Icon(path, size) if item.icon_image => slot.child(
            img(path.clone())
                .size(r(size))
                .opacity(if enabled { 1. } else { 0.4 }),
        ),
        Lead::Icon(path, size) => slot.child(svg().path(path.clone()).size(r(size)).text_color(
            if enabled {
                item.icon_color.unwrap_or_else(|| color::muted().into())
            } else {
                color::faint().into()
            },
        )),
        Lead::Spinner(style, path, size) => {
            let tint: gpui::Rgba = if enabled {
                item.icon_color
                    .map(gpui::Rgba::from)
                    .unwrap_or_else(color::working)
            } else {
                color::faint()
            };
            let glyph = svg().path(path).flex_none().size(r(size)).text_color(tint);
            slot.child(crate::spin::spinner_with_style(path, style, tint, glyph))
        }
        Lead::Swatch(swatch) => {
            slot.child(div().flex_none().size(r(8.)).rounded_full().bg(if enabled {
                swatch
            } else {
                color::faint().into()
            }))
        }
        Lead::Picture => slot.children(item.picture.clone().map(|picture| {
            div()
                .size(r(16.))
                .opacity(if enabled { 1. } else { 0.4 })
                .when(picture.plate, |d| {
                    d.p(r(2.)).rounded(r(4.)).bg(color::strong())
                })
                .child(
                    img(picture.image)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Contain),
                )
        })),
        Lead::Blank => slot,
    }
}

/// The leading column's width, if a plain menu has checks or a row
/// with an icon; a heading's icon sits in the heading.
fn lead_width<A>(items: &[MenuItem<A>], checks: bool) -> Option<f32> {
    if items.iter().any(|item| {
        item.action.is_some()
            && (item.icon.is_some()
                || item.picture.is_some()
                || item.spinner.is_some()
                || item.swatch.is_some())
    }) {
        Some(16.)
    } else if checks {
        Some(12.)
    } else {
        None
    }
}

/// How far the first row sits inside the panel: its padding and edge.
const INSET: f32 = 4. + 1.;

/// The widest a described menu's label column grows, in design px,
/// leaving its subtitles room in a menu of the widest.
const NAME_MAX: f32 = 180.;

/// The tallest a menu grows, `room`, all the window has for it, so it
/// scrolls only when its rows don't fit; then where its checked row shows
/// and how far it scrolls to show it there.
fn popup_geometry(checked_top: f32, room: f32) -> (f32, f32, f32) {
    let height = room.max(ROW_HEIGHT + 2. * INSET);
    let visible_top = checked_top.min(height - ROW_HEIGHT - 2. * INSET);
    (height, visible_top, checked_top - visible_top)
}

/// The left press that last closed a menu from outside it: the key of
/// the control that opens that menu, and where the press was.
///
/// A menu closes when a press lands outside it, and the control that
/// opens it is outside it too; the click that press begins on that
/// control would open the menu again. The control asks [`closed_by`]
/// first, so a click on it closes its open menu.
#[derive(Default)]
struct Closed(Option<(u64, Point<Pixels>)>);

impl gpui::Global for Closed {}

fn owner_key(owner: &impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    owner.hash(&mut hasher);
    hasher.finish()
}

/// Notes that `press`, outside the menu the control keyed `owner` opens,
/// closed it.
fn note_closed(owner: u64, press: &MouseDownEvent, cx: &mut App) {
    if press.button == MouseButton::Left {
        cx.set_global(Closed(Some((owner, press.position))));
    }
}

fn take_closed(owner: u64, at: Point<Pixels>, cx: &mut App) -> bool {
    let closed = cx.default_global::<Closed>();
    let hit = closed.0 == Some((owner, at));
    if hit {
        closed.0 = None;
    }
    hit
}

/// Notes that `press`, outside a menu that is not a [`MenuPanel`] but is
/// opened from controls using [`MenuTrigger::on_menu_click`] with `owner`,
/// closed it.
pub fn note_press_closed(owner: &impl Hash, press: &MouseDownEvent, cx: &mut App) {
    note_closed(owner_key(owner), press, cx);
}

/// Whether the press at `at` closed the menu `owner` opens, so what it
/// begins on that control leaves the menu closed.
pub fn closed_by(owner: &impl Hash, at: Point<Pixels>, cx: &mut App) -> bool {
    take_closed(owner_key(owner), at, cx)
}

/// Where the press that began `click` was: where a menu it opens goes,
/// and what [`closed_by`] compares.
pub fn press_position(click: &ClickEvent) -> Point<Pixels> {
    match click {
        ClickEvent::Mouse(mouse) => mouse.down.position,
        _ => click.position(),
    }
}

/// A control that opens a menu and closes it again.
pub trait MenuTrigger: StatefulInteractiveElement {
    /// Calls `listener` on a click, unless the click's press closed the
    /// menu `owner` opens: the menu it opens is given the same `owner`
    /// with [`MenuPanel::owner`], so a click on this control while its
    /// menu is open closes it.
    fn on_menu_click(
        self,
        owner: impl Hash,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let owner = owner_key(&owner);
        self.on_click(move |click, window, cx| {
            if !take_closed(owner, press_position(click), cx) {
                listener(click, window, cx);
            }
        })
    }
}

impl<E: StatefulInteractiveElement> MenuTrigger for E {}

type Pick<A> = Rc<dyn Fn(A, &mut Window, &mut App)>;
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;
type Select<A> = Rc<dyn Fn(&A, &mut App)>;
type Search = Rc<dyn Fn(String, &mut App)>;

/// How wide a searching menu is, in design px, whatever rows it has.
pub const SEARCH_WIDTH: f32 = 440.;
/// The widest an aside grows, leaving its label the most of the row.
const ASIDE_MAX: f32 = 140.;

#[derive(IntoElement)]
pub struct MenuPanel<A: Clone + 'static> {
    items: Rc<[MenuItem<A>]>,
    on_pick: Pick<A>,
    on_dismiss: Dismiss,
    on_select: Option<Select<A>>,
    popup: bool,
    /// One line per item, its label in a column at least this wide
    /// (`.mrow.mm`).
    described: Option<f32>,
    /// The key of the control that opens it.
    owner: Option<u64>,
    /// Typing narrows the rows to the labels that contain it.
    filter: Option<SharedString>,
    /// The text its caller found the rows for, and what tells it of more.
    search: Option<(String, Search)>,
    /// The row it opens on, whatever is checked.
    start: Option<usize>,
}

impl<A: Clone + 'static> MenuPanel<A> {
    /// Like [`Self::filterable`], but the caller finds the rows, so a menu
    /// over many holds only those it shows: `items` are the ones for
    /// `query`, best first, and `on_query` is told each change of the text.
    /// Rows after the last separator are always there, below those that
    /// scroll; typing selects the first enabled row before it. The menu keeps its width, and its
    /// height as the rows narrow.
    pub fn searching(
        mut self,
        placeholder: impl Into<SharedString>,
        query: impl Into<String>,
        on_query: impl Fn(String, &mut App) + 'static,
    ) -> Self {
        self.filter = Some(placeholder.into());
        self.search = Some((query.into(), Rc::new(on_query)));
        self
    }

    /// Opens the menu with row `ix` selected and in view, for one come back
    /// to from the menu that row leads to.
    pub fn start(mut self, ix: Option<usize>) -> Self {
        self.start = ix;
        self
    }

    /// A filter field tops the menu, showing `placeholder` until text is
    /// typed. Typed text narrows the rows to those whose label it matches
    /// as a fuzzy subsequence; the best match is selected, and Backspace
    /// widens the rows again.
    pub fn filterable(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.filter = Some(placeholder.into());
        self
    }

    /// Calls `on_select` with an item's action when the keyboard moves
    /// the selection onto it.
    pub fn on_select(mut self, on_select: impl Fn(&A, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(on_select));
        self
    }

    pub fn popup(mut self) -> Self {
        self.popup = true;
        self
    }

    /// Names the control that opens the menu, which opens it with
    /// [`MenuTrigger::on_menu_click`] or asks [`closed_by`]: a press on
    /// that control closes the menu and leaves it closed.
    pub fn owner(mut self, owner: impl Hash) -> Self {
        self.owner = Some(owner_key(&owner));
        self
    }

    /// Draws each item on one line (`.mrow.mm`): its label in a column
    /// `name_width` px wide, or as wide as the widest label up to
    /// [`NAME_MAX`], its subtitle after it, faint until the row is
    /// selected or checked, its detail, faint, and a check at the end in
    /// the accent colour.
    /// A label cut short shows whole in a tooltip. Headings keep their
    /// case and show their icon (`.mmh`).
    pub fn described(mut self, name_width: f32) -> Self {
        self.described = Some(name_width);
        self
    }
}

/// A menu's frame (`.menu`): its padding, edge, fill and shadow, for rows
/// of [`ROW_HEIGHT`]. It takes the pointer from what is under it.
pub fn panel() -> gpui::Div {
    let menu_shadow: Hsla = color::shadow().into();
    div()
        .relative()
        .child(crate::tip::menu_mark())
        .occlude()
        .flex()
        .flex_col()
        .p(r(INSET - 1.))
        .rounded(radius::R8)
        .ty(ty::LABEL)
        .line_height(ITEM.line)
        .bg(color::panel2())
        .border_1()
        .border_color(color::edge())
        .shadow(vec![
            shadow(menu_shadow, 0., 0., 1.),
            shadow(menu_shadow, 14., 36., 0.),
        ])
}

/// A focus-owning menu that restores the previous action target before picking.
pub fn menu_panel<A: Clone + 'static>(
    items: &[MenuItem<A>],
    on_pick: impl Fn(A, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> MenuPanel<A> {
    MenuPanel {
        items: items.into(),
        on_pick: Rc::new(on_pick),
        on_dismiss: Rc::new(on_dismiss),
        on_select: None,
        popup: false,
        described: None,
        owner: None,
        filter: None,
        search: None,
        start: None,
    }
}

/// A menu or popover placed in a deferred layer, snapped inside the window
/// with [`WINDOW_MARGIN`].
#[derive(IntoElement)]
pub struct AnchoredMenu {
    child: AnyElement,
    id: Option<ElementId>,
    anchor: Option<Anchor>,
    position: Option<Point<Pixels>>,
    offset_y: Option<Rems>,
    priority: usize,
}

/// Places `child` in a deferred anchored overlay with priority 1 and
/// [`WINDOW_MARGIN`] window snapping.
pub fn anchored_menu(child: impl IntoElement) -> AnchoredMenu {
    AnchoredMenu {
        child: child.into_any_element(),
        id: None,
        anchor: None,
        position: None,
        offset_y: None,
        priority: 1,
    }
}

impl AnchoredMenu {
    /// Wraps the content in a div with `id`, scoping keyed state such as a
    /// [`MenuPanel`]'s selection and focus.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = Some(anchor);
        self
    }

    pub fn position(mut self, position: Point<Pixels>) -> Self {
        self.position = Some(position);
        self
    }

    /// Vertical offset in design rems (positive moves down, negative moves up).
    pub fn offset_y(mut self, y: Rems) -> Self {
        self.offset_y = Some(y);
        self
    }

    pub fn priority(mut self, priority: usize) -> Self {
        self.priority = priority;
        self
    }
}

impl RenderOnce for AnchoredMenu {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let mut placed = anchored().snap_to_window_with_margin(WINDOW_MARGIN);
        if let Some(anchor) = self.anchor {
            placed = placed.anchor(anchor);
        }
        if let Some(position) = self.position {
            placed = placed.position(position);
        }
        if let Some(y) = self.offset_y {
            placed = placed.offset(point(px(0.), y.to_pixels(window.rem_size())));
        }
        let child = div().child(crate::float::mark()).child(self.child);
        let child = match self.id {
            Some(id) => child.id(id).into_any_element(),
            None => child.into_any_element(),
        };
        deferred(placed.child(child)).with_priority(self.priority)
    }
}

impl<A: Clone + 'static> RenderOnce for MenuPanel<A> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let enabled: Vec<_> = self
            .items
            .iter()
            .map(|item| item.enabled && item.action.is_some())
            .collect();
        let zoom = window.rem_size() / REM;
        // A described menu's labels, measured as drawn, in design px:
        // its label column fits the widest.
        let label_widths: Vec<f32> = match self.described {
            Some(_) => {
                let size = ty::LABEL.size.to_pixels(window.rem_size());
                let style = window.text_style();
                (self.items.iter())
                    .map(|item| {
                        if item.action.is_none() {
                            return 0.;
                        }
                        // Shaped as one line, which a line break can't be.
                        let label = item.label.replace(['\n', '\r'], " ");
                        let run = style.to_run(label.len());
                        let line =
                            (window.text_system()).shape_line(label.into(), size, &[run], None);
                        (f32::from(line.width) / zoom).ceil()
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        let described = self.described.map(|min| {
            let labels = (self.items.iter().zip(&label_widths))
                .filter(|(item, _)| item.action.is_some())
                .map(|(_, w)| *w);
            label_column(min, labels)
        });
        // A column for the check mark only in a menu that has one; a
        // described menu has it at the end.
        let checks =
            described.is_none() && (self.popup || self.items.iter().any(|item| item.checked));
        let lead_width = lead_width(&self.items, checks);
        let checked = (self.items.iter())
            .position(|item| item.checked && item.enabled && item.action.is_some());
        let start = (self.start).filter(|ix| enabled.get(*ix) == Some(&true));
        let checked_top: f32 = self
            .items
            .iter()
            .take(checked.unwrap_or(0))
            .filter(|item| !item.unlisted)
            .map(|item| row_height(item, described.is_some()))
            .sum();
        // The rows' heights are the design's, scaled with the window's rem.
        let room = f32::from(window.viewport_size().height - WINDOW_MARGIN * 2.) / zoom;
        // The filter field takes a row's height from the rows below it.
        let filter = if self.filter.is_some() {
            ROW_HEIGHT
        } else {
            0.
        };
        let (rows_height, visible_top, scroll_offset) = popup_geometry(checked_top, room - filter);
        let height = rows_height + filter;
        let initialize = |window: &mut Window, cx: &mut gpui::Context<MenuState>| {
            let previous = window.focused(cx);
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            let scroll = ScrollHandle::new();
            scroll.set_offset(point(px(0.), px(-scroll_offset * zoom)));
            MenuState {
                focus,
                previous,
                selected: start.or(checked),
                reveal_selected: start.is_some(),
                scroll,
                closed: false,
                opened: Instant::now(),
                query: String::new(),
                select_found: false,
                tallest: 0.,
            }
        };
        let state = window.use_keyed_state("menu-panel", cx, initialize);
        if state.read(cx).closed {
            state.update(cx, |state, cx| *state = initialize(window, cx));
        }
        let searching = self.search.is_some();
        let query = match &self.search {
            Some((query, _)) => query.clone(),
            None if self.filter.is_some() => state.read(cx).query.clone(),
            None => String::new(),
        };
        let visible: Vec<bool> = (self.items.iter())
            .map(|item| searching || shown(item, &query))
            .collect();
        let enabled: Vec<bool> = (enabled.iter().zip(&visible))
            .map(|(enabled, visible)| *enabled && *visible)
            .collect();
        // A searching menu's rows past these stay below the scroll area.
        let scrolled = match searching {
            true => found(&self.items).len(),
            false => self.items.len(),
        };
        let nothing_found = match searching {
            true => !found(&self.items).iter().any(|item| item.action.is_some()),
            false => self.filter.is_some() && !visible.contains(&true),
        };
        let mut min_height = None;
        if searching {
            let first = (found(&self.items).iter().zip(&enabled)).position(|(_, on)| *on);
            let rows: f32 = (self.items.iter())
                .map(|item| row_height(item, described.is_some()))
                .sum();
            min_height = state.update(cx, |state, _| {
                if std::mem::take(&mut state.select_found) {
                    state.select(first);
                    state.scroll.set_offset(Point::default());
                }
                state.tallest = state.tallest.max(rows + ROW_HEIGHT + 2. * INSET);
                Some(state.tallest.min(height))
            });
        }
        let selected = state.update(cx, |state, _| {
            // Count rows under the current query, including disabled matches.
            if std::mem::take(&mut state.reveal_selected)
                && let Some(ix) = state.selected
                && visible.get(ix) == Some(&true)
                && ix < scrolled
            {
                let drawn = visible[..ix].iter().filter(|shown| **shown).count();
                state.scroll.scroll_to_item(drawn);
            }
            state.selected
        });
        let pick = {
            let state = state.clone();
            let on_pick = self.on_pick;
            move |action, window: &mut Window, cx: &mut App| {
                state.update(cx, |state, cx| state.restore(window, cx));
                on_pick(action, window, cx);
            }
        };
        let dismiss = {
            let state = state.clone();
            let on_dismiss = self.on_dismiss;
            move |window: &mut Window, cx: &mut App| {
                state.update(cx, |state, cx| state.restore(window, cx));
                on_dismiss(window, cx);
            }
        };
        // Picks the row that goes back a level, if this menu has one.
        let back = (self.items.iter().zip(&enabled))
            .find(|(item, enabled)| **enabled && item.leads == Some(Leads::Back))
            .and_then(|(item, _)| item.action.clone());
        let levels = self.items.iter().any(|item| item.leads.is_some());
        let navigate = {
            let state = state.clone();
            let enabled = enabled.clone();
            let items = self.items.clone();
            let on_select = self.on_select.clone();
            move |backwards, cx: &mut App| {
                let selected = state.update(cx, |state, cx| {
                    let before = state.selected;
                    state.select(next_enabled(&enabled, state.selected, backwards));
                    cx.notify();
                    state.selected.filter(|now| before != Some(*now))
                });
                if let Some(on_select) = &on_select
                    && let Some(action) = selected
                        .and_then(|ix| items.get(ix))
                        .and_then(|item| item.action.as_ref())
                {
                    on_select(action, cx);
                }
            }
        };
        let mut panel = panel()
            .id("menu-panel")
            .debug_selector(|| "menu-panel".to_owned())
            .track_focus(&state.read(cx).focus)
            .key_context(if self.filter.is_some() {
                "Menu Filterable"
            } else {
                "Menu"
            })
            // A filtered menu keeps its width as the rows narrow.
            .min_w(r(if self.filter.is_some() { 300. } else { 220. }))
            .max_w(r(360.))
            .when(searching, |panel| {
                let margins = WINDOW_MARGIN * 2.;
                let room = f32::from(window.viewport_size().width - margins) / zoom;
                let width = r(SEARCH_WIDTH.min(room));
                panel.min_w(width).max_w(width)
            })
            .max_h(r(height))
            .when_some(min_height, |panel, height| panel.min_h(r(height)))
            // The rows scroll inside the frame: GPUI counts every child of
            // a scroll area as content, the frame's absolute menu mark too,
            // and adds the padding again, which would leave a menu whose
            // rows fit scrollable by its padding.
            .p_0()
            .on_mouse_down_out({
                let dismiss = dismiss.clone();
                let owner = self.owner;
                move |press, window, cx| {
                    if let Some(owner) = owner {
                        note_closed(owner, press, cx);
                    }
                    dismiss(window, cx)
                }
            })
            .on_action({
                let navigate = navigate.clone();
                move |_: &Previous, _, cx| navigate(true, cx)
            })
            .on_action(move |_: &Next, _, cx| navigate(false, cx))
            .on_action({
                let (back, pick) = (back.clone(), pick.clone());
                move |_: &Cancel, window, cx| match &back {
                    Some(action) => pick(action.clone(), window, cx),
                    None => dismiss(window, cx),
                }
            })
            .on_action({
                let pick = pick.clone();
                move |_: &GoBack, window, cx| {
                    if let Some(action) = &back {
                        pick(action.clone(), window, cx);
                    }
                }
            })
            .on_action({
                let state = state.clone();
                let items = self.items.clone();
                let enabled = enabled.clone();
                let pick = pick.clone();
                move |_: &GoIn, window, cx| {
                    let selected = state.read(cx).selected;
                    if let Some(action) = selected
                        .filter(|ix| enabled.get(*ix) == Some(&true))
                        .and_then(|ix| items.get(ix))
                        .filter(|item| item.leads == Some(Leads::In))
                        .and_then(|item| item.action.clone())
                    {
                        pick(action, window, cx);
                    }
                }
            })
            .on_action({
                let state = state.clone();
                let items = self.items.clone();
                let enabled = enabled.clone();
                let pick = pick.clone();
                move |_: &Confirm, window, cx| {
                    // The items may have changed under the selection.
                    if let Some(action) = state
                        .read(cx)
                        .selected
                        .filter(|ix| enabled.get(*ix) == Some(&true))
                        .and_then(|ix| items.get(ix))
                        .filter(|item| item.enabled)
                        .and_then(|item| item.action.clone())
                    {
                        pick(action, window, cx);
                    }
                }
            })
            .on_key_down({
                let state = state.clone();
                let items = self.items.clone();
                let filterable = self.filter.is_some();
                let search = self.search.clone();
                move |event, _, cx| {
                    cx.stop_propagation();
                    if !filterable {
                        return;
                    }
                    if let Some((query, on_query)) = &search {
                        if let Some(query) = typed(query, &event.keystroke) {
                            state.update(cx, |state, cx| {
                                state.select(None);
                                state.select_found = true;
                                cx.notify();
                            });
                            on_query(query, cx);
                        }
                        return;
                    }
                    state.update(cx, |state, cx| {
                        if let Some(query) = typed(&state.query, &event.keystroke) {
                            state.query = query;
                            state.select(best_match(&items, &state.query));
                            cx.notify();
                        }
                    });
                }
            });
        let mut rows = div()
            .id("menu-rows")
            .flex()
            .flex_col()
            .min_h_0()
            .p(r(INSET - 1.))
            .when(searching, |rows| rows.flex_grow(1.).pb_0())
            .overflow_y_scroll()
            .track_scroll(&state.read(cx).scroll);
        if nothing_found {
            rows = rows.child(
                div()
                    .flex_none()
                    .px(r(8.))
                    .h(r(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .ty(ty::LABEL)
                    .text_color(color::faint())
                    .child("No match"),
            );
        }
        let drawn: Vec<usize> = (0..self.items.len()).filter(|ix| visible[*ix]).collect();
        let (drawn, below): (Vec<_>, Vec<_>) = drawn.into_iter().partition(|ix| *ix < scrolled);
        let (items, row_state) = (self.items.clone(), state.clone());
        let row = move |ix: usize| {
            let item = &items[ix];
            match &item.action {
                None if item.heading && described.is_some() => {
                    div()
                        .id(("menu-heading", ix))
                        .flex_none()
                        .h(r(HEADING_HEIGHT))
                        .flex()
                        .items_center()
                        .gap(r(6.))
                        .px(r(8.))
                        .pt(px(1.))
                        .ty(ty::CAPTION)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color::muted())
                        .children(item.icon.clone().map(|(path, size)| {
                            svg().flex_none().path(path).size(r(size)).text_color(
                                item.icon_color.unwrap_or_else(|| color::muted().into()),
                            )
                        }))
                        .child(div().truncate().child(item.label.clone()))
                        .into_any_element()
                }
                None if item.heading => div()
                    .id(("menu-heading", ix))
                    .flex_none()
                    .h(r(HEADING_HEIGHT))
                    .px(r(8.))
                    .pt(r(5.))
                    .pb(r(4.))
                    .ty(ty::CAPTION)
                    .line_height(r(HEADING_LINE))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color::muted())
                    .truncate()
                    .child(item.label.clone())
                    .into_any_element(),
                None => div()
                    .id(("menu-separator", ix))
                    .flex_none()
                    .h(r(SEPARATOR_HEIGHT))
                    .px(r(2.))
                    .py(r(4.))
                    .child(div().h(border::HAIRLINE).bg(color::border()))
                    .on_mouse_move({
                        let state = row_state.clone();
                        move |_, _, cx| {
                            state.update(cx, |state, cx| {
                                if state.selected.take().is_some() {
                                    cx.notify();
                                }
                            })
                        }
                    })
                    .into_any_element(),
                Some(action) => {
                    let action = action.clone();
                    let pick = pick.clone();
                    let state = row_state.clone();
                    let enabled = item.enabled;
                    let row = div()
                        .id(("menu-item", ix))
                        .debug_selector(move || format!("menu-item-{ix}"))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px(r(8.))
                        .rounded(radius::R5)
                        .text_color(match (enabled, item.danger) {
                            (false, _) => color::faint(),
                            (true, true) => color::fail(),
                            (true, false) => color::text(),
                        })
                        .when(enabled, |row| row.active(|style| style.opacity(0.8)))
                        .when(selected == Some(ix), |row| row.bg(color::sel()))
                        .on_mouse_move(move |_, _, cx| {
                            state.update(cx, |state, cx| {
                                let selected = enabled.then_some(ix);
                                if state.selected != selected {
                                    state.selected = selected;
                                    cx.notify();
                                }
                            })
                        })
                        .on_click(move |click, window, cx| {
                            cx.stop_propagation();
                            // The second click of a double click on a row
                            // that led here is not one on this row.
                            let again = levels && click.click_count() > 1;
                            if enabled && !again {
                                pick(action.clone(), window, cx);
                            }
                        });
                    if let Some(name_width) = described {
                        let lit = item.checked || selected == Some(ix);
                        let cut = label_widths[ix] > name_width;
                        let label = item.label.clone();
                        row.h(r(ROW_HEIGHT))
                            .gap(r(12.))
                            .children(
                                lead_width.map(|width| lead_slot(item, false, width, enabled)),
                            )
                            .child(
                                div()
                                    .id(("menu-label", ix))
                                    .flex_none()
                                    .w(r(name_width))
                                    .truncate()
                                    .child(item.label.clone())
                                    .when(cut, |name| {
                                        name.tooltip_beside(move |_, cx| {
                                            cx.new(|_| Tip(label.clone())).into()
                                        })
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if lit { color::muted() } else { color::faint() })
                                    .children(item.subtitle.clone())
                                    .beside(ty::CAPTION, ITEM),
                            )
                            .children(item.detail.clone().map(|detail| {
                                div()
                                    .flex_none()
                                    .text_color(color::faint())
                                    .child(detail)
                                    .beside(ty::CAPTION, ITEM)
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .w(r(26.))
                                    .pl(r(8.))
                                    .text_color(color::accent())
                                    .child(if item.checked { "✓" } else { "" }),
                            )
                            .into_any_element()
                    } else {
                        // A label beside a detail keeps its width, and the
                        // detail has the rest: the menu widens to fit it,
                        // up to the widest a menu is, and cuts it short
                        // past that. A label with a subtitle is cut short
                        // itself.
                        let fixed = item.detail.is_some()
                            && (item.subtitle.is_none() || item.aside.is_some());
                        row.h(r(row_height(item, false)))
                            .gap(r(9.))
                            .children(
                                lead_width.map(|width| lead_slot(item, checks, width, enabled)),
                            )
                            .children(
                                item.emoji
                                    .clone()
                                    .map(|emoji| Emoji::new(emoji, ty::LABEL).into_any_element()),
                            )
                            .child(
                                div()
                                    .map(|label| match fixed {
                                        // Full width unless the menu is
                                        // full, then cut with an ellipsis.
                                        true => label.flex_shrink(1.).min_w_0(),
                                        false => label.flex_1().min_w_0(),
                                    })
                                    .flex()
                                    .flex_col()
                                    .child(match &item.aside {
                                        None => div().truncate().child(item.label.clone()),
                                        Some(aside) => div()
                                            .flex()
                                            .gap(r(8.))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(item.label.clone()),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .max_w(r(ASIDE_MAX))
                                                    .truncate()
                                                    .text_color(if enabled {
                                                        color::muted()
                                                    } else {
                                                        color::faint()
                                                    })
                                                    .child(aside.clone()),
                                            ),
                                    })
                                    .children(item.subtitle.clone().map(|subtitle| {
                                        div()
                                            .truncate()
                                            .ty(ty::CAPTION)
                                            // See the panel's line height.
                                            .line_height(r(15.))
                                            .text_color(color::muted())
                                            .child(subtitle)
                                    })),
                            )
                            .children(item.detail.clone().map(|detail| {
                                let detail = div()
                                    .map(|detail| match fixed {
                                        // Keeps its own width, at the end.
                                        true => detail.flex_none().ml_auto(),
                                        false => detail.flex_1().min_w_0().truncate(),
                                    })
                                    .text_right()
                                    .pl(r(14.))
                                    .text_color(color::faint())
                                    .child(match is_emoji(&detail) {
                                        true => Emoji::new(detail, ty::CAPTION).into_any_element(),
                                        false => detail.into_any_element(),
                                    });
                                // Between an item's two lines, or level
                                // with its one.
                                match item.subtitle.is_some() {
                                    true => detail.ty(ty::CAPTION).into_any_element(),
                                    false => detail.beside(ty::CAPTION, ITEM).into_any_element(),
                                }
                            }))
                            .when(item.leads == Some(Leads::In), |row| {
                                row.child(
                                    svg()
                                        .flex_none()
                                        .path(CHEVRON_RIGHT_ICON)
                                        .size(r(12.))
                                        .text_color(color::faint()),
                                )
                            })
                            .into_any_element()
                    }
                }
            }
        };
        let foot: Vec<_> = below.iter().map(|ix| row(*ix)).collect();
        if drawn.len() > IN_VIEW_ONLY {
            // The rows out of view keep their place, not their width, so
            // those with the longest text give the menu its own.
            let mut longest = drawn.clone();
            longest.sort_by_key(|ix| std::cmp::Reverse(text_len(&self.items[*ix])));
            let widest = longest.iter().take(WIDTH_ROWS).map(|ix| row(*ix));
            let widest = width_of(widest);
            let row = Rc::new(row);
            rows = rows.children(drawn.iter().map(|&ix| {
                let height = r(row_height(&self.items[ix], described.is_some()));
                let row = row.clone();
                in_view(height, move |_, _| row(ix))
            }));
            // Last, as a row is scrolled to by its place among the children.
            rows = rows.child(widest);
        } else {
            rows = rows.children(drawn.iter().map(|ix| row(*ix)));
        }
        if let Some(placeholder) = &self.filter {
            panel = panel.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(r(6.))
                    .h(r(ROW_HEIGHT))
                    .mx(r(INSET - 1.))
                    .px(r(8.))
                    .border_b_1()
                    .border_color(color::border())
                    .ty(ty::LABEL)
                    .child(
                        svg()
                            .flex_none()
                            .path("app/icons/search.svg")
                            .size(r(12.))
                            .text_color(color::faint()),
                    )
                    .child(if query.is_empty() {
                        div().text_color(color::faint()).child(placeholder.clone())
                    } else {
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(color::text())
                            .child(query.clone())
                            .child(div().flex_none().w(px(1.)).h(r(14.)).bg(color::accent()))
                    }),
            );
        }
        let edges =
            crate::scroll_edges::scroll_edges("menu-edges", &state.read(cx).scroll).vertical();
        panel = match foot.is_empty() {
            true => panel.child(rows).child(edges.rounded(radius::R8)),
            // The edges shade the rows that scroll, not those below them.
            false => panel
                .child(
                    (div().relative().flex().flex_col().flex_grow(1.).min_h_0())
                        .child(rows)
                        .child(edges),
                )
                .child(
                    (div().flex_none().flex().flex_col())
                        .px(r(INSET - 1.))
                        .pb(r(INSET - 1.))
                        .children(foot),
                ),
        };
        let fade =
            state.read(cx).opened.elapsed().as_secs_f32() / motion::MENU_FADE_IN.as_secs_f32();
        if fade < 1. && !cx.reduce_motion() {
            panel = panel.opacity(ease_out_quint()(fade));
            window.request_animation_frame();
        }
        if self.popup {
            anchored()
                .offset(point(px(0.), px(-INSET - visible_top) * zoom))
                .snap_to_window_with_margin(WINDOW_MARGIN)
                .child(panel)
                .into_any_element()
        } else {
            panel.into_any_element()
        }
    }
}

/// A described menu's label column, for labels this wide: as wide as
/// the widest, from `min` to [`NAME_MAX`].
fn label_column(min: f32, labels: impl Iterator<Item = f32>) -> f32 {
    labels.fold(min, f32::max).min(NAME_MAX.max(min))
}

/// A described menu's label, whole, where its column cuts it short.
struct Tip(SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        panel()
            .px(r(8.))
            .py(r(4.))
            .ty(ty::CAPTION)
            .text_color(color::text())
            .child(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HEADING_HEIGHT, INSET, Lead, Leads, MenuItem, NAME_MAX, ROW_HEIGHT, SEPARATOR_HEIGHT,
        TALL_ROW_HEIGHT, best_match, label_column, lead, lead_width, next_enabled, popup_geometry,
        rank, row_height, shown,
    };

    #[test]
    fn a_query_matches_a_label_as_a_subsequence_in_any_case() {
        let item = |label: &str| MenuItem::action(label.to_owned(), ());
        let claude = item("Claude Code");
        let matches = |item, query| rank(item, query).is_some();
        assert!(matches(&claude, "CODE") && matches(&claude, "lau") && matches(&claude, ""));
        assert!(matches(&claude, "claudecode") && matches(&claude, "clc"));
        assert!(!matches(&claude, "pi"));
        // Rows keep their order; the best match is selected.
        let items = ["Opus (1M context)", "Sonnet 4.5", "Opus 4.5", "opus"].map(item);
        assert_eq!(best_match(&items, "opus"), Some(3));
        assert_eq!(best_match(&items, "op45"), Some(2));
        assert_eq!(best_match(&items, ""), Some(0));
        assert_eq!(best_match(&items, "zz"), None);
    }

    #[test]
    fn a_row_with_words_is_found_by_how_they_start() {
        let flag = MenuItem::action("🇫🇮  flag: Finland", ()).words("flag finland");
        for query in ["fin", "Flag FIN", "flag: fin", " fin "] {
            assert!(shown(&flag, query), "{query}");
        }
        for query in ["land", "flag swe", "fgl", "--"] {
            assert!(!shown(&flag, query), "{query}");
        }
        // A whole word is a better match than the start of one.
        let car = MenuItem::action("car", ()).words("car");
        let items = [MenuItem::action("card", ()).words("card"), car];
        assert_eq!(best_match(&items, "car"), Some(1));
        assert_eq!(best_match(&items, "ca"), Some(0));
    }

    #[test]
    fn an_unlisted_row_shows_once_a_filter_finds_it() {
        let crab = MenuItem::action("crab", ()).words("crab").unlisted(true);
        assert!(!shown(&crab, "") && !shown(&crab, "c") && !shown(&crab, "c "));
        assert!(shown(&crab, "cr") && !shown(&crab, "do"));
        assert_eq!(best_match(&[crab], ""), None);
    }

    #[test]
    fn icons_and_checks_share_one_leading_column() {
        let item = |checked, icon: bool| {
            let item = MenuItem::action("a", ()).checked(checked);
            if icon {
                item.icon("shield.svg", 12.)
            } else {
                item
            }
        };
        let shield = Lead::Icon(&"shield.svg".into(), 12.);
        // Every row has one column before its label, whatever it holds.
        assert_eq!(lead(&item(false, false), true), Lead::Blank);
        assert_eq!(lead(&item(true, false), true), Lead::Check);
        assert_eq!(lead(&item(false, true), true), shield);
        assert_eq!(lead(&item(true, true), true), Lead::Check);
        // A menu without checks keeps a checked row's icon.
        assert_eq!(lead(&item(true, true), false), shield);
        // An icon in any row widens the column for all of them.
        let plain = [item(true, false), item(false, false)];
        let mixed = [item(true, false), item(false, true)];
        assert_eq!(lead_width(&plain, true), Some(12.));
        assert_eq!(lead_width(&mixed, true), Some(16.));
        assert_eq!(lead_width(&mixed, false), Some(16.));
        assert_eq!(lead_width(&plain, false), None);
        // A heading's icon doesn't.
        let heading = MenuItem::heading("a").icon("shield.svg", 12.);
        assert_eq!(lead_width(&[heading, item(true, false)], true), Some(12.));
    }

    #[test]
    fn the_label_column_fits_the_widest_label_within_bounds() {
        // Short labels keep the design's column.
        assert_eq!(label_column(96., [40., 80.].into_iter()), 96.);
        // A longer one widens it.
        assert_eq!(label_column(96., [40., 130.].into_iter()), 130.);
        // Past the cap, the label is cut short instead.
        assert_eq!(label_column(96., [400.].into_iter()), NAME_MAX);
        // A column asked wider than the cap keeps its width.
        assert_eq!(label_column(200., [400.].into_iter()), 200.);
        assert_eq!(label_column(96., std::iter::empty()), 96.);
    }

    #[test]
    fn popup_keeps_checked_row_visible_and_aligned() {
        for (top, room) in [(0., 584.), (44., 584.), (880., 584.), (880., 104.)] {
            let (height, visible_top, scroll) = popup_geometry(top, room);
            assert!(height <= room);
            assert!(visible_top + ROW_HEIGHT <= height - 2. * INSET);
            assert_eq!(top - scroll, visible_top);
            assert!(scroll >= 0.);
        }
        assert_eq!(popup_geometry(44., 584.), (584., 44., 0.));
        // A short window still fits the checked row.
        assert_eq!(popup_geometry(0., 10.).0, ROW_HEIGHT + 2. * INSET);
    }

    #[test]
    fn rows_are_measured_as_drawn() {
        assert_eq!(row_height(&MenuItem::action("a", ()), false), ROW_HEIGHT);
        let tall = MenuItem::action("a", ()).subtitle("b");
        assert_eq!(row_height(&tall, false), TALL_ROW_HEIGHT);
        assert_eq!(row_height(&tall, true), ROW_HEIGHT);
        assert_eq!(
            row_height(&MenuItem::<()>::heading("a"), false),
            HEADING_HEIGHT
        );
        assert_eq!(
            row_height(&MenuItem::<()>::separator(), false),
            SEPARATOR_HEIGHT
        );
        // A heading, an item and a separator before a checked item near
        // the end of a short window: it shows whole, where it is drawn.
        let top = HEADING_HEIGHT + ROW_HEIGHT + SEPARATOR_HEIGHT;
        let (height, visible_top, scroll) = popup_geometry(top, 74.);
        assert!(visible_top + ROW_HEIGHT <= height - 2. * INSET);
        assert_eq!(top - scroll, visible_top);
    }

    #[test]
    fn navigation_skips_unavailable_rows_and_wraps() {
        let enabled = [false, true, false, true, false];
        assert_eq!(next_enabled(&enabled, None, false), Some(1));
        assert_eq!(next_enabled(&enabled, None, true), Some(3));
        assert_eq!(next_enabled(&enabled, Some(1), false), Some(3));
        assert_eq!(next_enabled(&enabled, Some(3), false), Some(1));
        assert_eq!(next_enabled(&enabled, Some(1), true), Some(3));
        assert_eq!(next_enabled(&[true], Some(0), true), Some(0));
    }

    #[test]
    fn navigation_handles_no_enabled_items() {
        assert_eq!(next_enabled(&[], None, false), None);
        assert_eq!(next_enabled(&[false, false], None, true), None);
    }

    /// A menu of a heading and `self.0` items.
    struct Long(usize);

    impl Long {
        fn items(&self) -> Vec<MenuItem<usize>> {
            std::iter::once(MenuItem::heading("Heading"))
                .chain((1..=self.0).map(|ix| MenuItem::action(format!("item {ix}"), ix)))
                .collect()
        }
    }

    impl gpui::Render for Long {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::ParentElement as _;
            // Sized by its rows, not stretched to the window.
            gpui::div().child(super::menu_panel(&self.items(), |_, _, _| {}, |_, _| {}))
        }
    }

    struct Filtered(Option<usize>);

    impl gpui::Render for Filtered {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::ParentElement as _;
            let mut items = Long(33).items();
            // The heading and the first item disappear, but the disabled
            // exact match following the 30 partial matches stays in the list.
            items[1].label = "ite".into();
            items[32].label = "item".into();
            items[32].enabled = false;
            items[33].label = "item".into();
            let view = cx.entity();
            gpui::div().child(
                super::menu_panel(
                    &items,
                    move |ix, _, cx| view.update(cx, |view, _| view.0 = Some(ix)),
                    |_, _| {},
                )
                .filterable("Filter"),
            )
        }
    }

    /// Long(3), noting what the keyboard selects.
    struct Selecting(Vec<usize>);

    impl gpui::Render for Selecting {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::ParentElement as _;
            let view = cx.entity();
            gpui::div().child(
                super::menu_panel(&Long(3).items(), |_, _, _| {}, |_, _| {})
                    .on_select(move |ix, cx| view.update(cx, |view, _| view.0.push(*ix))),
            )
        }
    }

    /// A menu whose second item leads to another, which goes back to it.
    #[derive(Default)]
    struct Levels {
        deeper: bool,
        start: Option<usize>,
        picked: Vec<&'static str>,
        closed: bool,
    }

    impl gpui::Render for Levels {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, ParentElement as _};
            let items = match self.deeper {
                false => [
                    MenuItem::action("Plain", "plain"),
                    MenuItem::action("More", "in").leads(Leads::In),
                ],
                true => [
                    MenuItem::action("More", "back").leads(Leads::Back),
                    MenuItem::action("Chosen", "chosen").checked(true),
                ],
            };
            let (view, dismissed) = (cx.entity(), cx.entity());
            let panel = super::menu_panel(
                &items,
                move |picked, _, cx| {
                    view.update(cx, |view, cx| {
                        view.picked.push(picked);
                        view.deeper = picked == "in";
                        view.start = (picked == "back").then_some(1);
                        cx.notify();
                    })
                },
                move |_, cx| dismissed.update(cx, |view, _| view.closed = true),
            )
            .start(self.start);
            // Each level is a menu of its own.
            gpui::div().child(gpui::div().id(("level", self.picked.len())).child(panel))
        }
    }

    #[gpui::test]
    fn a_menu_opens_on_its_checked_row(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Levels {
            deeper: true,
            ..Default::default()
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(view.read_with(cx, |v, _| v.picked.clone()), ["chosen"]);
    }

    #[gpui::test]
    fn keys_go_a_level_deeper_and_back_before_they_close(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Levels::default());
        cx.run_until_parked();
        // Neither does anything on a row that leads nowhere.
        cx.simulate_keystrokes("down right left");
        assert!(view.read_with(cx, |v, _| v.picked.is_empty() && !v.closed));
        cx.simulate_keystrokes("down right");
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.deeper));
        // Back on the row that led there, which leads there again.
        for keys in ["left", "right", "escape", "enter", "escape"] {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
        }
        view.read_with(cx, |v, _| {
            assert_eq!(v.picked, ["in", "back", "in", "back", "in", "back"]);
            assert!(!v.closed);
        });
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.closed));
    }

    #[gpui::test]
    fn a_double_click_goes_one_level(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Levels::default());
        cx.run_until_parked();
        let at = cx.debug_bounds("menu-item-1").unwrap().center();
        let none = gpui::Modifiers::none();
        for click_count in [1, 2] {
            cx.simulate_event(gpui::MouseDownEvent {
                position: at,
                modifiers: none,
                button: gpui::MouseButton::Left,
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                modifiers: none,
                button: gpui::MouseButton::Left,
                click_count,
            });
            cx.run_until_parked();
        }
        assert_eq!(view.read_with(cx, |v, _| v.picked.clone()), ["in"]);
        cx.simulate_click(at, none);
        assert_eq!(
            view.read_with(cx, |v, _| v.picked.clone()),
            ["in", "chosen"]
        );
    }

    #[gpui::test]
    fn the_keyboard_tells_each_item_it_selects(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Selecting(Vec::new()));
        cx.run_until_parked();
        // Down wraps from the last item to the first, past the heading.
        cx.simulate_keystrokes("down down down down up");
        assert_eq!(
            view.read_with(cx, |view, _| view.0.clone()),
            [1, 2, 3, 1, 3]
        );
    }

    fn five_rows(
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<Filtered>, &mut gpui::VisualTestContext) {
        use gpui::{px, size};
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Filtered(None));
        // The filter field and five rows.
        let height = px(6. * ROW_HEIGHT + 2. * INSET);
        cx.simulate_resize(size(px(400.), height + super::WINDOW_MARGIN * 2.));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("menu-panel").unwrap().size.height, height);
        (view, cx)
    }

    fn assert_visible(cx: &mut gpui::VisualTestContext, selector: &'static str) {
        let panel = cx.debug_bounds("menu-panel").unwrap();
        let row = cx.debug_bounds(selector).unwrap();
        assert!(row.top() >= panel.top() + gpui::px(ROW_HEIGHT));
        assert!(row.bottom() <= panel.bottom());
    }

    #[gpui::test]
    fn filtering_reveals_the_best_match_and_enter_picks_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = five_rows(cx);
        cx.simulate_keystrokes("i t e");
        let panel = cx.debug_bounds("menu-panel").unwrap();
        assert!(cx.debug_bounds("menu-item-33").unwrap().top() > panel.bottom());

        cx.simulate_keystrokes("m");
        assert!(cx.debug_bounds("menu-item-1").is_none());
        let partial = cx.debug_bounds("menu-item-31").unwrap();
        let disabled = cx.debug_bounds("menu-item-32").unwrap();
        let exact = cx.debug_bounds("menu-item-33").unwrap();
        assert_eq!(partial.bottom(), disabled.top());
        assert_eq!(disabled.bottom(), exact.top());
        assert_visible(cx, "menu-item-33");
        cx.simulate_keystrokes("enter");
        assert_eq!(view.read_with(cx, |view, _| view.0), Some(33));
    }

    #[gpui::test]
    fn backspace_reveals_the_best_match_and_up_skips_disabled_rows(cx: &mut gpui::TestAppContext) {
        let (view, cx) = five_rows(cx);
        cx.simulate_keystrokes("i t e m 3");
        assert!(cx.debug_bounds("menu-item-33").is_none());
        cx.simulate_keystrokes("backspace");
        assert_visible(cx, "menu-item-33");
        cx.simulate_keystrokes("up enter");
        assert_eq!(view.read_with(cx, |view, _| view.0), Some(31));
    }

    #[gpui::test]
    fn no_matches_ignore_enter_and_backspace_restores_navigation(cx: &mut gpui::TestAppContext) {
        let (view, cx) = five_rows(cx);
        cx.simulate_keystrokes("i t e m x enter down enter up enter");
        assert!(cx.debug_bounds("menu-item-2").is_none());
        assert!(cx.debug_bounds("menu-item-33").is_none());
        assert_eq!(view.read_with(cx, |view, _| view.0), None);

        cx.simulate_keystrokes("backspace");
        assert_visible(cx, "menu-item-33");

        // Down wraps from the exact match to the first partial match.
        cx.simulate_keystrokes("down");
        assert_visible(cx, "menu-item-2");
        cx.simulate_keystrokes("enter");
        assert_eq!(view.read_with(cx, |view, _| view.0), Some(2));
    }

    /// A filterable menu, once open, of 31 rows with the last checked and
    /// the ten before it unlisted.
    struct Checked(bool);

    impl gpui::Render for Checked {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::ParentElement as _;
            let mut items = Long(31).items();
            for item in &mut items[21..31] {
                item.unlisted = true;
            }
            items[31].checked = true;
            gpui::div().children(
                self.0.then(|| {
                    super::menu_panel(&items, |_, _, _| {}, |_, _| {}).filterable("Filter")
                }),
            )
        }
    }

    #[gpui::test]
    fn a_filterable_menu_opens_with_its_checked_row_in_view(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Checked(false));
        cx.simulate_resize(size(px(400.), px(200.)));
        view.update(cx, |view, cx| {
            view.0 = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-item-30").is_none());
        assert_visible(cx, "menu-item-31");
    }

    #[gpui::test]
    fn a_press_that_closed_a_menu_is_known_only_where_it_was(cx: &mut gpui::TestAppContext) {
        use gpui::{MouseButton, MouseDownEvent, point, px};
        let press = |x: f32, button| MouseDownEvent {
            button,
            position: point(px(x), px(0.)),
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        };
        cx.update(|cx| {
            let owner = super::owner_key(&"a");
            super::note_closed(owner, &press(1., MouseButton::Left), cx);
            assert!(!super::closed_by(&"b", point(px(1.), px(0.)), cx));
            assert!(!super::closed_by(&"a", point(px(2.), px(0.)), cx));
            assert!(super::closed_by(&"a", point(px(1.), px(0.)), cx));
            // It answers once.
            assert!(!super::closed_by(&"a", point(px(1.), px(0.)), cx));
            // A right press reopens a context menu where it lands.
            super::note_closed(owner, &press(1., MouseButton::Right), cx);
            assert!(!super::closed_by(&"a", point(px(1.), px(0.)), cx));
        });
    }

    #[gpui::test]
    fn keyboard_navigation_keeps_the_selected_row_in_view(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (_, cx) = cx.add_window_view(|_, _| Long(60));
        cx.run_until_parked();
        let shown = |cx: &mut gpui::VisualTestContext, ix: usize| {
            let panel = cx.debug_bounds("menu-panel").expect("the menu is drawn");
            let row = cx
                .debug_bounds(format!("menu-item-{ix}").leak())
                .expect("the row is drawn");
            row.top() >= panel.top() && row.bottom() <= panel.bottom()
        };
        for ix in 1..50 {
            cx.simulate_keystrokes("down");
            assert!(shown(cx, ix), "row {ix} is in view");
        }
        for ix in (1..49).rev() {
            cx.simulate_keystrokes("up");
            assert!(shown(cx, ix), "row {ix} is in view going up");
        }
    }

    /// Scrolls the wheel over the menu, down by `dy` pixels.
    fn wheel(cx: &mut gpui::VisualTestContext, dy: f32) {
        let panel = cx.debug_bounds("menu-panel").expect("the menu is drawn");
        cx.simulate_event(gpui::ScrollEvent {
            position: panel.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-dy))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_menu_whose_rows_fit_does_not_scroll(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (_, cx) = cx.add_window_view(|_, _| Long(8));
        cx.run_until_parked();
        let first = cx.debug_bounds("menu-item-1").expect("the row is drawn");
        let last = cx.debug_bounds("menu-item-8").expect("the row is drawn");
        let panel = cx.debug_bounds("menu-panel").expect("the menu is drawn");
        // Its padding and edge at both ends, and nothing more to scroll.
        let rows = HEADING_HEIGHT + 8. * ROW_HEIGHT;
        assert_eq!(panel.size.height, gpui::px(rows + 2. * INSET));
        for dy in [40., -40., -40.] {
            wheel(cx, dy);
            assert_eq!(cx.debug_bounds("menu-item-1"), Some(first));
            assert_eq!(cx.debug_bounds("menu-item-8"), Some(last));
        }
    }

    #[gpui::test]
    fn a_menu_that_overflows_scrolls_to_its_padding(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (_, cx) = cx.add_window_view(|_, _| Long(200));
        cx.run_until_parked();
        let first = cx.debug_bounds("menu-item-1").expect("the row is drawn");
        wheel(cx, 40.);
        let moved = cx.debug_bounds("menu-item-1").expect("the row is drawn");
        assert_eq!(moved.top(), first.top() - gpui::px(40.));
        wheel(cx, 200. * ROW_HEIGHT);
        let panel = cx.debug_bounds("menu-panel").expect("the menu is drawn");
        let last = cx.debug_bounds("menu-item-200").expect("the row is drawn");
        assert_eq!(last.bottom(), panel.bottom() - gpui::px(INSET));
        wheel(cx, -200. * ROW_HEIGHT);
        assert_eq!(cx.debug_bounds("menu-item-1"), Some(first));
    }

    /// A menu that finds its rows itself among 100, three at most, with one
    /// always there; what was typed last, and what was picked.
    struct Searched(String, Option<usize>);

    impl gpui::Render for Searched {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::ParentElement as _;
            let mut items: Vec<_> = (1..=100)
                .map(|ix| (ix, format!("item {ix}")))
                .filter(|(_, label)| label.contains(&self.0))
                .take(3)
                .map(|(ix, label)| MenuItem::action(label, ix).aside("project"))
                .collect();
            if let Some(first) = items.first_mut() {
                first.enabled = !self.0.contains('9');
            }
            items.push(MenuItem::separator());
            items.push(MenuItem::action("All", 0));
            let view = cx.entity();
            let asked = view.clone();
            gpui::div().child(
                super::menu_panel(
                    &items,
                    move |ix, _, cx| view.update(cx, |view, _| view.1 = Some(ix)),
                    |_, _| {},
                )
                .searching("Filter", self.0.clone(), move |query, cx| {
                    asked.update(cx, |view, cx| {
                        view.0 = query;
                        cx.notify();
                    })
                }),
            )
        }
    }

    #[gpui::test]
    fn a_searching_menu_picks_from_the_rows_its_caller_found(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Searched(String::new(), None));
        cx.run_until_parked();
        let open = cx.debug_bounds("menu-panel").unwrap();
        // Its field stays put as the rows narrow.
        cx.simulate_keystrokes("7 7");
        assert!(cx.debug_bounds("menu-item-3").is_none());
        assert_eq!(cx.debug_bounds("menu-panel").unwrap(), open);
        // The first found is selected, past those shown before.
        cx.simulate_keystrokes("enter");
        assert_eq!(view.read_with(cx, |v, _| v.1), Some(77));
        // A disabled row is passed over: of 9, 19 and 29, the second.
        cx.simulate_keystrokes("backspace backspace 9 enter");
        assert_eq!(view.read_with(cx, |v, _| v.1), Some(19));
    }

    #[gpui::test]
    fn a_searching_menu_s_last_row_shows_however_short_the_window(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Searched(String::new(), None));
        cx.simulate_resize(gpui::size(gpui::px(600.), gpui::px(140.)));
        cx.run_until_parked();
        // Three rows found, a separator, then the last.
        let last = cx.debug_bounds("menu-item-4").unwrap();
        assert!(cx.debug_bounds("menu-item-2").unwrap().bottom() > last.top());
        assert_visible(cx, "menu-item-4");
        cx.simulate_keystrokes("up enter");
        assert_eq!(view.read_with(cx, |v, _| v.1), Some(0));
    }

    #[gpui::test]
    fn a_searching_menu_with_nothing_found_keeps_its_last_row(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (view, cx) = cx.add_window_view(|_, _| Searched(String::new(), None));
        cx.simulate_keystrokes("x enter");
        assert_eq!(view.read_with(cx, |v, _| v.1), None);
        cx.simulate_keystrokes("down enter");
        assert_eq!(view.read_with(cx, |v, _| v.1), Some(0));
    }

    /// The items of `Long(200)`, one of them much longer than the others.
    struct Wide;

    impl gpui::Render for Wide {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            let mut items = Long(200).items();
            items[150].label = "an item with quite a long name".into();
            gpui::div()
                .flex()
                .child(super::menu_panel(&items, |_, _, _| {}, |_, _| {}))
        }
    }

    #[gpui::test]
    fn a_long_menu_builds_only_the_rows_in_view(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
        let (_, cx) = cx.add_window_view(|_, _| Wide);
        cx.run_until_parked();
        let panel = cx.debug_bounds("menu-panel").expect("the menu is drawn");
        let first = cx.debug_bounds("menu-item-1").expect("the row is drawn");
        assert_eq!(first.size.width, panel.size.width - gpui::px(2. * INSET));
        assert!(cx.debug_bounds("menu-item-150").is_none());
        // Up wraps to the last row, which is built as it comes into view.
        cx.simulate_keystrokes("up");
        assert!(cx.debug_bounds("menu-item-1").is_none());
        let last = cx.debug_bounds("menu-item-200").expect("the row is drawn");
        assert!(last.bottom() <= panel.bottom());
        // The menu is as wide as its widest row wherever it is scrolled.
        wheel(cx, -50. * ROW_HEIGHT);
        assert!(cx.debug_bounds("menu-item-150").is_some());
        assert_eq!(cx.debug_bounds("menu-panel"), Some(panel));
        assert!(panel.size.width > gpui::px(220.), "{panel:?}");
    }

    #[gpui::test]
    fn anchored_menu_snaps_navigates_and_restores_focus(cx: &mut gpui::TestAppContext) {
        use gpui::{
            Context, FocusHandle, InteractiveElement as _, IntoElement, Modifiers,
            ParentElement as _, Styled as _, Window, point, px, size,
        };

        struct Host {
            focus: FocusHandle,
            open: bool,
            at: gpui::Point<gpui::Pixels>,
            picked: Option<usize>,
        }

        impl gpui::Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let items = [
                    MenuItem::action("First", 1),
                    MenuItem::action("Disabled", 99).enabled(false),
                    MenuItem::separator(),
                    MenuItem::action("Second", 2),
                ];
                let view = cx.entity().downgrade();
                let dismiss = view.clone();
                let menu = self.open.then(|| {
                    super::anchored_menu(super::menu_panel(
                        &items,
                        move |ix, _, cx| {
                            let _ = view.update(cx, |h, cx| {
                                h.picked = Some(ix);
                                h.open = false;
                                cx.notify();
                            });
                        },
                        move |_, cx| {
                            let _ = dismiss.update(cx, |h, cx| {
                                h.open = false;
                                cx.notify();
                            });
                        },
                    ))
                    .id("anchored-test-menu")
                    .position(self.at)
                });
                gpui::div()
                    .size_full()
                    .track_focus(&self.focus)
                    .children(menu)
            }
        }

        cx.update(super::init);
        let viewport = size(px(400.), px(300.));
        let (host, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Host {
                focus,
                open: true,
                // Place near bottom-right corner so snap_to_window_with_margin must pull it in.
                at: point(px(390.), px(290.)),
                picked: None,
            }
        });
        cx.simulate_resize(viewport);
        cx.run_until_parked();
        let bounds = cx.debug_bounds("menu-panel").expect("menu painted");
        assert!(bounds.left() >= super::WINDOW_MARGIN);
        assert!(bounds.top() >= super::WINDOW_MARGIN);
        assert!(bounds.right() <= viewport.width - super::WINDOW_MARGIN);
        assert!(bounds.bottom() <= viewport.height - super::WINDOW_MARGIN);

        // Escape dismisses and restores focus.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none());
        let focused = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| host.read(cx).focus.is_focused(window))
        };
        assert!(focused(cx), "focus restored after escape");

        // Reopen and click outside: dismisses and restores focus.
        host.update(cx, |h, cx| {
            h.open = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_some());
        cx.simulate_click(point(px(4.), px(4.)), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none());
        assert!(focused(cx), "focus restored after outside click");

        // Reopen, navigate past disabled row & separator, confirm with Enter, and check focus.
        host.update(cx, |h, cx| {
            h.open = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        assert_eq!(host.read_with(cx, |h, _| h.picked), Some(2));
        assert!(cx.debug_bounds("menu-panel").is_none());
        assert!(focused(cx), "focus restored after keyboard confirm");
    }
}
