//! Terminal application state, event handling, tabs/panes, clipboard, mouse,
//! and `iced`/`foxycat-ui` integration (`SPEC-TERM-001`).

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event as TermEvent, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::Rgb;
use foxycat_ui::iced::font::Family;
use foxycat_ui::iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use foxycat_ui::iced::futures::{StreamExt, stream::BoxStream};
use foxycat_ui::iced::keyboard::{Event as KeyboardEvent, Key, Location, Modifiers, key::Named};
use foxycat_ui::iced::mouse::{self, Button, Cursor, Event as MouseEvent, ScrollDelta};
use foxycat_ui::iced::widget::canvas;
use foxycat_ui::iced::window::{self, Event as WindowEvent};
use foxycat_ui::iced::{
    self, Element, Event as IcedEvent, Point, Rectangle, Size, Subscription, Task, Theme,
};
use foxycat_ui::shell::{
    ExWlSettings, ExWlShellCustomAction, ExWlShellCustomActionWithId, IcedXdgWindowSettings,
    LayerShellSettings, PixelSize, StartMode, channel, daemon,
};
use foxycat_ui::style;
use foxycat_ui::theme::Theme as FoxyTheme;
use iced_core::input_method::{Event as InputMethodEvent, InputMethod, Preedit, Purpose};
use tracing::{debug, info};

use crate::config::{TerminalConfig, load_terminal_config};
use crate::input::{
    KeyAction, MouseButton, MouseReport, encode_focus, encode_key, encode_mouse, encode_paste,
    encode_text, match_keybinding,
};
use crate::locale::{Locale, TerminalStrings};
use crate::model::{
    Branch, Direction, DividerLayout, GridRect, PaneId, PaneLayout, SplitDirection, SplitNode, Tab,
    Workspace,
};
use crate::palette::TerminalPalette;
use crate::pane::{Pane, PaneCommand, PaneUiEvent, sanitize_title};
use crate::render::{CellMetrics, tab_bar_height};

const TERMINAL_APP_ID: &str = "foxycat-terminal";
const INITIAL_COLUMNS: usize = 80;
const INITIAL_ROWS: usize = 24;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(450);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchSpec {
    LoginShell,
    Command { program: String, args: Vec<String> },
}

impl LaunchSpec {
    pub fn pane_command(&self) -> PaneCommand {
        match self {
            Self::LoginShell => PaneCommand::LoginShell,
            Self::Command { program, args } => PaneCommand::Command {
                program: program.clone(),
                args: args.clone(),
            },
        }
    }
}

#[derive(Clone)]
struct ChannelSlot<T>(Arc<Mutex<Option<UnboundedReceiver<T>>>>);

impl<T> ChannelSlot<T> {
    fn new(receiver: UnboundedReceiver<T>) -> Self {
        Self(Arc::new(Mutex::new(Some(receiver))))
    }
}

impl<T> Hash for ChannelSlot<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.0) as usize).hash(state);
    }
}

fn pane_event_stream(slot: &ChannelSlot<PaneUiEvent>) -> BoxStream<'static, Message> {
    let receiver = slot.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    futures::stream::unfold(receiver, |receiver| async move {
        let mut receiver = receiver?;
        let event = receiver.next().await?;
        Some((Message::PaneEvent(event), Some(receiver)))
    })
    .boxed()
}

fn blink_stream(slot: &ChannelSlot<()>) -> BoxStream<'static, Message> {
    let receiver = slot.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    futures::stream::unfold(receiver, |receiver| async move {
        let mut receiver = receiver?;
        receiver.next().await?;
        Some((Message::BlinkTick, Some(receiver)))
    })
    .boxed()
}

fn raw_event_filter(
    event: IcedEvent,
    _status: iced::event::Status,
    window: window::Id,
) -> Option<Message> {
    match event {
        IcedEvent::Keyboard(KeyboardEvent::KeyPressed {
            key,
            location,
            modifiers,
            text,
            ..
        }) => Some(Message::KeyPressed {
            window,
            key,
            location,
            modifiers,
            text: text.map(|text| text.to_string()),
        }),
        IcedEvent::Keyboard(KeyboardEvent::ModifiersChanged(modifiers)) => {
            Some(Message::ModifiersChanged(modifiers))
        }
        IcedEvent::InputMethod(InputMethodEvent::Opened) => Some(Message::ImeOpened { window }),
        IcedEvent::InputMethod(InputMethodEvent::Preedit(text, selection)) => {
            Some(Message::ImePreedit {
                window,
                text,
                selection,
            })
        }
        IcedEvent::InputMethod(InputMethodEvent::Commit(text)) => {
            Some(Message::ImeCommit { window, text })
        }
        IcedEvent::InputMethod(InputMethodEvent::Closed) => Some(Message::ImeClosed { window }),
        IcedEvent::Window(WindowEvent::Focused) => Some(Message::WindowFocusChanged {
            window,
            focused: true,
        }),
        IcedEvent::Window(WindowEvent::Unfocused) => Some(Message::WindowFocusChanged {
            window,
            focused: false,
        }),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    NewBaseWindow {
        settings: IcedXdgWindowSettings,
        id: window::Id,
    },
    WindowResized(window::Id, Size),
    WindowCloseRequested(window::Id),
    WindowClosed(window::Id),
    WindowFocusChanged {
        window: window::Id,
        focused: bool,
    },
    PaneEvent(PaneUiEvent),
    KeyPressed {
        window: window::Id,
        key: Key,
        location: Location,
        modifiers: Modifiers,
        text: Option<String>,
    },
    ModifiersChanged(Modifiers),
    ImeCommit {
        window: window::Id,
        text: String,
    },
    ImeOpened {
        window: window::Id,
    },
    ImePreedit {
        window: window::Id,
        text: String,
        selection: Option<std::ops::Range<usize>>,
    },
    ImeClosed {
        window: window::Id,
    },
    SelectTab(usize),
    CloseTab(usize),
    NewTab,
    DividerPressed {
        path: Vec<Branch>,
    },
    PanePressed {
        pane: PaneId,
        col: usize,
        row: usize,
        button: Button,
    },
    PaneReleased {
        pane: Option<PaneId>,
        col: usize,
        row: usize,
        button: Button,
    },
    PointerMoved {
        x: f32,
        y: f32,
    },
    PaneWheel {
        pane: PaneId,
        col: usize,
        row: usize,
        delta_x: f32,
        delta_y: f32,
    },
    ClipboardPaste {
        pane: PaneId,
        text: Option<String>,
    },
    BlinkTick,
}

impl TryInto<ExWlShellCustomActionWithId> for Message {
    type Error = Message;

    fn try_into(self) -> Result<ExWlShellCustomActionWithId, Self::Error> {
        match self {
            Self::NewBaseWindow { settings, id } => Ok(ExWlShellCustomActionWithId::new(
                None,
                ExWlShellCustomAction::NewBaseWindow { settings, id },
            )),
            other => Err(other),
        }
    }
}

#[derive(Debug, Clone)]
struct LastClick {
    time: Instant,
    pane: PaneId,
    row: usize,
    col: usize,
    count: u8,
}

#[derive(Debug, Clone)]
struct DividerDrag {
    path: Vec<Branch>,
    direction: SplitDirection,
    area: GridRect,
    min_ratio: f32,
    max_ratio: f32,
}

pub struct TerminalApp {
    pub(crate) window: Option<window::Id>,
    pub(crate) tokens: FoxyTheme,
    iced_theme: Theme,
    strings: TerminalStrings,
    pub(crate) config: TerminalConfig,
    pub(crate) palette: TerminalPalette,
    pub(crate) metrics: CellMetrics,
    pub(crate) font_family: Family,
    pub(crate) workspace: Workspace,
    pub(crate) panes: BTreeMap<PaneId, Pane>,
    pub(crate) grid_cols: usize,
    pub(crate) grid_rows: usize,
    pub(crate) window_size: Size,
    pub(crate) tab_bar_height: f32,
    pub(crate) focused: bool,
    pub(crate) ime_preedit: Option<Preedit>,
    pub(crate) blink_visible: bool,
    modifiers: Modifiers,
    next_pane_id: PaneId,
    pane_event_tx: UnboundedSender<PaneUiEvent>,
    pane_event_slot: ChannelSlot<PaneUiEvent>,
    blink_slot: ChannelSlot<()>,
    selection_drag: Option<PaneId>,
    divider_drag: Option<DividerDrag>,
    mouse_report_down: Option<(PaneId, MouseButton)>,
    mouse_report_position: Option<(usize, usize)>,
    last_click: Option<LastClick>,
}

pub fn font_family_from_name(name: &str) -> Family {
    match name.trim().to_ascii_lowercase().as_str() {
        "monospace" => Family::Monospace,
        "sans-serif" => Family::SansSerif,
        "serif" => Family::Serif,
        "cursive" => Family::Cursive,
        "fantasy" => Family::Fantasy,
        _ => {
            // iced's Font stores a &'static family name; config is loaded once
            // per process, so leaking the single custom family name is bounded.
            Family::Name(Box::leak(name.to_owned().into_boxed_str()))
        }
    }
}

pub fn truncate_tab_title(title: &str, max_chars: usize) -> String {
    if title.chars().count() <= max_chars {
        return title.to_owned();
    }
    let mut truncated: String = title.chars().take(max_chars.saturating_sub(1)).collect();
    truncated.push('\u{2026}');
    truncated
}

fn map_mouse_button(button: Button) -> Option<MouseButton> {
    match button {
        Button::Left => Some(MouseButton::Left),
        Button::Middle => Some(MouseButton::Middle),
        Button::Right => Some(MouseButton::Right),
        _ => None,
    }
}

fn spawn_blink_ticks(sender: UnboundedSender<()>) {
    let _ = std::thread::Builder::new()
        .name("foxycat-terminal-cursor-blink".to_owned())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if sender.unbounded_send(()).is_err() {
                    break;
                }
            }
        });
}

pub fn run_terminal(locale: Locale, launch: LaunchSpec) -> Result<(), String> {
    let config = load_terminal_config();
    let strings = TerminalStrings::for_locale(locale);
    let tokens = FoxyTheme::default();
    let iced_theme = style::iced_theme(&tokens);
    let palette = TerminalPalette::from_theme(&tokens, &config.colors);
    let metrics = CellMetrics::from_font_size(config.font.size);
    let family = font_family_from_name(&config.font.family);
    let tab_height = tab_bar_height(&tokens);
    let initial_width = (INITIAL_COLUMNS as f32 * metrics.width).round().max(1.0);
    let initial_height = (INITIAL_ROWS as f32 * metrics.height + tab_height)
        .round()
        .max(1.0);
    let window_size = Size::new(initial_width, initial_height);
    let window_id = window::Id::unique();

    let (pane_event_tx, pane_event_rx) = iced::futures::channel::mpsc::unbounded();
    let (blink_tx, blink_rx) = iced::futures::channel::mpsc::unbounded();
    if config.cursor.blink {
        spawn_blink_ticks(blink_tx);
    }
    let pane_event_slot = ChannelSlot::new(pane_event_rx);
    let blink_slot = ChannelSlot::new(blink_rx);
    let (shell_broadcast, _shell_events) = channel();

    let cell_width_px = metrics.width.round().clamp(1.0, u16::MAX as f32) as u16;
    let cell_height_px = metrics.height.round().clamp(1.0, u16::MAX as f32) as u16;

    let boot = move || {
        let pane = Pane::spawn(
            1,
            launch.pane_command(),
            strings,
            &config,
            INITIAL_COLUMNS,
            INITIAL_ROWS,
            cell_width_px,
            cell_height_px,
            pane_event_tx.clone(),
        );
        let mut panes = BTreeMap::new();
        let title = pane.title.clone();
        panes.insert(1, pane);
        let app = TerminalApp {
            window: Some(window_id),
            tokens: tokens.clone(),
            iced_theme: iced_theme.clone(),
            strings,
            config: config.clone(),
            palette,
            metrics,
            font_family: family,
            workspace: Workspace::new(1),
            panes,
            grid_cols: INITIAL_COLUMNS,
            grid_rows: INITIAL_ROWS,
            window_size,
            tab_bar_height: tab_height,
            focused: true,
            ime_preedit: None,
            blink_visible: true,
            modifiers: Modifiers::NONE,
            next_pane_id: 2,
            pane_event_tx: pane_event_tx.clone(),
            pane_event_slot: pane_event_slot.clone(),
            blink_slot: blink_slot.clone(),
            selection_drag: None,
            divider_drag: None,
            mouse_report_down: None,
            mouse_report_position: None,
            last_click: None,
        };
        info!(title = %title, "terminal window starting");
        (
            app,
            Task::done(Message::NewBaseWindow {
                settings: IcedXdgWindowSettings {
                    size: Some(PixelSize::px(
                        initial_width.round().max(1.0) as u32,
                        initial_height.round().max(1.0) as u32,
                    )),
                    client_side_decorations: false,
                    app_id: Some(TERMINAL_APP_ID.to_owned()),
                    ..Default::default()
                },
                id: window_id,
            }),
        )
    };

    daemon(
        boot,
        TERMINAL_APP_ID,
        TerminalApp::update,
        TerminalApp::view,
    )
    .title(TerminalApp::window_title)
    .theme(|state: &TerminalApp, _| state.iced_theme.clone())
    .style(|state: &TerminalApp, _: &Theme| iced::theme::Style {
        background_color: iced::Color::from_rgb8(
            state.palette.background.r,
            state.palette.background.g,
            state.palette.background.b,
        ),
        text_color: style::to_iced_color(state.tokens.colors.text),
    })
    .subscription(TerminalApp::subscription)
    .wl_settings(ExWlSettings {
        layer_settings: LayerShellSettings {
            start_mode: StartMode::Background,
            ..Default::default()
        },
        shell_broadcast,
        keep_compositor_alive: false,
        ..Default::default()
    })
    .run()
    .map_err(|error| error.to_string())
}

impl TerminalApp {
    pub(crate) fn active_layouts(&self) -> Vec<PaneLayout> {
        if self.workspace.tabs.is_empty() {
            return Vec::new();
        }
        self.workspace
            .active()
            .layout(self.grid_cols, self.grid_rows)
    }

    pub(crate) fn active_dividers(&self) -> Vec<DividerLayout> {
        if self.workspace.tabs.is_empty() {
            return Vec::new();
        }
        self.workspace
            .active()
            .dividers(self.grid_cols, self.grid_rows)
    }

    pub(crate) fn tab_title(&self, tab: &Tab) -> String {
        self.panes
            .get(&tab.active_pane)
            .map(|pane| pane.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "foxycat-terminal".to_owned())
    }

    fn active_tab_title(&self) -> String {
        self.workspace
            .tabs
            .get(self.workspace.active_tab)
            .map_or_else(|| "foxycat-terminal".to_owned(), |tab| self.tab_title(tab))
    }

    fn window_title(&self, _window: window::Id) -> Option<String> {
        Some(self.active_tab_title())
    }

    /// Cursor rectangle in window logical coordinates for Wayland text-input
    /// (`FR-TERM-017`). Disabled while unfocused or when the active pane has
    /// no running process.
    pub(crate) fn ime_cursor_rect(&self) -> Option<Rectangle> {
        if !self.focused {
            return None;
        }
        if self.workspace.tabs.is_empty() {
            return None;
        }
        let active = self.workspace.active_pane();
        let pane = self.panes.get(&active)?;
        if !pane.has_process() {
            return None;
        }
        let layout = self
            .active_layouts()
            .into_iter()
            .find(|layout| layout.pane == active)?;
        let (col, row) = pane.with_term(|term| {
            let columns = term.columns().max(1);
            let rows = term.screen_lines().max(1);
            let offset = term.grid().display_offset() as i32;
            let cursor = term.renderable_content().cursor.point;
            let col = (cursor.column.0).min(columns - 1);
            let row = (cursor.line.0 + offset).clamp(0, rows as i32 - 1) as usize;
            (col, row)
        })?;
        Some(ime_cursor_rect_for(
            self.metrics,
            self.tab_bar_height,
            layout.rect,
            col,
            row,
        ))
    }

    /// Current IME strategy for the focused terminal canvas.
    pub(crate) fn ime_input_method(&self) -> InputMethod<&str> {
        let Some(cursor) = self.ime_cursor_rect() else {
            return InputMethod::Disabled;
        };
        InputMethod::Enabled {
            cursor,
            purpose: Purpose::Terminal,
            preedit: self.ime_preedit.as_ref().map(|preedit| preedit.as_ref()),
        }
    }

    fn view(&self, _window: window::Id) -> Element<'_, Message> {
        crate::render::view_terminal(self)
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            Subscription::run_with(self.pane_event_slot.clone(), pane_event_stream),
            Subscription::run_with(self.blink_slot.clone(), blink_stream),
            iced::window::resize_events()
                .map(|(window, size)| Message::WindowResized(window, size)),
            iced::window::close_requests().map(Message::WindowCloseRequested),
            iced::window::close_events().map(Message::WindowClosed),
            iced::event::listen_raw(raw_event_filter),
        ])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if self.window.is_none() && self.workspace.tabs.is_empty() {
            return Task::none();
        }
        match message {
            Message::NewBaseWindow { .. } => Task::none(),
            Message::WindowResized(window, size) => {
                if self.window.is_none_or(|id| id == window) {
                    self.window_size = size;
                    self.reflow_all_panes();
                }
                Task::none()
            }
            Message::WindowCloseRequested(window) => {
                if self.window.is_none_or(|id| id == window) {
                    self.close_window()
                } else {
                    Task::none()
                }
            }
            Message::WindowClosed(window) => {
                if self.window == Some(window) {
                    self.panes.clear();
                    self.workspace.tabs.clear();
                    self.window = None;
                    iced::exit()
                } else {
                    Task::none()
                }
            }
            Message::WindowFocusChanged { window, focused } => {
                if self.window.is_none_or(|id| id == window) {
                    self.set_focused(focused)
                } else {
                    Task::none()
                }
            }
            Message::PaneEvent(event) => self.handle_pane_event(event),
            Message::KeyPressed {
                window,
                key,
                location,
                modifiers,
                text,
            } => {
                if self.window.is_some_and(|id| id != window) {
                    return Task::none();
                }
                self.modifiers = modifiers;
                self.blink_visible = true;
                if modifiers.shift()
                    && matches!(key.as_ref(), Key::Named(Named::PageUp | Named::PageDown))
                {
                    if let Some(pane) = self.panes.get(&self.workspace.active_pane()) {
                        let scroll = if matches!(key.as_ref(), Key::Named(Named::PageUp)) {
                            Scroll::PageUp
                        } else {
                            Scroll::PageDown
                        };
                        pane.scroll_display(scroll);
                    }
                    return Task::none();
                }
                if let Some(action) = match_keybinding(&self.config.keybindings, &key, modifiers) {
                    return self.handle_action(action);
                }
                let Some(pane) = self.panes.get(&self.workspace.active_pane()) else {
                    return Task::none();
                };
                if !pane.has_process() {
                    return Task::none();
                }
                let modes = pane.mode();
                if let Some(bytes) = encode_key(
                    &key,
                    location,
                    modifiers,
                    text.as_deref(),
                    modes,
                    self.config.input.alt_sends_escape,
                ) {
                    pane.scroll_display(Scroll::Bottom);
                    pane.write_bytes(bytes);
                }
                Task::none()
            }
            Message::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers;
                Task::none()
            }
            Message::ImeCommit { window, text } => {
                if self.window.is_some_and(|id| id != window) {
                    return Task::none();
                }
                self.ime_preedit = None;
                if let Some(bytes) = encode_text(&text)
                    && let Some(pane) = self.panes.get(&self.workspace.active_pane())
                    && pane.has_process()
                {
                    pane.scroll_display(Scroll::Bottom);
                    pane.write_bytes(bytes);
                    self.blink_visible = true;
                }
                Task::none()
            }
            Message::ImeOpened { window } => {
                if self.window.is_none_or(|id| id == window) {
                    self.ime_preedit = None;
                }
                Task::none()
            }
            Message::ImePreedit {
                window,
                text,
                selection,
            } => {
                if self.window.is_none_or(|id| id == window) {
                    self.ime_preedit = if text.is_empty() {
                        None
                    } else {
                        Some(Preedit {
                            content: text,
                            selection,
                            text_size: None,
                        })
                    };
                }
                Task::none()
            }
            Message::ImeClosed { window } => {
                if self.window.is_none_or(|id| id == window) {
                    self.ime_preedit = None;
                }
                Task::none()
            }
            Message::SelectTab(index) => {
                if self.workspace.select_tab(index) {
                    self.update_focus_states();
                    self.blink_visible = true;
                }
                Task::none()
            }
            Message::CloseTab(index) => self.close_tab(index),
            Message::NewTab => self.add_tab(),
            Message::DividerPressed { path } => {
                if let Some(divider) = self
                    .active_dividers()
                    .into_iter()
                    .find(|divider| divider.path == path)
                {
                    self.divider_drag = Some(DividerDrag {
                        path: divider.path,
                        direction: divider.direction,
                        area: divider.area,
                        min_ratio: divider.min_ratio,
                        max_ratio: divider.max_ratio,
                    });
                    self.selection_drag = None;
                }
                Task::none()
            }
            Message::PanePressed {
                pane,
                col,
                row,
                button,
            } => self.handle_pane_pressed(pane, col, row, button),
            Message::PaneReleased {
                pane,
                col,
                row,
                button,
            } => self.handle_pane_released(pane, col, row, button),
            Message::PointerMoved { x, y } => self.handle_pointer_moved(x, y),
            Message::PaneWheel {
                pane,
                col,
                row,
                delta_x,
                delta_y,
            } => self.handle_pane_wheel(pane, col, row, delta_x, delta_y),
            Message::ClipboardPaste { pane, text } => {
                let Some(pane) = self.panes.get(&pane) else {
                    return Task::none();
                };
                if !pane.has_process() {
                    return Task::none();
                }
                if let Some(text) = text {
                    let bracketed = pane.mode().contains(TermMode::BRACKETED_PASTE);
                    let bytes = encode_paste(&text, bracketed);
                    pane.scroll_display(Scroll::Bottom);
                    pane.write_bytes(bytes);
                    self.blink_visible = true;
                } else {
                    debug!("clipboard paste was unavailable or empty");
                }
                Task::none()
            }
            Message::BlinkTick => {
                if self.config.cursor.blink {
                    self.blink_visible = !self.blink_visible;
                } else {
                    self.blink_visible = true;
                }
                Task::none()
            }
        }
    }

    fn reset_blink(&mut self) {
        self.blink_visible = true;
    }

    fn set_focused(&mut self, focused: bool) -> Task<Message> {
        if self.focused == focused {
            return Task::none();
        }
        if let Some(tab) = self.workspace.tabs.get(self.workspace.active_tab) {
            let pane_id = tab.active_pane;
            if let Some(pane) = self.panes.get(&pane_id)
                && pane.has_process()
            {
                let modes = pane.mode();
                if let Some(bytes) = encode_focus(focused, modes) {
                    pane.write_bytes(bytes);
                }
            }
        }
        self.focused = focused;
        if !focused {
            self.ime_preedit = None;
        }
        self.blink_visible = true;
        self.update_focus_states();
        Task::none()
    }

    fn update_focus_states(&self) {
        let active = self
            .workspace
            .tabs
            .get(self.workspace.active_tab)
            .map(|tab| tab.active_pane);
        for (id, pane) in &self.panes {
            pane.set_focused(self.focused && active == Some(*id));
        }
    }

    fn handle_action(&mut self, action: KeyAction) -> Task<Message> {
        if self.workspace.tabs.is_empty() {
            return Task::none();
        }
        match action {
            KeyAction::NewTab => self.add_tab(),
            KeyAction::ClosePane => self.close_pane(self.workspace.active_pane()),
            KeyAction::NextTab => {
                if self.workspace.next_tab() {
                    self.update_focus_states();
                }
                Task::none()
            }
            KeyAction::PreviousTab => {
                if self.workspace.previous_tab() {
                    self.update_focus_states();
                }
                Task::none()
            }
            KeyAction::SplitRight => self.split_active(SplitDirection::Vertical),
            KeyAction::SplitDown => self.split_active(SplitDirection::Horizontal),
            KeyAction::FocusPaneLeft => self.focus_direction(Direction::Left),
            KeyAction::FocusPaneRight => self.focus_direction(Direction::Right),
            KeyAction::FocusPaneUp => self.focus_direction(Direction::Up),
            KeyAction::FocusPaneDown => self.focus_direction(Direction::Down),
            KeyAction::TogglePaneZoom => {
                self.workspace.toggle_zoom();
                self.reflow_all_panes();
                Task::none()
            }
            KeyAction::Copy => {
                let Some(pane) = self.panes.get(&self.workspace.active_pane()) else {
                    return Task::none();
                };
                if let Some(text) = pane.selection_text()
                    && !text.is_empty()
                {
                    return iced::clipboard::write(text);
                }
                Task::none()
            }
            KeyAction::Paste => {
                let pane = self.workspace.active_pane();
                let has_process = self.panes.get(&pane).is_some_and(Pane::has_process);
                if !has_process {
                    return Task::none();
                }
                iced::clipboard::read().map(move |text| Message::ClipboardPaste { pane, text })
            }
        }
    }

    fn focus_direction(&mut self, direction: Direction) -> Task<Message> {
        if self
            .workspace
            .focus_direction(direction, self.grid_cols, self.grid_rows)
            .is_some()
        {
            self.update_focus_states();
            self.blink_visible = true;
        }
        Task::none()
    }

    fn spawn_pane(&mut self) -> PaneId {
        let id = self.next_pane_id;
        self.next_pane_id = self.next_pane_id.wrapping_add(1).max(1);
        let cell_width_px = self.metrics.width.round().clamp(1.0, u16::MAX as f32) as u16;
        let cell_height_px = self.metrics.height.round().clamp(1.0, u16::MAX as f32) as u16;
        let pane = Pane::spawn(
            id,
            PaneCommand::LoginShell,
            self.strings,
            &self.config,
            self.grid_cols,
            self.grid_rows,
            cell_width_px,
            cell_height_px,
            self.pane_event_tx.clone(),
        );
        self.panes.insert(id, pane);
        id
    }

    fn add_tab(&mut self) -> Task<Message> {
        let pane = self.spawn_pane();
        self.workspace.add_tab(pane);
        self.reflow_all_panes();
        self.update_focus_states();
        self.reset_blink();
        Task::none()
    }

    fn split_active(&mut self, direction: SplitDirection) -> Task<Message> {
        let pane = self.spawn_pane();
        if !self.workspace.split_active(direction, pane) {
            self.panes.remove(&pane);
            return Task::none();
        }
        self.reflow_all_panes();
        self.update_focus_states();
        self.reset_blink();
        Task::none()
    }

    fn close_pane(&mut self, pane_id: PaneId) -> Task<Message> {
        let Some(result) = self.workspace.close_pane(pane_id) else {
            return Task::none();
        };
        self.panes.remove(&pane_id);
        if result.window_empty {
            self.close_window()
        } else {
            self.reflow_all_panes();
            self.update_focus_states();
            Task::none()
        }
    }

    fn close_tab(&mut self, index: usize) -> Task<Message> {
        if index >= self.workspace.tabs.len() {
            return Task::none();
        }
        let mut panes_to_close = Vec::new();
        self.workspace.tabs[index]
            .tree
            .pane_ids(&mut panes_to_close);
        let was_active = index == self.workspace.active_tab;
        self.workspace.tabs.remove(index);
        for pane_id in panes_to_close {
            self.panes.remove(&pane_id);
        }
        if self.workspace.tabs.is_empty() {
            self.workspace.active_tab = 0;
            return self.close_window();
        }
        if index < self.workspace.active_tab {
            self.workspace.active_tab -= 1;
        } else if was_active {
            self.workspace.active_tab = index.min(self.workspace.tabs.len() - 1);
        }
        self.reflow_all_panes();
        self.update_focus_states();
        self.reset_blink();
        Task::none()
    }

    fn close_window(&mut self) -> Task<Message> {
        // Dropping pane processes signals process groups with SIGHUP and shuts
        // down PTY event loops. Keep the workspace tabs alive until
        // `WindowClosed` so queued title/IME updates cannot index an empty tab
        // list before the runtime exits.
        self.panes.clear();
        let close = self
            .window
            .take()
            .map_or_else(Task::none, iced::window::close);
        Task::batch([close, iced::exit()])
    }

    fn reflow_all_panes(&mut self) {
        let content_height =
            (self.window_size.height - self.tab_bar_height).max(self.metrics.height);
        let (cols, rows) = self.workspace.grid_size_for_pixels(
            self.window_size.width,
            content_height,
            self.metrics.width,
            self.metrics.height,
        );
        self.grid_cols = cols;
        self.grid_rows = rows;
        let cell_width = self.metrics.width.round().clamp(1.0, u16::MAX as f32) as u16;
        let cell_height = self.metrics.height.round().clamp(1.0, u16::MAX as f32) as u16;
        let layouts: Vec<Vec<PaneLayout>> = self
            .workspace
            .tabs
            .iter()
            .map(|tab| tab.resize_layouts(cols, rows))
            .collect();
        for layouts in layouts {
            for layout in layouts {
                if let Some(pane) = self.panes.get_mut(&layout.pane) {
                    pane.resize(
                        layout.rect.width,
                        layout.rect.height,
                        cell_width,
                        cell_height,
                    );
                }
            }
        }
    }

    fn handle_pane_event(&mut self, event: PaneUiEvent) -> Task<Message> {
        let pane_id = event.pane_id;
        if !self.panes.contains_key(&pane_id) {
            return Task::none();
        }
        match event.event {
            TermEvent::Wakeup => {
                self.reset_blink();
                Task::none()
            }
            TermEvent::Title(title) => {
                if let Some(pane) = self.panes.get_mut(&pane_id) {
                    pane.title =
                        sanitize_title(&title).unwrap_or_else(|| pane.default_title.clone());
                }
                self.reset_blink();
                Task::none()
            }
            TermEvent::ResetTitle => {
                if let Some(pane) = self.panes.get_mut(&pane_id) {
                    pane.title = pane.default_title.clone();
                }
                self.reset_blink();
                Task::none()
            }
            TermEvent::PtyWrite(text) => {
                if let Some(pane) = self.panes.get(&pane_id) {
                    pane.write_bytes(text.into_bytes());
                }
                Task::none()
            }
            TermEvent::ColorRequest(index, formatter) => {
                let Some(pane) = self.panes.get(&pane_id) else {
                    return Task::none();
                };
                let override_color = pane
                    .with_term(|term| {
                        if index < alacritty_terminal::term::color::COUNT {
                            term.colors()[index]
                        } else {
                            None
                        }
                    })
                    .flatten();
                let rgb = override_color.unwrap_or_else(|| self.query_color(index));
                let response = formatter(rgb);
                pane.write_bytes(response.into_bytes());
                Task::none()
            }
            TermEvent::TextAreaSizeRequest(formatter) => {
                let Some(pane) = self.panes.get(&pane_id) else {
                    return Task::none();
                };
                let window_size = WindowSize {
                    num_lines: pane.rows.min(u16::MAX as usize) as u16,
                    num_cols: pane.cols.min(u16::MAX as usize) as u16,
                    cell_width: self.metrics.width.round().clamp(1.0, u16::MAX as f32) as u16,
                    cell_height: self.metrics.height.round().clamp(1.0, u16::MAX as f32) as u16,
                };
                let response = formatter(window_size);
                pane.write_bytes(response.into_bytes());
                Task::none()
            }
            TermEvent::ChildExit(_) => {
                if let Some(pane) = self.panes.get_mut(&pane_id) {
                    pane.mark_child_exited();
                }
                self.close_pane(pane_id)
            }
            TermEvent::ClipboardStore(_, _) | TermEvent::ClipboardLoad(_, _) => {
                debug!("ignoring OSC 52 clipboard request");
                Task::none()
            }
            TermEvent::Bell
            | TermEvent::MouseCursorDirty
            | TermEvent::CursorBlinkingChange
            | TermEvent::Exit => Task::none(),
        }
    }

    fn query_color(&self, index: usize) -> Rgb {
        let overrides = Colors::default();
        match index {
            0..=255 => self.palette.indexed(index as u8, &overrides),
            256 => self.palette.foreground,
            257 => self.palette.background,
            258 => self.palette.cursor,
            259..=266 => self.palette.ansi[index - 259],
            267 => self.palette.foreground,
            268 => self.palette.foreground * (2.0 / 3.0),
            _ => self.palette.foreground,
        }
    }

    fn hit_test_pane_cell(&self, x: f32, y: f32) -> Option<(PaneId, usize, usize)> {
        for layout in self.active_layouts() {
            let rect = self.layout_pixel_rect(&layout);
            if x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height {
                let col = (((x - rect.x) / self.metrics.width).floor() as usize)
                    .min(layout.rect.width.saturating_sub(1));
                let row = (((y - rect.y) / self.metrics.height).floor() as usize)
                    .min(layout.rect.height.saturating_sub(1));
                return Some((layout.pane, col, row));
            }
        }
        None
    }

    fn layout_pixel_rect(&self, layout: &PaneLayout) -> Rectangle {
        Rectangle {
            x: layout.rect.x as f32 * self.metrics.width,
            y: layout.rect.y as f32 * self.metrics.height,
            width: layout.rect.width as f32 * self.metrics.width,
            height: layout.rect.height as f32 * self.metrics.height,
        }
    }

    fn pane_cell_at_point(&self, pane_id: PaneId, x: f32, y: f32) -> Option<(usize, usize)> {
        let layout = self
            .active_layouts()
            .into_iter()
            .find(|layout| layout.pane == pane_id)?;
        let rect = self.layout_pixel_rect(&layout);
        let col = (((x - rect.x) / self.metrics.width).floor() as isize)
            .clamp(0, layout.rect.width.saturating_sub(1) as isize) as usize;
        let row = (((y - rect.y) / self.metrics.height).floor() as isize)
            .clamp(0, layout.rect.height.saturating_sub(1) as isize) as usize;
        Some((col, row))
    }

    fn divider_at(&self, x: f32, y: f32) -> Option<DividerLayout> {
        let tolerance = 4.0;
        for divider in self.active_dividers() {
            let area_x = divider.area.x as f32 * self.metrics.width;
            let area_y = divider.area.y as f32 * self.metrics.height;
            match divider.direction {
                SplitDirection::Vertical => {
                    let line_x = area_x + divider.position as f32 * self.metrics.width;
                    let span_start = area_y + divider.span_start as f32 * self.metrics.height;
                    let span_end = span_start + divider.span_length as f32 * self.metrics.height;
                    if (x - line_x).abs() <= tolerance && y >= span_start && y < span_end {
                        return Some(divider);
                    }
                }
                SplitDirection::Horizontal => {
                    let line_y = area_y + divider.position as f32 * self.metrics.height;
                    let span_start = area_x + divider.span_start as f32 * self.metrics.width;
                    let span_end = span_start + divider.span_length as f32 * self.metrics.width;
                    if (y - line_y).abs() <= tolerance && x >= span_start && x < span_end {
                        return Some(divider);
                    }
                }
            }
        }
        None
    }

    pub(crate) fn canvas_event(
        &self,
        event: &IcedEvent,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<canvas::Action<Message>> {
        let IcedEvent::Mouse(mouse_event) = event else {
            return None;
        };
        match mouse_event {
            MouseEvent::ButtonPressed(button) => {
                let position = cursor.position_in(bounds)?;
                if let Some(divider) = self.divider_at(position.x, position.y) {
                    return Some(
                        canvas::Action::publish(Message::DividerPressed { path: divider.path })
                            .and_capture(),
                    );
                }
                let (pane, col, row) = self.hit_test_pane_cell(position.x, position.y)?;
                Some(
                    canvas::Action::publish(Message::PanePressed {
                        pane,
                        col,
                        row,
                        button: *button,
                    })
                    .and_capture(),
                )
            }
            MouseEvent::ButtonReleased(button) => {
                let active = self.divider_drag.is_some()
                    || self.selection_drag.is_some()
                    || self.mouse_report_down.is_some();
                if !active {
                    return None;
                }
                let position = cursor.position_in(bounds);
                let (pane, col, row) = match position
                    .and_then(|position| self.hit_test_pane_cell(position.x, position.y))
                {
                    Some((pane, col, row)) => (Some(pane), col, row),
                    None => (None, 0, 0),
                };
                Some(
                    canvas::Action::publish(Message::PaneReleased {
                        pane,
                        col,
                        row,
                        button: *button,
                    })
                    .and_capture(),
                )
            }
            MouseEvent::CursorMoved { .. } => {
                if self.divider_drag.is_none()
                    && self.selection_drag.is_none()
                    && self.mouse_report_down.is_none()
                {
                    return None;
                }
                let position = cursor.position_in(bounds)?;
                Some(
                    canvas::Action::publish(Message::PointerMoved {
                        x: position.x,
                        y: position.y,
                    })
                    .and_capture(),
                )
            }
            MouseEvent::WheelScrolled { delta } => {
                let position = cursor.position_in(bounds)?;
                let (pane, col, row) = self.hit_test_pane_cell(position.x, position.y)?;
                let (delta_x, delta_y) = match delta {
                    ScrollDelta::Lines { x, y } => (*x, *y),
                    ScrollDelta::Pixels { x, y } => (*x, *y),
                };
                Some(
                    canvas::Action::publish(Message::PaneWheel {
                        pane,
                        col,
                        row,
                        delta_x,
                        delta_y,
                    })
                    .and_capture(),
                )
            }
            _ => None,
        }
    }

    pub(crate) fn canvas_mouse_interaction(
        &self,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> mouse::Interaction {
        if let Some(position) = cursor.position_in(bounds)
            && let Some(divider) = self.divider_at(position.x, position.y)
        {
            return match divider.direction {
                SplitDirection::Vertical => mouse::Interaction::ResizingColumn,
                SplitDirection::Horizontal => mouse::Interaction::ResizingRow,
            };
        }
        mouse::Interaction::default()
    }

    fn handle_pane_pressed(
        &mut self,
        pane_id: PaneId,
        col: usize,
        row: usize,
        button: Button,
    ) -> Task<Message> {
        if !self.panes.contains_key(&pane_id) {
            return Task::none();
        }
        if !self.workspace.active().tree.contains(pane_id) {
            return Task::none();
        }
        self.workspace.active_mut().active_pane = pane_id;
        self.update_focus_states();
        self.reset_blink();
        let modifiers = self.modifiers;
        let modes = self.panes[&pane_id].mode();
        let mapped_button = map_mouse_button(button);
        let app_mouse =
            modes.intersects(TermMode::MOUSE_MODE) && mapped_button.is_some() && !modifiers.shift();
        if app_mouse {
            let button = mapped_button.expect("mapped mouse button");
            if let Some(bytes) = encode_mouse(
                modes,
                MouseReport {
                    col,
                    row,
                    button: Some(button),
                    pressed: true,
                    motion: false,
                },
                modifiers,
            ) {
                self.panes[&pane_id].write_bytes(bytes);
            }
            self.mouse_report_down = Some((pane_id, button));
            self.mouse_report_position = Some((col, row));
            self.selection_drag = None;
            self.divider_drag = None;
            return Task::none();
        }
        if button == Button::Left {
            let now = Instant::now();
            let count = match &self.last_click {
                Some(last)
                    if last.pane == pane_id
                        && last.row == row
                        && last.col == col
                        && now.duration_since(last.time) <= DOUBLE_CLICK_INTERVAL =>
                {
                    (last.count % 3) + 1
                }
                _ => 1,
            };
            self.last_click = Some(LastClick {
                time: now,
                pane: pane_id,
                row,
                col,
                count,
            });
            let selection_type = match count {
                2 => SelectionType::Semantic,
                3 => SelectionType::Lines,
                _ => SelectionType::Simple,
            };
            if let Some(pane) = self.panes.get(&pane_id) {
                pane.with_term(|term| {
                    let offset = term.grid().display_offset();
                    let point = viewport_point(row, col, offset);
                    term.selection = Some(Selection::new(selection_type, point, Side::Left));
                });
            }
            self.selection_drag = (count == 1).then_some(pane_id);
            self.mouse_report_down = None;
        }
        Task::none()
    }

    fn handle_pane_released(
        &mut self,
        pane: Option<PaneId>,
        col: usize,
        row: usize,
        button: Button,
    ) -> Task<Message> {
        if self.divider_drag.take().is_some() {
            return Task::none();
        }
        if self.selection_drag.take().is_some() {
            return Task::none();
        }
        let Some((pane_id, report_button)) = self.mouse_report_down.take() else {
            return Task::none();
        };
        let (col, row) = match pane {
            Some(pane) if pane == pane_id => (col, row),
            _ => self.mouse_report_position.unwrap_or((col, row)),
        };
        self.mouse_report_position = None;
        if let Some(pane) = self.panes.get(&pane_id) {
            let modes = pane.mode();
            if map_mouse_button(button).is_some()
                && let Some(bytes) = encode_mouse(
                    modes,
                    MouseReport {
                        col,
                        row,
                        button: Some(report_button),
                        pressed: false,
                        motion: false,
                    },
                    self.modifiers,
                )
            {
                pane.write_bytes(bytes);
            }
        }
        Task::none()
    }

    fn handle_pointer_moved(&mut self, x: f32, y: f32) -> Task<Message> {
        if let Some(drag) = self.divider_drag.clone() {
            let grid_position = match drag.direction {
                SplitDirection::Vertical => x / self.metrics.width,
                SplitDirection::Horizontal => y / self.metrics.height,
            };
            let (origin, length) = match drag.direction {
                SplitDirection::Vertical => (drag.area.x as f32, drag.area.width as f32),
                SplitDirection::Horizontal => (drag.area.y as f32, drag.area.height as f32),
            };
            if length > 0.0 {
                let ratio =
                    ((grid_position - origin) / length).clamp(drag.min_ratio, drag.max_ratio);
                if self.workspace.active_mut().set_ratio(&drag.path, ratio) {
                    self.reflow_all_panes();
                }
            }
            return Task::none();
        }
        if let Some(pane_id) = self.selection_drag {
            if let Some((col, row)) = self.pane_cell_at_point(pane_id, x, y)
                && let Some(pane) = self.panes.get(&pane_id)
            {
                pane.with_term(|term| {
                    let offset = term.grid().display_offset();
                    let point = viewport_point(row, col, offset);
                    if let Some(selection) = term.selection.as_mut() {
                        selection.update(point, Side::Right);
                    }
                });
            }
            return Task::none();
        }
        if let Some((pane_id, button)) = self.mouse_report_down
            && let Some((col, row)) = self.pane_cell_at_point(pane_id, x, y)
            && let Some(pane) = self.panes.get(&pane_id)
        {
            let modes = pane.mode();
            if let Some(bytes) = encode_mouse(
                modes,
                MouseReport {
                    col,
                    row,
                    button: Some(button),
                    pressed: true,
                    motion: true,
                },
                self.modifiers,
            ) {
                pane.write_bytes(bytes);
                self.mouse_report_position = Some((col, row));
            }
        }
        Task::none()
    }

    fn handle_pane_wheel(
        &mut self,
        pane_id: PaneId,
        col: usize,
        row: usize,
        _delta_x: f32,
        delta_y: f32,
    ) -> Task<Message> {
        let Some(pane) = self.panes.get(&pane_id) else {
            return Task::none();
        };
        if !pane.has_process() || delta_y == 0.0 {
            return Task::none();
        }
        let modes = pane.mode();
        let modifiers = self.modifiers;
        if modes.intersects(TermMode::MOUSE_MODE) && !modifiers.shift() {
            let button = if delta_y > 0.0 {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            };
            let lines = if matches!(delta_y, value if value.abs() >= 1.0) {
                delta_y.abs().round().max(1.0) as usize
            } else {
                1
            };
            for _ in 0..lines.min(16) {
                if let Some(bytes) = encode_mouse(
                    modes,
                    MouseReport {
                        col,
                        row,
                        button: Some(button),
                        pressed: true,
                        motion: false,
                    },
                    modifiers,
                ) {
                    pane.write_bytes(bytes);
                }
            }
            return Task::none();
        }
        let lines = if delta_y.abs() >= 1.0 {
            delta_y.round() as i32
        } else {
            (delta_y / self.metrics.height).round() as i32
        };
        if lines != 0 {
            pane.scroll_display(Scroll::Delta(lines));
        }
        Task::none()
    }
}

fn viewport_point(row: usize, col: usize, display_offset: usize) -> GridPoint {
    alacritty_terminal::term::viewport_to_point(display_offset, GridPoint::new(row, Column(col)))
}

/// Converts the active pane's grid cell into a window-coordinate cursor
/// rectangle below the tab bar (`FR-TERM-017`).
pub(crate) fn ime_cursor_rect_for(
    metrics: CellMetrics,
    tab_bar_height: f32,
    pane_rect: GridRect,
    col: usize,
    row: usize,
) -> Rectangle {
    Rectangle::new(
        Point::new(
            (pane_rect.x + col) as f32 * metrics.width,
            tab_bar_height + (pane_rect.y + row) as f32 * metrics.height,
        ),
        Size::new(metrics.width, metrics.height),
    )
}

impl SplitNode {
    pub fn pane_ids(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Leaf(id) => out.push(*id),
            Self::Split { first, second, .. } => {
                first.pane_ids(out);
                second.pane_ids(out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxycat_ui::iced::futures::channel::mpsc::unbounded;
    use std::os::unix::process::ExitStatusExt;

    fn failed_pane(id: PaneId, config: &TerminalConfig, locale: Locale) -> Pane {
        let (tx, _rx) = unbounded();
        Pane::spawn(
            id,
            PaneCommand::Command {
                program: "/nonexistent/foxycat-terminal-test-command".to_owned(),
                args: Vec::new(),
            },
            TerminalStrings::for_locale(locale),
            config,
            80,
            24,
            8,
            15,
            tx,
        )
    }

    fn test_app() -> TerminalApp {
        let config = TerminalConfig::default();
        let strings = TerminalStrings::for_locale(Locale::En);
        let tokens = FoxyTheme::default();
        let iced_theme = style::iced_theme(&tokens);
        let palette = TerminalPalette::from_theme(&tokens, &config.colors);
        let metrics = CellMetrics::from_font_size(config.font.size);
        let family = font_family_from_name(&config.font.family);
        let tab_height = tab_bar_height(&tokens);
        let width = (INITIAL_COLUMNS as f32 * metrics.width).round();
        let height = (INITIAL_ROWS as f32 * metrics.height + tab_height).round();
        let (tx, rx) = unbounded();
        let (_blink_tx, blink_rx) = unbounded();
        let mut panes = BTreeMap::new();
        panes.insert(1, failed_pane(1, &config, Locale::En));
        TerminalApp {
            window: Some(window::Id::unique()),
            tokens,
            iced_theme,
            strings,
            config,
            palette,
            metrics,
            font_family: family,
            workspace: Workspace::new(1),
            panes,
            grid_cols: INITIAL_COLUMNS,
            grid_rows: INITIAL_ROWS,
            window_size: Size::new(width, height),
            tab_bar_height: tab_height,
            focused: true,
            ime_preedit: None,
            blink_visible: true,
            modifiers: Modifiers::NONE,
            next_pane_id: 2,
            pane_event_tx: tx,
            pane_event_slot: ChannelSlot::new(rx),
            blink_slot: ChannelSlot::new(blink_rx),
            selection_drag: None,
            divider_drag: None,
            mouse_report_down: None,
            mouse_report_position: None,
            last_click: None,
        }
    }

    /// REQ: FR-TERM-010 — tab titles elide with an ellipsis and window title
    /// follows the active tab's active pane title (sanitized on PaneEvent).
    #[test]
    fn titles_and_pane_events() {
        assert_eq!(truncate_tab_title("short", 10), "short");
        assert_eq!(truncate_tab_title("abcdefghij", 5), "abcd\u{2026}");
        assert_eq!(truncate_tab_title("日本語タイトル", 5), "日本語タ\u{2026}");

        let mut app = test_app();
        let window = app.window.unwrap();
        assert_eq!(
            app.window_title(window).as_deref(),
            Some("foxycat-terminal-test-command")
        );
        let _ = app.update(Message::PaneEvent(PaneUiEvent {
            pane_id: 1,
            event: TermEvent::Title("My\x07Title".to_owned()),
        }));
        assert_eq!(app.window_title(window).as_deref(), Some("MyTitle"));
        let _ = app.update(Message::PaneEvent(PaneUiEvent {
            pane_id: 1,
            event: TermEvent::ResetTitle,
        }));
        assert_eq!(
            app.window_title(window).as_deref(),
            Some("foxycat-terminal-test-command")
        );
    }

    /// REQ: FR-TERM-001/005/012 — error panes render a localized message,
    /// window resizing updates grid dimensions even for failed panes, and
    /// closing the last pane/tab exits cleanly.
    #[test]
    fn error_pane_resize_tab_close_and_exit() {
        let mut app = test_app();
        let window = app.window.unwrap();
        let _ = app.view(window);
        assert!(app.panes[&1].error.is_some());

        let _ = app.update(Message::WindowResized(window, Size::new(800.0, 420.0)));
        let expected_cols = (800.0 / app.metrics.width).floor() as usize;
        let expected_rows = ((420.0 - app.tab_bar_height) / app.metrics.height).floor() as usize;
        assert_eq!(
            app.grid_cols,
            expected_cols.max(app.workspace.min_grid_width())
        );
        assert_eq!(
            app.grid_rows,
            expected_rows.max(app.workspace.min_grid_height())
        );
        assert_eq!(app.panes[&1].cols, app.grid_cols);
        assert_eq!(app.panes[&1].rows, app.grid_rows);

        let _ = app.update(Message::CloseTab(0));
        assert!(app.workspace.tabs.is_empty());
        assert!(app.panes.is_empty());
        assert!(app.window.is_none());
    }

    /// REQ: FR-TERM-014/015/016 — keybinding actions switch tabs and focus
    /// directional panes; disabled shortcuts pass through only to PTYs.
    #[test]
    fn keybinding_actions_tabs_and_focus() {
        let mut app = test_app();
        let window = app.window.unwrap();
        let pane2 = failed_pane(2, &app.config, Locale::En);
        app.panes.insert(2, pane2);
        app.workspace.add_tab(2);
        assert_eq!(app.workspace.active_tab, 1);
        // next_tab = Ctrl+Page_Down returns to tab 0.
        let _ = app.update(Message::KeyPressed {
            window,
            key: Key::Named(Named::PageDown),
            location: Location::Standard,
            modifiers: Modifiers::CTRL,
            text: None,
        });
        assert_eq!(app.workspace.active_tab, 0);
        let _ = app.update(Message::KeyPressed {
            window,
            key: Key::Named(Named::PageUp),
            location: Location::Standard,
            modifiers: Modifiers::CTRL,
            text: None,
        });
        assert_eq!(app.workspace.active_tab, 1);

        // Split tab 1 with pane 3 shown in workspace and focus left.
        let pane3 = failed_pane(3, &app.config, Locale::En);
        app.panes.insert(3, pane3);
        assert!(app.workspace.split_active(SplitDirection::Vertical, 3));
        app.reflow_all_panes();
        assert_eq!(app.workspace.active_pane(), 3);
        let _ = app.update(Message::KeyPressed {
            window,
            key: Key::Named(Named::ArrowLeft),
            location: Location::Standard,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
            text: None,
        });
        assert_eq!(app.workspace.active_pane(), 2);

        // Toggle zoom consumes the shortcut and changes layout.
        let _ = app.update(Message::KeyPressed {
            window,
            key: Key::Character("Z".into()),
            location: Location::Standard,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
            text: Some("Z".to_owned()),
        });
        assert!(app.workspace.active().zoomed);
        let _ = app.update(Message::KeyPressed {
            window,
            key: Key::Character("Z".into()),
            location: Location::Standard,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
            text: Some("Z".to_owned()),
        });
        assert!(!app.workspace.active().zoomed);
    }

    /// REQ: FR-TERM-007/009 — fixed Shift+PageUp/Down scrollback shortcuts and
    /// pane failures never panic; window focus/blink messages are safe.
    #[test]
    fn scroll_shortcuts_and_focus_messages() {
        let mut app = test_app();
        let window = app.window.unwrap();
        let _ = app.update(Message::KeyPressed {
            window,
            key: Key::Named(Named::PageUp),
            location: Location::Standard,
            modifiers: Modifiers::SHIFT,
            text: None,
        });
        let _ = app.update(Message::ModifiersChanged(Modifiers::SHIFT));
        assert!(app.modifiers.shift());
        let _ = app.update(Message::WindowFocusChanged {
            window,
            focused: false,
        });
        assert!(!app.focused);
        let _ = app.update(Message::WindowFocusChanged {
            window,
            focused: true,
        });
        assert!(app.focused);
        let _ = app.update(Message::BlinkTick);
        let _ = app.update(Message::ClipboardPaste {
            pane: 1,
            text: Some("ignored on failed pane".to_owned()),
        });
        let _ = app.update(Message::DividerPressed { path: Vec::new() });
        let _ = app.update(Message::PointerMoved { x: 10.0, y: 10.0 });
        let _ = app.update(Message::PanePressed {
            pane: 1,
            col: 0,
            row: 0,
            button: Button::Left,
        });
        let _ = app.update(Message::PaneReleased {
            pane: Some(1),
            col: 0,
            row: 0,
            button: Button::Left,
        });
        let _ = app.update(Message::PaneWheel {
            pane: 1,
            col: 0,
            row: 0,
            delta_x: 0.0,
            delta_y: 1.0,
        });
    }

    /// REQ: FR-TERM-001/003 — child exit closes its pane and last tab exits;
    /// PTY color/size queries are answered on the UI thread.
    #[test]
    fn child_exit_closes_pane_and_query_color() {
        let mut app = test_app();
        let window = app.window.unwrap();
        let _ = app.update(Message::PaneEvent(PaneUiEvent {
            pane_id: 1,
            event: TermEvent::ChildExit(std::process::ExitStatus::from_raw(0)),
        }));
        assert!(app.workspace.tabs.is_empty());
        assert!(app.panes.is_empty());
        assert!(app.window.is_none());
        let _ = window;

        let app = test_app();
        assert_eq!(app.query_color(256), app.palette.foreground);
        assert_eq!(app.query_color(257), app.palette.background);
        assert_eq!(app.query_color(258), app.palette.cursor);
        assert_eq!(app.query_color(1), app.palette.ansi[1]);
    }

    /// REQ: FR-TERM-003/014/015 — closing through the compositor (Closed
    /// event) clears panes and exits; divider drag updates split ratios and
    /// resizes adjacent panes with clamped minimum widths.
    #[test]
    fn window_closed_and_divider_drag_resizing() {
        let mut app = test_app();
        let window = app.window.unwrap();
        let pane2 = failed_pane(2, &app.config, Locale::En);
        app.panes.insert(2, pane2);
        assert!(app.workspace.split_active(SplitDirection::Vertical, 2));
        app.reflow_all_panes();
        let layout = app.active_layouts();
        let pane1_before = layout.iter().find(|l| l.pane == 1).unwrap().rect.width;
        let pane2_before = layout.iter().find(|l| l.pane == 2).unwrap().rect.width;
        assert_eq!(pane1_before, pane2_before);

        let _ = app.update(Message::DividerPressed { path: Vec::new() });
        assert!(app.divider_drag.is_some());
        let target_ratio = 0.7;
        let x = app.grid_cols as f32 * app.metrics.width * target_ratio;
        let _ = app.update(Message::PointerMoved { x, y: 10.0 });
        let layout = app.active_layouts();
        let pane1_after = layout.iter().find(|l| l.pane == 1).unwrap().rect.width;
        let pane2_after = layout.iter().find(|l| l.pane == 2).unwrap().rect.width;
        assert!(pane1_after > pane1_before);
        assert!(pane2_after < pane2_before);
        assert!(pane2_after >= 2);
        assert_eq!(pane1_after + pane2_after, app.grid_cols);
        assert_eq!(app.panes[&1].cols, pane1_after);
        assert_eq!(app.panes[&2].cols, pane2_after);
        let _ = app.update(Message::PaneReleased {
            pane: Some(1),
            col: 0,
            row: 0,
            button: Button::Left,
        });
        assert!(app.divider_drag.is_none());

        // Simulate the compositor's Closed broadcast even with a live-looking
        // window state; all panes are dropped and the window is cleared.
        let _ = app.update(Message::WindowClosed(window));
        assert!(app.window.is_none());
        assert!(app.panes.is_empty());
        assert!(app.workspace.tabs.is_empty());
    }

    /// REQ: FR-TERM-005/008 — left-drag selection, double-click word
    /// selection, and triple-click line selection on real terminal output.
    #[test]
    fn selection_drag_double_and_triple_click() {
        use crate::pane::wait_for_screen_text;
        let config = TerminalConfig::default();
        let strings = TerminalStrings::for_locale(Locale::En);
        let tokens = FoxyTheme::default();
        let iced_theme = style::iced_theme(&tokens);
        let palette = TerminalPalette::from_theme(&tokens, &config.colors);
        let metrics = CellMetrics::from_font_size(config.font.size);
        let family = font_family_from_name(&config.font.family);
        let tab_height = tab_bar_height(&tokens);
        let (tx, _rx) = unbounded();
        let pane = Pane::spawn(
            5,
            PaneCommand::Command {
                program: "/bin/sh".to_owned(),
                args: vec![
                    "-c".to_owned(),
                    "printf 'hello world\n'; sleep 10".to_owned(),
                ],
            },
            strings,
            &config,
            80,
            24,
            metrics.width.round() as u16,
            metrics.height.round() as u16,
            tx.clone(),
        );
        assert!(wait_for_screen_text(
            &pane,
            "hello world",
            Duration::from_secs(5)
        ));
        let (_blink_tx, blink_rx) = unbounded();
        let mut panes = BTreeMap::new();
        panes.insert(5, pane);
        let mut app = TerminalApp {
            window: Some(window::Id::unique()),
            tokens,
            iced_theme,
            strings,
            config,
            palette,
            metrics,
            font_family: family,
            workspace: Workspace::new(5),
            panes,
            grid_cols: INITIAL_COLUMNS,
            grid_rows: INITIAL_ROWS,
            window_size: Size::new(576.0, 390.0),
            tab_bar_height: tab_height,
            focused: true,
            ime_preedit: None,
            blink_visible: true,
            modifiers: Modifiers::NONE,
            next_pane_id: 6,
            pane_event_tx: tx,
            pane_event_slot: ChannelSlot::new(_rx),
            blink_slot: ChannelSlot::new(blink_rx),
            selection_drag: None,
            divider_drag: None,
            mouse_report_down: None,
            mouse_report_position: None,
            last_click: None,
        };
        app.reflow_all_panes();

        // Left drag over cells 0..4 selects "hello".
        let _ = app.update(Message::PanePressed {
            pane: 5,
            col: 0,
            row: 0,
            button: Button::Left,
        });
        assert!(app.selection_drag.is_some());
        let _ = app.update(Message::PointerMoved {
            x: 4.5 * app.metrics.width,
            y: 0.5 * app.metrics.height,
        });
        assert_eq!(app.panes[&5].selection_text().as_deref(), Some("hello"));
        let _ = app.update(Message::PaneReleased {
            pane: Some(5),
            col: 4,
            row: 0,
            button: Button::Left,
        });
        assert!(app.selection_drag.is_none());

        // Double-click selects the word (first click at the cell is a fresh
        // click, second activates word selection).
        for _ in 0..2 {
            let _ = app.update(Message::PanePressed {
                pane: 5,
                col: 2,
                row: 0,
                button: Button::Left,
            });
            let _ = app.update(Message::PaneReleased {
                pane: Some(5),
                col: 2,
                row: 0,
                button: Button::Left,
            });
        }
        assert_eq!(app.panes[&5].selection_text().as_deref(), Some("hello"));

        // Triple-click selects the line.
        let _ = app.update(Message::PanePressed {
            pane: 5,
            col: 2,
            row: 0,
            button: Button::Left,
        });
        let selection = app.panes[&5].selection_text().unwrap_or_default();
        assert!(
            selection.contains("hello world"),
            "line selection was {selection:?}"
        );

        // Cancel copy on no clipboard selection is a no-op task; Ctrl+Shift+C
        // is consumed rather than sent to the PTY.
        let window = app.window.unwrap();
        let _ = app.update(Message::KeyPressed {
            window,
            key: Key::Character("C".into()),
            location: Location::Standard,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
            text: Some("C".to_owned()),
        });
    }

    /// REQ: FR-TERM-017 — IME preedit state, commit clearing, focus/close
    /// cleanup, window filtering, and cursor rectangle geometry below the tab
    /// bar and pane layout.
    #[test]
    fn ime_preedit_state_and_cursor_rect() {
        let metrics = CellMetrics::from_font_size(12.0);
        let rect = ime_cursor_rect_for(
            metrics,
            34.0,
            GridRect {
                x: 2,
                y: 1,
                width: 40,
                height: 20,
            },
            3,
            4,
        );
        assert_eq!(rect.x, 5.0 * metrics.width);
        assert_eq!(rect.y, 34.0 + 5.0 * metrics.height);
        assert_eq!(rect.width, metrics.width);
        assert_eq!(rect.height, metrics.height);

        let mut app = test_app();
        let window = app.window.unwrap();
        assert!(matches!(app.ime_input_method(), InputMethod::Disabled));
        let _ = app.update(Message::ImeOpened { window });
        assert!(app.ime_preedit.is_none());
        let _ = app.update(Message::ImePreedit {
            window,
            text: "にほ".to_owned(),
            selection: Some(0..3),
        });
        assert_eq!(
            app.ime_preedit
                .as_ref()
                .map(|preedit| preedit.content.as_str()),
            Some("にほ")
        );
        assert!(
            app.ime_preedit
                .as_ref()
                .is_some_and(|p| p.selection == Some(0..3))
        );

        let _ = app.update(Message::ImePreedit {
            window,
            text: String::new(),
            selection: None,
        });
        assert!(app.ime_preedit.is_none());
        let _ = app.update(Message::ImePreedit {
            window,
            text: "あ".to_owned(),
            selection: None,
        });
        let _ = app.update(Message::ImeCommit {
            window,
            text: "日本".to_owned(),
        });
        assert!(app.ime_preedit.is_none());

        let _ = app.update(Message::ImePreedit {
            window,
            text: "い".to_owned(),
            selection: None,
        });
        let _ = app.update(Message::ImeClosed { window });
        assert!(app.ime_preedit.is_none());

        let _ = app.update(Message::ImePreedit {
            window,
            text: "う".to_owned(),
            selection: None,
        });
        let _ = app.update(Message::WindowFocusChanged {
            window,
            focused: false,
        });
        assert!(app.ime_preedit.is_none());
        assert!(!app.focused);
        let _ = app.update(Message::WindowFocusChanged {
            window,
            focused: true,
        });

        let other_window = window::Id::unique();
        let _ = app.update(Message::ImePreedit {
            window: other_window,
            text: "え".to_owned(),
            selection: None,
        });
        assert!(app.ime_preedit.is_none());
    }
}
