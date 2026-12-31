# foxycat-terminal

FoxyCat's first-party terminal emulator implementing `SPEC-TERM-001`, built with iced via `foxycat-ui`, FoxyCat theme tokens/icons, and `alacritty_terminal` 0.26 for PTY/ANSI/grid/scrollback state (no Qt/GTK).

## Current status

Current milestone: **v1 terminal (`FR-TERM-001..017`, `NFR-TERM-001/002`)**.

Implemented:

- **Window and core (`FR-TERM-001/004`):** normal xdg-shell toplevel with `app_id = "foxycat-terminal"`, server-side decorations negotiated through xdg-decoration, bundled terminal/close icons and theme tokens. `alacritty_terminal` provides UTF-8/wide/combining parsing, 16/256/24-bit SGR colors, attributes, cursor movement, scroll regions, alternate screen, DEC modes, OSC titles/color queries, and device status/mode replies.
- **Process launch and lifecycle (`FR-TERM-002/003`):** default login shell resolves NSS `passwd` shell, then `$SHELL`, then `/bin/sh`, running with `argv[0] = -<basename>` via an internal `execv` helper; `-e <command> [args...]` executes argv directly with no shell interpolation. Children inherit the environment plus `TERM=xterm-256color`, `COLORTERM=truecolor`, work in the inherited cwd, own a PTY with initial 80×24 grid, receive `TIOCSWINSZ`/SIGWINCH on window/pane/zoom/divider resizes, get SIGHUP on their process group when panes/tabs/windows close, and are reaped by the PTY event loop.
- **Rendering and default appearance (`FR-TERM-005/006/009/010/015`):** CPU software row-tile renderer (tiny-skia/softbuffer path) rasterizing terminal panes into cached RGBA row images instead of emitting thousands of iced canvas text primitives per frame, with monospace cell alignment, style-grouped text runs including spaces, wide/combining handling, font/codepoint fallback through cosmic-text, cached shaped runs and glyph atlases, bold/italic/underline/double-underline/underline-color/strikethrough/reverse/hidden/dim presentation, selection highlighting, block/beam/underline/hollow cursor shapes and optional blinking, focus accent border on multi-pane tabs, 10,000-line scrollback (configurable, 0 disables; alternate screen excluded), and a subtle scrollbar/position indicator while scrolled back. Row tiles are cached by visual content so unchanged rows (cursor/spinner updates elsewhere) reuse converted images and idle CPU stays near zero; closing the last pane/window exits cleanly without an empty-workspace panic. Default colors derive from `foxycat-theme` tokens (dark base, orange primary/blue secondary) with ≥4.5:1 foreground/background contrast; `[colors]` overrides `#RRGGBB` foreground/background/cursor. Default font family is the theme mono token (`Noto Sans Mono`) at 12 logical px.
- **Input, selection, clipboard, and mouse (`FR-TERM-007/008/013/017`):** keyboard encoding covers UTF-8 characters, committed IME text, Ctrl/Alt/Shift combinations, Alt-as-escape (`alt_sends_escape`), Enter/Backspace/Tab/BackTab/Escape, arrows/Home/End/Insert/Delete/PageUp/PageDown with modifiers, F1–F12, DECCKM application cursor, keypad application mode, bracketed paste (mode 2004), focus in/out reporting (mode 1004), and mouse reporting (MOUSE_REPORT_CLICK/DRAG/MOTION, SGR 1006, UTF-8 1005, wheel up/down; Shift overrides app mouse reporting for local selection). Left-drag selects cells, double-click selects a word (semantic), triple-click selects a line; copy/paste use configurable shortcuts and iced Wayland clipboard with bracketed-paste wrapping and content-free failure logging; mouse wheel and Shift+PageUp/Down scroll scrollback, and keyboard input returns to the bottom. Titles from OSC 0/2 are stripped of control characters and bounded to 256 scalar values; OSC 52 is disabled.
- **IME/text input (`FR-TERM-017`):** the focused terminal canvas requests iced text input (`InputMethod::Enabled { purpose: Purpose::Terminal, cursor: active pane cursor rectangle in window coordinates below the tab bar }`) through a canvas wrapper; preedit composition updates are stored and rendered by the iced/`foxycat-ui` preedit overlay while composing and cleared without writing to the PTY; IME commit text is UTF-8 encoded to the active pane, and `Opened`/`Closed`/window unfocus clear preedit and disable sampling. Cursor geometry follows the focused tab, split layout, active pane, scrollback offset, and cursor position.
- **Tabs and split panes (`FR-TERM-014/015`):** in-client flat BreezeDark-style tab bar (borderless full-width surface, flat tab/close/new-tab controls, restrained secondary-blue tint on the active tab, no outlines) with per-tab title (ellipsis, horizontal scrolling), terminal icon, active highlight, per-tab close button centered on the same baseline as the bundled plus-icon new-tab button, and title ellipsis. Each tab owns an independent binary split tree (`split_right` side-by-side, `split_down` stacked), split ratio clamping to at least 2 columns × 1 row, click and directional focus, focused-pane accent border, divider drag resizing, pane zoom/unzoom resizing PTYs at each step, hidden-tab layout propagation on window resize, sibling-collapse pane closing, and last-tab/window exit with SIGHUP to all remaining children. New tabs/splits spawn the default login shell; `-e` applies only to the initial pane.
- **Launch errors and localization (`FR-TERM-010/012/015`):** missing `-e` commands or shell start failures show a clear localized en/ja error inside the window and keep it open until closed; window title follows the active tab's title. En/ja catalogs and locale precedence (`LC_ALL` > `LC_MESSAGES` > `LANG`, English fallback) follow `SPEC-DM-001` FR-DM-018.
- **Configuration and keybindings (`FR-TERM-011/016`):** `terminal.toml` loads through `foxycat-config` from `/etc/foxycat/terminal.toml` then `$XDG_CONFIG_HOME/foxycat/terminal.toml` with `[font] family/size`, `[scrollback] lines`, `[cursor] style/blink`, `[input] alt_sends_escape`, `[colors] foreground/background/cursor`, and `[keybindings]` for all 13 actions (`new_tab`, `close_pane`, `next_tab`, `previous_tab`, `split_right`, `split_down`, `focus_pane_{left,right,up,down}`, `toggle_pane_zoom`, `copy`, `paste`). Missing keys use defaults, unknown keys warn, invalid ranges/enums/colors/chords/duplicate chords produce diagnostics and fall back to defaults with `SPEC-CFG-001`; empty chords disable actions; shortcut matching takes precedence over PTY input.
- **Dependencies/build (`NFR-TERM-001/002`, `FR-COMMON-024/025`):** `foxycat-config`, `foxycat-theme`, and `foxycat-ui` pinned to a `foxycat-common` git revision; `alacritty_terminal = "0.26"` (Apache-2.0), iced/iced_core MIT-compatible. Tab toggle buttons use `foxycat-ui::components::action_button` and compact close/new-tab controls use `components::icon_button_sized`; the terminal cell grid stays component-local. Default `tiny-skia` CPU renderer (`--features gpu` enables wgpu alongside tiny-skia; `--no-default-features --features gpu` builds GPU-only).

Not yet verified in this environment:

- Reference Hardware B startup/latency/high-volume responsiveness and idle PSS ≤80 MiB measurements, plus physical-seat manual UI checks (real IME composition, external app clipboard exchange) remain for hardware verification.

## Configuration

```toml
# /etc/foxycat/terminal.toml or ~/.config/foxycat/terminal.toml
[font]
family = "monospace"   # default: theme font_family_mono
size = 12.0            # 6.0 .. 48.0 logical px

[scrollback]
lines = 10000          # 0 .. 100000; 0 = disabled

[cursor]
style = "block"        # "block" | "beam" | "underline"
blink = false

[input]
alt_sends_escape = true

[colors]               # optional overrides; default from foxycat-theme
# foreground = "#e6e6e6"
# background = "#121212"
# cursor = "#ff8a00"

[keybindings]          # all 13 FR-TERM-016 actions; "" disables an action
new_tab = "Ctrl+Shift+T"
split_right = "Ctrl+Shift+D"
copy = "Ctrl+Shift+C"
```

Invalid configuration falls back to built-in defaults with diagnostics; unknown keys produce warnings.

## Build and run

Requires Rust (edition 2024), Wayland and xkbcommon development libraries, and D-Bus (`dbus-daemon` for tests), for example on Arch:

```sh
sudo pacman --needed -S pkgconf wayland libxkbcommon dbus
cargo build --release
cargo test
```

```sh
foxycat-terminal                         # login shell
foxycat-terminal -e htop                 # run command directly (argv, no shell)
foxycat-terminal -e /bin/sh -c 'echo hi' # arguments after -e are passed literally
foxycat-terminal --help
foxycat-terminal --version
```

`foxycat-shell` launches `foxycat-terminal -e <command...>` for `Terminal=true` desktop entries.

## Packaging

```sh
make test                      # fmt check, clippy, tests
make build                     # release binary
make install DESTDIR=...       # install /usr/bin/foxycat-terminal
make uninstall DESTDIR=...
```

`PREFIX`, `BINDIR`, and `CARGO` can be overridden.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo check --no-default-features --features tiny-skia --all-targets
cargo check --no-default-features --features gpu --all-targets
```

Tests cover config defaults/system-user merge/overrides/validation/unknown keys/ranges/colors/keybinding chord and duplicate diagnostics, locale precedence/catalog completeness, default palette theme derivation/contrast/overrides/cell color/dim/inverse/dynamic OSC overrides, keyboard/IME/Alt/Ctrl/Shift/app-cursor/keypad/F1-F12/BackTab encoding, IME preedit state/clear transitions and cursor-rectangle geometry, paste bracket markers, focus reporting, mouse SGR/UTF-8/classic/motion/wheel encoding, keybinding matching/disabled chords, login shell fallback/argv0/helper args, OSC title sanitization/truncation/reset, missing-command localized errors, real PTY `-e` direct-argv/no-shell output/UTF-8/OSC-title/input/resize/child-exit/SIGHUP process-group behavior, pure workspace split right/down layout/min-size ratio clamping/directional focus/tabs/zoom/close lifecycle, and terminal app event transitions (titles, pane events, resize/reflow, keybinding tab/pane focus/zoom actions, divider drag resizing, scroll/focus/clipboard/mouse safety, selection drag/double/triple-click, window Closed cleanup, child exit, color queries), CLI argument parsing/process help/version/error codes, and dependency/packaging audit + Makefile install binary plan.

Default, tiny-skia-only, and wgpu-only feature builds pass `cargo check --all-targets`.

Nested compositor verification (private runtime/bus, no host session/system config changes):

- Started `foxycat-wm --winit` with the release `foxycat-terminal` binary inside a private `XDG_RUNTIME_DIR`, D-Bus, and `XDG_CONFIG_HOME`/`XDG_DATA_HOME`: the terminal created a normal xdg-shell toplevel with `app_id = "foxycat-terminal"` and negotiated server-side decorations. With `-e /bin/sh -c ...` it rendered the in-client tab bar (bundled terminal icon, active title tab, close button, `+` new-tab button), ANSI red and 24-bit blue text, Japanese/emoji output, and a block cursor; OSC 0/2 title updates propagated to both the tab label and the WM window title (`Terminal Demo`). Default (no `-e`) launch resolved the user's NSS login shell (fish), executed it through the login `argv[0] = -fish` helper, and rendered its welcome/prompt; `-e /nonexistent/foxycat-terminal-command` kept the window open with a centered localized Japanese error message. No host session or system configuration was touched.
- IME integration (`FR-TERM-017`): with the compositor text-input/input-method support (`FR-WM-026`) and a mock input-method client under nested winit, the focused terminal enabled text input, showed the composing preedit `にほ` in the iced preedit overlay at the cursor, committed `日本` as UTF-8 into the PTY (verified via a `stty -icanon` reader), created the input-method popup above the terminal, and cleared/ignored preedit on close/focus transitions (unit tests).

## License

MIT — see [LICENSE](LICENSE). `alacritty_terminal` is Apache-2.0 (permitted by ADR-0006).
