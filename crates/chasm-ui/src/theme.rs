//! The app's active theme, colour scheme resolution, and system state:
//! OS light/dark appearance, Reduce Motion, text zoom, and terminal font.
//!
//! [`Theme`] is a gpui global read at render time, so any window can use it
//! with [`get`], [`palette`], or [`scheme`]. Colour scheme transitions publish
//! the resolved [`ColorScheme`] into [`crate::tokens::color`] and increment
//! [`Theme::color_revision`], letting cached views invalidate only when colours
//! actually change.

use std::rc::Rc;

use crate::menu::{MenuItem, menu_panel};
use crate::scheme::{self, ColorScheme, TerminalScheme};
use crate::system;
use chasm_config::{SpinnerColor, SpinnerStyle, ThemeId, ThemeSetting};
use editor::{ContextMenuItem, Editor, EditorStyle};
use gpui::{AnyElement, App, Context, Global, Hsla, IntoElement, Window};

pub struct Theme {
    /// Whether the OS appearance is dark.
    pub system_dark: bool,
    /// Legacy alias for [`Self::system_dark`].
    pub dark: bool,
    /// The themes of the user's theme files.
    pub custom_themes: Vec<ThemeId>,
    /// Configured theme mode: `system`, or a fixed theme.
    pub setting: ThemeSetting,
    /// Theme chosen when [`Self::setting`] is [`ThemeSetting::System`] and the
    /// OS is in light mode.
    pub light_theme: ThemeId,
    /// Theme chosen when [`Self::setting`] is [`ThemeSetting::System`] and the
    /// OS is in dark mode.
    pub dark_theme: ThemeId,
    /// The active theme: [`Self::preview`], else the one resolved from
    /// `system_dark` and [`Self::chosen`].
    pub resolved: ThemeId,
    /// [`Self::resolved`]'s colours.
    scheme: &'static ColorScheme,
    /// A theme shown in place of the chosen one while it is tried.
    pub preview: Option<ThemeId>,
    /// The choices the config is being written with.
    saving: Saving,
    /// Monotonically incremented only when [`Self::resolved`] or the
    /// terminal colours in force change.
    pub color_revision: u64,
    /// Configured `ui.spinner` style.
    pub spinner: SpinnerStyle,
    /// Configured `ui.spinner_color` working-agent colour.
    pub spinner_color: SpinnerColor,
    /// Terminal colours in place of the scheme's, for a dark and a light
    /// OS appearance: `terminal.theme: ghostty`'s.
    pub terminal_colors: Option<(TerminalScheme, TerminalScheme)>,
    /// Which of [`Self::terminal_colors`] is in force, if any.
    terminal_active: Option<TerminalScheme>,
    pub palette: Palette,
    /// The size of the UI's text relative to the design's: windows set
    /// their rem from it ([`rem`]), and editors made or styled here, and
    /// the chat's markdown, scale with it. Terminals don't: they have
    /// [`Theme::terminal_offset`].
    pub zoom: f32,
    /// Points added to the terminal font's size, moved apart from the
    /// text zoom.
    pub terminal_offset: f32,
    /// The config's terminal font, its size before the offset. Its first
    /// family is also content's mono family
    /// ([`crate::tokens::font::code_mono`]).
    pub terminal_font: chasm_config::TerminalFont,
    /// Keeps the accessibility and appearance observers registered.
    _observer: system::AppearanceObserver,
}

impl Global for Theme {}

/// Choices of themes on their way to the config, each in place of the
/// config's until it is written or refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Saving {
    pub setting: Option<ThemeSetting>,
    pub light_theme: Option<ThemeId>,
    pub dark_theme: Option<ThemeId>,
}

/// `id` with the colours its file, if it has one among `themes`, was last
/// read with.
fn as_read(id: ThemeId, themes: &[ThemeId]) -> ThemeId {
    (themes.iter().copied())
        .find(|t| t.same_name(id))
        .unwrap_or(id)
}

impl Saving {
    fn as_read(self, themes: &[ThemeId]) -> Self {
        Self {
            setting: self.setting.map(|setting| match setting {
                ThemeSetting::Fixed(id) => ThemeSetting::Fixed(as_read(id, themes)),
                ThemeSetting::System => ThemeSetting::System,
            }),
            light_theme: self.light_theme.map(|id| as_read(id, themes)),
            dark_theme: self.dark_theme.map(|id| as_read(id, themes)),
        }
    }
}

impl Theme {
    /// The setting and the light and dark themes: the config's, but for
    /// those being saved.
    pub fn chosen(&self) -> (ThemeSetting, ThemeId, ThemeId) {
        let saving = &self.saving;
        (
            saving.setting.unwrap_or(self.setting),
            saving.light_theme.unwrap_or(self.light_theme),
            saving.dark_theme.unwrap_or(self.dark_theme),
        )
    }

    /// The theme [`Self::chosen`] shows in the OS appearance in force.
    fn chosen_theme(&self) -> ThemeId {
        let (setting, light, dark) = self.chosen();
        setting.resolve(self.system_dark, light, dark)
    }
}

impl Drop for Theme {
    fn drop(&mut self) {
        crate::tokens::color::set_current(&scheme::DEFAULT);
        crate::tokens::color::set_terminal(None);
        crate::tokens::color::set_spinner_color(SpinnerColor::default());
        crate::spin::set_spinner_style(SpinnerStyle::default());
    }
}

pub fn get(cx: &App) -> &Theme {
    cx.global::<Theme>()
}

/// Whether the OS appearance is dark; `false` before [`init`].
pub fn system_dark(cx: &App) -> bool {
    cx.try_global::<Theme>().is_some_and(|t| t.system_dark)
}

pub fn palette(cx: &App) -> &Palette {
    &get(cx).palette
}

/// The active resolved [`ThemeId`]; [`ThemeId::Default`] before [`init`].
pub fn resolved(cx: &App) -> ThemeId {
    cx.try_global::<Theme>()
        .map_or(ThemeId::Default, |t| t.resolved)
}

/// The active [`ColorScheme`]; [`scheme::DEFAULT`] before [`init`].
pub fn scheme(cx: &App) -> &'static ColorScheme {
    cx.try_global::<Theme>()
        .map_or(&scheme::DEFAULT, |t| t.scheme)
}

/// Whether the active resolved theme is dark.
pub fn is_dark(cx: &App) -> bool {
    resolved(cx).is_dark()
}

/// Monotonic counter incremented only when the active colour scheme changes;
/// 0 before [`init`].
pub fn color_revision(cx: &App) -> u64 {
    cx.try_global::<Theme>().map_or(0, |t| t.color_revision)
}

/// Whether the configured theme follows the OS light/dark appearance.
pub fn follows_system(cx: &App) -> bool {
    cx.try_global::<Theme>()
        .is_some_and(|t| matches!(t.setting, ThemeSetting::System))
}

/// Whether motion is reduced: as the system asks, or while a demo holds
/// the clock still, so its screenshots come out the same.
fn reduce_motion() -> bool {
    chasm_core::clock::frozen() || system::reduce_motion()
}

/// Applies [`reduce_motion`] to GPUI and the hover fades.
fn apply_reduce_motion(cx: &mut App) {
    let reduced = reduce_motion();
    cx.set_reduce_motion(reduced);
    crate::fade::set_reduced(reduced);
}

/// Reads the system appearance and accessibility settings, resets the thread's
/// active colour scheme, picks the mono font before opening windows, and starts
/// following system appearance and accessibility changes.
pub fn init(cx: &mut App) {
    apply_reduce_motion(cx);
    crate::tokens::font::init(cx);
    crate::tokens::font::set_code_mono(None);
    let observer = system::observe_appearance(cx);
    let system_dark = system::system_dark(cx);
    let setting = ThemeSetting::default();
    let light_theme = chasm_config::Ui::DEFAULT_LIGHT_THEME;
    let dark_theme = chasm_config::Ui::DEFAULT_DARK_THEME;
    let resolved = setting.resolve(system_dark, light_theme, dark_theme);
    let active = scheme::get(resolved);
    cx.set_global(Theme {
        system_dark,
        dark: system_dark,
        custom_themes: Vec::new(),
        setting,
        light_theme,
        dark_theme,
        resolved,
        scheme: active,
        preview: None,
        saving: Saving::default(),
        color_revision: 0,
        spinner: SpinnerStyle::default(),
        spinner_color: SpinnerColor::default(),
        terminal_colors: None,
        terminal_active: None,
        palette: Palette::from_scheme(active),
        zoom: 1.,
        terminal_offset: 0.,
        terminal_font: chasm_config::TerminalFont::default(),
        _observer: observer,
    });
    // Set after `set_global` so replacing an existing `Theme` global cannot
    // reset TLS back to `DEFAULT` during its `Drop`.
    crate::tokens::color::set_current(active);
    crate::tokens::color::set_spinner_color(SpinnerColor::default());
    crate::spin::set_spinner_style(SpinnerStyle::default());
}

/// Installs the user's `ui.spinner` and `ui.spinner_color` choices and
/// refreshes open windows when either changes; no-op before [`init`].
pub fn set_spinner_config(spinner: SpinnerStyle, spinner_color: SpinnerColor, cx: &mut App) {
    if !cx.has_global::<Theme>() {
        return;
    }
    let old = get(cx);
    if old.spinner == spinner && old.spinner_color == spinner_color {
        return;
    }
    crate::spin::set_spinner_style(spinner);
    crate::tokens::color::set_spinner_color(spinner_color);
    let theme = cx.global_mut::<Theme>();
    theme.spinner = spinner;
    theme.spinner_color = spinner_color;
    theme.color_revision = theme
        .color_revision
        .checked_add(1)
        .expect("theme color revision overflow");
    cx.refresh_windows();
}

/// The themes of the user's theme files; none before [`init`].
pub fn custom_themes(cx: &App) -> &[ThemeId] {
    cx.try_global::<Theme>().map_or(&[], |t| &t.custom_themes)
}

/// Installs the themes of the user's theme files, for the pickers and for a
/// theme tried, which takes on its file's edits; no-op before [`init`].
pub fn set_custom_themes(themes: Vec<ThemeId>, cx: &mut App) {
    if !cx.has_global::<Theme>() || get(cx).custom_themes == themes {
        return;
    }
    let theme = cx.global_mut::<Theme>();
    theme.preview = theme.preview.map(|id| as_read(id, &themes));
    theme.saving = theme.saving.as_read(&themes);
    theme.custom_themes = themes;
    re_resolve(cx);
}

/// Installs the user's theme configuration and updates the active colour
/// scheme if resolution changes; no-op before [`init`].
pub fn set_theme_config(theme: ThemeSetting, light: ThemeId, dark: ThemeId, cx: &mut App) {
    if !cx.has_global::<Theme>() {
        return;
    }
    let system_dark = get(cx).system_dark;
    apply_resolved(theme, light, dark, system_dark, cx);
}

/// Re-reads the system appearance and accessibility display options,
/// refreshing windows if they changed.
pub fn sync(cx: &mut App) {
    update_system_dark(system::system_dark(cx), cx);
}

pub fn sync_window(window: &gpui::Window, cx: &mut App) {
    update_system_dark(system::window_dark(window, cx), cx);
}

/// Applies an OS light/dark appearance state and re-resolves the active theme
/// when following the system.
pub fn set_system_dark(system_dark: bool, cx: &mut App) {
    update_system_dark(system_dark, cx);
}

fn update_system_dark(system_dark: bool, cx: &mut App) {
    apply_reduce_motion(cx);
    if !cx.has_global::<Theme>() {
        return;
    }
    let old = get(cx);
    apply_resolved(
        old.setting,
        old.light_theme,
        old.dark_theme,
        system_dark,
        cx,
    );
}

fn apply_resolved(
    setting: ThemeSetting,
    light_theme: ThemeId,
    dark_theme: ThemeId,
    system_dark: bool,
    cx: &mut App,
) {
    let old = get(cx);
    if old.setting == setting
        && old.light_theme == light_theme
        && old.dark_theme == dark_theme
        && old.system_dark == system_dark
    {
        return;
    }
    {
        let theme = cx.global_mut::<Theme>();
        theme.setting = setting;
        theme.light_theme = light_theme;
        theme.dark_theme = dark_theme;
        theme.system_dark = system_dark;
        theme.dark = system_dark;
    }
    re_resolve(cx);
}

/// The theme chosen for the OS appearance in force, whatever is tried in
/// its place.
pub fn chosen(cx: &App) -> ThemeId {
    cx.try_global::<Theme>()
        .map_or(ThemeId::Default, Theme::chosen_theme)
}

/// The theme shown in place of the chosen one, if one is tried.
pub fn preview(cx: &App) -> Option<ThemeId> {
    cx.try_global::<Theme>().and_then(|t| t.preview)
}

/// Shows `preview` in place of the chosen theme, or the chosen one again;
/// nothing before [`init`].
pub fn set_preview(preview: Option<ThemeId>, cx: &mut App) {
    if !cx.has_global::<Theme>() {
        return;
    }
    let preview = preview.map(|id| as_read(id, &get(cx).custom_themes));
    if get(cx).preview == preview {
        return;
    }
    cx.global_mut::<Theme>().preview = preview;
    re_resolve(cx);
}

/// The choices the config is being written with.
pub fn saving(cx: &App) -> Saving {
    cx.try_global::<Theme>()
        .map_or(Saving::default(), |t| t.saving)
}

/// Installs the choices the config is being written with; nothing before
/// [`init`].
pub fn set_saving(saving: Saving, cx: &mut App) {
    if !cx.has_global::<Theme>() || get(cx).saving == saving {
        return;
    }
    let saving = saving.as_read(&get(cx).custom_themes);
    cx.global_mut::<Theme>().saving = saving;
    re_resolve(cx);
}

/// Puts the theme [`Theme`]'s fields resolve to in force, redrawing every
/// window if its colours or the terminal's change.
fn re_resolve(cx: &mut App) {
    let old = get(cx);
    let next_resolved = old.preview.unwrap_or_else(|| old.chosen_theme());
    let colors_changed = old.resolved != next_resolved;
    if colors_changed {
        let next_scheme = scheme::get(next_resolved);
        let next_revision = old
            .color_revision
            .checked_add(1)
            .expect("theme color revision overflow");
        crate::tokens::color::set_current(next_scheme);
        let theme = cx.global_mut::<Theme>();
        theme.resolved = next_resolved;
        theme.scheme = next_scheme;
        theme.palette = Palette::from_scheme(next_scheme);
        theme.color_revision = next_revision;
    }
    if sync_terminal(cx) || colors_changed {
        cx.refresh_windows();
    }
}

/// Puts the terminal colours of [`Theme::terminal_colors`] for the OS
/// appearance in force; true if that changed them.
fn sync_terminal(cx: &mut App) -> bool {
    let theme = cx.global_mut::<Theme>();
    let next =
        (theme.terminal_colors).map(|(dark, light)| if theme.system_dark { dark } else { light });
    crate::tokens::color::set_terminal(next);
    if next == theme.terminal_active {
        return false;
    }
    theme.terminal_active = next;
    theme.color_revision = (theme.color_revision)
        .checked_add(1)
        .expect("theme color revision overflow");
    true
}

/// Sets terminal colours in place of the scheme's, `(dark, light)` by OS
/// appearance, or `None` for the scheme's, and redraws every window if
/// that changes them; nothing before [`init`].
pub fn set_terminal_colors(colors: Option<(TerminalScheme, TerminalScheme)>, cx: &mut App) {
    if !cx.has_global::<Theme>() || get(cx).terminal_colors == colors {
        return;
    }
    cx.global_mut::<Theme>().terminal_colors = colors;
    if sync_terminal(cx) {
        cx.refresh_windows();
    }
}

/// The terminal colours in force: [`set_terminal_colors`]'s for the OS
/// appearance, else the active scheme's.
pub fn terminal(cx: &App) -> TerminalScheme {
    cx.try_global::<Theme>()
        .and_then(|t| t.terminal_active)
        .unwrap_or_else(|| scheme(cx).terminal)
}

/// Sets the text zoom and redraws every window at it; nothing before
/// [`init`].
pub fn set_zoom(zoom: f32, cx: &mut App) {
    if cx.has_global::<Theme>() && get(cx).zoom != zoom {
        cx.global_mut::<Theme>().zoom = zoom;
        cx.refresh_windows();
    }
}

/// Sets the points terminals' text is larger than the config's size and
/// redraws every window at it; nothing before [`init`].
pub fn set_terminal_offset(offset: f32, cx: &mut App) {
    if cx.has_global::<Theme>() && get(cx).terminal_offset != offset {
        cx.global_mut::<Theme>().terminal_offset = offset;
        cx.refresh_windows();
    }
}

/// Points terminals' text is larger than the config's size; 0 before
/// [`init`].
pub fn terminal_offset(cx: &App) -> f32 {
    cx.try_global::<Theme>().map_or(0., |t| t.terminal_offset)
}

/// Sets the terminal font, and its first family as content's mono family, and
/// redraws every window with them; nothing before [`init`].
pub fn set_terminal_font(font: chasm_config::TerminalFont, cx: &mut App) {
    if !cx.has_global::<Theme>() || get(cx).terminal_font == font {
        return;
    }
    let family = font.family.first().map(|f| f.clone().into());
    crate::tokens::font::set_code_mono(family);
    cx.global_mut::<Theme>().terminal_font = font;
    cx.refresh_windows();
}

/// The config's terminal font, its size before the offset; the default
/// before [`init`].
pub fn terminal_font(cx: &App) -> chasm_config::TerminalFont {
    cx.try_global::<Theme>()
        .map(|t| t.terminal_font.clone())
        .unwrap_or_default()
}

/// The text zoom; 1 before [`init`].
pub fn zoom(cx: &App) -> f32 {
    cx.try_global::<Theme>().map_or(1., |t| t.zoom)
}

/// The window's rem at the text zoom: a window's root sets it before
/// drawing, so the design tokens, in rems, scale with the text.
pub fn rem(cx: &App) -> gpui::Pixels {
    crate::tokens::REM * zoom(cx)
}

/// `style` with its text and the space around it scaled by `zoom`.
pub fn zoom_editor(style: EditorStyle, zoom: f32) -> EditorStyle {
    EditorStyle {
        font_size: style.font_size * zoom,
        line_height: style.line_height * zoom,
        padding_x: style.padding_x * zoom,
        padding_top: style.padding_top * zoom,
        padding_bottom: style.padding_bottom * zoom,
        ..style
    }
}

/// A text field holding `text`: an editor styled by `style`, its sizes
/// at the design's text size, zoomed, and again whenever the theme or
/// zoom changes, with the app's right-click menu.
pub fn editor(
    text: &str,
    style: impl Fn(&App) -> EditorStyle + 'static,
    cx: &mut Context<Editor>,
) -> Editor {
    let mut editor = Editor::new(text, cx);
    let mut last = (color_revision(cx), zoom(cx));
    editor.set_style(zoom_editor(style(cx), last.1), cx);
    cx.observe_global::<Theme>(move |editor: &mut Editor, cx| {
        let next = (color_revision(cx), zoom(cx));
        if next != last {
            last = next;
            editor.set_style(zoom_editor(style(cx), next.1), cx);
        }
    })
    .detach();
    editor.set_context_menu(Rc::new(context_menu));
    editor
}

/// The editor's right-click menu, drawn like the app's other menus.
fn context_menu(items: Vec<ContextMenuItem>, _: &mut Window, _: &mut App) -> AnyElement {
    let (items, actions): (Vec<_>, Vec<_>) = items
        .into_iter()
        .enumerate()
        .map(|(ix, item)| {
            let menu_item = if item.action.is_some() {
                MenuItem::action(item.label, ix).enabled(item.enabled)
            } else {
                MenuItem::separator()
            };
            (menu_item, item.action)
        })
        .unzip();
    let actions = Rc::new(actions);
    menu_panel(
        &items,
        move |ix, window, cx| {
            window.dispatch_action(Box::new(editor::DismissMenu), cx);
            if let Some(action) = &actions[ix] {
                window.dispatch_action(action.boxed_clone(), cx);
            }
        },
        |window, cx| window.dispatch_action(Box::new(editor::DismissMenu), cx),
    )
    .into_any_element()
}

/// The colours shared widgets paint with, from [`crate::tokens::color`].
#[derive(Clone, Copy)]
pub struct Palette {
    pub faint: Hsla,
    pub accent: Hsla,
    pub editor_text: Hsla,
    pub selection: Hsla,
    pub inactive_selection: Hsla,
    /// The tint on text that matches the find bar's.
    pub found: Hsla,
    /// The tint on the match the find bar is at.
    pub found_current: Hsla,
}

impl Palette {
    /// Builds a shared widget palette directly from `scheme`.
    pub fn from_scheme(scheme: &ColorScheme) -> Self {
        Self {
            faint: scheme.faint.into(),
            accent: scheme.accent.into(),
            editor_text: scheme.text.into(),
            selection: scheme.highlights.selection.into(),
            inactive_selection: scheme.highlights.inactive_selection.into(),
            found: scheme.highlights.found.into(),
            found_current: scheme.highlights.found_current.into(),
        }
    }

    /// The palette of the colour scheme currently active on this thread.
    pub fn current() -> Self {
        Self::from_scheme(crate::tokens::color::current())
    }

    /// The built-in default dark palette.
    pub fn dark() -> Self {
        Self::from_scheme(&scheme::DEFAULT)
    }

    /// The draft editor's style: [`EditorStyle::default`]'s metrics with
    /// these colours. Other editors override the metrics.
    pub fn editor_style(&self) -> EditorStyle {
        EditorStyle {
            text: self.editor_text,
            faint: self.faint,
            caret: self.accent,
            selection: self.selection,
            inactive_selection: self.inactive_selection,
            ..EditorStyle::default()
        }
    }

    /// The style of an editor that is a text field: one row of `ty`, no
    /// padding, in the palette's colours.
    pub fn inline_editor_style(&self, ty: crate::tokens::ty::Type) -> EditorStyle {
        EditorStyle {
            font: gpui::font(editor::platform::ui_font()),
            font_size: ty.design_size(),
            line_height: ty.design_line(),
            padding_x: gpui::px(0.),
            padding_top: gpui::px(0.),
            padding_bottom: gpui::px(0.),
            grow_rows: Some((1, 1)),
            ..self.editor_style()
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Focusable, Modifiers, MouseButton, Render, point, prelude::*, px};

    use super::*;

    struct Field(Entity<Editor>);

    impl Render for Field {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::div().size_full().child(self.0.clone())
        }
    }

    /// A label and a field of one role in a row centre alike, so their text
    /// shares a baseline, at every text size.
    #[gpui::test]
    fn a_field_sits_level_with_a_label_of_its_role(cx: &mut gpui::TestAppContext) {
        use crate::tokens::ty::{LABEL, TITLE, Typed as _, UI};
        let cx = cx.add_empty_window();
        for role in [LABEL, UI, TITLE] {
            for text_size in 10..=24 {
                let zoom = text_size as f32 / 14.;
                let field = cx.update(|window, cx| {
                    window.set_rem_size(crate::tokens::REM * zoom);
                    let style = zoom_editor(Palette::dark().inline_editor_style(role), zoom);
                    cx.new(|cx| {
                        let mut editor = Editor::new("mobile-access", cx);
                        editor.set_style(style, cx);
                        editor
                    })
                });
                let space = gpui::size(px(400.), px(100.)).map(gpui::AvailableSpace::Definite);
                cx.draw(point(px(0.), px(0.)), space, |_, _| {
                    let part =
                        |name: &'static str| gpui::div().debug_selector(move || name.to_owned());
                    gpui::div()
                        .size_full()
                        .flex()
                        .items_center()
                        .child(part("label").flex_none().ty(role).child("Move to"))
                        .child(part("field").flex_1().child(field.clone()))
                });
                let label = cx.debug_bounds("label").unwrap();
                let field = cx.debug_bounds("field").unwrap();
                assert_eq!(
                    (label.top(), label.size.height),
                    (field.top(), field.size.height),
                    "{role:?} at {text_size}"
                );
            }
        }
    }

    #[gpui::test]
    fn a_text_field_opens_its_menu_on_a_right_click(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init(cx);
            editor::init(cx);
            crate::menu::init(cx);
        });
        let (field, cx) = cx.add_window_view(|_, cx| {
            Field(cx.new(|cx| super::editor("some text", |cx| palette(cx).editor_style(), cx)))
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none());
        let at = point(px(40.), px(30.));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_some(), "no menu");
        // The menu takes focus within the field's, so what watches for
        // focus leaving the field sees none leave.
        cx.update(|window, cx| {
            let field = field.read(cx).0.read(cx).focus_handle(cx);
            assert!(!field.is_focused(window) && field.contains_focused(window, cx));
        });
        // Cut, Copy, Paste, a separator, then Select All.
        let select_all = cx.debug_bounds("menu-item-4").unwrap().center();
        cx.simulate_click(select_all, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none(), "the menu stayed");
        let editor = field.read_with(cx, |f, _| f.0.clone());
        editor.read_with(cx, |e, _| assert_eq!(e.selected_range(), 0..9));
        let focused = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| editor.read(cx).focus_handle(cx).is_focused(window))
        };
        assert!(focused(cx), "focus didn't come back");
        // A click on Cut, disabled without a selection, closes the menu too.
        editor.update(cx, |e, cx| e.select_range(0..0, cx));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        let cut = cx.debug_bounds("menu-item-0").unwrap().center();
        cx.simulate_click(cut, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none(), "the menu stayed");
        assert!(focused(cx), "focus didn't come back");
    }

    #[gpui::test]
    fn an_edited_theme_file_redraws_the_theme_in_use_and_the_one_tried(
        cx: &mut gpui::TestAppContext,
    ) {
        use chasm_config::{CustomColors, CustomTheme};
        let version = |accent| {
            let colors = CustomColors {
                foreground: [0xdd; 3],
                accent,
                ..CustomColors::default()
            };
            ThemeId::Custom(
                CustomTheme {
                    slug: "mine".into(),
                    name: "Mine".into(),
                    dark: true,
                    colors,
                }
                .intern(),
            )
        };
        let (first, edited) = (version([0x66, 0xaa, 0xff]), version([0xff, 0xaa, 0x66]));
        cx.update(|cx| {
            init(cx);
            let (light, dark) = (ThemeId::CatppuccinLatte, ThemeId::Default);
            let publish = |setting, mine, cx: &mut App| {
                set_custom_themes(vec![mine], cx);
                set_theme_config(setting, light, dark, cx);
            };
            publish(ThemeSetting::Fixed(first), first, cx);
            assert_eq!(scheme(cx).id, first);
            assert!(is_dark(cx));
            let before = color_revision(cx);
            publish(ThemeSetting::Fixed(edited), edited, cx);
            assert_eq!(scheme(cx).id, edited);
            assert_eq!(crate::tokens::color::current().id, edited);
            assert!(color_revision(cx) > before);

            // Tried but not configured, it takes on the edit too.
            publish(ThemeSetting::System, first, cx);
            set_preview(Some(edited), cx);
            assert_eq!(preview(cx), Some(first), "the file's colours as last read");
            publish(ThemeSetting::System, edited, cx);
            assert_eq!(resolved(cx), edited);

            // As does one being saved.
            set_preview(None, cx);
            let setting = Some(ThemeSetting::Fixed(edited));
            set_saving(
                Saving {
                    setting,
                    ..Saving::default()
                },
                cx,
            );
            publish(ThemeSetting::System, first, cx);
            assert_eq!(resolved(cx), first);
        });
    }

    #[gpui::test]
    fn a_theme_tried_shows_over_one_being_saved_and_that_over_the_config(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(init);
        cx.update(|cx| {
            let (light, dark) = (ThemeId::CatppuccinLatte, ThemeId::Default);
            set_system_dark(false, cx);
            set_theme_config(ThemeSetting::System, light, dark, cx);
            assert_eq!(resolved(cx), light);

            set_preview(Some(ThemeId::Nord), cx);
            assert_eq!(resolved(cx), ThemeId::Nord);
            assert_eq!(crate::tokens::color::current().id, ThemeId::Nord);
            // Config updates, the same or not, leave a tried theme shown.
            set_theme_config(ThemeSetting::System, light, dark, cx);
            set_theme_config(ThemeSetting::Fixed(ThemeId::Nord), light, dark, cx);
            assert_eq!(resolved(cx), ThemeId::Nord);
            assert_eq!(preview(cx), Some(ThemeId::Nord));
            set_theme_config(ThemeSetting::System, light, dark, cx);
            // Ending it shows the config's theme again, following the OS.
            set_preview(None, cx);
            assert_eq!(resolved(cx), light);
            assert!(follows_system(cx));

            // One being saved shows over whatever the config says meanwhile,
            // under one tried.
            let saving = |setting| Saving {
                setting,
                ..Saving::default()
            };
            set_saving(saving(Some(ThemeSetting::Fixed(ThemeId::Dracula))), cx);
            set_theme_config(ThemeSetting::Fixed(ThemeId::Nord), light, dark, cx);
            assert_eq!(resolved(cx), ThemeId::Dracula);
            set_preview(Some(ThemeId::GruvboxDark), cx);
            assert_eq!(resolved(cx), ThemeId::GruvboxDark);
            set_preview(None, cx);
            assert_eq!(resolved(cx), ThemeId::Dracula);
            set_theme_config(ThemeSetting::System, light, dark, cx);
            set_saving(Saving::default(), cx);
            assert_eq!(resolved(cx), light);

            // The light mode's shows only in light mode.
            set_saving(
                Saving {
                    light_theme: Some(ThemeId::GitHubLight),
                    ..Saving::default()
                },
                cx,
            );
            assert_eq!(resolved(cx), ThemeId::GitHubLight);
            set_system_dark(true, cx);
            assert_eq!(resolved(cx), dark);
        });
    }

    #[gpui::test]
    fn terminal_colours_replace_the_schemes_by_appearance(cx: &mut gpui::TestAppContext) {
        cx.update(init);
        cx.update(|cx| {
            let mut dark = scheme::DEFAULT.terminal;
            dark.background = [1, 2, 3];
            let mut light = dark;
            light.background = [250, 251, 252];
            set_system_dark(true, cx);
            let before = color_revision(cx);
            set_terminal_colors(Some((dark, light)), cx);
            assert_eq!(terminal(cx), dark);
            assert_eq!(crate::tokens::color::terminal(), dark);
            assert_eq!(color_revision(cx), before + 1);
            // The app's own scheme stays.
            assert_eq!(scheme(cx).terminal, scheme::DEFAULT.terminal);

            set_system_dark(false, cx);
            assert_eq!(terminal(cx), light);
            assert_eq!(color_revision(cx), before + 2);
            crate::tokens::color::with_scheme(ThemeId::Nord, || {
                assert_eq!(
                    crate::tokens::color::terminal(),
                    scheme::presets::NORD.terminal
                );
            });

            set_terminal_colors(None, cx);
            assert_eq!(terminal(cx), scheme(cx).terminal);
            assert_eq!(crate::tokens::color::terminal(), scheme(cx).terminal);
            assert_eq!(color_revision(cx), before + 3);
        });
    }

    #[gpui::test]
    fn theme_config_updates_resolved_palette_tokens_and_revision(cx: &mut gpui::TestAppContext) {
        // Leave a stale TLS scheme before init to prove init resets it.
        crate::tokens::color::set_current(scheme::get(ThemeId::CatppuccinMocha));
        cx.update(init);

        cx.update(|cx| {
            assert_eq!(resolved(cx), ThemeId::Default);
            assert!(is_dark(cx));
            assert!(!follows_system(cx));
            assert_eq!(color_revision(cx), 0);
            assert_eq!(crate::tokens::color::bg(), scheme::DEFAULT.bg);
            assert_eq!(palette(cx).editor_text, Hsla::from(scheme::DEFAULT.text));

            // Fixed theme transition bumps revision, TLS, and palette.
            set_theme_config(
                ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
            assert_eq!(resolved(cx), ThemeId::CatppuccinLatte);
            assert!(!is_dark(cx));
            assert_eq!(color_revision(cx), 1);
            assert_eq!(crate::tokens::color::bg(), scheme::LATTE.bg);
            assert_eq!(palette(cx).editor_text, Hsla::from(scheme::LATTE.text));

            // Repeating the exact same config is a no-op.
            set_theme_config(
                ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
            assert_eq!(color_revision(cx), 1);

            // Zoom, terminal offset, and terminal font never bump color_revision.
            set_zoom(1.25, cx);
            set_terminal_offset(2., cx);
            set_terminal_font(
                chasm_config::TerminalFont {
                    size: 15.,
                    ..chasm_config::TerminalFont::default()
                },
                cx,
            );
            assert_eq!(color_revision(cx), 1);

            // OS appearance changes under a fixed theme update system_dark/dark
            // without changing resolved, TLS, or color_revision.
            let before_sys = get(cx).system_dark;
            update_system_dark(!before_sys, cx);
            assert_eq!(get(cx).system_dark, !before_sys);
            assert_eq!(get(cx).dark, !before_sys);
            assert_eq!(resolved(cx), ThemeId::CatppuccinLatte);
            assert_eq!(color_revision(cx), 1);
        });
    }

    #[gpui::test]
    fn system_mode_tracks_os_appearance_and_restyles_editors(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init(cx);
            editor::init(cx);
            crate::menu::init(cx);
            update_system_dark(false, cx);
        });

        let notifications = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let seen_colors = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let editor_styles = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let notifications_c = notifications.clone();
        let seen_colors_c = seen_colors.clone();
        let editor_styles_c = editor_styles.clone();

        let (field, cx) = cx.add_window_view(|_, cx| {
            cx.observe_global::<Theme>(move |_, cx| {
                notifications_c.set(notifications_c.get() + 1);
                // TLS and Theme global must agree inside observer callbacks.
                assert_eq!(crate::tokens::color::bg(), scheme(cx).bg);
                seen_colors_c
                    .borrow_mut()
                    .push((resolved(cx), color_revision(cx)));
            })
            .detach();
            Field(cx.new(|cx| {
                super::editor(
                    "hello",
                    move |cx| {
                        let style = palette(cx).editor_style();
                        editor_styles_c.borrow_mut().push((
                            style.text,
                            style.caret,
                            style.selection,
                        ));
                        style
                    },
                    cx,
                )
            }))
        });
        cx.run_until_parked();
        assert_eq!(
            editor_styles.borrow().last().copied(),
            Some((
                Hsla::from(scheme::DEFAULT.text),
                Hsla::from(scheme::DEFAULT.accent),
                Hsla::from(scheme::DEFAULT.highlights.selection),
            ))
        );

        // Enter System mode while system_dark == false -> resolves to Latte.
        cx.update(|_, cx| {
            set_theme_config(
                ThemeSetting::System,
                ThemeId::CatppuccinLatte,
                ThemeId::CatppuccinMocha,
                cx,
            );
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            assert!(follows_system(cx));
            assert_eq!(resolved(cx), ThemeId::CatppuccinLatte);
            assert_eq!(color_revision(cx), 1);
            assert_eq!(crate::tokens::color::bg(), scheme::LATTE.bg);
        });
        assert_eq!(
            editor_styles.borrow().last().copied(),
            Some((
                Hsla::from(scheme::LATTE.text),
                Hsla::from(scheme::LATTE.accent),
                Hsla::from(scheme::LATTE.highlights.selection),
            ))
        );

        // Repeating the identical config must not notify observers or restyle.
        let count_before = notifications.get();
        let styles_before = editor_styles.borrow().len();
        cx.update(|_, cx| {
            set_theme_config(
                ThemeSetting::System,
                ThemeId::CatppuccinLatte,
                ThemeId::CatppuccinMocha,
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(notifications.get(), count_before);
        assert_eq!(editor_styles.borrow().len(), styles_before);

        // Unrelated Theme changes (terminal offset) must not restyle editors.
        cx.update(|_, cx| set_terminal_offset(2., cx));
        cx.run_until_parked();
        assert_eq!(editor_styles.borrow().len(), styles_before);

        // Flip OS appearance to dark -> resolves to Mocha, bumps revision, and restyles editor.
        cx.update(|_, cx| update_system_dark(true, cx));
        cx.run_until_parked();

        cx.update(|_, cx| {
            assert_eq!(resolved(cx), ThemeId::CatppuccinMocha);
            assert!(is_dark(cx));
            assert_eq!(color_revision(cx), 2);
            assert_eq!(crate::tokens::color::bg(), scheme::MOCHA.bg);
        });
        assert_eq!(
            editor_styles.borrow().last().copied(),
            Some((
                Hsla::from(scheme::MOCHA.text),
                Hsla::from(scheme::MOCHA.accent),
                Hsla::from(scheme::MOCHA.highlights.selection),
            ))
        );

        // Switching to Fixed(Mocha) while already resolved to Mocha keeps revision and skips editor restyle.
        let styles_before_fixed = editor_styles.borrow().len();
        cx.update(|_, cx| {
            set_theme_config(
                ThemeSetting::Fixed(ThemeId::CatppuccinMocha),
                ThemeId::CatppuccinLatte,
                ThemeId::CatppuccinMocha,
                cx,
            );
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            assert!(!follows_system(cx));
            assert_eq!(resolved(cx), ThemeId::CatppuccinMocha);
            assert_eq!(color_revision(cx), 2);
        });
        assert_eq!(editor_styles.borrow().len(), styles_before_fixed);

        // Editor preserved its text across theme transitions.
        field.read_with(cx, |f, cx| {
            assert_eq!(f.0.read(cx).text(), "hello");
        });
        assert!(
            seen_colors
                .borrow()
                .contains(&(ThemeId::CatppuccinLatte, 1))
        );
        assert!(
            seen_colors
                .borrow()
                .contains(&(ThemeId::CatppuccinMocha, 2))
        );
    }

    #[gpui::test]
    fn set_theme_config_inside_with_scheme_survives_scope_exit(cx: &mut gpui::TestAppContext) {
        cx.update(init);

        cx.update(|cx| {
            crate::tokens::color::with_scheme(ThemeId::CatppuccinLatte, || {
                assert_eq!(crate::tokens::color::current().id, ThemeId::CatppuccinLatte);
                set_theme_config(
                    ThemeSetting::Fixed(ThemeId::CatppuccinMocha),
                    ThemeId::CatppuccinLatte,
                    ThemeId::Default,
                    cx,
                );
                // While still inside the scoped override, the override wins.
                assert_eq!(crate::tokens::color::current().id, ThemeId::CatppuccinLatte);
            });
            // Once the scoped override exits, the newly published scheme is active.
            assert_eq!(resolved(cx), ThemeId::CatppuccinMocha);
            assert_eq!(crate::tokens::color::current().id, ThemeId::CatppuccinMocha);
            assert_eq!(crate::tokens::color::bg(), scheme::MOCHA.bg);
        });
    }

    #[gpui::test]
    fn fixed_theme_os_appearance_flip_skips_window_refresh(cx: &mut gpui::TestAppContext) {
        struct CountingView(std::rc::Rc<std::cell::Cell<usize>>);
        impl Render for CountingView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                gpui::div()
            }
        }

        cx.update(|cx| {
            init(cx);
            set_system_dark(true, cx);
            set_theme_config(
                ThemeSetting::Fixed(ThemeId::Default),
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
        });

        let renders = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let renders_c = renders.clone();
        let (_view, cx) = cx.add_window_view(|_, _| CountingView(renders_c));
        cx.run_until_parked();

        let renders_before = renders.get();
        let rev_before = cx.update(|_, cx| color_revision(cx));

        cx.update(|_, cx| set_system_dark(false, cx));
        cx.run_until_parked();

        cx.update(|_, cx| {
            assert!(!system_dark(cx));
            assert_eq!(resolved(cx), ThemeId::Default);
            assert_eq!(color_revision(cx), rev_before);
        });
        assert_eq!(
            renders.get(),
            renders_before,
            "OS appearance flip under a fixed theme must not refresh windows"
        );

        // Switching to System mode with OS light DOES refresh windows.
        cx.update(|_, cx| {
            set_theme_config(
                ThemeSetting::System,
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
        });
        cx.run_until_parked();
        assert!(renders.get() > renders_before);
    }
}
