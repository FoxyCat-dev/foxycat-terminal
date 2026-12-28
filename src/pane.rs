//! Pane PTY/event-loop ownership built on `alacritty_terminal`
//! (`SPEC-TERM-001` FR-TERM-002/003/010/012/013).

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::CStr;
use std::sync::Arc;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config as TermConfig, Osc52, Term, TermMode};
use alacritty_terminal::tty::{Options as TtyOptions, Shell, new as new_pty};
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
use foxycat_ui::iced::futures::channel::mpsc::UnboundedSender;
use tracing::warn;

use crate::config::TerminalConfig;
use crate::locale::TerminalStrings;
use crate::model::PaneId;

pub const TERMINAL_TERM: &str = "xterm-256color";
pub const TERMINAL_COLORTERM: &str = "truecolor";
pub const MAX_TITLE_CHARS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Debug, Clone)]
pub struct PaneUiEvent {
    pub pane_id: PaneId,
    pub event: Event,
}

#[derive(Clone)]
pub struct PaneEventListener {
    pane_id: PaneId,
    sender: UnboundedSender<PaneUiEvent>,
}

impl EventListener for PaneEventListener {
    fn send_event(&self, event: Event) {
        let _ = self.sender.unbounded_send(PaneUiEvent {
            pane_id: self.pane_id,
            event,
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneCommand {
    LoginShell,
    Command { program: String, args: Vec<String> },
}

impl PaneCommand {
    pub fn title_fallback(&self, shell: Option<&str>) -> String {
        let program = match self {
            Self::LoginShell => shell.unwrap_or("foxycat-terminal"),
            Self::Command { program, .. } => program.as_str(),
        };
        program
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("foxycat-terminal")
            .to_owned()
    }
}

struct PaneProcess {
    term: Arc<FairMutex<Term<PaneEventListener>>>,
    sender: EventLoopSender,
    child_pid: i32,
    child_exited: bool,
}

impl Drop for PaneProcess {
    fn drop(&mut self) {
        if !self.child_exited && self.child_pid > 1 {
            // SAFETY: libc::kill takes integer pid/signal arguments. The child
            // called setsid() in the PTY pre-exec, so -pid is its process group.
            unsafe {
                libc::kill(-self.child_pid, libc::SIGHUP);
            }
        }
        let _ = self.sender.send(Msg::Shutdown);
    }
}

pub struct Pane {
    pub id: PaneId,
    pub default_title: String,
    pub title: String,
    pub error: Option<String>,
    pub cols: usize,
    pub rows: usize,
    process: Option<PaneProcess>,
}

/// Chooses the login shell in FR-TERM-002 fallback order from already
/// resolved NSS and environment values.
pub fn choose_login_shell(passwd_shell: Option<&str>, env_shell: Option<&str>) -> String {
    let passwd = passwd_shell
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let env = env_shell.map(str::trim).filter(|value| !value.is_empty());
    passwd.or(env).unwrap_or("/bin/sh").to_owned()
}

pub fn shell_is_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Resolves the first available executable login shell in FR-TERM-002 order
/// (NSS, `$SHELL`, `/bin/sh`).
pub fn resolve_executable_login_shell(
    passwd_shell: Option<&str>,
    env_shell: Option<&str>,
    is_executable: impl Fn(&str) -> bool,
) -> Result<String, String> {
    let candidates = [passwd_shell, env_shell, Some("/bin/sh")];
    candidates
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .find(|candidate| is_executable(candidate))
        .map(str::to_owned)
        .ok_or_else(|| "no executable login shell is available".to_owned())
}

fn nss_login_shell() -> Option<String> {
    // SAFETY: getpwuid_r writes into valid passwd/buffer pointers and is
    // reentrant; strings are copied before returning.
    unsafe {
        let uid = libc::geteuid();
        let mut buffer_len = libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX);
        if buffer_len < 1024 {
            buffer_len = 16_384;
        }
        let mut buffer = vec![0u8; buffer_len as usize];
        let mut passwd: libc::passwd = std::mem::zeroed();
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let status = libc::getpwuid_r(
            uid,
            &mut passwd,
            buffer.as_mut_ptr() as *mut libc::c_char,
            buffer.len(),
            &mut result,
        );
        if status == 0 && !result.is_null() && !passwd.pw_shell.is_null() {
            let shell = CStr::from_ptr(passwd.pw_shell)
                .to_string_lossy()
                .into_owned();
            if !shell.trim().is_empty() {
                return Some(shell);
            }
        }
    }
    None
}

pub fn login_argv0(shell: &str) -> String {
    let basename = shell
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(shell);
    format!("-{basename}")
}

pub fn login_helper_args(shell: &str) -> Vec<String> {
    vec![
        "--internal-login-exec".to_owned(),
        shell.to_owned(),
        login_argv0(shell),
    ]
}

/// Sanitizes an OSC title: strips control characters, bounds to 256 Unicode
/// scalar values, and returns `None` when nothing remains (reset to default).
pub fn sanitize_title(title: &str) -> Option<String> {
    let cleaned: String = title
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_TITLE_CHARS)
        .collect();
    if cleaned.trim().is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn cursor_style(config: &TerminalConfig) -> CursorStyle {
    let shape = match config.cursor.style.as_str() {
        "beam" => CursorShape::Beam,
        "underline" => CursorShape::Underline,
        _ => CursorShape::Block,
    };
    CursorStyle {
        shape,
        blinking: config.cursor.blink,
    }
}

impl Pane {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        id: PaneId,
        command: PaneCommand,
        strings: TerminalStrings,
        config: &TerminalConfig,
        cols: usize,
        rows: usize,
        cell_width: u16,
        cell_height: u16,
        sender: UnboundedSender<PaneUiEvent>,
    ) -> Self {
        let cols = cols.max(2);
        let rows = rows.max(1);
        let listener = PaneEventListener {
            pane_id: id,
            sender: sender.clone(),
        };
        let term_config = TermConfig {
            scrolling_history: config.scrollback.lines,
            default_cursor_style: cursor_style(config),
            osc52: Osc52::Disabled,
            ..TermConfig::default()
        };
        let event_listener = listener.clone();
        let term = Arc::new(FairMutex::new(Term::new(
            term_config,
            &GridSize { cols, rows },
            listener,
        )));

        let (shell, shell_path, error_prefix) = match &command {
            PaneCommand::LoginShell => {
                let resolved = resolve_executable_login_shell(
                    nss_login_shell().as_deref(),
                    std::env::var("SHELL").ok().as_deref(),
                    shell_is_executable,
                );
                match resolved {
                    Ok(shell_path) => {
                        let executable = std::env::current_exe().ok();
                        let shell_spec = executable
                            .map(|exe| {
                                Shell::new(
                                    exe.to_string_lossy().into_owned(),
                                    login_helper_args(&shell_path),
                                )
                            })
                            .unwrap_or_else(|| {
                                Shell::new(shell_path.clone(), vec![login_argv0(&shell_path)])
                            });
                        (shell_spec, Some(shell_path), strings.shell_failed)
                    }
                    Err(error) => {
                        return Self::failed(
                            id,
                            command.title_fallback(None),
                            format!("{}: {error}", strings.shell_failed),
                            cols,
                            rows,
                        );
                    }
                }
            }
            PaneCommand::Command { program, args } => {
                let shell_spec = Shell::new(program.clone(), args.clone());
                (shell_spec, None, strings.command_failed)
            }
        };
        let default_title = command.title_fallback(shell_path.as_deref());
        let mut env = HashMap::new();
        env.insert("TERM".to_owned(), TERMINAL_TERM.to_owned());
        env.insert("COLORTERM".to_owned(), TERMINAL_COLORTERM.to_owned());
        let tty_options = TtyOptions {
            shell: Some(shell),
            working_directory: None,
            drain_on_exit: false,
            env,
        };
        let window_size = WindowSize {
            num_lines: rows.min(u16::MAX as usize) as u16,
            num_cols: cols.min(u16::MAX as usize) as u16,
            cell_width,
            cell_height,
        };
        let pty = match new_pty(&tty_options, window_size, id) {
            Ok(pty) => pty,
            Err(error) => {
                return Self::failed(
                    id,
                    default_title,
                    format!("{error_prefix}: {error}"),
                    cols,
                    rows,
                );
            }
        };
        let child_pid = i32::try_from(pty.child().id()).unwrap_or(0);
        let event_loop = match EventLoop::new(term.clone(), event_listener, pty, false, false) {
            Ok(event_loop) => event_loop,
            Err(error) => {
                return Self::failed(
                    id,
                    default_title,
                    format!("{}: {error}", strings.spawn_failed),
                    cols,
                    rows,
                );
            }
        };
        let event_sender = event_loop.channel();
        let _thread = event_loop.spawn();
        Self {
            id,
            title: default_title.clone(),
            default_title,
            error: None,
            cols,
            rows,
            process: Some(PaneProcess {
                term,
                sender: event_sender,
                child_pid,
                child_exited: false,
            }),
        }
    }

    fn failed(id: PaneId, default_title: String, error: String, cols: usize, rows: usize) -> Self {
        warn!(%error, "terminal pane failed to start");
        Self {
            id,
            title: default_title.clone(),
            default_title,
            error: Some(error),
            cols,
            rows,
            process: None,
        }
    }

    pub fn has_process(&self) -> bool {
        self.process.is_some()
    }

    pub fn with_term<R>(&self, f: impl FnOnce(&mut Term<PaneEventListener>) -> R) -> Option<R> {
        self.process.as_ref().map(|process| {
            let mut term = process.term.lock();
            f(&mut term)
        })
    }

    pub fn write_bytes(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(process) = &self.process
            && let Err(error) = process.sender.send(Msg::Input(Cow::Owned(bytes)))
        {
            warn!(%error, pane = self.id, "failed to write terminal input");
        }
    }

    pub fn write_text(&self, text: &str) {
        self.write_bytes(text.as_bytes().to_vec());
    }

    pub fn resize(&mut self, cols: usize, rows: usize, cell_width: u16, cell_height: u16) {
        let cols = cols.max(2);
        let rows = rows.max(1);
        if self.cols == cols && self.rows == rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        if let Some(process) = &self.process {
            process.term.lock().resize(GridSize { cols, rows });
            let _ = process.sender.send(Msg::Resize(WindowSize {
                num_lines: rows.min(u16::MAX as usize) as u16,
                num_cols: cols.min(u16::MAX as usize) as u16,
                cell_width,
                cell_height,
            }));
        }
    }

    pub fn mode(&self) -> TermMode {
        self.with_term(|term| *term.mode())
            .unwrap_or(TermMode::empty())
    }

    pub fn selection_text(&self) -> Option<String> {
        self.with_term(|term| term.selection_to_string()).flatten()
    }

    pub fn scroll_display(&self, scroll: alacritty_terminal::grid::Scroll) {
        if let Some(process) = &self.process {
            process.term.lock().scroll_display(scroll);
        }
    }

    pub fn set_focused(&self, focused: bool) {
        if let Some(process) = &self.process {
            process.term.lock().is_focused = focused;
        }
    }

    pub fn mark_child_exited(&mut self) {
        if let Some(process) = &mut self.process {
            process.child_exited = true;
        }
    }

    pub fn drop_process(&mut self) {
        self.process = None;
    }
}

/// Executes the internal login-shell helper: replaces this process with the
/// target shell via `execv` with `argv[0]` set to `-<basename>`.
pub fn exec_login_shell(shell: &str, argv0: &str) -> std::io::Error {
    use std::ffi::CString;
    let program = match CString::new(shell) {
        Ok(value) => value,
        Err(error) => return std::io::Error::new(std::io::ErrorKind::InvalidInput, error),
    };
    let argv0 = match CString::new(argv0) {
        Ok(value) => value,
        Err(error) => return std::io::Error::new(std::io::ErrorKind::InvalidInput, error),
    };
    let arguments = [argv0.as_ptr(), std::ptr::null()];
    // SAFETY: execv receives valid NUL-terminated C strings; on success the
    // process image is replaced and this code never returns.
    unsafe {
        libc::execv(program.as_ptr(), arguments.as_ptr());
    }
    std::io::Error::last_os_error()
}

/// Waits briefly for a PTY pane to produce expected text (used in tests).
pub fn wait_for_screen_text(pane: &Pane, needle: &str, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if let Some(found) = pane.with_term(|term| grid_text(term).contains(needle))
            && found
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

pub fn grid_text(term: &Term<PaneEventListener>) -> String {
    let rows = term.screen_lines();
    let cols = term.columns();
    let offset = term.grid().display_offset() as i32;
    let mut text = String::new();
    for row in 0..rows {
        let line = alacritty_terminal::index::Line(row as i32 - offset);
        let grid_row = &term.grid()[line];
        for col in 0..cols {
            let cell = &grid_row[alacritty_terminal::index::Column(col)];
            if !cell.flags.intersects(
                alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER
                    | alacritty_terminal::term::cell::Flags::LEADING_WIDE_CHAR_SPACER,
            ) {
                text.push(cell.c);
                if let Some(zerowidth) = cell.zerowidth() {
                    for ch in zerowidth {
                        text.push(*ch);
                    }
                }
            }
        }
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxycat_ui::iced::futures::channel::mpsc::unbounded;
    use std::fs;

    /// REQ: FR-TERM-002 — login shell fallback order NSS > $SHELL > /bin/sh and
    /// executable filtering, plus login argv0 `-<basename>`.
    #[test]
    fn login_shell_resolution_and_argv0() {
        assert_eq!(
            choose_login_shell(Some("/bin/zsh"), Some("/bin/fish")),
            "/bin/zsh"
        );
        assert_eq!(choose_login_shell(Some(""), Some("/bin/fish")), "/bin/fish");
        assert_eq!(choose_login_shell(None, None), "/bin/sh");
        assert_eq!(login_argv0("/bin/bash"), "-bash");
        assert_eq!(login_argv0("bash"), "-bash");
        assert_eq!(
            login_helper_args("/bin/zsh"),
            vec![
                "--internal-login-exec".to_owned(),
                "/bin/zsh".to_owned(),
                "-zsh".to_owned()
            ]
        );
        assert_eq!(
            resolve_executable_login_shell(Some("/missing/zsh"), Some("/bin/fish"), |path| path
                == "/bin/fish"
                || path == "/bin/sh")
            .unwrap(),
            "/bin/fish"
        );
        assert_eq!(
            resolve_executable_login_shell(Some("/missing"), Some("/also-missing"), |_| false)
                .unwrap_err(),
            "no executable login shell is available"
        );
        assert!(shell_is_executable("/bin/sh"));
    }

    /// REQ: FR-TERM-010/013 — OSC title sanitization strips control chars,
    /// bounds to 256 scalars, and clears to default on empty content.
    #[test]
    fn title_sanitization() {
        assert_eq!(
            sanitize_title("hello\x07world"),
            Some("helloworld".to_owned())
        );
        assert_eq!(sanitize_title("  \x1b  "), None);
        assert_eq!(sanitize_title(""), None);
        let long = "a".repeat(300);
        let sanitized = sanitize_title(&long).unwrap();
        assert_eq!(sanitized.chars().count(), MAX_TITLE_CHARS);
        assert_eq!(
            sanitize_title("日本語タイトル"),
            Some("日本語タイトル".to_owned())
        );
    }

    /// REQ: FR-TERM-002/012 — missing `-e` commands report a localized error
    /// and do not panic.
    #[test]
    fn missing_command_reports_localized_error() {
        let (tx, _rx) = unbounded();
        let config = TerminalConfig::default();
        let pane = Pane::spawn(
            1,
            PaneCommand::Command {
                program: "/nonexistent/foxycat-terminal-command".to_owned(),
                args: vec!["arg1".to_owned()],
            },
            TerminalStrings::for_locale(crate::locale::Locale::En),
            &config,
            80,
            24,
            8,
            15,
            tx,
        );
        assert!(!pane.has_process());
        let error = pane.error.expect("error message");
        assert!(error.contains("Could not start command"), "{error}");
        assert!(error.contains("foxycat-terminal-command"), "{error}");

        let (tx, _rx) = unbounded();
        let ja = Pane::spawn(
            2,
            PaneCommand::Command {
                program: "/nonexistent/foxycat-terminal-command".to_owned(),
                args: Vec::new(),
            },
            TerminalStrings::for_locale(crate::locale::Locale::Ja),
            &config,
            80,
            24,
            8,
            15,
            tx,
        );
        assert!(ja.error.unwrap().contains("コマンドを起動できませんでした"));
    }

    /// REQ: FR-TERM-002/013 — `-e` executes argv directly without a shell or
    /// interpolation of arguments containing shell metacharacters.
    #[test]
    fn direct_command_does_not_run_shell() {
        let (tx, _rx) = unbounded();
        let config = TerminalConfig::default();
        let pane = Pane::spawn(
            7,
            PaneCommand::Command {
                program: "/bin/sh".to_owned(),
                args: vec![
                    "-c".to_owned(),
                    "printf '%s\\n' \"$1\"; sleep 2".to_owned(),
                    "sh".to_owned(),
                    "$(echo injected); literal".to_owned(),
                ],
            },
            TerminalStrings::for_locale(crate::locale::Locale::En),
            &config,
            80,
            24,
            8,
            15,
            tx,
        );
        assert!(pane.has_process(), "pane failed: {:?}", pane.error);
        assert!(wait_for_screen_text(
            &pane,
            "$(echo injected); literal",
            Duration::from_secs(3)
        ));
        let text = pane.with_term(|term| grid_text(term)).unwrap_or_default();
        assert!(
            !text.contains("injected; literal\n\n"),
            "shell interpolation unexpectedly occurred: {text:?}"
        );
    }

    /// REQ: FR-TERM-002/003/004/007/010 — a real PTY runs `-e` argv directly,
    /// adds TERM/COLORTERM, parses UTF-8/OSC title, accepts input, resizes,
    /// reaps/exits, and reports SIGHUP on close.
    #[test]
    fn pty_command_output_input_resize_title_and_exit() {
        let (tx, mut rx) = unbounded();
        let config = TerminalConfig::default();
        let script =
            "printf 'hello 日本語\\n'; printf '\\033]0;OSC-title\\007'; read line; printf 'echo:%s\\n' \"$line\"; printf '%s' \"$TERM/$COLORTERM\"; sleep 5"
                .to_owned();
        let mut pane = Pane::spawn(
            3,
            PaneCommand::Command {
                program: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned(), script],
            },
            TerminalStrings::for_locale(crate::locale::Locale::En),
            &config,
            80,
            24,
            8,
            15,
            tx.clone(),
        );
        assert!(pane.has_process(), "pane failed: {:?}", pane.error);
        assert!(wait_for_screen_text(
            &pane,
            "hello 日本語",
            Duration::from_secs(5)
        ));
        // Input reaches the PTY.
        pane.write_text("typed\r");
        assert!(wait_for_screen_text(
            &pane,
            "echo:typed",
            Duration::from_secs(3)
        ));
        assert!(wait_for_screen_text(
            &pane,
            &format!("{TERMINAL_TERM}/{TERMINAL_COLORTERM}"),
            Duration::from_secs(3)
        ));

        // Resize updates the grid dimensions.
        pane.resize(100, 30, 8, 15);
        assert_eq!(pane.cols, 100);
        assert_eq!(pane.rows, 30);
        assert_eq!(
            pane.with_term(|term| (term.columns(), term.screen_lines())),
            Some((100, 30))
        );

        // OSC title event reaches the UI listener.
        let mut saw_title = false;
        while let Ok(event) = rx.try_recv() {
            if let Event::Title(title) = event.event {
                saw_title = title == "OSC-title";
            }
        }
        assert!(saw_title, "expected OSC title event");

        // Closing the pane with SIGHUP causes the child event loop to exit.
        let pid = pane.process.as_ref().unwrap().child_pid;
        drop(pane);
        // Group may already be gone; kill should not panic and the event loop
        // shutdown path must not leave this test hanging.
        assert!(pid > 1);

        let marker = tempfile::NamedTempFile::new().unwrap();
        let marker_path = marker.path().to_path_buf();
        let script = format!(
            "trap 'echo got > \"{}\"; exit 0' HUP; echo ready; while :; do sleep 0.05; done",
            marker_path.display()
        );
        let (tx2, _rx2) = unbounded();
        let pane2 = Pane::spawn(
            4,
            PaneCommand::Command {
                program: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned(), script],
            },
            TerminalStrings::for_locale(crate::locale::Locale::En),
            &config,
            80,
            24,
            8,
            15,
            tx2,
        );
        assert!(wait_for_screen_text(
            &pane2,
            "ready",
            Duration::from_secs(3)
        ));
        drop(pane2);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if fs::read_to_string(&marker_path)
                .map(|text| text.contains("got"))
                .unwrap_or(false)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            fs::read_to_string(&marker_path)
                .map(|text| text.contains("got"))
                .unwrap_or(false),
            "child process group did not receive SIGHUP"
        );
    }
}
