//! Software cell rendering for terminal panes, tabs, selection, cursor,
//! focus, and scrollback indicator (`SPEC-TERM-001` FR-TERM-005/006/009/010/015).
//!
//! The terminal grid is rasterized on the CPU into one RGBA image per frame
//! instead of emitting thousands of iced canvas text primitives. This keeps
//! tiny-skia/softbuffer usage functional while avoiding full-window clip-mask
//! rebuilds for every text run and re-shaping unchanged runs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use alacritty_terminal::grid::{Dimensions, Indexed, Row};
use alacritty_terminal::index::{Column, Line, Point as GridPoint};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use foxycat_ui::iced::advanced::graphics::text::{self as iced_text, cosmic_text};
use foxycat_ui::iced::advanced::widget::tree;
use foxycat_ui::iced::font::{Family, Font, Style as FontSlant};
use foxycat_ui::iced::mouse;
use foxycat_ui::iced::widget::image::Handle;
use foxycat_ui::iced::widget::text::Shaping;
use foxycat_ui::iced::window::{self, Event as WindowEvent};
use foxycat_ui::iced::{
    Alignment, Color, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme,
};
use foxycat_ui::{style, theme::Theme as FoxyTheme};
use iced_core::image::{self as core_image, Image as CoreImage};
use iced_core::text::Alignment as TextAlignment;
use iced_core::{
    Clipboard, Layout, Shell, Widget, layout, renderer,
    widget::{Operation, Tree},
};

use crate::app::{Message, TerminalApp};
use crate::model::{GridRect, SplitDirection};
use crate::pane::Pane;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellMetrics {
    pub width: f32,
    pub height: f32,
    pub font_size: f32,
}

impl CellMetrics {
    pub fn from_font_size(font_size: f32) -> Self {
        let size = font_size.clamp(6.0, 48.0);
        Self {
            width: (size * 0.6).max(1.0),
            height: (size * 1.25).max(1.0),
            font_size: size,
        }
    }
}

pub fn tab_bar_height(tokens: &FoxyTheme) -> f32 {
    (tokens.typography.font_size_body + tokens.spacing.small * 4.0).max(34.0)
}

const TAB_PLUS_ICON: &[u8] = include_bytes!("../assets/plus.png");
const RUN_CACHE_LIMIT: usize = 2048;
const GLYPH_CACHE_LIMIT: usize = 8192;

fn tab_bar_style(tokens: &FoxyTheme) -> foxycat_ui::iced::widget::container::Style {
    foxycat_ui::iced::widget::container::Style {
        text_color: Some(token_color(tokens.colors.text)),
        background: Some(foxycat_ui::iced::Background::Color(token_color(
            tokens.colors.surface,
        ))),
        border: foxycat_ui::iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

fn token_color(color: foxycat_ui::theme::Color) -> Color {
    Color::from_rgba8(color.r, color.g, color.b, f32::from(color.a) / 255.0)
}

fn token_rgb(color: foxycat_ui::theme::Color) -> [u8; 3] {
    [color.r, color.g, color.b]
}

fn rgb(color: Rgb) -> [u8; 3] {
    [color.r, color.g, color.b]
}

fn grid_pixel_rect(grid: GridRect, metrics: CellMetrics) -> Rectangle {
    Rectangle {
        x: grid.x as f32 * metrics.width,
        y: grid.y as f32 * metrics.height,
        width: grid.width as f32 * metrics.width,
        height: grid.height as f32 * metrics.height,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RunStyle {
    fg: Rgb,
    bold: bool,
    italic: bool,
}

fn style_font(base_family: Family, bold: bool, italic: bool) -> Font {
    Font {
        family: base_family,
        weight: if bold {
            style::weight_from_u16(700)
        } else {
            style::weight_from_u16(400)
        },
        stretch: foxycat_ui::iced::font::Stretch::Normal,
        style: if italic {
            FontSlant::Italic
        } else {
            FontSlant::Normal
        },
    }
}

#[derive(Debug, Clone, Copy)]
struct RectPx {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl RectPx {
    fn from_rect(rect: Rectangle) -> Self {
        Self {
            x0: rect.x.round() as i32,
            y0: rect.y.round() as i32,
            x1: (rect.x + rect.width).round() as i32,
            y1: (rect.y + rect.height).round() as i32,
        }
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }

    fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
}

fn fill_solid(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    clip: RectPx,
    rect: RectPx,
    color: [u8; 3],
) {
    let bounds = RectPx {
        x0: 0,
        y0: 0,
        x1: width as i32,
        y1: height as i32,
    };
    let area = rect.intersect(clip).intersect(bounds);
    if area.is_empty() {
        return;
    }
    for y in area.y0..area.y1 {
        let start = ((y as usize) * width + area.x0 as usize) * 4;
        let end = ((y as usize) * width + area.x1 as usize) * 4;
        for pixel in pixels[start..end].as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&[color[0], color[1], color[2], 255]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_logical(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    clip: RectPx,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: [u8; 3],
) {
    let px0 = x0.round() as i32;
    let py0 = y0.round() as i32;
    let mut px1 = x1.round() as i32;
    let mut py1 = y1.round() as i32;
    if px1 <= px0 {
        px1 = px0 + 1;
    }
    if py1 <= py0 {
        py1 = py0 + 1;
    }
    fill_solid(
        pixels,
        width,
        height,
        clip,
        RectPx {
            x0: px0,
            y0: py0,
            x1: px1,
            y1: py1,
        },
        color,
    );
}

#[inline]
fn blend_channel(src: u32, dst: u32, alpha: u32) -> u8 {
    if alpha == 0 {
        return dst as u8;
    }
    if alpha >= 255 {
        return src as u8;
    }
    let inv = 255 - alpha;
    let value = src * alpha + dst * inv;
    ((value + 128 + (value >> 8)) >> 8) as u8
}

fn blend_pixel(pixels: &mut [u8], index: usize, color: [u8; 3], alpha: u32) {
    if alpha == 0 {
        return;
    }
    if alpha >= 255 {
        pixels[index] = color[0];
        pixels[index + 1] = color[1];
        pixels[index + 2] = color[2];
        pixels[index + 3] = 255;
        return;
    }
    pixels[index] = blend_channel(color[0] as u32, pixels[index] as u32, alpha);
    pixels[index + 1] = blend_channel(color[1] as u32, pixels[index + 1] as u32, alpha);
    pixels[index + 2] = blend_channel(color[2] as u32, pixels[index + 2] as u32, alpha);
    pixels[index + 3] = 255;
}

fn blend_rgba_pixel(pixels: &mut [u8], index: usize, src: [u8; 4], alpha: u32) {
    if alpha == 0 {
        return;
    }
    if alpha >= 255 {
        pixels[index] = src[0];
        pixels[index + 1] = src[1];
        pixels[index + 2] = src[2];
        pixels[index + 3] = 255;
        return;
    }
    pixels[index] = blend_channel(src[0] as u32, pixels[index] as u32, alpha);
    pixels[index + 1] = blend_channel(src[1] as u32, pixels[index + 1] as u32, alpha);
    pixels[index + 2] = blend_channel(src[2] as u32, pixels[index + 2] as u32, alpha);
    pixels[index + 3] = 255;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RunKey {
    content: Box<str>,
    font: Font,
    font_size_bits: u32,
    line_height_bits: u32,
}

#[derive(Debug, Clone)]
struct CachedRunLine {
    glyphs: Vec<cosmic_text::LayoutGlyph>,
    line_y_round: i32,
}

#[derive(Debug, Clone)]
struct CachedRun {
    lines: Vec<CachedRunLine>,
}

struct TileEntry {
    handle: Handle,
    width: u32,
    height: u32,
    last_frame: u64,
}

struct Hasher64(u64);

impl Hasher64 {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn mix_byte(&mut self, byte: u8) {
        self.0 ^= u64::from(byte);
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }

    fn mix_u32(&mut self, value: u32) {
        for byte in value.to_le_bytes() {
            self.mix_byte(byte);
        }
    }

    fn mix_f32(&mut self, value: f32) {
        self.mix_u32(value.to_bits());
    }

    fn mix_rgb(&mut self, color: [u8; 3]) {
        self.mix_byte(color[0]);
        self.mix_byte(color[1]);
        self.mix_byte(color[2]);
    }

    fn finish(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Default)]
enum GlyphContent {
    #[default]
    Empty,
    Mask(Vec<u8>),
    Color(Vec<u8>),
}

#[derive(Debug, Default)]
struct GlyphRaster {
    placement: cosmic_text::Placement,
    content: GlyphContent,
}

impl GlyphRaster {
    fn from_swash(image: Option<cosmic_text::SwashImage>) -> Self {
        let Some(image) = image else {
            return Self::default();
        };
        let pixels =
            (image.placement.width as usize).saturating_mul(image.placement.height as usize);
        let content = match image.content {
            cosmic_text::SwashContent::Mask => {
                let mut data = image.data;
                data.resize(pixels, 0);
                GlyphContent::Mask(data)
            }
            cosmic_text::SwashContent::Color => {
                let mut data = image.data;
                data.resize(pixels.saturating_mul(4), 0);
                GlyphContent::Color(data)
            }
            cosmic_text::SwashContent::SubpixelMask => GlyphContent::Empty,
        };
        Self {
            placement: image.placement,
            content,
        }
    }
}

struct SoftwareRenderer {
    runs: HashMap<RunKey, Arc<CachedRun>>,
    glyphs: HashMap<cosmic_text::CacheKey, Arc<GlyphRaster>>,
    swash: cosmic_text::SwashCache,
    tiles: HashMap<u64, TileEntry>,
    frame: u64,
}

impl Default for SoftwareRenderer {
    fn default() -> Self {
        Self {
            runs: HashMap::new(),
            glyphs: HashMap::new(),
            swash: cosmic_text::SwashCache::new(),
            tiles: HashMap::new(),
            frame: 0,
        }
    }
}

struct RowDraw {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    handle: Handle,
}

#[derive(Default)]
struct PaneBatches {
    rows: Vec<RowDraw>,
    quads: Vec<(Rectangle, [u8; 3])>,
}

impl SoftwareRenderer {
    fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.runs.len() > RUN_CACHE_LIMIT {
            self.runs.clear();
        }
        if self.glyphs.len() > GLYPH_CACHE_LIMIT {
            self.glyphs.clear();
        }
    }

    fn end_frame(&mut self) {
        if self.tiles.len() > 128 {
            let frame = self.frame;
            self.tiles
                .retain(|_, tile| frame.saturating_sub(tile.last_frame) < 90);
        }
        if self.tiles.len() > 512 {
            self.tiles.clear();
        }
    }

    fn shape_run(&mut self, content: &str, font: Font, metrics: CellMetrics) -> Arc<CachedRun> {
        let line_height = metrics.height * 0.98;
        let key = RunKey {
            content: content.into(),
            font,
            font_size_bits: metrics.font_size.to_bits(),
            line_height_bits: line_height.to_bits(),
        };
        if let Some(run) = self.runs.get(&key) {
            return run.clone();
        }
        let mut font_system = iced_text::font_system().write().expect("write font system");
        let raw = font_system.raw();
        let mut buffer = cosmic_text::Buffer::new(
            raw,
            cosmic_text::Metrics::new(metrics.font_size, line_height.max(f32::MIN_POSITIVE)),
        );
        buffer.set_size(raw, Some(f32::INFINITY), Some(f32::INFINITY));
        buffer.set_text(
            raw,
            content,
            &iced_text::to_attributes(font),
            iced_text::to_shaping(Shaping::default(), content),
            None,
        );
        let _ = iced_text::align(&mut buffer, raw, TextAlignment::Left);
        let lines = buffer
            .layout_runs()
            .map(|run| CachedRunLine {
                glyphs: run.glyphs.to_vec(),
                line_y_round: run.line_y.round() as i32,
            })
            .collect();
        drop(font_system);
        let run = Arc::new(CachedRun { lines });
        self.runs.insert(key, run.clone());
        run
    }

    fn glyph_raster(&mut self, cache_key: cosmic_text::CacheKey) -> Arc<GlyphRaster> {
        if let Some(glyph) = self.glyphs.get(&cache_key) {
            return glyph.clone();
        }
        let image = {
            let mut font_system = iced_text::font_system().write().expect("write font system");
            self.swash.get_image_uncached(font_system.raw(), cache_key)
        };
        let raster = Arc::new(GlyphRaster::from_swash(image));
        self.glyphs.insert(cache_key, raster.clone());
        raster
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_lines(
        &mut self,
        pixels: &mut [u8],
        width: usize,
        height: usize,
        clip: RectPx,
        origin_x: f32,
        origin_y: f32,
        lines: &[CachedRunLine],
        fg: Rgb,
    ) {
        let canvas = RectPx {
            x0: 0,
            y0: 0,
            x1: width as i32,
            y1: height as i32,
        };
        let clip = clip.intersect(canvas);
        if clip.is_empty() {
            return;
        }
        for line in lines {
            for glyph in &line.glyphs {
                let physical = glyph.physical((origin_x, origin_y), 1.0);
                let raster = self.glyph_raster(physical.cache_key);
                let placement = raster.placement;
                if placement.width == 0 || placement.height == 0 {
                    continue;
                }
                let blit_x = physical.x + placement.left;
                let blit_y = physical.y - placement.top + line.line_y_round;
                let (color, color_alpha) = match glyph.color_opt {
                    Some(color) => {
                        let [r, g, b, a] = color.as_rgba();
                        ([r, g, b], a as u32)
                    }
                    None => (rgb(fg), 255),
                };
                self.blit(
                    pixels,
                    width,
                    height,
                    clip,
                    blit_x,
                    blit_y,
                    &raster,
                    color,
                    color_alpha,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn blit(
        &self,
        pixels: &mut [u8],
        width: usize,
        height: usize,
        clip: RectPx,
        x: i32,
        y: i32,
        raster: &GlyphRaster,
        color: [u8; 3],
        color_alpha: u32,
    ) {
        let gw = raster.placement.width as i32;
        let gh = raster.placement.height as i32;
        let glyph_area = RectPx {
            x0: x,
            y0: y,
            x1: x + gw,
            y1: y + gh,
        }
        .intersect(clip);
        if glyph_area.is_empty() {
            return;
        }
        let _ = (width, height);
        match &raster.content {
            GlyphContent::Empty => {}
            GlyphContent::Mask(data) => {
                for py in glyph_area.y0..glyph_area.y1 {
                    let gy = (py - y) as usize;
                    let row = gy * raster.placement.width as usize;
                    let dst_row = (py as usize) * width;
                    for px in glyph_area.x0..glyph_area.x1 {
                        let gx = (px - x) as usize;
                        let coverage = data[row + gx] as u32;
                        if coverage == 0 {
                            continue;
                        }
                        let alpha = (coverage * color_alpha + 127) / 255;
                        let index = (dst_row + px as usize) * 4;
                        blend_pixel(pixels, index, color, alpha);
                    }
                }
            }
            GlyphContent::Color(data) => {
                for py in glyph_area.y0..glyph_area.y1 {
                    let gy = (py - y) as usize;
                    let dst_row = (py as usize) * width;
                    for px in glyph_area.x0..glyph_area.x1 {
                        let gx = (px - x) as usize;
                        let source = (gy * raster.placement.width as usize + gx) * 4;
                        if source + 3 >= data.len() {
                            continue;
                        }
                        let src = [data[source], data[source + 1], data[source + 2], 255];
                        let alpha = (data[source + 3] as u32 * color_alpha + 127) / 255;
                        let index = (dst_row + px as usize) * 4;
                        blend_rgba_pixel(pixels, index, src, alpha);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_run(
        &mut self,
        pixels: &mut [u8],
        width: usize,
        height: usize,
        clip: RectPx,
        x: f32,
        y: f32,
        text: &str,
        fg: Rgb,
        font: Font,
        metrics: CellMetrics,
    ) {
        let run = self.shape_run(text, font, metrics);
        self.draw_lines(pixels, width, height, clip, x, y, &run.lines, fg);
    }

    #[allow(clippy::too_many_arguments)]
    fn hash_row(
        &self,
        app: &TerminalApp,
        grid_row: &Row<Cell>,
        line: Line,
        columns: usize,
        rect: Rectangle,
        clip: RectPx,
        width: i32,
        height: i32,
        metrics: CellMetrics,
        colors: &Colors,
        selection: Option<SelectionRange>,
        shape: CursorShape,
        cursor_point: GridPoint,
        cursor_visible: bool,
        row: usize,
    ) -> u64 {
        let row_y0 = (rect.y + row as f32 * metrics.height).round() as i32;
        let local_x_base = rect.x - clip.x0 as f32;
        let local_y = rect.y + row as f32 * metrics.height - row_y0 as f32;
        let mut hasher = Hasher64::new();
        hasher.mix_u32(width as u32);
        hasher.mix_u32(height as u32);
        hasher.mix_u32(columns as u32);
        hasher.mix_f32(metrics.width);
        hasher.mix_f32(metrics.height);
        hasher.mix_f32(metrics.font_size);
        hasher.mix_f32(local_x_base);
        hasher.mix_f32(local_y);
        hasher.mix_rgb(rgb(app.palette.background));
        hasher.mix_rgb(rgb(app.palette.cursor));
        hasher.mix_rgb(rgb(app.palette.selection_background));
        for column in 0..columns {
            let col = Column(column);
            let cell = &grid_row[col];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let point = GridPoint::new(line, col);
            let frame_cell = Indexed { point, cell };
            let selected =
                selection.is_some_and(|range| range.contains_cell(&frame_cell, point, shape));
            let wide = cell.flags.contains(Flags::WIDE_CHAR) && column + 1 < columns;
            let block_cursor =
                cursor_visible && shape == CursorShape::Block && point == cursor_point;
            let hidden = cell.flags.contains(Flags::HIDDEN);
            let (fg, bg) = app.palette.cell_colors(cell, colors);
            let underline = cell
                .underline_color()
                .map(|color| rgb(app.palette.resolve(color, colors)));
            hasher.mix_u32(cell.c as u32);
            if let Some(zerowidth) = cell.zerowidth() {
                hasher.mix_u32(zerowidth.len() as u32);
                for ch in zerowidth {
                    hasher.mix_u32(*ch as u32);
                }
            } else {
                hasher.mix_u32(0);
            }
            let mut flags = 0u32;
            if hidden {
                flags |= 1;
            }
            if wide {
                flags |= 2;
            }
            if cell.flags.contains(Flags::BOLD) {
                flags |= 4;
            }
            if cell.flags.contains(Flags::ITALIC) {
                flags |= 8;
            }
            if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                flags |= 16;
            }
            if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
                flags |= 32;
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                flags |= 64;
            }
            hasher.mix_u32(flags);
            hasher.mix_rgb(rgb(fg));
            hasher.mix_rgb(rgb(bg));
            hasher.mix_byte(u8::from(selected));
            hasher.mix_byte(u8::from(block_cursor));
            match underline {
                Some(color) => {
                    hasher.mix_byte(1);
                    hasher.mix_rgb(color);
                }
                None => hasher.mix_byte(0),
            }
        }
        hasher.finish()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row_pixels(
        &mut self,
        app: &TerminalApp,
        grid_row: &Row<Cell>,
        line: Line,
        row: usize,
        offset: i32,
        columns: usize,
        rect: Rectangle,
        clip: RectPx,
        width: i32,
        height: i32,
        metrics: CellMetrics,
        colors: &Colors,
        selection: Option<SelectionRange>,
        shape: CursorShape,
        cursor_point: GridPoint,
        cursor_visible: bool,
    ) -> Vec<u8> {
        let tile_w = width.max(1) as usize;
        let tile_h = height.max(1) as usize;
        let mut pixels = vec![0u8; tile_w * tile_h * 4];
        let tile_clip = RectPx {
            x0: 0,
            y0: 0,
            x1: width,
            y1: height,
        };
        let background = app.palette.background;
        fill_solid(
            &mut pixels,
            tile_w,
            tile_h,
            tile_clip,
            tile_clip,
            rgb(background),
        );
        let local_x_base = rect.x - clip.x0 as f32;
        let row_y0 = (rect.y + row as f32 * metrics.height).round() as i32;
        let local_y = rect.y + row as f32 * metrics.height - row_y0 as f32;

        // Backgrounds, selection and block cursor, merged into runs.
        let mut run: Option<(usize, usize, [u8; 3])> = None;
        for column in 0..columns {
            let col = Column(column);
            let cell = &grid_row[col];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let point = GridPoint::new(line, col);
            let frame_cell = Indexed { point, cell };
            let selected =
                selection.is_some_and(|range| range.contains_cell(&frame_cell, point, shape));
            let wide = cell.flags.contains(Flags::WIDE_CHAR) && column + 1 < columns;
            let span_end = column + if wide { 2 } else { 1 };
            let (_fg, bg) = app.palette.cell_colors(cell, colors);
            let block_cursor =
                cursor_visible && shape == CursorShape::Block && point == cursor_point;
            let fill = if block_cursor {
                Some(rgb(app.palette.cursor))
            } else if selected {
                Some(rgb(app.palette.selection_background))
            } else if bg != background {
                Some(rgb(bg))
            } else {
                None
            };
            match (run, fill) {
                (Some((start, end, color)), Some(new_color))
                    if color == new_color && end == column =>
                {
                    run = Some((start, span_end, color));
                }
                (Some((start, end, color)), _) => {
                    let x0 = (local_x_base + start as f32 * metrics.width).round() as i32;
                    let x1 = (local_x_base + end as f32 * metrics.width).round() as i32;
                    fill_solid(
                        &mut pixels,
                        tile_w,
                        tile_h,
                        tile_clip,
                        RectPx {
                            x0,
                            y0: 0,
                            x1,
                            y1: height,
                        },
                        color,
                    );
                    run = fill.map(|color| (column, span_end, color));
                }
                (None, Some(color)) => {
                    run = Some((column, span_end, color));
                }
                (None, None) => {}
            }
        }
        if let Some((start, end, color)) = run {
            let x0 = (local_x_base + start as f32 * metrics.width).round() as i32;
            let x1 = (local_x_base + end as f32 * metrics.width).round() as i32;
            fill_solid(
                &mut pixels,
                tile_w,
                tile_h,
                tile_clip,
                RectPx {
                    x0,
                    y0: 0,
                    x1,
                    y1: height,
                },
                color,
            );
        }

        // Underline and strikeout lines.
        let underline_height = (metrics.font_size * 0.08).max(1.0);
        for column in 0..columns {
            let col = Column(column);
            let cell = &grid_row[col];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                || cell.flags.contains(Flags::HIDDEN)
                || !cell
                    .flags
                    .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
            {
                continue;
            }
            let (fg, _) = app.palette.cell_colors(cell, colors);
            let line_color = if let Some(color) = cell.underline_color() {
                rgb(app.palette.resolve(color, colors))
            } else {
                rgb(fg)
            };
            let wide = cell.flags.contains(Flags::WIDE_CHAR) && column + 1 < columns;
            let cell_width = metrics.width * if wide { 2.0 } else { 1.0 };
            let x0 = local_x_base + column as f32 * metrics.width;
            let x1 = x0 + cell_width;
            if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                fill_logical(
                    &mut pixels,
                    tile_w,
                    tile_h,
                    tile_clip,
                    x0,
                    local_y + metrics.height - underline_height,
                    x1,
                    local_y + metrics.height,
                    line_color,
                );
                if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
                    fill_logical(
                        &mut pixels,
                        tile_w,
                        tile_h,
                        tile_clip,
                        x0,
                        local_y + metrics.height - underline_height * 2.5,
                        x1,
                        local_y + metrics.height - underline_height * 1.5,
                        line_color,
                    );
                }
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                let strike = underline_height.max(1.0);
                fill_logical(
                    &mut pixels,
                    tile_w,
                    tile_h,
                    tile_clip,
                    x0,
                    local_y + metrics.height * 0.5,
                    x1,
                    local_y + metrics.height * 0.5 + strike,
                    line_color,
                );
            }
        }

        // Text runs with style grouping, wide/combining handling and fallback.
        let tile_rect = Rectangle::new(Point::new(local_x_base, 0.0), rect.size());
        let mut run = String::new();
        let mut run_start_col = 0usize;
        let mut run_style: Option<RunStyle> = None;
        for column in 0..columns {
            let col = Column(column);
            let cell = &grid_row[col];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let point = GridPoint::new(line, col);
            let hidden = cell.flags.contains(Flags::HIDDEN);
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            if hidden || wide {
                flush_run(
                    app,
                    self,
                    &mut pixels,
                    tile_w,
                    tile_h,
                    tile_clip,
                    tile_rect,
                    local_y,
                    metrics,
                    &mut run,
                    run_start_col,
                    &mut run_style,
                );
                if wide && !hidden {
                    let (fg, _) = app.palette.cell_colors(cell, colors);
                    let fg =
                        if cursor_visible && shape == CursorShape::Block && point == cursor_point {
                            background
                        } else {
                            fg
                        };
                    let mut content = String::new();
                    content.push(cell.c);
                    if let Some(zerowidth) = cell.zerowidth() {
                        for ch in zerowidth {
                            content.push(*ch);
                        }
                    }
                    let bold = cell.flags.contains(Flags::BOLD);
                    let italic = cell.flags.contains(Flags::ITALIC);
                    let font = style_font(app.font_family, bold, italic);
                    let x = local_x_base + column as f32 * metrics.width;
                    self.draw_run(
                        &mut pixels,
                        tile_w,
                        tile_h,
                        tile_clip,
                        x,
                        local_y,
                        &content,
                        fg,
                        font,
                        metrics,
                    );
                }
                continue;
            }
            let (fg, _) = app.palette.cell_colors(cell, colors);
            let fg = if cursor_visible && shape == CursorShape::Block && point == cursor_point {
                background
            } else {
                fg
            };
            let cell_style = RunStyle {
                fg,
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
            };
            if run_style.as_ref() != Some(&cell_style) {
                flush_run(
                    app,
                    self,
                    &mut pixels,
                    tile_w,
                    tile_h,
                    tile_clip,
                    tile_rect,
                    local_y,
                    metrics,
                    &mut run,
                    run_start_col,
                    &mut run_style,
                );
                run_start_col = column;
                run_style = Some(cell_style);
            }
            run.push(cell.c);
            if let Some(zerowidth) = cell.zerowidth() {
                for ch in zerowidth {
                    run.push(*ch);
                }
            }
        }
        flush_run(
            app,
            self,
            &mut pixels,
            tile_w,
            tile_h,
            tile_clip,
            tile_rect,
            local_y,
            metrics,
            &mut run,
            run_start_col,
            &mut run_style,
        );
        let _ = offset;
        pixels
    }

    #[allow(clippy::too_many_arguments)]
    fn build_pane(
        &mut self,
        app: &TerminalApp,
        pane: &Pane,
        rect: Rectangle,
        clip: RectPx,
        metrics: CellMetrics,
        focused: bool,
        blink_visible: bool,
    ) -> PaneBatches {
        let mut batches = PaneBatches::default();
        if clip.is_empty() {
            return batches;
        }
        let tile_w = clip.x1 - clip.x0;
        let Some(()) = pane.with_term(|term| {
            let columns = term.columns();
            let rows = term.screen_lines();
            let offset = term.grid().display_offset();
            let blinking = term.cursor_style().blinking;
            let cursor_visible = focused && (!blinking || blink_visible);
            let content = term.renderable_content();
            let cursor = content.cursor;
            let selection = content.selection;
            let shape = cursor.shape;
            let colors = content.colors;
            let grid = term.grid();
            let cursor_point = GridPoint::new(cursor.point.line, cursor.point.column);

            for row in 0..rows {
                let line = Line(row as i32 - offset as i32);
                let grid_row = &grid[line];
                let row_y0 = (rect.y + row as f32 * metrics.height).round() as i32;
                let row_y1 = (rect.y + (row as f32 + 1.0) * metrics.height).round() as i32;
                let height = row_y1 - row_y0;
                if height <= 0 {
                    continue;
                }
                let hash = self.hash_row(
                    app,
                    grid_row,
                    line,
                    columns,
                    rect,
                    clip,
                    tile_w,
                    height,
                    metrics,
                    colors,
                    selection,
                    shape,
                    cursor_point,
                    cursor_visible,
                    row,
                );
                let width_u32 = tile_w as u32;
                let height_u32 = height as u32;
                let cached = self.tiles.get_mut(&hash).and_then(|tile| {
                    (tile.width == width_u32 && tile.height == height_u32).then(|| {
                        tile.last_frame = self.frame;
                        tile.handle.clone()
                    })
                });
                let handle = match cached {
                    Some(handle) => handle,
                    None => {
                        let pixels = self.render_row_pixels(
                            app,
                            grid_row,
                            line,
                            row,
                            offset as i32,
                            columns,
                            rect,
                            clip,
                            tile_w,
                            height,
                            metrics,
                            colors,
                            selection,
                            shape,
                            cursor_point,
                            cursor_visible,
                        );
                        let handle = Handle::from_rgba(width_u32, height_u32, pixels);
                        self.tiles.insert(
                            hash,
                            TileEntry {
                                handle: handle.clone(),
                                width: width_u32,
                                height: height_u32,
                                last_frame: self.frame,
                            },
                        );
                        handle
                    }
                };
                batches.rows.push(RowDraw {
                    x: clip.x0,
                    y: row_y0,
                    width: width_u32,
                    height: height_u32,
                    handle,
                });
            }

            if cursor_visible && shape != CursorShape::Block && shape != CursorShape::Hidden {
                let col = cursor_point.column.0.min(columns.saturating_sub(1));
                let position = Point::new(
                    rect.x + col as f32 * metrics.width,
                    rect.y + (cursor_point.line.0 + offset as i32) as f32 * metrics.height,
                );
                let cell_width = metrics.width;
                let cell_height = metrics.height;
                let color = rgb(app.palette.cursor);
                let mut push = |x0: f32, y0: f32, x1: f32, y1: f32| {
                    let rect_local = Rectangle::new(
                        Point::new(x0, y0),
                        Size::new((x1 - x0).max(1.0), (y1 - y0).max(1.0)),
                    );
                    if let Some(clamped) = intersect_rect(rect_local, rect) {
                        batches.quads.push((clamped, color));
                    }
                };
                match shape {
                    CursorShape::Beam => {
                        let beam = (metrics.font_size * 0.12).max(1.5);
                        push(
                            position.x,
                            position.y,
                            position.x + beam,
                            position.y + cell_height,
                        );
                    }
                    CursorShape::Underline => {
                        let underline = (metrics.font_size * 0.12).max(1.5);
                        push(
                            position.x,
                            position.y + cell_height - underline,
                            position.x + cell_width,
                            position.y + cell_height,
                        );
                    }
                    CursorShape::HollowBlock => {
                        let thickness = 1.0;
                        push(
                            position.x,
                            position.y,
                            position.x + cell_width,
                            position.y + thickness,
                        );
                        push(
                            position.x,
                            position.y + cell_height - thickness,
                            position.x + cell_width,
                            position.y + cell_height,
                        );
                        push(
                            position.x,
                            position.y,
                            position.x + thickness,
                            position.y + cell_height,
                        );
                        push(
                            position.x + cell_width - thickness,
                            position.y,
                            position.x + cell_width,
                            position.y + cell_height,
                        );
                    }
                    _ => {}
                }
            }

            if offset > 0 {
                let history = grid.history_size();
                let total = history + rows;
                if total > rows {
                    let track_x = rect.x + rect.width - 4.0;
                    let track_width = 3.0;
                    let track = Rectangle::new(
                        Point::new(track_x, rect.y),
                        Size::new(track_width, rect.height),
                    );
                    if let Some(clamped) = intersect_rect(track, rect) {
                        batches
                            .quads
                            .push((clamped, rgb(app.palette.selection_background)));
                    }
                    let thumb_height = (rect.height * rows as f32 / total as f32).max(10.0);
                    let available = (rect.height - thumb_height).max(0.0);
                    let progress = (history.saturating_sub(offset)) as f32 / history.max(1) as f32;
                    let thumb_y = rect.y + available * progress;
                    let thumb = Rectangle::new(
                        Point::new(track_x, thumb_y),
                        Size::new(track_width, thumb_height),
                    );
                    if let Some(clamped) = intersect_rect(thumb, rect) {
                        batches.quads.push((clamped, rgb(app.palette.cursor)));
                    }
                }
            }
        }) else {
            return batches;
        };
        batches
    }

    #[allow(clippy::too_many_arguments)]
    fn error_tile(
        &mut self,
        app: &TerminalApp,
        error: &str,
        clip: RectPx,
        metrics: CellMetrics,
    ) -> Handle {
        let width = (clip.x1 - clip.x0).max(1) as u32;
        let height = (clip.y1 - clip.y0).max(1) as u32;
        let mut hasher = Hasher64::new();
        hasher.mix_byte(1);
        for byte in error.as_bytes() {
            hasher.mix_byte(*byte);
        }
        hasher.mix_u32(width);
        hasher.mix_u32(height);
        hasher.mix_rgb(rgb(app.palette.background));
        hasher.mix_rgb(token_rgb(app.tokens.colors.error));
        hasher.mix_f32(metrics.font_size);
        hasher.mix_f32(metrics.width);
        hasher.mix_f32(metrics.height);
        let hash = hasher.finish();
        let cached = self.tiles.get_mut(&hash).and_then(|tile| {
            (tile.width == width && tile.height == height).then(|| {
                tile.last_frame = self.frame;
                tile.handle.clone()
            })
        });
        if let Some(handle) = cached {
            return handle;
        }
        let tile_w = width as usize;
        let tile_h = height as usize;
        let mut pixels = vec![0u8; tile_w * tile_h * 4];
        let tile_clip = RectPx {
            x0: 0,
            y0: 0,
            x1: width as i32,
            y1: height as i32,
        };
        fill_solid(
            &mut pixels,
            tile_w,
            tile_h,
            tile_clip,
            tile_clip,
            rgb(app.palette.background),
        );
        let local_rect =
            Rectangle::new(Point::new(0.0, 0.0), Size::new(width as f32, height as f32));
        draw_error_text(
            app,
            &mut pixels,
            tile_w,
            tile_h,
            self,
            local_rect,
            tile_clip,
            metrics,
            error,
        );
        let handle = Handle::from_rgba(width, height, pixels);
        self.tiles.insert(
            hash,
            TileEntry {
                handle: handle.clone(),
                width,
                height,
                last_frame: self.frame,
            },
        );
        handle
    }
}

fn intersect_rect(a: Rectangle, b: Rectangle) -> Option<Rectangle> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    (x1 > x0 && y1 > y0).then(|| Rectangle::new(Point::new(x0, y0), Size::new(x1 - x0, y1 - y0)))
}

#[allow(clippy::too_many_arguments)]
fn draw_error_text(
    app: &TerminalApp,
    pixels: &mut [u8],
    width: usize,
    height: usize,
    cache: &mut SoftwareRenderer,
    rect: Rectangle,
    clip: RectPx,
    metrics: CellMetrics,
    error: &str,
) {
    let font = style_font(app.font_family, false, false);
    let color = app.tokens.colors.error;
    let max_width = (rect.width - 32.0).max(32.0);
    let line_height = metrics.font_size * 1.3;
    let (lines, bounds) = {
        let mut font_system = iced_text::font_system().write().expect("write font system");
        let raw = font_system.raw();
        let mut buffer = cosmic_text::Buffer::new(
            raw,
            cosmic_text::Metrics::new(metrics.font_size, line_height.max(f32::MIN_POSITIVE)),
        );
        buffer.set_size(raw, Some(max_width), Some(f32::INFINITY));
        buffer.set_text(
            raw,
            error,
            &iced_text::to_attributes(font),
            iced_text::to_shaping(Shaping::default(), error),
            None,
        );
        let _ = iced_text::align(&mut buffer, raw, TextAlignment::Center);
        let (bounds, _) = iced_text::measure(&buffer);
        let lines = buffer
            .layout_runs()
            .map(|run| CachedRunLine {
                glyphs: run.glyphs.to_vec(),
                line_y_round: run.line_y.round() as i32,
            })
            .collect::<Vec<_>>();
        (lines, bounds)
    };
    let origin_x = rect.x + rect.width / 2.0 - bounds.width / 2.0;
    let origin_y = rect.y + rect.height / 2.0 - bounds.height / 2.0;
    cache.draw_lines(
        pixels,
        width,
        height,
        clip,
        origin_x,
        origin_y,
        &lines,
        Rgb {
            r: color.r,
            g: color.g,
            b: color.b,
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn flush_run(
    app: &TerminalApp,
    cache: &mut SoftwareRenderer,
    pixels: &mut [u8],
    width: usize,
    height: usize,
    clip: RectPx,
    rect: Rectangle,
    y: f32,
    metrics: CellMetrics,
    run: &mut String,
    run_start_col: usize,
    run_style: &mut Option<RunStyle>,
) {
    let Some(style) = run_style.take() else {
        run.clear();
        return;
    };
    if run.is_empty() || run.chars().all(|ch| ch == ' ') {
        run.clear();
        return;
    }
    let font = style_font(app.font_family, style.bold, style.italic);
    let x = rect.x + run_start_col as f32 * metrics.width;
    cache.draw_run(
        pixels, width, height, clip, x, y, run, style.fg, font, metrics,
    );
    run.clear();
}

fn iced_rgb(color: Rgb) -> Color {
    Color::from_rgb8(color.r, color.g, color.b)
}

fn fill_quad<Renderer: iced_core::Renderer>(
    renderer: &mut Renderer,
    bounds: Rectangle,
    color: Color,
) {
    let quad = renderer::Quad {
        bounds,
        ..renderer::Quad::default()
    };
    renderer.fill_quad(quad, foxycat_ui::iced::Background::Color(color));
}

fn draw_image_tile<Renderer: core_image::Renderer<Handle = Handle>>(
    renderer: &mut Renderer,
    handle: &Handle,
    bounds: Rectangle,
) {
    let image = CoreImage {
        handle: handle.clone(),
        filter_method: core_image::FilterMethod::Nearest,
        rotation: 0.0.into(),
        border_radius: Default::default(),
        opacity: 1.0,
        snap: true,
    };
    core_image::Renderer::draw_image(renderer, image, bounds, bounds);
}

fn absolute_rect(bounds: Rectangle, local: Rectangle) -> Rectangle {
    Rectangle::new(
        Point::new(bounds.x + local.x, bounds.y + local.y),
        local.size(),
    )
}

fn draw_focus_border_quads<Renderer: iced_core::Renderer>(
    renderer: &mut Renderer,
    bounds: Rectangle,
    rect: Rectangle,
    color: Color,
) {
    let thickness = 1.5;
    let rects = [
        Rectangle::new(Point::new(rect.x, rect.y), Size::new(rect.width, thickness)),
        Rectangle::new(
            Point::new(rect.x, rect.y + rect.height - thickness),
            Size::new(rect.width, thickness),
        ),
        Rectangle::new(
            Point::new(rect.x, rect.y),
            Size::new(thickness, rect.height),
        ),
        Rectangle::new(
            Point::new(rect.x + rect.width - thickness, rect.y),
            Size::new(thickness, rect.height),
        ),
    ];
    for local in rects {
        fill_quad(renderer, absolute_rect(bounds, local), color);
    }
}

#[derive(Default)]
struct TerminalImageState {
    cache: RefCell<SoftwareRenderer>,
}

struct TerminalImage<'a> {
    app: &'a TerminalApp,
    last_mouse_interaction: Option<mouse::Interaction>,
}

impl<'a> Widget<Message, Theme, Renderer> for TerminalImage<'a>
where
    Renderer: core_image::Renderer<Handle = Handle>,
{
    fn tag(&self) -> tree::Tag {
        struct Tag;
        tree::Tag::of::<Tag>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TerminalImageState::default())
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fill,
        }
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fill)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if let Some(action) = self.app.canvas_event(event, bounds, cursor) {
            let (message, redraw_request, event_status) = action.into_inner();
            shell.request_redraw_at(redraw_request);
            if let Some(message) = message {
                shell.publish(message);
            }
            if event_status == foxycat_ui::iced::event::Status::Captured {
                shell.capture_event();
            }
        }

        let input_method = self.app.ime_input_method();
        shell.request_input_method(&input_method);

        let is_redraw_request = matches!(event, Event::Window(WindowEvent::RedrawRequested(_now)),);
        if shell.redraw_request() != window::RedrawRequest::NextFrame {
            let mouse_interaction =
                self.mouse_interaction(tree, layout, cursor, viewport, renderer);
            if is_redraw_request {
                self.last_mouse_interaction = Some(mouse_interaction);
            } else if self
                .last_mouse_interaction
                .is_some_and(|last| last != mouse_interaction)
            {
                shell.request_redraw();
            }
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        self.app.canvas_mouse_interaction(layout.bounds(), cursor)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if bounds.width < 1.0 || bounds.height < 1.0 {
            return;
        }
        let app = self.app;
        let state = tree.state.downcast_ref::<TerminalImageState>();
        let mut cache = state.cache.borrow_mut();
        cache.begin_frame();

        fill_quad(renderer, bounds, iced_rgb(app.palette.background));
        let canvas_clip = RectPx {
            x0: 0,
            y0: 0,
            x1: bounds.width.round() as i32,
            y1: bounds.height.round() as i32,
        };
        let layouts = app.active_layouts();
        let multi_pane = layouts.len() > 1;
        let cursor_visible = app.blink_visible;
        for layout in &layouts {
            let rect = grid_pixel_rect(layout.rect, app.metrics);
            let clip = RectPx::from_rect(rect).intersect(canvas_clip);
            if clip.is_empty() {
                continue;
            }
            let Some(pane) = app.panes.get(&layout.pane) else {
                continue;
            };
            let focused = pane.id == app.workspace.active_pane();
            if let Some(error) = &pane.error {
                let handle = cache.error_tile(app, error, clip, app.metrics);
                let tile_bounds = Rectangle::new(
                    Point::new(bounds.x + clip.x0 as f32, bounds.y + clip.y0 as f32),
                    Size::new((clip.x1 - clip.x0) as f32, (clip.y1 - clip.y0) as f32),
                );
                draw_image_tile(renderer, &handle, tile_bounds);
            } else {
                let batches =
                    cache.build_pane(app, pane, rect, clip, app.metrics, focused, cursor_visible);
                for row in batches.rows {
                    let tile_bounds = Rectangle::new(
                        Point::new(bounds.x + row.x as f32, bounds.y + row.y as f32),
                        Size::new(row.width as f32, row.height as f32),
                    );
                    draw_image_tile(renderer, &row.handle, tile_bounds);
                }
                for (local, color) in batches.quads {
                    fill_quad(
                        renderer,
                        absolute_rect(bounds, local),
                        Color::from_rgb8(color[0], color[1], color[2]),
                    );
                }
            }
            if multi_pane && focused {
                draw_focus_border_quads(
                    renderer,
                    bounds,
                    rect,
                    token_color(app.tokens.colors.focus_ring),
                );
            }
        }

        let divider_color = token_color(style::mix(
            app.tokens.colors.background,
            app.tokens.colors.border,
            0.35,
        ));
        for divider in app.active_dividers() {
            let area = grid_pixel_rect(divider.area, app.metrics);
            let local = match divider.direction {
                SplitDirection::Vertical => Rectangle::new(
                    Point::new(
                        area.x + divider.position as f32 * app.metrics.width,
                        area.y + divider.span_start as f32 * app.metrics.height,
                    ),
                    Size::new(
                        1.0,
                        (divider.span_length as f32 * app.metrics.height).max(1.0),
                    ),
                ),
                SplitDirection::Horizontal => Rectangle::new(
                    Point::new(
                        area.x + divider.span_start as f32 * app.metrics.width,
                        area.y + divider.position as f32 * app.metrics.height,
                    ),
                    Size::new(
                        (divider.span_length as f32 * app.metrics.width).max(1.0),
                        1.0,
                    ),
                ),
            };
            fill_quad(renderer, absolute_rect(bounds, local), divider_color);
        }
        cache.end_frame();
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        _layout: Layout<'_>,
        _renderer: &Renderer,
        _operation: &mut dyn Operation,
    ) {
    }
}

pub(crate) fn view_terminal<'a>(app: &'a TerminalApp) -> Element<'a, Message> {
    use components::ActionButtonOptions;
    use foxycat_ui::iced::widget::{column, container, row, scrollable, text};
    use foxycat_ui::{components, icons, style};

    let tokens = &app.tokens;
    let tab_height = app.tab_bar_height;
    let body_size = tokens.typography.font_size_body;
    let gap = tokens.spacing.xs;

    let mut tab_widgets: Vec<Element<'a, Message>> = Vec::new();
    for (index, tab) in app.workspace.tabs.iter().enumerate() {
        let active = index == app.workspace.active_tab;
        let title = app.tab_title(tab);
        let truncated = crate::app::truncate_tab_title(&title, 24);
        let tab_content = row![
            icons::icon_from(tokens, |icons| &icons.terminal)
                .width(14.0)
                .height(14.0),
            text(truncated).size(body_size),
        ]
        .spacing(gap)
        .align_y(Alignment::Center);
        let tab_button = components::action_button(
            tokens,
            tab_content,
            Message::SelectTab(index),
            ActionButtonOptions::toggle(active).padding([4.0, 8.0]),
        );
        let close_button = components::icon_button_sized(
            tokens,
            icons::icon_handle(&tokens.icons.close),
            14.0,
            5.0,
            Message::CloseTab(index),
            false,
        );
        tab_widgets.push(
            row![tab_button, close_button]
                .spacing(1.0)
                .align_y(Alignment::Center)
                .into(),
        );
    }
    let plus_handle = Handle::from_bytes(TAB_PLUS_ICON);
    let new_tab_button =
        components::icon_button_sized(tokens, plus_handle, 14.0, 5.0, Message::NewTab, false);
    tab_widgets.push(new_tab_button.into());

    let tab_row = row(tab_widgets)
        .spacing(tokens.spacing.small)
        .align_y(Alignment::Center);
    let tab_scroll = scrollable(tab_row)
        .horizontal()
        .width(Length::Fill)
        .height(Length::Fill);
    let tab_bar_tokens = tokens.clone();
    let tab_bar = container(tab_scroll)
        .width(Length::Fill)
        .height(Length::Fixed(tab_height))
        .padding([4.0, 8.0])
        .style(move |_| tab_bar_style(&tab_bar_tokens));

    let app_view = Element::new(TerminalImage {
        app,
        last_mouse_interaction: None,
    });
    let root_tokens = tokens.clone();
    container(
        column![tab_bar, app_view]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| style::background(&root_tokens))
    .into()
}
