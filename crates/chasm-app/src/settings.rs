//! Settings: the config file's settings in the main area, a section at a
//! time.
//!
//! The file stays the only place a setting lives. The page draws what
//! chasmd publishes of it ([`AppConfig::settings`]): each row's value in
//! force, the key that sets it and where the value comes from. A control
//! asks chasmd to write that one key ([`Action::SetConfig`]), and the page
//! shows the new value once chasmd has read the file back, as it does
//! after a save by hand. A row is read-only while chasmd couldn't write it:
//! the running channel's entry sets it, the file spells it in a form chasmd
//! doesn't edit, the file doesn't read, or chasmd is away. Sections whose
//! settings are lists and mappings with their own grammar are shown as
//! they are in force, to be edited in the file.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chasm_client::View;
use chasm_config::{
    Diagnostic, Lock, NotificationSound, Setting, Severity, SoundPlatform, Source, SpinnerColor,
    SpinnerStyle, ThemeId, ThemeSetting,
};
use chasm_model::Harness;
use chasm_protocol::{ActResult, Action, AppConfig, FetchError, FetchReq, RootStatus, Topic};
use chasm_ui::fade::Hover;
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, KeyBinding, Pixels, ScrollHandle, SharedString, Stateful, Subscription,
    Window, actions, canvas, div, point, prelude::*, px,
};

use crate::chooser::{Dismiss, key_hint};
use crate::icons::{Icon, icon, spinner_preview};
use crate::notifications::{Banners, Notifier};
use crate::root_sheet::{RootSheet, RootSheetEvent};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Fetched, Lease, SyncHub};
use crate::themes::Target;

mod agents;
mod status_bar;

actions!(settings, [FocusNext, FocusPrevious]);

pub const KEY_CONTEXT: &str = "Settings";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("tab", FocusNext, Some(KEY_CONTEXT)),
        KeyBinding::new("shift-tab", FocusPrevious, Some(KEY_CONTEXT)),
    ]);
}

pub enum SettingsEvent {
    /// Asks for the config file in the editor, at a line if one is known.
    OpenConfig(Option<u32>),
    /// Asks for the file a problem is in, at its line.
    OpenProblem(Diagnostic),
    Diagnostics,
    /// Asks for the theme picker, which shows each theme as it is
    /// highlighted.
    SelectTheme(Target),
    /// Asks for a status bar item's program, at this path, in the editor.
    OpenProgram(String),
    /// The program of a status bar item, this file, is in the Trash now.
    ProgramRemoved(String),
    /// Asks for a chat to have an agent make a status bar item in.
    AskForStatusItem,
    Close,
}

/// How a row's value is changed.
#[derive(Clone, Copy)]
enum Control {
    /// A switch between two values.
    Toggle { on: &'static str, off: &'static str },
    /// One of a few values, side by side: each value and its label.
    Segments(&'static [(&'static str, &'static str)]),
    /// One of several values, in a menu: each value and its label. A
    /// value in force that isn't among them is listed as it is written.
    Select(&'static [(&'static str, &'static str)]),
    /// A notification sound: none or one of macOS's.
    Sound,
    /// `ui.theme`: the system's appearance, or one theme and which.
    Theme,
    /// `ui.light_theme` / `ui.dark_theme`: any theme.
    ThemeId(Target),
    /// `ui.spinner`: working indicator animation style, with live previews.
    Spinner,
    /// `ui.spinner_color`: theme-aware colour presets (or a custom `#rrggbb`).
    SpinnerColor,
    /// A number changed a step at a time.
    Step { step: f32, min: f32, max: f32 },
    /// Shown as it is in force, and edited in the file.
    Fixed,
}

struct Row {
    key: &'static str,
    label: &'static str,
    about: &'static str,
    control: Control,
}

const fn row(key: &'static str, label: &'static str, about: &'static str, control: Control) -> Row {
    Row {
        key,
        label,
        about,
        control,
    }
}

/// Rows that belong together, under a heading on a page long enough to
/// need one.
struct Group {
    title: Option<&'static str>,
    rows: &'static [Row],
}

const SWITCH: Control = Control::Toggle {
    on: "true",
    off: "false",
};

/// The heading of the group that holds the list of agents.
const NEW_SESSIONS: &str = "New sessions";

const AGENTS: &[Group] = &[
    // The list of agents and the presets, which are not rows.
    Group {
        title: Some(NEW_SESSIONS),
        rows: &[],
    },
    Group {
        title: Some("While running"),
        rows: &[
            row(
                "agents.idle_stop",
                "Stop idle agents after",
                "An agent waiting for a prompt this long has its process stopped to free memory. Its next prompt resumes the conversation.",
                Control::Select(&[
                    ("off", "Never"),
                    ("15m", "15 minutes"),
                    ("30m", "30 minutes"),
                    ("1h", "1 hour"),
                    ("2h", "2 hours"),
                    ("4h", "4 hours"),
                    ("8h", "8 hours"),
                    ("1d", "1 day"),
                ]),
            ),
            row(
                "agents.auto_continue",
                "Continue after a rate limit",
                "When a rate limit ends a turn, send a short prompt to go on once the limit resets.",
                SWITCH,
            ),
            row(
                "power.keep_awake",
                "Keep the machine awake while agents work",
                "While any agent's turn runs. The display may still sleep.",
                Control::Toggle {
                    on: "while_working",
                    off: "off",
                },
            ),
        ],
    },
    Group {
        title: Some("Session names"),
        rows: &[
            row(
                "titles.generate",
                "Name sessions with a model",
                "Ask a model for a short title once a session has its first prompt. Without it the prompt is the title.",
                SWITCH,
            ),
            row(
                "titles.harness",
                "Agent for titles",
                "The agent that writes titles and names branches. Unset, the first of Claude Code, Codex and Pi installed.",
                Control::Segments(&[("claude", "Claude Code"), ("codex", "Codex"), ("pi", "Pi")]),
            ),
            row(
                "titles.model",
                "Model for titles",
                "What the agent for titles is given as --model. Unset, haiku for Claude Code and the agent's default model for Codex and Pi.",
                Control::Select(&[("haiku", "haiku"), ("sonnet", "sonnet"), ("opus", "opus")]),
            ),
        ],
    },
];

/// What the sound menus' "Choose a file…" writes, never a sound's name.
const CHOOSE_SOUND: &str = "\0choose";

/// How long a sound the keyboard selects waits for the next before it
/// plays.
const PREVIEW_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

fn is_sound(key: &str) -> bool {
    key.starts_with("notifications.sound.")
}

/// A sound menu with `value` chosen: no sound, this machine's built-in
/// sounds, the files in the user's sounds directory, and a file to choose.
fn sound_rows(value: &str) -> Vec<MenuItem<Option<String>>> {
    let item = |name: &str, label: &str| {
        MenuItem::action(label.to_owned(), Some(name.to_owned())).checked(name == value)
    };
    let mut built_in = chasm_ui::sound::available();
    let mut files = chasm_ui::sound::user_files();
    let listed = value == "none"
        || built_in.iter().any(|(name, _)| *name == value)
        || files.iter().any(|file| file == value);
    if !listed {
        // A sound set but missing here still shows, chosen.
        match (SoundPlatform::CURRENT.built_in().iter()).find(|(name, _)| *name == value) {
            Some(&sound) => built_in.push(sound),
            None => files.push(value.to_owned()),
        }
    }
    let mut rows = vec![item("none", "No sound")];
    rows.extend(built_in.iter().map(|(name, label)| item(name, label)));
    rows.push(MenuItem::separator());
    rows.push(MenuItem::heading(format!(
        "Your sounds in {}",
        SoundPlatform::CURRENT.user_dir()
    )));
    rows.extend(files.iter().map(|file| item(file, file)));
    rows.push(MenuItem::action(
        "Choose a file…",
        Some(CHOOSE_SOUND.to_owned()),
    ));
    rows
}

const NOTIFICATIONS: &[Group] = &[Group {
    title: None,
    rows: &[
        row(
            "notifications.sound.needs_you",
            "An agent needs you",
            "A question, an approval or a failure.",
            Control::Sound,
        ),
        row(
            "notifications.sound.finished",
            "An agent finished",
            "A turn that ended while you weren't looking at it.",
            Control::Sound,
        ),
        row(
            "notifications.sound.shell",
            "A terminal program notifies",
            "A notification from a program in a terminal.",
            Control::Sound,
        ),
    ],
}];

const APPEARANCE: &[Group] = &[Group {
    title: None,
    rows: &[
        row(
            "ui.theme",
            "Theme",
            "The app's colours: one theme, or one for light and one for dark mode as the system switches.",
            Control::Theme,
        ),
        row(
            "ui.light_theme",
            "Light theme",
            "Used while the system is in light mode.",
            Control::ThemeId(Target::Light),
        ),
        row(
            "ui.dark_theme",
            "Dark theme",
            "Used while the system is in dark mode.",
            Control::ThemeId(Target::Dark),
        ),
        row(
            "ui.text_size",
            "Text size",
            "The size of the app's body text in pixels. The rest of the interface scales with it; terminals have their own size.",
            Control::Step {
                step: 1.,
                min: chasm_config::Ui::MIN_TEXT_SIZE as f32,
                max: chasm_config::Ui::MAX_TEXT_SIZE as f32,
            },
        ),
        row(
            "ui.spinner",
            "Working indicator",
            "How working agents and spinners animate.",
            Control::Spinner,
        ),
        row(
            "ui.spinner_color",
            "Working indicator colour",
            "Colour of the working indicator: spinners and running status icons. Named colours adapt to the active theme; config.yaml also accepts #rrggbb.",
            Control::SpinnerColor,
        ),
        row(
            "ui.inactive_pane_opacity",
            "Unselected pane opacity",
            "How opaque a split's panes other than the selected one are drawn, from 0 to 1. At 1 they aren't faded.",
            Control::Step {
                step: 0.1,
                min: 0.,
                max: 1.,
            },
        ),
    ],
}];

const STATUS_BAR: &[Group] = &[Group {
    title: None,
    rows: &[row(
        "status_bar.usage.style",
        "Plan usage meters",
        "How the status bar draws each provider's plan usage.",
        Control::Segments(&[("columns", "Columns"), ("stacked", "Stacked")]),
    )],
}];

const SIDEBAR: &[Group] = &[Group {
    title: None,
    rows: &[
        row(
            "sidebar.sort",
            "Sidebar order",
            "As you arranged projects and worktrees, or each project's most recently active worktrees and rows first, projects keeping your order: an agent moves up when its turn starts or ends, or when it starts waiting on you. The sidebar's sort button overrides this until it changes.",
            Control::Segments(&[("manual", "Manual"), ("activity", "By activity")]),
        ),
        row(
            "ui.project_icons",
            "Project icons",
            "Shows an icon beside each project in the sidebar. The icons you chose are kept while this is off.",
            SWITCH,
        ),
        row(
            "sidebar.hide_project_chevrons",
            "Hide project chevrons",
            "Leaves out the chevron before each project. Click the project's icon to fold it. Has no effect while project icons are off.",
            Control::Toggle {
                on: "true",
                off: "false",
            },
        ),
        row(
            "github.show_new",
            "New on GitHub",
            "The issues and pull requests counted beside a project. Automatic is Everything for repositories you own, For me for others. Off never checks. A project's own menu can override this.",
            Control::Segments(&[
                ("auto", "Automatic"),
                ("everything", "Everything"),
                ("for_me", "For me"),
                ("off", "Off"),
            ]),
        ),
        row(
            "sidebar.outside_processes",
            "List processes Chasm didn't start",
            "A process found working in a worktree gets a line in its card.",
            Control::Toggle {
                on: "all",
                off: "none",
            },
        ),
    ],
}];

const TERMINAL: &[Group] = &[
    Group {
        title: Some("Text and colours"),
        rows: &[
            row(
                "terminal.theme",
                "Colours",
                "The app theme's terminal colours, or Ghostty's config with its theme, font size and cursor, kept in step as it changes. Keys set here win over Ghostty's.",
                Control::Segments(&[("app", "App theme"), ("ghostty", "Ghostty")]),
            ),
            row(
                "terminal.font_family",
                "Font",
                "A monospaced family, or a list tried in order. Also the font of code, diffs and tool output.",
                Control::Fixed,
            ),
            row(
                "terminal.font_size",
                "Font size",
                "In points.",
                Control::Step {
                    step: 1.,
                    min: chasm_config::TerminalFont::MIN_SIZE,
                    max: chasm_config::TerminalFont::MAX_SIZE,
                },
            ),
            row(
                "terminal.line_height",
                "Line height",
                "As a multiple of the font size.",
                Control::Step {
                    step: 0.1,
                    min: chasm_config::TerminalFont::MIN_LINE_HEIGHT,
                    max: chasm_config::TerminalFont::MAX_LINE_HEIGHT,
                },
            ),
            row(
                "terminal.padding_color",
                "Padding colour",
                "What colours the space round a terminal's grid.",
                Control::Select(&[
                    ("background", "Background"),
                    ("extend", "Extend"),
                    ("extend-always", "Extend always"),
                ]),
            ),
        ],
    },
    Group {
        title: Some("Behaviour"),
        rows: &[
            row(
                "terminal.copy_on_select",
                "Copy on select",
                "Selecting text with the mouse copies it.",
                SWITCH,
            ),
            row(
                "terminal.option_as_meta",
                "Option as Meta",
                "Option chords reach the terminal's program as Meta instead of typing characters.",
                SWITCH,
            ),
            row(
                "terminal.cursor_blink",
                "Blinking cursor",
                "A program can still ask for one when this is off.",
                SWITCH,
            ),
            row(
                "terminal.scrollback",
                "Scrollback",
                "Lines of history a terminal keeps.",
                Control::Fixed,
            ),
        ],
    },
    Group {
        title: Some("Shell"),
        rows: &[
            row(
                "terminal.shell",
                "Shell",
                "The shell terminals run.",
                Control::Fixed,
            ),
            row(
                "terminal.remain_on_exit",
                "Keep a pane whose program exits",
                "The pane stays, showing how it ended, instead of closing.",
                SWITCH,
            ),
        ],
    },
    Group {
        title: Some("Popup shell"),
        rows: &[
            row(
                "terminal.popup_scope",
                "Popup shell",
                "One popup shell for each worktree, or one shared by all of them.",
                Control::Segments(&[("worktree", "Per worktree"), ("global", "Shared")]),
            ),
            row(
                "terminal.popup_size",
                "Popup shell size",
                "A preset's name, a share of the window, or a width and height.",
                Control::Fixed,
            ),
        ],
    },
];

/// A section of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Agents,
    Notifications,
    Appearance,
    StatusBar,
    Sidebar,
    Terminal,
    Projects,
    Profiles,
    Keys,
    Commands,
    All,
}

impl Section {
    /// Those changed on the page, then those mostly edited in the file.
    const ORDINARY: [Self; 7] = [
        Self::Agents,
        Self::Notifications,
        Self::Appearance,
        Self::StatusBar,
        Self::Sidebar,
        Self::Terminal,
        Self::Projects,
    ];
    const ADVANCED: [Self; 4] = [Self::Profiles, Self::Keys, Self::Commands, Self::All];

    fn id(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Notifications => "notifications",
            Self::Appearance => "appearance",
            Self::StatusBar => "status-bar",
            Self::Terminal => "terminal",
            Self::Sidebar => "sidebar",
            Self::Profiles => "profiles",
            Self::Keys => "keys",
            Self::Commands => "commands",
            Self::Projects => "projects",
            Self::All => "all",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Notifications => "Notifications",
            Self::Appearance => "Appearance",
            Self::StatusBar => "Status bar",
            Self::Terminal => "Terminal",
            Self::Sidebar => "Sidebar",
            Self::Profiles => "Profiles",
            Self::Keys => "Keys",
            Self::Commands => "Scripts and popups",
            Self::Projects => "Projects and worktrees",
            Self::All => "All settings",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Agents => {
                "A session's model and effort come from its agent's own settings or a preset."
            }
            Self::Notifications => {
                "Banners when an agent or a terminal program wants you while you aren't looking, and the sound of each kind."
            }
            Self::Appearance | Self::StatusBar | Self::Sidebar | Self::Terminal => "",
            Self::Profiles => {
                "Profiles separate your accounts, such as work and personal, within one Chasm. Each has its own harness sign-ins, credentials and project roots, and the sidebar shows the active profile's projects."
            }
            Self::Keys => "The file's own bindings, over the built-in ones.",
            Self::Commands => "Personal commands for the palette or a key, and popup sizes.",
            Self::Projects => {
                "Where projects are found, what opens them and how worktrees are kept."
            }
            Self::All => "Every setting in force, as chasm config show lists them.",
        }
    }

    /// The docs page that explains the section: the link's label and the
    /// page's path on the docs site.
    fn docs(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Profiles => Some(("Learn about profiles", "/profiles-and-history/#profiles")),
            Self::Keys => Some(("Learn about keys", "/keyboard-shortcuts/")),
            Self::Commands => Some((
                "Learn about scripts and popups",
                "/configuration/#keyboard-shortcuts-and-prefix-key",
            )),
            Self::Projects => Some(("Learn about worktrees", "/worktrees/")),
            Self::All => Some(("Learn about config.yaml", "/configuration/")),
            _ => None,
        }
    }

    fn groups(self) -> &'static [Group] {
        match self {
            Self::Agents => AGENTS,
            Self::Notifications => NOTIFICATIONS,
            Self::Appearance => APPEARANCE,
            Self::StatusBar => STATUS_BAR,
            Self::Terminal => TERMINAL,
            Self::Sidebar => SIDEBAR,
            _ => &[],
        }
    }

    fn rows(self) -> impl Iterator<Item = &'static Row> {
        self.groups().iter().flat_map(|group| group.rows)
    }

    /// The settings a section lists as they are in force, after its rows.
    fn lists(self, setting: &Setting) -> bool {
        let key = setting.key.as_str();
        let under = |prefixes: &[&str]| prefixes.iter().any(|p| key.starts_with(p));
        match self {
            Self::Agents => under(&["agents.presets."]),
            Self::Profiles => under(&["profiles"]),
            // The built-in bindings are Show keys' to list.
            Self::Keys => {
                key == "keys.prefix_key" || (under(&["keys."]) && setting.source != Source::Default)
            }
            Self::Commands => under(&["scripts.", "popups.", "popup_sizes."]),
            Self::Projects => {
                under(&["worktree.", "history."])
                    || ["editor", "agents.direnv"].contains(&key)
                    || ["retention.keep", "retention.prune_every"].contains(&key)
            }
            Self::All => true,
            _ => false,
        }
    }
}

/// Why every control is read-only.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Away {
    /// chasmd isn't there to write the file.
    Daemon,
    /// The file doesn't read, so nothing of it applies.
    File,
}

struct PendingWrite {
    seq: u64,
    value: Option<String>,
    acked: bool,
    /// `SettingsPage::config_rev` when this write was initiated.
    started_at_rev: u64,
    /// The published setting snapshot for this key when the write started.
    baseline: Option<(String, Source)>,
}

pub struct SettingsPage {
    hub: Entity<SyncHub>,
    workspace: Lease,
    focus: FocusHandle,
    section: Section,
    /// The key whose menu is open.
    menu: Option<&'static str>,
    scroll: ScrollHandle,
    nav_scroll: ScrollHandle,
    /// The key chasmd last refused to write, and why.
    refused: Option<(String, String)>,
    /// In-flight writes keyed by setting key, until chasmd publishes or refuses
    /// them, so rapid edits to one or more settings don't clobber each other.
    pending: HashMap<String, PendingWrite>,
    next_pending: u64,
    /// Last `AppConfig` observed from `Topic::Workspace`, used to ignore
    /// unrelated workspace ticks that carry an unchanged config snapshot.
    last_config: Option<AppConfig>,
    /// Monotonic counter incremented whenever `last_config` changes.
    config_rev: u64,
    roots: Roots,
    /// The user's status bar items, while their section shows.
    items: status_bar::Items,
    follows_moves: Option<Subscription>,
    /// Counts sound previews, the latest the one to play.
    preview_seq: u64,
    /// The focus of what the page draws, by name: see [`Self::handle`].
    handles: RefCell<HashMap<SharedString, FocusHandle>>,
    /// The names in `handles` the keyboard's focus is on or within.
    keyed: HashSet<SharedString>,
    /// Whether what has focus is still to be scrolled into view.
    reveal: Rc<Cell<bool>>,
    _observe: Vec<Subscription>,
}

/// The project roots block's state; the roots themselves are the hub's,
/// as chasmd last listed them.
#[derive(Default)]
struct Roots {
    /// Whether chasmd has listed them since the page asked.
    listed: bool,
    /// Why listing them failed.
    failed: Option<String>,
    /// The root whose removal awaits a second click.
    confirming: Option<String>,
    /// Why chasmd last refused to add or remove one.
    refused: Option<String>,
    sheet: Option<(Entity<RootSheet>, Subscription)>,
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsPage {
    /// Whether the sheet that adds a folder has a path typed.
    pub fn adding_folder(&self, cx: &App) -> bool {
        (self.roots.sheet.as_ref()).is_some_and(|(sheet, _)| sheet.read(cx).has_path(cx))
    }

    pub fn new(hub: Entity<SyncHub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workspace = hub.update(cx, |hub, cx| hub.acquire(Topic::Workspace {}, cx));
        let last_config = match hub.read(cx).view(&workspace) {
            Some((View::Workspace(view), _)) => view.config.clone(),
            _ => None,
        };
        let mut observe = vec![
            cx.observe(workspace.cell(), |this: &mut Self, _, cx| {
                if this.on_workspace_update(cx) {
                    cx.notify();
                }
            }),
            cx.observe(&hub, |_, _, cx| cx.notify()),
            style::observe_theme_colors(cx),
            // A control can go while it has focus, as Reset does.
            cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx)),
        ];
        if let Some(notifier) = Notifier::try_global(cx) {
            observe.push(cx.observe(&notifier, |_, _, cx| cx.notify()));
        }
        Self {
            hub,
            workspace,
            focus: cx.focus_handle(),
            section: Section::Agents,
            menu: None,
            scroll: ScrollHandle::new(),
            nav_scroll: ScrollHandle::new(),
            refused: None,
            pending: HashMap::new(),
            next_pending: 0,
            last_config,
            config_rev: 0,
            roots: Roots::default(),
            items: Default::default(),
            follows_moves: None,
            preview_seq: 0,
            handles: RefCell::default(),
            keyed: HashSet::new(),
            reveal: Rc::default(),
            _observe: observe,
        }
    }

    fn config<'a>(&self, cx: &'a App) -> Option<&'a AppConfig> {
        match self.hub.read(cx).view(&self.workspace)? {
            (View::Workspace(view), _) => view.config.as_ref(),
            _ => None,
        }
    }

    fn away(&self, config: &AppConfig, cx: &App) -> Option<Away> {
        if !self.hub.read(cx).state().can_act() {
            return Some(Away::Daemon);
        }
        whole_file(&config.diagnostics).then_some(Away::File)
    }

    pub fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        if self.section != section {
            self.section = section;
            self.menu = None;
            self.scroll = ScrollHandle::new();
            cx.notify();
        }
        self.show_items(section == Section::StatusBar, cx);
        if section == Section::Projects {
            self.list_roots(cx);
        }
        if section == Section::Notifications {
            Notifier::reread(cx);
        }
    }

    /// Asks chasmd to scan the project roots again.
    fn list_roots(&mut self, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_to(FetchReq::Repos {}, me, Self::roots_listed)
        });
    }

    fn roots_listed(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        self.roots.listed = true;
        // A later list of them, superseding this one, fills the hub too.
        self.roots.failed = match &fetched.body {
            Err(FetchError::Internal { message }) => Some(message.clone()),
            _ => None,
        };
        cx.notify();
    }

    /// Stops listing the repositories in `root`, after a second click.
    fn remove_root(&mut self, root: String, cx: &mut Context<Self>) {
        self.roots.confirming = None;
        self.roots.refused = None;
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(
                Action::RemoveProjectRoot { path: root },
                this,
                move |this, _, result, cx| {
                    if let ActResult::Rejected { reason } = result {
                        this.roots.refused = Some(crate::actions::draft::describe(&reason));
                    }
                    this.list_roots(cx);
                    cx.notify();
                },
            )
        });
        cx.notify();
    }

    /// Opens the root sheet over the page.
    pub fn add_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.roots.confirming = None;
        self.roots.refused = None;
        let hub = self.hub.clone();
        let sheet = cx.new(|cx| RootSheet::new(hub, "", window, cx));
        let ends = cx.subscribe_in(&sheet, window, |this, _, event, window, cx| {
            match event {
                RootSheetEvent::Added { .. } => this.list_roots(cx),
                RootSheetEvent::Dismissed => {}
                RootSheetEvent::OpenConfig => cx.emit(SettingsEvent::OpenConfig(None)),
            }
            this.roots.sheet = None;
            window.focus(&this.focus, cx);
            cx.notify();
        });
        self.roots.sheet = Some((sheet, ends));
        cx.notify();
    }

    fn on_workspace_update(&mut self, cx: &mut Context<Self>) -> bool {
        let current = self.config(cx);
        if current == self.last_config.as_ref() {
            return false;
        }
        let prev = std::mem::replace(&mut self.last_config, current.cloned());
        self.config_rev += 1;
        // Clear a refusal only when its own key's published state changed.
        if let Some((refused_key, _)) = &self.refused {
            let cur = current
                .and_then(|c| c.settings.iter().find(|s| s.key == *refused_key))
                .map(|s| (s.value.as_str(), s.source));
            let old = prev
                .as_ref()
                .and_then(|c| c.settings.iter().find(|s| s.key == *refused_key))
                .map(|s| (s.value.as_str(), s.source));
            if cur != old {
                self.refused = None;
            }
        }
        self.reconcile_pending(cx);
        Self::bar_settled(cx);
        true
    }

    fn reconcile_pending(&mut self, cx: &App) {
        let published = self.config(cx);
        let config_rev = self.config_rev;
        self.pending.retain(|key, pending| {
            if !pending.acked {
                // Keep unacked writes until chasmd either acknowledges or
                // rejects them, even if a stale published snapshot happens to
                // match `pending.value` (such as a rapid reversal).
                return true;
            }
            let current = published.and_then(|c| c.settings.iter().find(|s| s.key == *key));
            let matched = current.is_some_and(|s| match &pending.value {
                Some(v) => s.value == *v,
                None => s.source != Source::File,
            });
            if matched {
                return false;
            }
            // If a newer AppConfig arrived since the write started and moved
            // this key away from its pre-edit snapshot (for example a
            // normalized value or concurrent edit), let the published config
            // take over.
            let key_changed = current.map(|s| (s.value.as_str(), s.source))
                != pending.baseline.as_ref().map(|(v, src)| (v.as_str(), *src));
            !(config_rev > pending.started_at_rev && key_changed)
        });
    }

    /// Asks chasmd to write `value` as `key`, or to take the key out of the
    /// file.
    fn set(&mut self, key: &str, value: Option<String>, cx: &mut Context<Self>) {
        self.menu = None;
        if self.refused.as_ref().is_some_and(|(k, _)| k == key) {
            self.refused = None;
        }
        self.next_pending += 1;
        let seq = self.next_pending;
        let baseline = self
            .config(cx)
            .and_then(|c| c.settings.iter().find(|s| s.key == key))
            .map(|s| (s.value.clone(), s.source));
        self.pending.insert(
            key.to_owned(),
            PendingWrite {
                seq,
                value: value.clone(),
                acked: false,
                started_at_rev: self.config_rev,
                baseline,
            },
        );
        let action = Action::SetConfig {
            key: key.to_owned(),
            value,
        };
        let key = key.to_owned();
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this, _, result, cx| match result {
                ActResult::Rejected { reason } => {
                    if this.pending.get(&key).is_some_and(|p| p.seq == seq) {
                        this.pending.remove(&key);
                        let why = crate::actions::draft::describe(&reason);
                        this.refused = Some((key, why));
                        cx.notify();
                    }
                }
                ActResult::Done { .. } => {
                    if let Some(p) = this.pending.get_mut(&key)
                        && p.seq == seq
                    {
                        p.acked = true;
                        this.reconcile_pending(cx);
                        cx.notify();
                    }
                }
            })
        });
        cx.notify();
    }

    /// The focus of what the page calls `name`, kept from frame to frame.
    fn handle(&self, name: &str, cx: &App) -> FocusHandle {
        (self.handles.borrow_mut())
            .entry(name.to_owned().into())
            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(false))
            .clone()
    }

    /// `el`, a part of a section that holds controls: [`Self::keyed`] says
    /// whether the keyboard is on one of them, and it scrolls into view as
    /// Tab reaches one. Tab goes on from it after a click in it.
    fn hold<E>(&self, name: &str, el: E, cx: &App) -> E
    where
        E: InteractiveElement + Styled + ParentElement,
    {
        self.hold_in(&self.scroll, self.handle(name, cx), el)
    }

    /// `el`, with `handle` its focus, scrolling into view in `scroll` as
    /// Tab reaches it or something in it.
    fn hold_in<E>(&self, scroll: &ScrollHandle, handle: FocusHandle, el: E) -> E
    where
        E: InteractiveElement + Styled + ParentElement,
    {
        let scroll = scroll.clone();
        let reveal = self.reveal.clone();
        el.relative().track_focus(&handle).child(
            canvas(
                move |bounds, window, cx| {
                    if !reveal.get()
                        || !window.last_input_was_keyboard()
                        || !handle.contains_focused(window, cx)
                    {
                        return;
                    }
                    reveal.set(false);
                    let by = scroll_by(
                        bounds,
                        scroll.bounds(),
                        style::r(24.).to_pixels(window.rem_size()),
                    );
                    if by != px(0.) {
                        let at = scroll.offset();
                        let y = (at.y + by).clamp(-scroll.max_offset().y, px(0.));
                        scroll.set_offset(point(at.x, y));
                        window.request_animation_frame();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }

    /// Moves the focus to the next control or the one before. An open menu
    /// or sheet keeps it.
    fn step_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() || self.items.menu.is_some() || self.roots.sheet.is_some() {
            return cx.propagate();
        }
        match forward {
            true => window.focus_next(cx),
            false => window.focus_prev(cx),
        }
        self.reveal.set(true);
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        let menu = self.menu.take().is_some();
        match self.items.menu.take().is_some() || menu {
            true => cx.notify(),
            false => cx.emit(SettingsEvent::Close),
        }
    }

    fn diagnostics(&self, cx: &Context<Self>) -> impl IntoElement {
        button("settings-diagnostics", "Diagnostics")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Diagnostics)))
    }

    fn header(&self, config: &AppConfig, cx: &Context<Self>) -> Div {
        div()
            .flex_none()
            .px(style::r(16.))
            .pt(style::r(12.))
            .pb(style::r(10.))
            .flex()
            .items_center()
            .gap(style::r(12.))
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child("Settings"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(style::faint())
                    .child(SharedString::from(crate::paths::tilde(&config.path)))
                    .beside(style::ty::CAPTION.mono(), style::ty::TITLE),
            )
            .child(self.diagnostics(cx))
            .child(button("settings-open-config", "Open config.yaml").on_click(
                cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(SettingsEvent::OpenConfig(None))),
            ))
            .child(
                div()
                    .id("settings-close")
                    .children(target(|| "settings-close"))
                    .flex_none()
                    .cursor_pointer()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)))
                    .child(key_hint(&["esc"], "close")),
            )
    }

    /// What `chasm config check` says of the file, each line a click away
    /// from the file at it.
    fn problems(&self, config: &AppConfig, cx: &Context<Self>) -> Option<Div> {
        let diagnostics = &config.diagnostics;
        if diagnostics.is_empty() {
            return None;
        }
        let file = file_name(&config.path);
        let errors = diagnostics.iter().any(|d| d.severity == Severity::Error);
        let (tone, message) = if let Some(message) = theme_files_only(diagnostics) {
            let tone = if errors { style::fail() } else { style::wait() };
            (tone, message.to_owned())
        } else if whole_file(diagnostics) {
            (
                style::fail(),
                format!(
                    "Chasm can't read {file}. Nothing in it applies and the settings read before stay in force, read-only here until it reads."
                ),
            )
        } else if errors {
            (
                style::fail(),
                format!("Some settings in {file} are wrong and keep their previous values."),
            )
        } else {
            (
                style::wait(),
                format!("Some settings in {file} may not apply as meant."),
            )
        };
        let lines = diagnostics.iter().enumerate().map(|(at, d)| {
            let problem = d.clone();
            let opens = d.line.is_some() || d.file.is_some();
            div()
                .id(("settings-problem", at))
                .when(opens, |d| {
                    d.cursor_pointer().hover(|s| s.text_color(style::text()))
                })
                .child(SharedString::from(d.render(&file)))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    if opens {
                        cx.emit(SettingsEvent::OpenProblem(problem.clone()));
                    }
                }))
        });
        Some(
            div()
                .flex_none()
                .px(style::r(16.))
                .py(style::r(10.))
                .flex()
                .gap(style::r(10.))
                .bg(style::panel2())
                .border_b_1()
                .border_color(style::border())
                .child(
                    div()
                        .flex_none()
                        .h(style::ty::UI.line)
                        .flex()
                        .items_center()
                        .child(crate::sidebar::status_dot(tone, false)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(style::r(4.))
                        .child(
                            div()
                                .ty(style::ty::UI)
                                .text_color(style::text())
                                .child(message),
                        )
                        .child(
                            div()
                                .id("settings-problems")
                                .max_h(style::r(120.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .ty(style::ty::CAPTION.mono())
                                .text_color(style::muted())
                                .children(lines),
                        ),
                ),
        )
    }

    fn nav(&self, config: &AppConfig, cx: &Context<Self>) -> Stateful<Div> {
        let item = |section: Section| {
            let on = self.section == section;
            let marked = (section.rows())
                .any(|row| problem(&config.diagnostics, row.key).is_some())
                || (section == Section::Agents
                    && (agents::KEYS.iter())
                        .any(|key| problem(&config.diagnostics, key).is_some()))
                || (section != Section::All
                    && (config.settings.iter()).any(|s| {
                        section.lists(s) && problem(&config.diagnostics, &s.key).is_some()
                    }));
            let name = format!("settings-nav-{}", section.id());
            let handle = self.handle(&name, cx).tab_stop(true);
            self.hold_in(&self.nav_scroll, handle, div())
                .id(SharedString::from(name))
                .map(stop)
                .relative()
                .children(target(|| format!("settings-nav-{}", section.id())))
                .flex_none()
                .h(style::r(26.))
                .px(style::r(8.))
                .flex()
                .items_center()
                .gap(style::r(6.))
                .rounded(style::radius::R6)
                .ty(style::ty::UI)
                .text_color(if on { style::text() } else { style::muted() })
                .when(on, |d| d.bg(style::sel()))
                .when(!on, |d| d.hover(|s| s.bg(style::hover())))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show(section, cx)))
                .child(div().flex_1().min_w_0().truncate().child(section.title()))
                .when(marked, |d| {
                    d.child(crate::sidebar::status_dot(style::fail(), false))
                })
        };
        div()
            .id("settings-nav")
            .track_scroll(&self.nav_scroll)
            .w(style::r(200.))
            .min_w(style::r(150.))
            .h_full()
            .overflow_y_scroll()
            .p(style::r(8.))
            .flex()
            .flex_col()
            .gap(style::r(2.))
            .border_r_1()
            .border_color(style::border())
            .children(Section::ORDINARY.map(item))
            .child(
                div()
                    .flex_none()
                    .px(style::r(8.))
                    .pt(style::r(14.))
                    .pb(style::r(4.))
                    .ty(style::ty::MICRO)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::faint())
                    .child("ADVANCED"),
            )
            .children(Section::ADVANCED.map(item))
    }

    fn row_visible(&self, row: &'static Row, setting: &Setting, config: &AppConfig) -> bool {
        if !matches!(row.key, "ui.light_theme" | "ui.dark_theme") {
            return true;
        }
        let theme = self
            .pending
            .get("ui.theme")
            .and_then(|p| p.value.as_deref())
            .or_else(|| {
                config
                    .settings
                    .iter()
                    .find(|s| s.key == "ui.theme")
                    .map(|s| s.value.as_str())
            });
        theme == Some(ThemeSetting::System.as_str())
            || problem(&config.diagnostics, row.key).is_some()
            || setting.source != Source::Default
            || self.pending.contains_key(row.key)
            || self.menu == Some(row.key)
            || self.refused.as_ref().is_some_and(|(k, _)| k == row.key)
    }

    fn body(&self, config: &AppConfig, cx: &Context<Self>) -> Div {
        let section = self.section;
        let away = self.away(config, cx);
        let find = |key: &str| config.settings.iter().find(|s| s.key == key);
        let groups = section.groups().iter().enumerate().map(|(at, group)| {
            let shown: Vec<_> = (group.rows.iter())
                .filter_map(|row| Some((row, find(row.key)?)))
                .filter(|(row, setting)| self.row_visible(row, setting, config))
                .collect();
            let last = shown.len().saturating_sub(1);
            let rows = (shown.into_iter().enumerate()).map(|(at, (row, setting))| {
                self.row(row, setting, config, away, cx)
                    .when(at < last, |d| d.border_b_1())
            });
            div()
                .flex()
                .flex_col()
                .children(group.title.map(|title| group_heading(title, at == 0)))
                .when(group.title == Some(NEW_SESSIONS), |d| {
                    d.children(self.agents(config, away, cx))
                        .child(self.listed(config, cx).pb(style::r(12.)))
                })
                .children(rows)
        });
        div()
            .w_full()
            .max_w(style::r(760.))
            .px(style::r(28.))
            .pt(style::r(20.))
            .pb(style::r(40.))
            .flex()
            .flex_col()
            .child(
                div()
                    .ty(style::ty::TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(section.title()),
            )
            .when(!section.about().is_empty(), |d| {
                d.child(
                    div()
                        .pt(style::r(4.))
                        .ty(style::ty::LABEL)
                        .text_color(style::muted())
                        .child(section.about()),
                )
            })
            .children(section.docs().map(|(label, path)| {
                let url = crate::menu_bar::docs_url(path);
                div().pt(style::r(4.)).flex().child(
                    div()
                        .id("settings-docs")
                        .map(stop)
                        .relative()
                        .children(target(|| "settings-docs"))
                        .cursor_pointer()
                        .ty(style::ty::LABEL)
                        .text_color(style::accent())
                        .hover(|s| s.underline())
                        .child(label)
                        .on_click(move |_: &ClickEvent, _, cx| {
                            crate::dev_control::open_url(&url, cx)
                        }),
                )
            }))
            .when(away == Some(Away::Daemon), |d| {
                d.child(
                    div()
                        .pt(style::r(10.))
                        .ty(style::ty::LABEL)
                        .text_color(style::wait())
                        .child("chasmd isn't connected, so settings are read-only."),
                )
            })
            .child(div().h(style::r(10.)))
            .when(section == Section::Projects, |d| {
                d.child(self.project_roots(config, away, cx))
            })
            .when(section == Section::Notifications, |d| {
                d.children(Notifier::banner_state(cx).map(|banners| {
                    self.hold("notifications.banners", banners_row(banners, cx), cx)
                }))
            })
            .when(section == Section::StatusBar, |d| {
                d.child(self.status_bar(config, away, cx))
            })
            .children(groups)
            .when(section.groups().is_empty(), |d| {
                d.child(self.listed(config, cx))
            })
    }

    /// The settings the section lists as they are in force, with the way
    /// to edit them in the file.
    fn listed(&self, config: &AppConfig, cx: &Context<Self>) -> Div {
        let section = self.section;
        let listed: Vec<&Setting> = (config.settings.iter())
            .filter(|s| section.lists(s))
            .collect();
        let title = (section == Section::Agents).then_some("Agent presets");
        let line = (listed.iter())
            .filter(|s| s.source != Source::Default)
            .find_map(|s| s.line);
        let edit = button(
            "settings-edit-section",
            match listed.is_empty() {
                true => "Add in config.yaml",
                false => "Edit in config.yaml",
            },
        )
        .on_click(
            cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(SettingsEvent::OpenConfig(line))),
        );
        let head = div()
            .pt(style::r(if title.is_some() { 16. } else { 4. }))
            .pb(style::r(8.))
            .flex()
            .items_center()
            .gap(style::r(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ty(style::ty::UI)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::text())
                    .children(title),
            )
            .child(edit);
        div()
            .flex()
            .flex_col()
            .child(self.hold("listed", head, cx))
            .child(self.table(
                &listed,
                title.is_some() || !listed.is_empty(),
                &config.diagnostics,
                cx,
            ))
    }

    /// The roots chasmd lists repositories in, each with what scanning it
    /// found: `project_roots` to add to and remove from, and the active
    /// profiles' `roots`, read-only.
    fn project_roots(&self, config: &AppConfig, away: Option<Away>, cx: &Context<Self>) -> Div {
        let lock = (config.settings.iter())
            .find(|s| s.key == "project_roots")
            .and_then(|s| s.lock);
        let locked: Option<&'static str> = match (away, lock) {
            (Some(Away::Daemon), _) => Some("chasmd isn't connected, so the roots are read-only."),
            (Some(Away::File), _) => Some("config.yaml doesn't read. Fix the file first."),
            (None, Some(Lock::Channel)) => Some(
                "This channel's entry under channels sets project_roots, so edit them in the file.",
            ),
            (None, Some(Lock::Form)) => Some(
                "The file writes project_roots in a form Chasm doesn't edit, so edit them in the file.",
            ),
            (None, None) => None,
        };
        let roots = self.hub.read(cx).repo_roots();
        let caption = |tone: gpui::Rgba, text: String| {
            div()
                .ty(style::ty::CAPTION)
                .text_color(tone)
                .child(SharedString::from(text))
        };
        let rows = roots.iter().enumerate().map(|(at, root)| {
            let shown = crate::paths::tilde(&root.path);
            let (tone, status) = match &root.status {
                RootStatus::Scanned { count } => {
                    (style::faint(), crate::root_sheet::repositories(*count))
                }
                RootStatus::Missing {} => (style::fail(), "not found".to_owned()),
                RootStatus::Unreadable { message } => {
                    (style::fail(), format!("can't be read: {message}"))
                }
            };
            let confirming = self.roots.confirming.as_deref() == Some(root.path.as_str());
            let removable = locked.is_none() && root.of_profile.is_none();
            let path = root.path.clone();
            let line = div()
                .flex()
                .items_center()
                .gap(style::r(10.))
                .child(
                    div()
                        .flex_none()
                        .max_w(gpui::relative(0.5))
                        .truncate()
                        .ty(style::ty::UI.mono())
                        .text_color(style::text())
                        .child(SharedString::from(shown.clone())),
                )
                .children(root.of_profile.as_ref().map(|profile| {
                    caption(style::faint(), format!("· {} profile", crate::fmt::capitalised(profile)))
                }))
                .child(div().flex_1().min_w_0().truncate().child(caption(tone, status)))
                .when(removable && !confirming, |d| {
                    d.child(button(format!("settings-root-remove-{at}"), "Remove").on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.roots.confirming = Some(path.clone());
                            cx.notify();
                        }),
                    ))
                });
            let path = root.path.clone();
            let confirm = confirming.then(|| {
                div()
                    .pt(style::r(8.))
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child(SharedString::from(format!(
                                "Stop listing repositories in {shown}? Projects you've opened from it stay, and no files are touched."
                            ))),
                    )
                    .child(button("settings-root-cancel", "Cancel").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.roots.confirming = None;
                            cx.notify();
                        },
                    )))
                    .child(button("settings-root-confirm", "Remove").on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| this.remove_root(path.clone(), cx),
                    )))
            });
            div()
                .px(style::r(12.))
                .py(style::r(8.))
                .when(at > 0, |d| d.border_t_1().border_color(style::border()))
                .child(line)
                .children(confirm)
                .map(|d| self.hold(&format!("root-{at}"), d, cx))
        });
        let empty = if !self.roots.listed && roots.is_empty() {
            Some("Scanning…")
        } else if roots.is_empty() {
            Some("No project roots. Projects you open still stay listed.")
        } else {
            None
        };
        let card = div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::panel_low())
            .overflow_hidden()
            .children(empty.map(|text| {
                div()
                    .px(style::r(12.))
                    .py(style::r(10.))
                    .ty(style::ty::LABEL)
                    .text_color(style::faint())
                    .child(text)
            }))
            .children(rows);
        let buttons = div()
            .pt(style::r(10.))
            .flex()
            .items_center()
            .gap(style::r(8.))
            .when(locked.is_none(), |d| {
                d.child(button("settings-add-root", "Add project root…").on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.add_root(window, cx)),
                ))
            })
            .when(locked.is_some() && away != Some(Away::Daemon), |d| {
                d.child(
                    button("settings-roots-open-config", "Open config file").on_click(cx.listener(
                        |_, _: &ClickEvent, _, cx| cx.emit(SettingsEvent::OpenConfig(None)),
                    )),
                )
            });
        div()
            .pb(style::r(16.))
            .mb(style::r(4.))
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .ty(style::ty::UI)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::text())
                    .child("Project roots"),
            )
            .child(
                div()
                    .pb(style::r(8.))
                    .max_w(style::r(460.))
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(
                        "Chasm lists the Git repositories directly inside these folders. Projects you open from elsewhere stay listed too.",
                    ),
            )
            .child(card)
            .children(self.roots.failed.clone().map(|why| {
                caption(style::fail(), format!("Couldn't scan them: {why}")).pt(style::r(6.))
            }))
            .children(self.roots.refused.clone().map(|why| {
                caption(style::fail(), format!("Not written: {why}")).pt(style::r(6.))
            }))
            .children(locked.map(|why| caption(style::faint(), why.to_owned()).pt(style::r(6.))))
            .child(self.hold("roots-buttons", buttons, cx))
    }

    /// Settings as they are in force: the key, the value and where it
    /// comes from, a line set in the file a click away from it.
    fn table(
        &self,
        listed: &[&Setting],
        has_list: bool,
        diagnostics: &[Diagnostic],
        cx: &Context<Self>,
    ) -> Div {
        let card = div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::panel_low())
            .overflow_hidden();
        if listed.is_empty() {
            return card.child(
                div()
                    .px(style::r(12.))
                    .py(style::r(10.))
                    .ty(style::ty::LABEL)
                    .text_color(style::faint())
                    .child(if has_list {
                        "The file sets none."
                    } else {
                        "Nothing to show."
                    }),
            );
        }
        card.children(listed.iter().enumerate().map(|(at, setting)| {
            let line = setting.line.filter(|_| setting.source != Source::Default);
            let value = match setting.unset {
                true => format!("({})", setting.value),
                false => setting.value.clone(),
            };
            div()
                .id(("settings-listed", at))
                .px(style::r(12.))
                .py(style::r(5.))
                .flex()
                .items_start()
                .gap(style::r(12.))
                .when(at > 0, |d| d.border_t_1().border_color(style::border()))
                .ty(style::ty::CAPTION.mono())
                .when(line.is_some(), |d| {
                    d.cursor_pointer().hover(|s| s.bg(style::hover()))
                })
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    if line.is_some() {
                        cx.emit(SettingsEvent::OpenConfig(line));
                    }
                }))
                .child(
                    div()
                        .flex_none()
                        .w(gpui::relative(0.4))
                        .text_color(style::muted())
                        .child(SharedString::from(setting.key.clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(match setting.unset {
                            true => style::faint(),
                            false => style::text(),
                        })
                        .child(SharedString::from(value))
                        .when_some(problem(diagnostics, &setting.key), |d, problem| {
                            d.child(
                                div()
                                    .text_color(style::fail())
                                    .child(SharedString::from(problem.message.clone())),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(source_tone(setting.source))
                        .child(source_word(setting.source)),
                )
        }))
    }

    fn row(
        &self,
        row: &'static Row,
        setting: &Setting,
        config: &AppConfig,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> Div {
        let key = row.key;
        let locked = lock_reason(away, setting);
        let wrong = problem(&config.diagnostics, key);
        let refused = self.refused_for(key);
        let group = SharedString::from(format!("settings-row-{key}"));
        let resets = locked.is_none() && !matches!(row.control, Control::Fixed);
        let meta = self
            .key_line(key, setting, config, resets, cx)
            .pt(style::r(1.))
            .when(self.quiet(key, setting, config), |d| {
                self.on_approach(d, &group, key)
            });
        let note = |tone: gpui::Rgba, text: String| {
            div()
                .pt(style::r(4.))
                .ty(style::ty::CAPTION)
                .text_color(tone)
                .child(SharedString::from(text))
        };
        self.hold(key, div(), cx)
            .group(group.clone())
            .child(Hover::probe(group))
            .pt(style::r(13.))
            // The key's line, kept free while it is hidden, is most of the
            // room below.
            .pb(style::r(7.))
            .flex()
            .items_start()
            // The control goes under the text where both don't fit.
            .flex_wrap()
            .gap_x(style::r(20.))
            .gap_y(style::r(6.))
            .border_color(style::border())
            .child(
                div()
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .flex_basis(style::r(170.))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .ty(style::ty::UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(style::text())
                            .child(row.label),
                    )
                    .child(
                        div()
                            .max_w(style::r(460.))
                            .ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child(row.about),
                    )
                    .child(meta)
                    .children(wrong.map(|d| {
                        note(
                            style::fail(),
                            match d.line {
                                Some(line) => format!("Line {line}: {}", d.message),
                                None => d.message.clone(),
                            },
                        )
                    }))
                    .children(refused.map(|why| note(style::fail(), format!("Not written: {why}"))))
                    .children(
                        (key == "terminal.theme")
                            .then(|| config.ghostty.as_deref().map(ghostty_found))
                            .flatten()
                            .map(|found| note(style::muted(), found)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .max_w_full()
                    .min_h(style::r(26.))
                    // Off the next row where it is under the text.
                    .pb(style::r(6.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(style::r(8.))
                    .children(locked.map(|why| {
                        div()
                            .id(SharedString::from(format!("settings-lock-{key}")))
                            .text_color(style::faint())
                            .tooltip(move |_, cx| crate::tooltip::text(why, cx))
                            .child(icon(Icon::Lock, style::icon::I12).text_color(style::faint()))
                    }))
                    .child(self.control(row, setting, locked.is_some(), cx)),
            )
    }

    /// Why chasmd refused to write `key`, the last time it did.
    fn refused_for(&self, key: &str) -> Option<String> {
        (self.refused.as_ref())
            .filter(|(refused, _)| refused == key)
            .map(|(_, why)| why.clone())
    }

    /// Whether nothing about `key` needs saying unasked: the file leaves it
    /// alone, and nothing is wrong with it.
    fn quiet(&self, key: &str, setting: &Setting, config: &AppConfig) -> bool {
        !matches!(setting.source, Source::File | Source::Channel)
            && problem(&config.diagnostics, key).is_none()
            && self.refused_for(key).is_none()
    }

    /// `el`, shown only while the pointer is on `group` or the keyboard in
    /// what [`Self::hold`] calls `name`. It takes up its room throughout.
    fn on_approach(&self, el: Div, group: &SharedString, name: &str) -> Div {
        match self.keyed.contains(name) {
            true => el,
            false => Hover::revealed(el, group),
        }
    }

    /// The line under a setting: its key, where its value comes from, a
    /// click away from its line in the file, and Reset when `resets` and
    /// the file sets it.
    fn key_line(
        &self,
        key: &'static str,
        setting: &Setting,
        config: &AppConfig,
        resets: bool,
        cx: &Context<Self>,
    ) -> Div {
        let wrong = problem(&config.diagnostics, key);
        // A wrong value keeps the key's default in force, and is still a
        // line of the file to open or take out.
        let wrong_line = wrong
            .filter(|d| setting.source == Source::Default && d.key.as_deref() == Some(key))
            .and_then(|d| d.line);
        let source = match wrong_line {
            Some(_) => Source::File,
            None => setting.source,
        };
        let line = wrong_line.or(setting.line);
        let resets = resets && source == Source::File;
        let place = match (source, line) {
            (Source::File, Some(line)) => format!("{}:{line}", file_name(&config.path)),
            (Source::File, None) => file_name(&config.path),
            (Source::Channel, Some(line)) => format!("channel override, line {line}"),
            (Source::Channel, None) => "channel override".to_owned(),
            (Source::Ghostty, _) => "from Ghostty".to_owned(),
            (Source::Alacritty, _) => "from Alacritty".to_owned(),
            (Source::Default, _) => "default".to_owned(),
        };
        div()
            .debug_selector(move || format!("settings-key-{key}"))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(style::r(8.))
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child(
                div()
                    .child(key)
                    .beside(style::ty::CAPTION.mono(), style::ty::CAPTION),
            )
            .child(
                div()
                    .id(SharedString::from(format!("settings-place-{key}")))
                    .text_color(source_tone(source))
                    .when(line.is_some(), |d| {
                        d.map(stop)
                            .cursor_pointer()
                            .hover(|s| s.text_color(style::text()))
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(SettingsEvent::OpenConfig(line))
                            }))
                    })
                    .child(SharedString::from(place)),
            )
            .when(resets, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("settings-reset-{key}")))
                        .map(stop)
                        .relative()
                        .children(target(|| format!("settings-reset-{key}")))
                        .cursor_pointer()
                        .hover(|s| s.text_color(style::text()))
                        .tooltip(|_, cx| {
                            crate::tooltip::text(
                                "Take the key out of the file, back to its default",
                                cx,
                            )
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            // Reset goes with the key's line.
                            window.focus(&this.handle(key, cx), cx);
                            this.set(key, None, cx)
                        }))
                        .child("Reset"),
                )
            })
    }

    /// What a control shows as chosen: the value being written, else the
    /// value in force, the default in words for a key with none of its
    /// own.
    fn shown<'a>(&'a self, key: &str, setting: &'a Setting) -> &'a str {
        match self.pending.get(key) {
            Some(PendingWrite {
                value: Some(value), ..
            }) => value.as_str(),
            _ => setting.value.as_str(),
        }
    }

    fn control(
        &self,
        row: &'static Row,
        setting: &Setting,
        locked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let key = row.key;
        let value = self.shown(key, setting);
        match row.control {
            Control::Toggle { on, off } => {
                let is_on = value == on;
                let next = if is_on { off } else { on };
                toggle(key, is_on, locked)
                    .when(!locked, |d| {
                        d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.set(key, Some(next.to_owned()), cx)
                        }))
                    })
                    .into_any_element()
            }
            Control::Segments(options) => {
                let options = options.iter().map(|&(v, label)| (v, v.to_owned(), label));
                self.segments(key, options, value, locked, cx)
            }
            Control::Select(options) => {
                let mut items: Vec<(Option<String>, String)> = (options.iter())
                    .map(|&(option, label)| (Some(option.to_owned()), label.to_owned()))
                    .collect();
                if !options.iter().any(|(option, _)| *option == value) {
                    items.push((Some(value.to_owned()), value.to_owned()));
                }
                self.select(key, items, Some(value), locked, cx)
            }
            Control::Sound => {
                let label = match value {
                    "none" => "No sound",
                    value => NotificationSound::label(value),
                };
                self.select_menu(key, label.to_owned(), locked, || sound_rows(value), cx)
            }
            Control::Theme => {
                let system = ThemeSetting::System.as_str();
                let follows = value == system;
                // The one theme starts as what shows now.
                let one = match follows {
                    true => chasm_ui::theme::chosen(cx).as_str(),
                    false => value,
                };
                let modes = [
                    ("one", one.to_owned(), "One theme"),
                    (system, system.to_owned(), ThemeSetting::System.label()),
                ];
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(style::r(8.))
                    .child(self.segments(key, modes, value, locked, cx))
                    .when(!follows, |d| {
                        d.child(self.theme_trigger(key, Target::Theme, value, locked, cx))
                    })
                    .into_any_element()
            }
            Control::ThemeId(target) => self.theme_trigger(key, target, value, locked, cx),
            Control::Spinner => {
                let parsed = SpinnerStyle::parse(value);
                let label = parsed.map_or_else(|| value.to_owned(), |s| s.label().to_owned());
                let lead = parsed.map(|s| spinner_preview(s, style::icon::I14, style::working()));
                self.select_menu_with_lead(
                    key,
                    label,
                    lead,
                    locked,
                    || {
                        let mut rows = Vec::with_capacity(SpinnerStyle::ALL.len() + 2);
                        let mut found = false;
                        let tint = style::working();
                        for &choice in SpinnerStyle::ALL {
                            let slug = choice.as_str();
                            let is_chosen = value == slug;
                            found |= is_chosen;
                            rows.push(
                                MenuItem::action(choice.label(), Some(slug.to_owned()))
                                    .checked(is_chosen)
                                    .spinner(choice, Icon::StatusRunning.path(), 14.)
                                    .icon_color(tint),
                            );
                        }
                        if !found {
                            rows.push(MenuItem::separator());
                            rows.push(
                                MenuItem::action(value.to_owned(), Some(value.to_owned()))
                                    .checked(true),
                            );
                        }
                        rows
                    },
                    cx,
                )
            }
            Control::SpinnerColor => {
                let parsed = SpinnerColor::parse(value);
                let label = parsed.map_or_else(|| value.to_owned(), SpinnerColor::label);
                let lead = parsed.map(|c| {
                    div()
                        .flex_none()
                        .size(style::r(8.))
                        .rounded_full()
                        .bg(style::spinner_color(c))
                        .into_any_element()
                });
                self.select_menu_with_lead(
                    key,
                    label,
                    lead,
                    locked,
                    || {
                        let mut rows = Vec::with_capacity(SpinnerColor::NAMED.len() + 2);
                        let mut found = false;
                        for &choice in SpinnerColor::NAMED {
                            let slug = choice.to_string();
                            let is_chosen = value == slug;
                            found |= is_chosen;
                            rows.push(
                                MenuItem::action(choice.label(), Some(slug))
                                    .checked(is_chosen)
                                    .swatch(style::spinner_color(choice)),
                            );
                        }
                        if !found {
                            rows.push(MenuItem::separator());
                            let mut item =
                                MenuItem::action(value.to_owned(), Some(value.to_owned()))
                                    .checked(true);
                            if let Some(custom) = parsed {
                                item = item.swatch(style::spinner_color(custom));
                            }
                            rows.push(item);
                        }
                        rows
                    },
                    cx,
                )
            }
            Control::Step { step, min, max } => {
                let now: f32 = value.parse().unwrap_or(min);
                let side = |name: &'static str, glyph: Icon, by: f32| {
                    let to = step_to(now, by, min, max);
                    let ok = !locked && to != now;
                    div()
                        .id(SharedString::from(format!("settings-{key}-{name}")))
                        // The ring would be cut off by the stepper's edge.
                        .when(!locked, |d| {
                            d.tab_index(0).focus_visible(|s| s.bg(style::sel()))
                        })
                        .relative()
                        .children(target(|| format!("settings-{key}-{name}")))
                        .h_full()
                        .w(style::r(26.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(if ok { style::muted() } else { style::faint() })
                        .when(!ok, |d| d.opacity(0.5))
                        .when(ok, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(style::hover()).text_color(style::text()))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.set(key, Some(number(to)), cx)
                                }))
                        })
                        .child(icon(glyph, style::icon::I11).text_color(if ok {
                            style::muted()
                        } else {
                            style::faint()
                        }))
                };
                div()
                    .h(style::r(26.))
                    .flex()
                    .items_center()
                    .rounded(style::radius::R7)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::panel_low())
                    .overflow_hidden()
                    .when(locked, |d| d.opacity(0.5))
                    .child(side("less", Icon::Minus, -step))
                    .child(
                        div()
                            .h_full()
                            .min_w(style::r(40.))
                            .px(style::r(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_l_1()
                            .border_r_1()
                            .border_color(style::border())
                            .ty(style::ty::LABEL.mono())
                            .text_color(style::text())
                            .child(SharedString::from(value.to_owned())),
                    )
                    .child(side("more", Icon::Plus, step))
                    .into_any_element()
            }
            Control::Fixed => {
                let line = setting.line;
                let shown = match setting.unset {
                    // The family in use, not the stack it was picked from.
                    true if setting.key == "terminal.font_family" => style::code_mono().to_string(),
                    true => crate::fmt::capitalised(value),
                    false => value.to_owned(),
                };
                div()
                    .max_w(style::r(300.))
                    .flex()
                    .items_center()
                    .gap(style::r(10.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .ty(match setting.unset {
                                true => style::ty::LABEL,
                                false => style::ty::LABEL.mono(),
                            })
                            .text_color(match setting.unset {
                                true => style::faint(),
                                false => style::text(),
                            })
                            .child(SharedString::from(shown)),
                    )
                    .child(
                        button(
                            SharedString::from(format!("settings-edit-{key}")),
                            "Edit in config.yaml",
                        )
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.emit(SettingsEvent::OpenConfig(line))
                            },
                        )),
                    )
                    .into_any_element()
            }
        }
    }

    /// Writes what the menu for `key` picked. A sound plays as it is
    /// picked, and choosing a file asks for it first.
    fn pick(&mut self, key: &'static str, pick: Option<String>, cx: &mut Context<Self>) {
        if is_sound(key) {
            match pick.as_deref() {
                Some(CHOOSE_SOUND) => return self.choose_sound(key, cx),
                Some(name) => self.preview_sound(name, false, cx),
                None => {}
            }
        }
        self.set(key, pick, cx);
    }

    /// Plays the sound `name` names, replacing the one playing. One
    /// `settle`s first, played only if no other preview followed it within
    /// [`PREVIEW_SETTLE`], so that keying through a menu plays where it
    /// stops rather than every sound on the way.
    fn preview_sound(&mut self, name: &str, settle: bool, cx: &mut Context<Self>) {
        self.preview_seq += 1;
        let Ok(sound) = name.parse::<NotificationSound>() else {
            return;
        };
        if !settle {
            return chasm_ui::sound::play(&sound);
        }
        let seq = self.preview_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREVIEW_SETTLE).await;
            let _ = this.update(cx, |this, _| {
                if this.preview_seq == seq {
                    chasm_ui::sound::play(&sound);
                }
            });
        })
        .detach();
    }

    /// Asks for a sound file, copies it into the user's sounds directory
    /// and writes it as `key`, playing it.
    fn choose_sound(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let Some(chosen) = crate::folder_dialog::choose_file("Choose", cx) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let imported = match chosen.await {
                Ok(Some(path)) => {
                    let import = async move { chasm_ui::sound::import(&path) };
                    cx.background_spawn(import)
                        .await
                        .map_err(|why| format!("Couldn't add the sound: {why}."))
                }
                Ok(None) => return,
                Err(()) => Err(format!(
                    "The file chooser didn't open. Put the sound file in {} and choose it here.",
                    SoundPlatform::CURRENT.user_dir()
                )),
            };
            let _ = this.update(cx, |this, cx| match imported {
                Ok(name) => {
                    this.preview_sound(&name, false, cx);
                    this.set(key, Some(name), cx);
                }
                Err(why) => {
                    this.refused = Some((key.to_owned(), why));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A menu of values for `key`, each what picking it writes (`None`
    /// takes the key out of the file) and its label; `chosen` is the
    /// value in force.
    fn select(
        &self,
        key: &'static str,
        items: Vec<(Option<String>, String)>,
        chosen: Option<&str>,
        locked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = (items.iter())
            .find(|(value, _)| value.as_deref() == chosen)
            .map_or_else(|| chosen.unwrap_or_default().to_owned(), |(_, l)| l.clone());
        self.select_menu(
            key,
            label,
            locked,
            || {
                items
                    .into_iter()
                    .map(|(value, label)| {
                        let is_chosen = value.as_deref() == chosen;
                        MenuItem::action(label, value).checked(is_chosen)
                    })
                    .collect()
            },
            cx,
        )
    }

    fn select_menu(
        &self,
        key: &'static str,
        label: String,
        locked: bool,
        rows: impl FnOnce() -> Vec<MenuItem<Option<String>>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.select_menu_with_lead(key, label, None, locked, rows, cx)
    }

    /// A few values side by side: each one's name in the control's id, the
    /// value, and its label.
    fn segments(
        &self,
        key: &'static str,
        options: impl IntoIterator<Item = (&'static str, String, &'static str)>,
        value: &str,
        locked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .min_h(style::r(26.))
            .p(style::r(2.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(style::r(2.))
            .rounded(style::radius::R7)
            .border_1()
            .border_color(style::edge())
            .bg(style::panel_low())
            .when(locked, |d| d.opacity(0.5))
            .children(options.into_iter().map(|(name, option, label)| {
                let on = value == option;
                div()
                    .id(SharedString::from(format!("settings-{key}-{name}")))
                    .debug_selector(move || format!("settings-{key}-{name}"))
                    .when(!locked, stop)
                    .relative()
                    .children(target(|| format!("settings-{key}-{name}")))
                    .h(style::r(20.))
                    .px(style::r(9.))
                    .flex()
                    .items_center()
                    .rounded(style::radius::R5)
                    .ty(style::ty::LABEL)
                    .text_color(if on { style::text() } else { style::muted() })
                    .when(on, |d| d.bg(style::sel()))
                    .when(!locked && !on, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.text_color(style::text()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.set(key, Some(option.clone()), cx)
                            }))
                    })
                    .child(label)
            }))
            .into_any_element()
    }

    /// The theme `key` is set to, which opens the picker for `pick`.
    fn theme_trigger(
        &self,
        key: &'static str,
        pick: Target,
        value: &str,
        locked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = ThemeId::find(value, chasm_ui::theme::custom_themes(cx));
        let label = id.map_or_else(|| value.to_owned(), |t| t.label().to_owned());
        let swatch = id.map(|id| crate::theme_picker::swatch(id).into_any_element());
        self.select_trigger(key, label, swatch, false, locked, cx)
            .when(!locked, |d| {
                d.on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(SettingsEvent::SelectTheme(pick));
                }))
            })
            .into_any_element()
    }

    /// The button showing what a list of values has chosen, `lead` before
    /// its name. Callers attach what opens the list.
    fn select_trigger(
        &self,
        key: &'static str,
        label: String,
        lead: Option<AnyElement>,
        open: bool,
        locked: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let focus = self.handle(&format!("{key}-menu"), cx).tab_stop(!locked);
        div()
            .id(SharedString::from(format!("settings-{key}")))
            .debug_selector(move || format!("settings-{key}"))
            .track_focus(&focus)
            .focus_visible(|s| s.border_color(style::accent()))
            .relative()
            .children(target(|| format!("settings-{key}")))
            .h(style::r(26.))
            .min_w(style::r(120.))
            .max_w(style::r(240.))
            .pl(style::r(10.))
            .pr(style::r(8.))
            .flex()
            .items_center()
            .gap(style::r(8.))
            .rounded(style::radius::R7)
            .border_1()
            .border_color(if open { style::accent() } else { style::edge() })
            .bg(style::panel_low())
            .ty(style::ty::LABEL)
            .text_color(style::text())
            .when(locked, |d| d.opacity(0.5))
            .when(!locked, |d| {
                d.cursor_pointer().hover(|s| s.bg(style::hover()))
            })
            .children(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(label)),
            )
            .child(icon(Icon::ChevronDown, style::icon::I11).text_color(style::faint()))
    }

    fn select_menu_with_lead(
        &self,
        key: &'static str,
        label: String,
        lead: Option<AnyElement>,
        locked: bool,
        rows: impl FnOnce() -> Vec<MenuItem<Option<String>>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self.menu == Some(key) && !locked;
        let owner = (cx.entity_id(), key);
        let trigger = format!("{key}-menu");
        let menu = open.then(|| {
            let rows = rows();
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            let back = trigger.clone();
            let trigger = trigger.clone();
            anchored_menu(
                menu_panel(
                    &rows,
                    {
                        let this = this.clone();
                        move |pick: Option<String>, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                window.focus(&this.handle(&trigger, cx), cx);
                                this.pick(key, pick, cx);
                            });
                        }
                    },
                    move |window, cx| {
                        let _ = dismiss.update(cx, |this, cx| {
                            window.focus(&this.handle(&back, cx), cx);
                            this.menu = None;
                            cx.notify();
                        });
                    },
                )
                .owner(owner)
                .when(is_sound(key), |panel| {
                    panel.on_select(move |pick, cx| {
                        if let Some(name) = pick {
                            let _ = this.update(cx, |this, cx| this.preview_sound(name, true, cx));
                        }
                    })
                }),
            )
            .anchor(gpui::Anchor::TopRight)
            .offset_y(style::r(4.))
        });
        div()
            .relative()
            .flex_none()
            .child(
                self.select_trigger(key, label, lead, open, locked, cx)
                    .when(!locked, |d| {
                        d.on_menu_click(
                            owner,
                            cx.listener(move |this, _, _, cx| {
                                this.menu = match this.menu {
                                    Some(open) if open == key => None,
                                    _ => Some(key),
                                };
                                cx.notify();
                            }),
                        )
                    }),
            )
            .children(menu.map(|m| div().absolute().bottom_0().right_0().child(m)))
            .into_any_element()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keyed = match window.last_input_was_keyboard() {
            true => (self.handles.borrow().iter())
                .filter(|(_, handle)| handle.contains_focused(window, cx))
                .map(|(name, _)| name.clone())
                .collect(),
            false => HashSet::new(),
        };
        let page = div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
            .on_action(
                cx.listener(|this, _: &FocusNext, window, cx| this.step_focus(true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FocusPrevious, window, cx| {
                    this.step_focus(false, window, cx)
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg());
        let Some(config) = self.config(cx).cloned() else {
            return page.child(
                div()
                    .p(style::r(20.))
                    .ty(style::ty::UI)
                    .text_color(style::faint())
                    .flex()
                    .items_center()
                    .gap(style::r(12.))
                    .child("Waiting for chasmd's settings…")
                    .child(self.diagnostics(cx)),
            );
        };
        let sheet = self.roots.sheet.as_ref().map(|(sheet, _)| sheet.clone());
        page.relative()
            .child(self.header(&config, cx))
            .children(self.problems(&config, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.nav(&config, cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            // The list of pages gives way first.
                            .min_w(style::r(230.))
                            .h_full()
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "settings-section-{}",
                                        self.section.id()
                                    )))
                                    .children(target(|| {
                                        format!("settings-section-{}", self.section.id())
                                    }))
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .child(self.body(&config, cx)),
                            )
                            .child(chasm_ui::scroll_edges::scroll_edges(
                                "settings-edges",
                                &self.scroll,
                            )),
                    ),
            )
            .children(sheet)
    }
}

/// Whether a problem is the whole config file's, so nothing of it applies.
pub(crate) fn whole_file(diagnostics: &[Diagnostic]) -> bool {
    (diagnostics.iter())
        .any(|d| d.severity == Severity::Error && d.key.is_none() && d.file.is_none())
}

/// What to say of `diagnostics` when the user's theme files have them all.
pub(crate) fn theme_files_only(diagnostics: &[Diagnostic]) -> Option<&'static str> {
    if diagnostics.is_empty() || diagnostics.iter().any(|d| d.file.is_none()) {
        return None;
    }
    let errors = diagnostics.iter().any(|d| d.severity == Severity::Error);
    Some(match errors {
        true => "Some theme files have errors. A theme that read before keeps its colours.",
        false => "Some colours in your theme files may not apply as meant.",
    })
}

/// The error the file's value for `key` has, at the top level or in a
/// channel's entry.
fn problem<'a>(diagnostics: &'a [Diagnostic], key: &str) -> Option<&'a Diagnostic> {
    diagnostics.iter().find(|d| {
        d.severity == Severity::Error
            && d.file.is_none()
            && d.key.as_deref().is_some_and(|k| {
                k == key
                    || (k.strip_prefix("channels."))
                        .and_then(|rest| rest.split_once('.'))
                        .is_some_and(|(_, rest)| rest == key)
            })
    })
}

/// "Found: <file>, theme: <name>" for what `terminal.theme: ghostty` read.
fn ghostty_found(ghostty: &chasm_config::GhosttyTerminal) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let shown = |path: &str| match path.strip_prefix(home.as_str()) {
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    };
    let files: Vec<String> = ghostty.files.iter().map(|f| shown(f)).collect();
    let mut found = format!("Found: {}", files.join(", "));
    match &ghostty.theme {
        Some(theme) => found.push_str(&format!(", theme: {theme}")),
        None => found.push_str(", no theme"),
    }
    found
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(
        || "config.yaml".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn source_word(source: Source) -> &'static str {
    match source {
        Source::Default => "default",
        Source::Ghostty => "Ghostty",
        Source::Alacritty => "Alacritty",
        Source::File => "file",
        Source::Channel => "channel",
    }
}

fn source_tone(source: Source) -> gpui::Rgba {
    match source {
        Source::File => style::accent(),
        Source::Channel => style::wait(),
        _ => style::faint(),
    }
}

/// What a harness's new sessions start in without `agents.default_mode`.
fn own_mode(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "Claude Code's own",
        Harness::OpenCode => "OpenCode's own",
        _ => "Bypass permissions",
    }
}

fn mode_label(mode: &str) -> &str {
    match mode {
        "default" => "Default mode",
        "acceptEdits" => "Accept edits",
        "plan" => "Plan mode",
        "auto" => "Auto mode",
        "bypassPermissions" => "Bypass permissions",
        other => other,
    }
}

/// Where a step of `by` takes `now`: a value short of a bound by less
/// than a step moves to the bound.
fn step_to(now: f32, by: f32, min: f32, max: f32) -> f32 {
    stepped(now, by).clamp(min, max)
}

/// `now` moved by `by`, kept to a tenth so steps don't drift.
fn stepped(now: f32, by: f32) -> f32 {
    ((now + by) * 10.).round() / 10.
}

/// A number as the file spells it: `14`, `1.5`.
fn number(value: f32) -> String {
    let tenths = (value * 10.).round() as i64;
    match tenths % 10 {
        0 => (tenths / 10).to_string(),
        _ => format!("{}.{}", tenths / 10, (tenths % 10).abs()),
    }
}

/// Why a setting can't be changed from the page, if it can't.
fn lock_reason(away: Option<Away>, setting: &Setting) -> Option<&'static str> {
    match (away, setting.lock) {
        (Some(Away::Daemon), _) => Some("chasmd isn't connected."),
        (Some(Away::File), _) => Some("config.yaml doesn't read. Fix the file first."),
        (None, Some(Lock::Channel)) => Some(
            "This channel's entry under channels sets it, so the top-level key wouldn't apply. Edit it in the file.",
        ),
        (None, Some(Lock::Form)) => {
            Some("The file writes it in a form Chasm doesn't edit. Edit it in the file.")
        }
        (None, None) => None,
    }
}

/// A switch, `settings-{name}`.
fn toggle(name: &str, on: bool, locked: bool) -> Stateful<Div> {
    let selector = format!("settings-{name}");
    div()
        .id(SharedString::from(format!("settings-{name}")))
        .debug_selector(move || selector.clone())
        .when(!locked, stop)
        .relative()
        .children(target(|| format!("settings-{name}")))
        .flex_none()
        .w(style::r(34.))
        .h(style::r(20.))
        .p(style::r(2.))
        .flex()
        .items_center()
        .when(on, |d| d.justify_end())
        .rounded_full()
        .bg(if on { style::accent() } else { style::edge() })
        .when(locked, |d| d.opacity(0.5))
        .when(!locked, |d| d.cursor_pointer())
        .child(div().size(style::r(16.)).rounded_full().bg(if on {
            style::on_accent()
        } else {
            style::text()
        }))
}

/// Whether banners show: kept for the channel rather than in the file,
/// and refused or impossible where the system says so.
fn banners_row(banners: Banners, cx: &Context<SettingsPage>) -> Div {
    let note = match banners {
        Banners::On | Banners::Off => None,
        Banners::Denied { .. } => Some((
            style::wait(),
            "Denied by the system. Allow Chasm's banners in System Settings > Notifications.",
        )),
        Banners::Unavailable if cfg!(target_os = "linux") => Some((
            style::faint(),
            "No desktop notification service is running.",
        )),
        Banners::Unavailable => Some((
            style::faint(),
            "Banners need Chasm to run as an app bundle.",
        )),
    };
    let on = match banners {
        Banners::On | Banners::Denied { on: true } => Some(true),
        Banners::Off | Banners::Denied { on: false } => Some(false),
        Banners::Unavailable => None,
    };
    let key = "notifications.banners";
    div()
        .py(style::r(11.))
        .flex()
        .items_start()
        .gap(style::r(20.))
        .border_b_1()
        .border_color(style::border())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .ty(style::ty::UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(style::text())
                        .child("Notification banners"),
                )
                .child(
                    div()
                        .max_w(style::r(460.))
                        .ty(style::ty::LABEL)
                        .text_color(style::muted())
                        .child(if cfg!(target_os = "macos") {
                            "Kept for this channel, not in config.yaml."
                        } else {
                            "A banner when an agent needs you or finishes while you aren't \
                             looking at it. Your desktop controls delivery. Kept for this \
                             channel, not in config.yaml."
                        }),
                )
                .children(note.map(|(tone, text)| {
                    div()
                        .id("settings-banners-note")
                        .relative()
                        .children(target(|| "settings-banners-note"))
                        .pt(style::r(4.))
                        .ty(style::ty::CAPTION)
                        .text_color(tone)
                        .child(text)
                })),
        )
        .child(
            div()
                .flex_none()
                .min_h(style::r(26.))
                .flex()
                .items_center()
                .gap(style::r(8.))
                .when(matches!(banners, Banners::Denied { .. }), |d| {
                    d.child(
                        button("settings-open-system-notifications", "Open System Settings")
                            .debug_selector(|| "settings-open-system-notifications".to_owned())
                            .on_click(|_, _, cx| Notifier::open_system_settings(cx)),
                    )
                })
                .children(on.map(|on| {
                    toggle(key, on, false)
                        .debug_selector(move || format!("settings-{key}"))
                        .on_click(
                            cx.listener(|_, _: &ClickEvent, _, cx| cx.defer(Notifier::toggle)),
                        )
                }))
                .when(on.is_none(), |d| {
                    d.child(
                        div()
                            .ty(style::ty::LABEL)
                            .text_color(style::faint())
                            .child("Unavailable"),
                    )
                }),
        )
}

/// The heading of a group of rows; `first` on its page or below others.
fn group_heading(title: &'static str, first: bool) -> Div {
    div()
        .pt(style::r(if first { 8. } else { 16. }))
        .pb(style::r(2.))
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::faint())
        .child(SharedString::from(title.to_uppercase()))
}

/// `el`, a control Tab stops at, ringed while the keyboard is on it. Enter
/// and Space click it.
fn stop(el: Stateful<Div>) -> Stateful<Div> {
    el.tab_index(0).focus_visible(|s| {
        s.shadow(vec![
            chasm_ui::shadow(style::accent().into(), 0., 0., 3.),
            chasm_ui::shadow(style::bg().into(), 0., 0., 1.5),
        ])
    })
}

/// How far to scroll for `item` to be in `view`, `margin` from its edges;
/// the top of one too tall for it.
fn scroll_by(item: Bounds<Pixels>, view: Bounds<Pixels>, margin: Pixels) -> Pixels {
    let above = view.top() + margin - item.top();
    let below = item.bottom() + margin - view.bottom();
    if above > px(0.) {
        above
    } else if below > px(0.) {
        -below.min(-above)
    } else {
        px(0.)
    }
}

/// The dev control's target for a control, its ID spelt with `-` where a
/// key has `.`.
fn target<S: Into<SharedString>>(id: impl FnOnce() -> S) -> Option<impl IntoElement> {
    crate::dev_control::maybe_target(|| id().into().replace('.', "-"))
}

fn button(id: impl Into<SharedString>, label: &'static str) -> Stateful<Div> {
    let id: SharedString = id.into();
    let named = id.clone();
    div()
        .id(id)
        .map(stop)
        .relative()
        .children(target(|| named))
        .flex_none()
        .h(style::r(26.))
        .px(style::r(10.))
        .flex()
        .items_center()
        .rounded(style::radius::R6)
        .border_1()
        .border_color(style::edge())
        .ty(style::ty::LABEL)
        .text_color(style::text())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .active(|s| s.bg(style::press()))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_the_file_spells_them() {
        assert_eq!(number(14.), "14");
        assert_eq!(number(1.5), "1.5");
        assert_eq!(number(stepped(1.5, 0.1)), "1.6");
        assert_eq!(number(stepped(1.1, -0.1)), "1");
        assert_eq!(number(stepped(12., 1.)), "13");
    }

    #[test]
    fn a_step_stops_at_its_bounds() {
        assert_eq!(step_to(31.5, 1., 6., 32.), 32.);
        assert_eq!(step_to(32., 1., 6., 32.), 32.);
        assert_eq!(number(step_to(1.04, -0.1, 1., 3.)), "1");
        assert_eq!(number(step_to(1.25, 0.1, 1., 3.)), "1.4");
        // The default opacity steps onto the tenths.
        assert_eq!(number(step_to(0.62, 0.1, 0., 1.)), "0.7");
        assert_eq!(number(step_to(0.62, -0.1, 0., 1.)), "0.5");
        assert_eq!(step_to(1., 0.1, 0., 1.), 1.);
    }

    #[test]
    fn a_rows_problem_is_found_in_the_file_or_a_channels_entry() {
        let wrong = |key: &str| Diagnostic {
            severity: Severity::Error,
            line: Some(3),
            key: Some(key.to_owned()),
            message: "wrong".to_owned(),
            file: None,
        };
        let found = |key: &str| problem(&[wrong(key)], "ui.text_size").is_some();
        assert!(found("ui.text_size"));
        assert!(found("channels.dev-a.ui.text_size"));
        assert!(!found("ui.inactive_pane_opacity"));
        assert!(!whole_file(&[wrong("ui.text_size")]));
    }

    #[test]
    fn every_row_names_a_key_of_its_own() {
        // Every section is in the page's list, once.
        let mut ids: Vec<_> = (Section::ORDINARY.iter().chain(&Section::ADVANCED))
            .map(|s| s.id())
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 11);
        let mut keys: Vec<_> = (Section::ORDINARY.iter())
            .flat_map(|s| s.rows())
            .map(|r| r.key)
            .chain(agents::KEYS.iter().copied())
            .chain(status_bar::KEYS.iter().copied())
            .collect();
        let rows = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), rows);
        // Each is a fixed key chasmd publishes.
        let parsed = chasm_config::Parsed::defaults();
        let settings = chasm_config::settings(parsed.config.as_ref().unwrap(), &parsed);
        for key in keys {
            assert!(settings.iter().any(|s| s.key == key), "{key}");
        }
    }

    fn app_config_from_yaml(yaml: &str) -> AppConfig {
        let parsed = chasm_config::parse(yaml, "stable", std::path::Path::new("/tmp"));
        let cfg = parsed.config.clone().unwrap_or_default();
        let settings = chasm_config::settings(&cfg, &parsed);
        AppConfig {
            path: "/tmp/config.yaml".to_owned(),
            editor: cfg.editor,
            custom_themes: cfg.ui.custom_themes,
            theme: cfg.ui.theme,
            light_theme: cfg.ui.light_theme,
            dark_theme: cfg.ui.dark_theme,
            text_size: cfg.ui.text_size,
            cursor_blink: cfg.terminal.cursor_blink,
            option_as_meta: cfg.terminal.option_as_meta,
            copy_on_select: cfg.terminal.copy_on_select,
            padding_color: cfg.terminal.padding_color,
            status_bar: cfg.status_bar.layout(),
            usage_meters: cfg.status_bar.usage_style,
            project_icons: cfg.ui.project_icons,
            project_icon_size: cfg.ui.project_icon_size,
            spinner: cfg.ui.spinner,
            spinner_color: cfg.ui.spinner_color,
            inactive_pane_opacity: cfg.ui.inactive_pane_opacity,
            ghostty: cfg.terminal.ghostty,
            terminal_font: cfg.terminal.font,
            interaction: Box::default(),
            idle_stop_secs: cfg.agents.idle_stop.map(|d| d.as_secs()),
            outside_processes: cfg.sidebar.outside_processes,
            github_issue_actions: Default::default(),
            github_pr_actions: Default::default(),
            sidebar_sort: cfg.sidebar.sort,
            hide_project_chevrons: cfg.sidebar.hide_project_chevrons,
            notification_sounds: cfg.notification_sounds,
            default_modes: cfg.agents.default_mode,
            hide_older_codex_models: cfg.agents.hide_older_codex_models,
            hide_older_claude_models: cfg.agents.hide_older_claude_models,
            agent_order: cfg.agents.order,
            diagnostics: parsed.diagnostics,
            settings,
        }
    }

    /// Publishes `yaml` as chasmd's config, connecting first when `rev`
    /// is 1.
    pub(super) fn publish_config(
        hub: &Entity<SyncHub>,
        yaml: &str,
        rev: u32,
        cx: &mut gpui::VisualTestContext,
    ) {
        use chasm_client::{ConnState, Event};
        use chasm_protocol::{DaemonPhase, ServerMsg, SubId, TopicSnapshot};

        let config = app_config_from_yaml(yaml);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Workspace {}).unwrap();
            let sub = SubId(rev);
            let mut events = Vec::new();
            if rev == 1 {
                events.extend([
                    Event::State(ConnState::Connecting),
                    Event::State(ConnState::Negotiating),
                    Event::Welcome {
                        instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                        build_id: "b".into(),
                        build_seq: 1,
                        projection_epoch: 1,
                        phase: DaemonPhase::Ready {},
                    },
                    Event::State(ConnState::Synchronizing),
                ]);
            }
            events.extend([
                Event::Resubscribed { handle, sub },
                Event::Topic {
                    handle,
                    msg: ServerMsg::Snapshot {
                        sub,
                        seq: 0,
                        body: TopicSnapshot::Workspace {
                            sidebar_projects: Vec::new(),
                            profile: None,
                            ui_state: None,
                            display: None,
                            config: Some(Box::new(config)),
                            rows: Vec::new(),
                        },
                    },
                },
                Event::State(ConnState::Ready),
            ]);
            hub.apply_events(events, cx);
        });
        cx.run_until_parked();
    }

    /// The banners row follows what the system allows: a switch, and a
    /// way to System Settings while it refuses them, or no switch where
    /// it can't show them.
    #[cfg(unix)]
    #[gpui::test]
    fn the_banners_row_follows_the_system(cx: &mut gpui::TestAppContext) {
        use chasm_core::channel::{Channel, ChannelPaths};
        use chasm_ui::notify::{self, Status};

        let dir = tempfile::tempdir().unwrap();
        let shown = |status: Status, cx: &mut gpui::TestAppContext| {
            let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
            cx.update(|cx| {
                chasm_ui::theme::init(cx);
                chasm_ui::menu::init(cx);
                SyncHub::init_offline(cx);
                notify::init_for_tests(cx, status);
                Notifier::init(&paths, cx);
                init(cx);
            });
            let hub = cx.update(|cx| SyncHub::global(cx));
            let (page, cx) =
                cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
            publish_config(&hub, "", 1, cx);
            page.update(cx, |page, cx| page.show(Section::Notifications, cx));
            cx.run_until_parked();
            (
                cx.debug_bounds("settings-notifications.banners").is_some(),
                (cx.debug_bounds("settings-open-system-notifications")).is_some(),
            )
        };
        let authorized = Status::Authorized {
            alerts: true,
            badges: true,
        };
        assert_eq!(shown(authorized, cx), (true, false));
        assert_eq!(shown(Status::Denied, cx), (true, true));
        assert_eq!(shown(Status::Unavailable, cx), (false, false));
    }

    /// Switching an agent off writes the order without it, and moves the
    /// default to the first agent still shown; the last one shown can't
    /// be switched off.
    #[gpui::test]
    fn the_agent_list_writes_the_order_and_keeps_one_shown(cx: &mut gpui::TestAppContext) {
        use gpui::Modifiers;

        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            SyncHub::init_offline(cx);
            init(cx);
        });
        let hub = cx.update(|cx| SyncHub::global(cx));
        let (_page, cx) =
            cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
        publish_config(
            &hub,
            "agents:\n  order: [codex]\n  default_harness: codex\n",
            1,
            cx,
        );
        let writes = |cx: &mut gpui::VisualTestContext| {
            hub.read_with(cx, |hub, _| {
                (hub.acted().iter())
                    .filter_map(|(_, a)| match a {
                        Action::SetConfig { key, value } => Some((key.clone(), value.clone())),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
        };
        let click = |id: &'static str, cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds(id).unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
        };
        let order = |v: &str| ("agents.order".to_owned(), Some(v.to_owned()));
        // The last one shown stays.
        click("settings-agent-shown-codex", cx);
        assert_eq!(writes(cx), []);
        click("settings-agent-shown-pi", cx);
        click("settings-agent-shown-claude", cx);
        assert_eq!(
            writes(cx),
            [order("[codex, pi]"), order("[codex, pi, claude]")]
        );
        // Switching the default agent off moves the default.
        click("settings-agent-shown-codex", cx);
        assert_eq!(
            writes(cx)[2..],
            [
                order("[pi, claude]"),
                ("agents.default_harness".to_owned(), Some("pi".to_owned())),
            ]
        );
    }

    /// Claude's and Codex's lines in the agent list each carry the switch
    /// for hiding that agent's older models.
    #[gpui::test]
    fn an_agents_line_switches_its_older_models_off(cx: &mut gpui::TestAppContext) {
        use gpui::Modifiers;

        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            SyncHub::init_offline(cx);
            init(cx);
        });
        let hub = cx.update(|cx| SyncHub::global(cx));
        let (_page, cx) =
            cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
        publish_config(&hub, "", 1, cx);
        for id in [
            "settings-agents.hide_older_models.claude",
            "settings-agents.hide_older_models.codex",
        ] {
            let at = cx.debug_bounds(id).unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
        }
        let writes = hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(_, a)| match a {
                    Action::SetConfig { key, value } => Some((key.clone(), value.clone())),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        let on = |key: &str| (key.to_owned(), Some("true".to_owned()));
        assert_eq!(
            writes,
            [
                on("agents.hide_older_models.claude"),
                on("agents.hide_older_models.codex"),
            ]
        );
    }

    #[test]
    fn a_control_scrolls_just_into_view() {
        let at = |y: f32, h: f32| Bounds::new(point(px(0.), px(y)), gpui::size(px(10.), px(h)));
        let view = at(100., 200.);
        let by = |y, h| scroll_by(at(y, h), view, px(10.));
        assert_eq!(by(150., 40.), px(0.));
        assert_eq!(by(90., 40.), px(20.));
        assert_eq!(by(280., 40.), px(-30.));
        // The top of one taller than the view.
        assert_eq!(by(150., 400.), px(-40.));
    }

    /// A setting's key is said unasked once the file sets it or has it
    /// wrong, and otherwise only while the pointer or the keyboard is on
    /// it, which moves nothing. Tab reaches the controls, and Space works
    /// them.
    #[gpui::test]
    fn a_default_settings_key_waits_for_the_pointer_or_the_keyboard(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            SyncHub::init_offline(cx);
            init(cx);
        });
        let hub = cx.update(|cx| SyncHub::global(cx));
        let (page, cx) =
            cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
        publish_config(
            &hub,
            "sidebar:\n  sort: activity\n  outside_processes: 3\n",
            1,
            cx,
        );
        page.update_in(cx, |page, window, cx| {
            page.show(Section::Sidebar, cx);
            window.focus(&page.focus, cx);
        });
        cx.run_until_parked();
        let quiet = |key: &str, cx: &mut gpui::VisualTestContext| {
            page.read_with(cx, |page, cx| {
                let config = page.config(cx).unwrap();
                let setting = config.settings.iter().find(|s| s.key == key).unwrap();
                page.quiet(key, setting, config)
            })
        };
        assert!(!quiet("sidebar.sort", cx));
        assert!(!quiet("sidebar.outside_processes", cx));
        assert!(quiet("ui.project_icons", cx));

        let below = "settings-sidebar.hide_project_chevrons";
        let before = cx.debug_bounds(below).unwrap();
        let keyed = |cx: &mut gpui::VisualTestContext| {
            page.read_with(cx, |page, _| page.keyed.contains("ui.project_icons"))
        };
        assert!(!keyed(cx));
        for _ in 0..40 {
            if keyed(cx) {
                break;
            }
            cx.simulate_keystrokes("tab");
        }
        assert!(keyed(cx), "Tab reaches the row");
        assert_eq!(cx.debug_bounds(below).unwrap(), before);
        cx.simulate_keystrokes("shift-tab");
        assert!(!keyed(cx));
        cx.simulate_keystrokes("tab");
        assert!(keyed(cx));

        let space = gpui::Keystroke::parse("space").unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: space.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke: space });
        let last = hub.read_with(cx, |hub, _| hub.acted().last().map(|(_, a)| a.clone()));
        assert_eq!(
            last,
            Some(Action::SetConfig {
                key: "ui.project_icons".to_owned(),
                value: Some("false".to_owned()),
            })
        );
    }

    #[gpui::test]
    fn theme_settings_rows_visibility_and_set_config(cx: &mut gpui::TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, TopicSnapshot};
        use gpui::Modifiers;

        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            SyncHub::init_offline(cx);
            init(cx);
        });
        let hub = cx.update(|cx| SyncHub::global(cx));
        let (page, cx) =
            cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
        let push_config = |yaml: &str, rev: u32, cx: &mut gpui::VisualTestContext| {
            use chasm_client::ConnState;
            use chasm_protocol::DaemonPhase;

            let config = app_config_from_yaml(yaml);
            hub.update(cx, |hub, cx| {
                let handle = hub.handle(&Topic::Workspace {}).unwrap();
                let sub = SubId(rev);
                let mut events = Vec::new();
                if rev == 1 {
                    events.extend([
                        Event::State(ConnState::Connecting),
                        Event::State(ConnState::Negotiating),
                        Event::Welcome {
                            instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                            build_id: "b".into(),
                            build_seq: 1,
                            projection_epoch: 1,
                            phase: DaemonPhase::Ready {},
                        },
                        Event::State(ConnState::Synchronizing),
                    ]);
                }
                events.extend([
                    Event::Resubscribed { handle, sub },
                    Event::Topic {
                        handle,
                        msg: ServerMsg::Snapshot {
                            sub,
                            seq: 0,
                            body: TopicSnapshot::Workspace {
                                sidebar_projects: Vec::new(),
                                profile: None,
                                ui_state: None,
                                display: None,
                                config: Some(Box::new(config)),
                                rows: Vec::new(),
                            },
                        },
                    },
                    Event::State(ConnState::Ready),
                ]);
                hub.apply_events(events, cx);
            });
            cx.run_until_parked();
        };

        page.update(cx, |page, cx| page.show(Section::Appearance, cx));
        push_config("", 1, cx);

        // Default fixed theme hides ui.light_theme / ui.dark_theme when unset and error-free.
        assert!(cx.debug_bounds("settings-ui.theme").is_some());
        assert!(cx.debug_bounds("settings-ui.light_theme").is_none());
        assert!(cx.debug_bounds("settings-ui.dark_theme").is_none());

        let asked = std::rc::Rc::new(RefCell::new(Vec::new()));
        let _asked = cx.update(|_, cx| {
            let asked = asked.clone();
            cx.subscribe(&page, move |_, event, _| {
                if let SettingsEvent::SelectTheme(target) = event {
                    asked.borrow_mut().push(*target);
                }
            })
        });
        let click = |on: &'static str, cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds(on).expect(on).center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
        };
        // The theme opens the picker.
        click("settings-ui.theme", cx);
        assert_eq!(asked.take(), [Target::Theme]);

        click("settings-ui.theme-system", cx);
        let actions = hub.read_with(cx, |hub, _| hub.acted().to_vec());
        assert_eq!(
            actions.last().map(|(_, a)| a),
            Some(&Action::SetConfig {
                key: "ui.theme".to_owned(),
                value: Some("system".to_owned()),
            })
        );

        // Pending "system" immediately reveals light and dark theme selectors.
        assert!(cx.debug_bounds("settings-ui.light_theme").is_some());
        assert!(cx.debug_bounds("settings-ui.dark_theme").is_some());

        // Each mode's opens the picker for it, and the one theme is gone.
        click("settings-ui.light_theme", cx);
        click("settings-ui.dark_theme", cx);
        assert_eq!(asked.take(), [Target::Light, Target::Dark]);
        assert!(cx.debug_bounds("settings-ui.theme").is_none());

        // Going back to one theme starts from the one that shows.
        cx.update(|_, cx| {
            chasm_ui::theme::set_system_dark(false, cx);
            chasm_ui::theme::set_theme_config(
                ThemeSetting::System,
                ThemeId::RosePineDawn,
                ThemeId::Default,
                cx,
            );
        });
        cx.run_until_parked();
        click("settings-ui.theme-one", cx);
        let one = hub.read_with(cx, |hub, _| hub.acted().last().unwrap().1.clone());
        assert_eq!(
            one,
            Action::SetConfig {
                key: "ui.theme".to_owned(),
                value: Some("rose-pine-dawn".to_owned()),
            }
        );
        click("settings-ui.theme-system", cx);

        // Daemon acknowledges the SetConfig actions and publishes ui.theme: system.
        hub.update(cx, |hub, cx| {
            let acks = hub
                .acted()
                .iter()
                .map(|&(action_id, _)| Event::Ack {
                    action_id,
                    result: ActResult::Done {
                        created: None,
                        draft_rev: None,
                    },
                })
                .collect();
            hub.apply_events(acks, cx);
        });
        cx.run_until_parked();
        push_config("ui:\n  theme: system\n", 2, cx);
        assert!(cx.debug_bounds("settings-ui.light_theme").is_some());
        assert!(cx.debug_bounds("settings-ui.dark_theme").is_some());

        // Theme global changes notify SettingsPage so it repaints live.
        let page_notifies = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let page_notifies_c = page_notifies.clone();
        let _sub = cx.update(|_, cx| {
            cx.observe(&page, move |_, _| {
                page_notifies_c.set(page_notifies_c.get() + 1);
            })
        });
        cx.update(|_, cx| {
            chasm_ui::theme::set_theme_config(
                ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
        });
        cx.run_until_parked();
        assert!(page_notifies.get() > 0);

        // Diagnostic on ui.dark_theme keeps that row visible even when ui.theme is not system.
        push_config(
            "ui:\n  theme: default\n  light_theme: tokyo-night-day\n  dark_theme: nope\n",
            3,
            cx,
        );
        push_config("ui:\n  theme: default\n  dark_theme: nope\n", 4, cx);
        assert!(cx.debug_bounds("settings-ui.theme").is_some());
        assert!(cx.debug_bounds("settings-ui.light_theme").is_none());
        assert!(cx.debug_bounds("settings-ui.dark_theme").is_some());
    }

    #[gpui::test]
    fn pending_writes_survive_unrelated_workspace_ticks_and_surface_reversal_rejections(
        cx: &mut gpui::TestAppContext,
    ) {
        use chasm_client::{ConnState, Event};
        use chasm_protocol::{DaemonPhase, Rejection, ServerMsg, SubId, TopicSnapshot};

        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            SyncHub::init_offline(cx);
            init(cx);
        });
        let hub = cx.update(|cx| SyncHub::global(cx));
        let (page, cx) =
            cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
        let push_workspace = |yaml: &str, rev: u32, cx: &mut gpui::VisualTestContext| {
            let config = app_config_from_yaml(yaml);
            hub.update(cx, |hub, cx| {
                let handle = hub.handle(&Topic::Workspace {}).unwrap();
                let sub = SubId(rev);
                let mut events = Vec::new();
                if rev == 1 {
                    events.extend([
                        Event::State(ConnState::Connecting),
                        Event::State(ConnState::Negotiating),
                        Event::Welcome {
                            instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                            build_id: "b".into(),
                            build_seq: 1,
                            projection_epoch: 1,
                            phase: DaemonPhase::Ready {},
                        },
                        Event::State(ConnState::Synchronizing),
                    ]);
                }
                events.extend([
                    Event::Resubscribed { handle, sub },
                    Event::Topic {
                        handle,
                        msg: ServerMsg::Snapshot {
                            sub,
                            seq: 0,
                            body: TopicSnapshot::Workspace {
                                sidebar_projects: Vec::new(),
                                profile: None,
                                ui_state: None,
                                display: None,
                                config: Some(Box::new(config)),
                                rows: Vec::new(),
                            },
                        },
                    },
                    Event::State(ConnState::Ready),
                ]);
                hub.apply_events(events, cx);
            });
            cx.run_until_parked();
        };

        page.update(cx, |page, cx| page.show(Section::Appearance, cx));
        push_workspace("", 1, cx);
        assert!(cx.debug_bounds("settings-ui.light_theme").is_none());

        // (a) Acked pending write must not be evicted by an unrelated Workspace
        // snapshot carrying the unchanged AppConfig.
        page.update(cx, |page, cx| {
            page.set("ui.theme", Some("system".to_owned()), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-ui.light_theme").is_some());
        assert!(cx.debug_bounds("settings-ui.dark_theme").is_some());

        let first_action = hub.read_with(cx, |hub, _| hub.acted().last().unwrap().0);
        hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![Event::Ack {
                    action_id: first_action,
                    result: ActResult::Done {
                        created: None,
                        draft_rev: None,
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();

        // Unrelated workspace tick with the exact same pre-edit config arrives
        // after Done and before the new AppConfig snapshot.
        push_workspace("", 2, cx);
        assert!(
            page.read_with(cx, |page, _| page.pending.contains_key("ui.theme")),
            "unrelated workspace tick must not evict acked pending write"
        );
        assert!(cx.debug_bounds("settings-ui.light_theme").is_some());
        assert!(cx.debug_bounds("settings-ui.dark_theme").is_some());

        // Once the new AppConfig arrives with ui.theme: system, pending clears.
        push_workspace("ui:\n  theme: system\n", 3, cx);
        assert!(!page.read_with(cx, |page, _| page.pending.contains_key("ui.theme")));

        // (b) Rapid reversal (system -> catppuccin-latte -> system) while unacked:
        // a workspace snapshot matching the stale value ("system") must not drop
        // the unacked reversal, so a later SetConfig rejection is surfaced.
        page.update(cx, |page, cx| {
            page.set("ui.theme", Some("catppuccin-latte".to_owned()), cx);
            page.set("ui.theme", Some("system".to_owned()), cx);
        });
        cx.run_until_parked();
        let reversal_action = hub.read_with(cx, |hub, _| hub.acted().last().unwrap().0);

        // Even a new AppConfig snapshot arriving while the reversal is unacked
        // (matching "system" on another key change) must keep the unacked entry.
        push_workspace("ui:\n  theme: system\n  text_size: 15\n", 4, cx);
        assert!(
            page.read_with(cx, |page, _| page.pending.contains_key("ui.theme")),
            "unacked reversal must not be dropped when published config matches"
        );

        hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![Event::Ack {
                    action_id: reversal_action,
                    result: ActResult::Rejected {
                        reason: Rejection::RunUnavailable {},
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();

        page.read_with(cx, |page, _| {
            assert!(!page.pending.contains_key("ui.theme"));
            assert_eq!(
                page.refused.as_ref().map(|(k, _)| k.as_str()),
                Some("ui.theme"),
                "rejection of rapid reversal must be surfaced, not swallowed"
            );
        });
    }
}
