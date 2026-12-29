//! Canvas rendering for terminal cells, tabs, selection, cursor, focus, and
//! scrollback indicator (`SPEC-TERM-001` FR-TERM-005/006/009/010/015).

use alacritty_terminal::grid::{Dimensions, Indexed};
use alacritty_terminal::index::{Column, Line, Point as GridPoint};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use foxycat_ui::iced::alignment;
use foxycat_ui::iced::font::{Family, Font, Style as FontSlant};
use foxycat_ui::iced::mouse;
use foxycat_ui::iced::widget::canvas::{self, Program};
use foxycat_ui::iced::widget::text::{LineHeight, Shaping};
use foxycat_ui::iced::{
    Alignment, Background, Border, Color, Element, Length, Pixels, Point, Rectangle, Renderer,
    Size, Theme,
};
use foxycat_ui::{style, theme::Theme as FoxyTheme};
use iced_core::text::Alignment as TextAlignment;
use iced_core::{
    Clipboard, Event, Layout, Shell, Vector, Widget, layout, overlay, renderer,
    widget::{Operation, Tree, tree},
};

use crate::app::{Message, TerminalApp};
use crate::model::{DividerLayout, GridRect, SplitDirection};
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

fn tab_bar_style(tokens: &FoxyTheme) -> foxycat_ui::iced::widget::container::Style {
    foxycat_ui::iced::widget::container::Style {
        text_color: Some(token_color(tokens.colors.text)),
        background: Some(Background::Color(token_color(tokens.colors.surface))),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

fn iced_color(rgb: Rgb) -> Color {
    Color::from_rgb8(rgb.r, rgb.g, rgb.b)
}

fn token_color(color: foxycat_ui::theme::Color) -> Color {
    Color::from_rgba8(color.r, color.g, color.b, f32::from(color.a) / 255.0)
}

fn grid_pixel_rect(grid: GridRect, metrics: CellMetrics) -> Rectangle {
    Rectangle {
        x: grid.x as f32 * metrics.width,
        y: grid.y as f32 * metrics.height,
        width: grid.width as f32 * metrics.width,
        height: grid.height as f32 * metrics.height,
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_text(
    frame: &mut canvas::Frame,
    content: String,
    position: Point,
    max_width: f32,
    color: Rgb,
    font: Font,
    metrics: CellMetrics,
    align_x: TextAlignment,
) {
    frame.fill_text(canvas::Text {
        content,
        position,
        max_width,
        color: iced_color(color),
        size: Pixels(metrics.font_size),
        line_height: LineHeight::Relative(metrics.height / metrics.font_size.max(1.0) * 0.98),
        font,
        align_x,
        align_y: alignment::Vertical::Top,
        shaping: Shaping::default(),
    });
}

#[derive(Debug, Clone, PartialEq)]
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

#[allow(clippy::too_many_arguments)]
fn draw_pane_content(
    app: &TerminalApp,
    frame: &mut canvas::Frame,
    pane: &Pane,
    rect: Rectangle,
    metrics: CellMetrics,
    cursor_visible: bool,
    show_focus_border: bool,
    focused: bool,
) {
    let background = app.palette.background;
    let background_color = iced_color(background);
    frame.fill_rectangle(rect.position(), rect.size(), background_color);

    if let Some(error) = &pane.error {
        let error_color = token_color(app.tokens.colors.error);
        let font = style_font(app.font_family, false, false);
        frame.fill_text(canvas::Text {
            content: error.clone(),
            position: Point::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0),
            max_width: (rect.width - 32.0).max(32.0),
            color: error_color,
            size: Pixels(metrics.font_size),
            line_height: LineHeight::Relative(1.3),
            font,
            align_x: TextAlignment::Center,
            align_y: alignment::Vertical::Center,
            shaping: Shaping::default(),
        });
        if show_focus_border {
            draw_focus_border(app, frame, rect, focused);
        }
        return;
    }

    let Some(()) = pane.with_term(|term| {
        let columns = term.columns();
        let rows = term.screen_lines();
        let offset = term.grid().display_offset();
        let blinking = term.cursor_style().blinking;
        let cursor_visible = focused && (!blinking || cursor_visible);
        let content = term.renderable_content();
        let cursor = content.cursor;
        let selection = content.selection;
        let shape = cursor.shape;
        let colors = content.colors;
        let mode = content.mode;
        let _ = mode;
        let grid = term.grid();

        let cursor_pixel = |point: GridPoint| {
            let col = point.column.0.min(columns.saturating_sub(1));
            Point::new(
                rect.x + col as f32 * metrics.width,
                rect.y + (point.line.0 + offset as i32) as f32 * metrics.height,
            )
        };
        let cursor_point = GridPoint::new(cursor.point.line, cursor.point.column);

        // Backgrounds, selection, cursor block, underline/strikeout.
        for row in 0..rows {
            let line = Line(row as i32 - offset as i32);
            let grid_row = &grid[line];
            let y = rect.y + row as f32 * metrics.height;
            for column in 0..columns {
                let col = Column(column);
                let cell = &grid_row[col];
                let point = GridPoint::new(line, col);
                let frame_cell = Indexed { point, cell };
                let selected =
                    selection.is_some_and(|range| range.contains_cell(&frame_cell, point, shape));
                let is_spacer = cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
                if is_spacer {
                    continue;
                }
                let wide = cell.flags.contains(Flags::WIDE_CHAR) && column + 1 < columns;
                let width_cells = if wide { 2.0 } else { 1.0 };
                let x = rect.x + column as f32 * metrics.width;
                let cell_width = metrics.width * width_cells;
                let (fg, bg) = app.palette.cell_colors(cell, colors);
                let block_cursor =
                    cursor_visible && shape == CursorShape::Block && point == cursor_point;
                let fill = if block_cursor {
                    Some(app.palette.cursor)
                } else if selected {
                    Some(app.palette.selection_background)
                } else if bg != background {
                    Some(bg)
                } else {
                    None
                };
                if let Some(fill) = fill {
                    frame.fill_rectangle(
                        Point::new(x, y),
                        Size::new(cell_width, metrics.height),
                        iced_color(fill),
                    );
                }

                let hidden = cell.flags.contains(Flags::HIDDEN);
                if hidden {
                    continue;
                }
                let line_color = if let Some(color) = cell.underline_color() {
                    app.palette.resolve(color, colors)
                } else {
                    fg
                };
                let underline_height = (metrics.font_size * 0.08).max(1.0);
                if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                    frame.fill_rectangle(
                        Point::new(x, y + metrics.height - underline_height),
                        Size::new(cell_width, underline_height),
                        iced_color(line_color),
                    );
                    if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
                        frame.fill_rectangle(
                            Point::new(x, y + metrics.height - underline_height * 2.5),
                            Size::new(cell_width, underline_height),
                            iced_color(line_color),
                        );
                    }
                }
                if cell.flags.contains(Flags::STRIKEOUT) {
                    frame.fill_rectangle(
                        Point::new(x, y + metrics.height * 0.5),
                        Size::new(cell_width, underline_height.max(1.0)),
                        iced_color(line_color),
                    );
                }
            }
        }

        // Text runs with style grouping, wide/combining handling and fallback.
        for row in 0..rows {
            let line = Line(row as i32 - offset as i32);
            let grid_row = &grid[line];
            let y = rect.y + row as f32 * metrics.height;
            let mut run = String::new();
            let mut run_start_col = 0usize;
            let mut run_style: Option<RunStyle> = None;
            let flush = |frame: &mut canvas::Frame,
                         run: &mut String,
                         run_start_col: usize,
                         style: &mut Option<RunStyle>| {
                let Some(style) = style.take() else {
                    return;
                };
                if run.is_empty() {
                    return;
                }
                let font = style_font(app.font_family, style.bold, style.italic);
                let text = std::mem::take(run);
                let x = rect.x + run_start_col as f32 * metrics.width;
                fill_text(
                    frame,
                    text,
                    Point::new(x, y),
                    f32::INFINITY,
                    style.fg,
                    font,
                    metrics,
                    TextAlignment::Left,
                );
            };
            for column in 0..columns {
                let col = Column(column);
                let cell = &grid_row[col];
                let point = GridPoint::new(line, col);
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let hidden = cell.flags.contains(Flags::HIDDEN);
                let wide = cell.flags.contains(Flags::WIDE_CHAR);
                if hidden || wide || (cell.c == ' ' && cell.zerowidth().is_none()) {
                    flush(frame, &mut run, run_start_col, &mut run_style);
                    if wide && !hidden {
                        let (fg, _) = app.palette.cell_colors(cell, colors);
                        let fg = if cursor_visible
                            && shape == CursorShape::Block
                            && point == cursor_point
                        {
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
                        let x = rect.x + column as f32 * metrics.width;
                        fill_text(
                            frame,
                            content,
                            Point::new(x, y),
                            f32::INFINITY,
                            fg,
                            font,
                            metrics,
                            TextAlignment::Left,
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
                let style = RunStyle {
                    fg,
                    bold: cell.flags.contains(Flags::BOLD),
                    italic: cell.flags.contains(Flags::ITALIC),
                };
                if run_style.as_ref() != Some(&style) {
                    flush(frame, &mut run, run_start_col, &mut run_style);
                    run_start_col = column;
                    run_style = Some(style);
                }
                run.push(cell.c);
                if let Some(zerowidth) = cell.zerowidth() {
                    for ch in zerowidth {
                        run.push(*ch);
                    }
                }
            }
            flush(frame, &mut run, run_start_col, &mut run_style);
        }

        // Beam/underline/hollow-block cursor shapes.
        if cursor_visible && shape != CursorShape::Block && shape != CursorShape::Hidden {
            let position = cursor_pixel(cursor_point);
            let width = metrics.width;
            let height = metrics.height;
            let color = iced_color(app.palette.cursor);
            match shape {
                CursorShape::Beam => {
                    let beam = (metrics.font_size * 0.12).max(1.5);
                    frame.fill_rectangle(
                        Point::new(position.x, position.y),
                        Size::new(beam, height),
                        color,
                    );
                }
                CursorShape::Underline => {
                    let underline = (metrics.font_size * 0.12).max(1.5);
                    frame.fill_rectangle(
                        Point::new(position.x, position.y + height - underline),
                        Size::new(width, underline),
                        color,
                    );
                }
                CursorShape::HollowBlock => {
                    let thickness = 1.0;
                    frame.fill_rectangle(
                        Point::new(position.x, position.y),
                        Size::new(width, thickness),
                        color,
                    );
                    frame.fill_rectangle(
                        Point::new(position.x, position.y + height - thickness),
                        Size::new(width, thickness),
                        color,
                    );
                    frame.fill_rectangle(
                        Point::new(position.x, position.y),
                        Size::new(thickness, height),
                        color,
                    );
                    frame.fill_rectangle(
                        Point::new(position.x + width - thickness, position.y),
                        Size::new(thickness, height),
                        color,
                    );
                }
                _ => {}
            }
        }

        // Scrollback position indicator while scrolled away from the bottom.
        if offset > 0 {
            let history = grid.history_size();
            let total = history + rows;
            if total > rows {
                let track_x = rect.x + rect.width - 4.0;
                let track_width = 3.0;
                let track_fill = app.palette.selection_background;
                frame.fill_rectangle(
                    Point::new(track_x, rect.y),
                    Size::new(track_width, rect.height),
                    iced_color(track_fill),
                );
                let thumb_height = (rect.height * rows as f32 / total as f32).max(10.0);
                let available = (rect.height - thumb_height).max(0.0);
                let progress = (history.saturating_sub(offset)) as f32 / history.max(1) as f32;
                let thumb_y = rect.y + available * progress;
                frame.fill_rectangle(
                    Point::new(track_x, thumb_y),
                    Size::new(track_width, thumb_height),
                    iced_color(app.palette.cursor),
                );
            }
        }
    }) else {
        if show_focus_border {
            draw_focus_border(app, frame, rect, focused);
        }
        return;
    };

    if show_focus_border {
        draw_focus_border(app, frame, rect, focused);
    }
}

fn draw_focus_border(app: &TerminalApp, frame: &mut canvas::Frame, rect: Rectangle, focused: bool) {
    if !focused {
        return;
    }
    let color = token_color(app.tokens.colors.focus_ring);
    let thickness = 1.5;
    frame.fill_rectangle(
        Point::new(rect.x, rect.y),
        Size::new(rect.width, thickness),
        color,
    );
    frame.fill_rectangle(
        Point::new(rect.x, rect.y + rect.height - thickness),
        Size::new(rect.width, thickness),
        color,
    );
    frame.fill_rectangle(
        Point::new(rect.x, rect.y),
        Size::new(thickness, rect.height),
        color,
    );
    frame.fill_rectangle(
        Point::new(rect.x + rect.width - thickness, rect.y),
        Size::new(thickness, rect.height),
        color,
    );
}

fn draw_dividers(
    app: &TerminalApp,
    frame: &mut canvas::Frame,
    dividers: &[DividerLayout],
    metrics: CellMetrics,
) {
    let color = token_color(style::mix(
        app.tokens.colors.background,
        app.tokens.colors.border,
        0.35,
    ));
    for divider in dividers {
        let area = grid_pixel_rect(divider.area, metrics);
        match divider.direction {
            SplitDirection::Vertical => {
                let x = area.x + divider.position as f32 * metrics.width;
                let y = area.y + divider.span_start as f32 * metrics.height;
                let height = divider.span_length as f32 * metrics.height;
                frame.fill_rectangle(Point::new(x, y), Size::new(1.0, height), color);
            }
            SplitDirection::Horizontal => {
                let x = area.x + divider.span_start as f32 * metrics.width;
                let y = area.y + divider.position as f32 * metrics.height;
                let width = divider.span_length as f32 * metrics.width;
                frame.fill_rectangle(Point::new(x, y), Size::new(width, 1.0), color);
            }
        }
    }
}

pub fn draw_terminal_canvas(app: &TerminalApp, frame: &mut canvas::Frame, size: Size) {
    frame.fill_rectangle(Point::ORIGIN, size, iced_color(app.palette.background));
    let layouts = app.active_layouts();
    let multi_pane = layouts.len() > 1;
    let cursor_visible = app.blink_visible;
    for layout in &layouts {
        let rect = grid_pixel_rect(layout.rect, app.metrics);
        let Some(pane) = app.panes.get(&layout.pane) else {
            continue;
        };
        let focused = pane.id == app.workspace.active_pane();
        let show_focus_border = multi_pane;
        frame.with_clip(rect, |frame| {
            draw_pane_content(
                app,
                frame,
                pane,
                rect,
                app.metrics,
                cursor_visible,
                show_focus_border,
                focused,
            );
        });
    }
    draw_dividers(app, frame, &app.active_dividers(), app.metrics);
}

pub struct TerminalCanvas<'a> {
    pub app: &'a TerminalApp,
}

impl Program<Message> for TerminalCanvas<'_> {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &foxycat_ui::iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        self.app.canvas_event(event, bounds, cursor)
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        draw_terminal_canvas(self.app, &mut frame, bounds.size());
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        self.app.canvas_mouse_interaction(bounds, cursor)
    }
}

/// Wrapper around the terminal canvas that requests IME text input for the
/// focused window (`FR-TERM-017`) while delegating all widget behavior to the
/// inner canvas.
struct ImeCanvas<'a> {
    canvas: foxycat_ui::iced::widget::Canvas<TerminalCanvas<'a>, Message>,
    app: &'a TerminalApp,
}

impl<'a> Widget<Message, Theme, Renderer> for ImeCanvas<'a> {
    fn size(&self) -> Size<Length> {
        self.canvas.size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.canvas.size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.canvas.layout(tree, renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.canvas
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn tag(&self) -> tree::Tag {
        self.canvas.tag()
    }

    fn state(&self) -> tree::State {
        self.canvas.state()
    }

    fn children(&self) -> Vec<Tree> {
        self.canvas.children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.canvas.diff(tree);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.canvas.operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.canvas.update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
        let input_method = self.app.ime_input_method();
        shell.request_input_method(&input_method);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.canvas
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.canvas
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

pub(crate) fn view_terminal<'a>(app: &'a TerminalApp) -> Element<'a, Message> {
    use components::ActionButtonOptions;
    use foxycat_ui::iced::widget::canvas as canvas_widget;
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
    let plus_handle = foxycat_ui::iced::widget::image::Handle::from_bytes(TAB_PLUS_ICON);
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

    let app_canvas = Element::new(ImeCanvas {
        canvas: canvas_widget(TerminalCanvas { app })
            .width(Length::Fill)
            .height(Length::Fill),
        app,
    });
    let root_tokens = tokens.clone();
    container(
        column![tab_bar, app_canvas]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| style::background(&root_tokens))
    .into()
}
