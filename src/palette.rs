//! Terminal color palette derived from FoxyCat theme tokens and config
//! overrides (`SPEC-TERM-001` FR-TERM-005/006/011).

use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use foxycat_ui::theme::{Color as TokenColor, Theme as FoxyTheme};

use crate::config::{ColorsConfig, parse_hex_rgb};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalPalette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection_background: Rgb,
    pub ansi: [Rgb; 16],
}

fn rgb_from_token(color: TokenColor) -> Rgb {
    Rgb {
        r: color.r,
        g: color.g,
        b: color.b,
    }
}

pub fn mix_rgb(a: Rgb, b: Rgb, amount: f32) -> Rgb {
    let t = amount.clamp(0.0, 1.0);
    let channel = |a: u8, b: u8| {
        (f32::from(a) * (1.0 - t) + f32::from(b) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Rgb {
        r: channel(a.r, b.r),
        g: channel(a.g, b.g),
        b: channel(a.b, b.b),
    }
}

fn lighten(color: Rgb, amount: f32) -> Rgb {
    mix_rgb(
        color,
        Rgb {
            r: 255,
            g: 255,
            b: 255,
        },
        amount,
    )
}

fn parse_override(value: Option<&str>, fallback: Rgb) -> Rgb {
    value
        .and_then(|text| parse_hex_rgb(text).ok())
        .map_or(fallback, |(r, g, b)| Rgb { r, g, b })
}

impl TerminalPalette {
    pub fn from_theme(theme: &FoxyTheme, colors: &ColorsConfig) -> Self {
        let tokens = &theme.colors;
        let background = parse_override(
            colors.background.as_deref(),
            rgb_from_token(tokens.background),
        );
        let foreground = parse_override(colors.foreground.as_deref(), rgb_from_token(tokens.text));
        let cursor = parse_override(colors.cursor.as_deref(), rgb_from_token(tokens.primary));
        let secondary = rgb_from_token(tokens.secondary);

        let black = mix_rgb(background, rgb_from_token(tokens.surface), 0.65);
        let red = rgb_from_token(tokens.error);
        let green = rgb_from_token(tokens.success);
        let yellow = rgb_from_token(tokens.warning);
        let blue = secondary;
        let magenta = mix_rgb(
            rgb_from_token(tokens.primary),
            rgb_from_token(tokens.error),
            0.5,
        );
        let cyan = rgb_from_token(tokens.focus_ring);
        let white = rgb_from_token(tokens.text_muted);

        let base = [black, red, green, yellow, blue, magenta, cyan, white];
        let mut ansi = [background; 16];
        for (index, color) in base.into_iter().enumerate() {
            ansi[index] = color;
            ansi[index + 8] = lighten(color, if index == 0 { 0.25 } else { 0.22 });
        }
        // Keep bright white close to the readable theme foreground.
        ansi[15] = foreground;

        let selection_background = mix_rgb(background, secondary, 0.35);
        Self {
            foreground,
            background,
            cursor,
            selection_background,
            ansi,
        }
    }

    pub fn named(&self, named: NamedColor, overrides: &Colors) -> Rgb {
        if let Some(rgb) = overrides[named] {
            return rgb;
        }
        match named {
            NamedColor::Black => self.ansi[0],
            NamedColor::Red => self.ansi[1],
            NamedColor::Green => self.ansi[2],
            NamedColor::Yellow => self.ansi[3],
            NamedColor::Blue => self.ansi[4],
            NamedColor::Magenta => self.ansi[5],
            NamedColor::Cyan => self.ansi[6],
            NamedColor::White => self.ansi[7],
            NamedColor::BrightBlack => self.ansi[8],
            NamedColor::BrightRed => self.ansi[9],
            NamedColor::BrightGreen => self.ansi[10],
            NamedColor::BrightYellow => self.ansi[11],
            NamedColor::BrightBlue => self.ansi[12],
            NamedColor::BrightMagenta => self.ansi[13],
            NamedColor::BrightCyan => self.ansi[14],
            NamedColor::BrightWhite => self.ansi[15],
            NamedColor::Foreground | NamedColor::BrightForeground => self.foreground,
            NamedColor::Background => self.background,
            NamedColor::Cursor => self.cursor,
            NamedColor::DimBlack => self.ansi[0] * (2.0 / 3.0),
            NamedColor::DimRed => self.ansi[1] * (2.0 / 3.0),
            NamedColor::DimGreen => self.ansi[2] * (2.0 / 3.0),
            NamedColor::DimYellow => self.ansi[3] * (2.0 / 3.0),
            NamedColor::DimBlue => self.ansi[4] * (2.0 / 3.0),
            NamedColor::DimMagenta => self.ansi[5] * (2.0 / 3.0),
            NamedColor::DimCyan => self.ansi[6] * (2.0 / 3.0),
            NamedColor::DimWhite => self.ansi[7] * (2.0 / 3.0),
            NamedColor::DimForeground => self.foreground * (2.0 / 3.0),
        }
    }

    pub fn indexed(&self, index: u8, overrides: &Colors) -> Rgb {
        if let Some(rgb) = overrides[usize::from(index)] {
            return rgb;
        }
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let index = usize::from(index - 16);
                let r = LEVELS[index / 36];
                let g = LEVELS[(index / 6) % 6];
                let b = LEVELS[index % 6];
                Rgb { r, g, b }
            }
            232..=255 => {
                let level = 8 + 10 * (index - 232);
                Rgb {
                    r: level,
                    g: level,
                    b: level,
                }
            }
        }
    }

    pub fn resolve(&self, color: Color, overrides: &Colors) -> Rgb {
        match color {
            Color::Spec(rgb) => rgb,
            Color::Named(named) => self.named(named, overrides),
            Color::Indexed(index) => self.indexed(index, overrides),
        }
    }

    /// Resolves a cell's effective foreground/background after reverse and dim
    /// attributes.
    pub fn cell_colors(&self, cell: &Cell, overrides: &Colors) -> (Rgb, Rgb) {
        let mut fg = self.resolve(cell.fg, overrides);
        let mut bg = self.resolve(cell.bg, overrides);
        if cell.flags.contains(Flags::DIM) {
            fg = fg * (2.0 / 3.0);
        }
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        (fg, bg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TerminalConfig;

    /// REQ: FR-TERM-006 — default colors derive from theme tokens and meet
    /// WCAG 4.5:1 contrast for normal text.
    #[test]
    fn default_contrast_and_theme_derivation() {
        let theme = FoxyTheme::default();
        let config = TerminalConfig::default();
        let palette = TerminalPalette::from_theme(&theme, &config.colors);
        assert_eq!(palette.background.r, theme.colors.background.r);
        assert_eq!(palette.foreground.r, theme.colors.text.r);
        assert_eq!(palette.cursor.g, theme.colors.primary.g);
        assert!(
            palette.foreground.contrast(palette.background) >= 4.5,
            "contrast was {}",
            palette.foreground.contrast(palette.background)
        );
        assert_eq!(palette.ansi.len(), 16);
    }

    /// REQ: FR-TERM-011 — configured foreground/background/cursor overrides
    /// replace theme defaults.
    #[test]
    fn config_color_overrides() {
        let theme = FoxyTheme::default();
        let config = TerminalConfig {
            colors: ColorsConfig {
                foreground: Some("#eeeeee".to_owned()),
                background: Some("#101010".to_owned()),
                cursor: Some("#ff8a00".to_owned()),
            },
            ..TerminalConfig::default()
        };
        let palette = TerminalPalette::from_theme(&theme, &config.colors);
        assert_eq!(
            palette.foreground,
            Rgb {
                r: 0xee,
                g: 0xee,
                b: 0xee
            }
        );
        assert_eq!(
            palette.background,
            Rgb {
                r: 0x10,
                g: 0x10,
                b: 0x10
            }
        );
        assert_eq!(
            palette.cursor,
            Rgb {
                r: 0xff,
                g: 0x8a,
                b: 0x00
            }
        );
        let overrides = Colors::default();
        assert_eq!(
            palette.resolve(Color::Named(NamedColor::Foreground), &overrides),
            palette.foreground
        );
        assert_eq!(
            palette.resolve(Color::Named(NamedColor::Background), &overrides),
            palette.background
        );
    }

    /// REQ: FR-TERM-004/005 — 16/256/24-bit colors, inverse/dim attributes, and
    /// OSC color overrides resolve correctly.
    #[test]
    fn resolves_cells_and_dynamic_colors() {
        let theme = FoxyTheme::default();
        let palette = TerminalPalette::from_theme(&theme, &ColorsConfig::default());
        let mut overrides = Colors::default();
        overrides[1] = Some(Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(
            palette.resolve(Color::Indexed(1), &overrides),
            Rgb { r: 1, g: 2, b: 3 }
        );
        assert_eq!(
            palette.resolve(Color::Indexed(16), &overrides),
            Rgb { r: 0, g: 0, b: 0 }
        );
        assert_eq!(
            palette.resolve(Color::Indexed(196), &overrides),
            Rgb { r: 255, g: 0, b: 0 }
        );
        assert_eq!(
            palette.resolve(Color::Indexed(232), &overrides),
            Rgb { r: 8, g: 8, b: 8 }
        );
        let spec = Rgb {
            r: 10,
            g: 20,
            b: 30,
        };
        assert_eq!(palette.resolve(Color::Spec(spec), &overrides), spec);

        let cell = Cell {
            fg: Color::Spec(Rgb {
                r: 10,
                g: 20,
                b: 30,
            }),
            bg: Color::Spec(Rgb {
                r: 200,
                g: 210,
                b: 220,
            }),
            flags: Flags::INVERSE,
            ..Cell::default()
        };
        let (fg, bg) = palette.cell_colors(&cell, &overrides);
        assert_eq!(
            fg,
            Rgb {
                r: 200,
                g: 210,
                b: 220
            }
        );
        assert_eq!(
            bg,
            Rgb {
                r: 10,
                g: 20,
                b: 30
            }
        );

        let dim = Cell {
            fg: Color::Spec(Rgb {
                r: 120,
                g: 120,
                b: 120,
            }),
            flags: Flags::DIM,
            ..Cell::default()
        };
        let (fg, _) = palette.cell_colors(&dim, &overrides);
        assert_eq!(
            fg,
            Rgb {
                r: 80,
                g: 80,
                b: 80
            }
        );
    }
}
