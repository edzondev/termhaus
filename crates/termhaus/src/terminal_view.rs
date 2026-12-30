//! The terminal pane: draws the screen of the session and sends it what the user types.

use std::ops::Range;

use alacritty_terminal::{
    event::EventListener,
    index::Point as Position,
    term::{
        Term, TermMode,
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};
use gpui::{
    App, AppContext, BorderStyle, Bounds, Context, ElementInputHandler, EntityInputHandler,
    FocusHandle, Hsla, InteractiveElement, IntoElement, KeyDownEvent, PaintQuad, ParentElement,
    Pixels, Point, Render, ShapedLine, SharedString, Size, StrikethroughStyle, Styled, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, canvas, div, fill, font, outline, point, px,
    size,
};

use crate::{
    keys,
    session::{GridSize, Session},
    shell, theme,
};

/// Part of every version of Windows.
const FONT: &str = "Consolas";
const FONT_SIZE: Pixels = px(14.);
const PADDING: Pixels = px(6.);
/// Combining marks per cell. No language comes close, but a program can pile up millions.
const MAX_MARKS: usize = 9;

pub struct TerminalView {
    focus: FocusHandle,
    pane: Pane,
}

enum Pane {
    /// The shell is on its way. Keeps what is typed until then.
    Starting(Vec<u8>),
    Running(Session),
    Failed(SharedString),
}

impl TerminalView {
    /// Starts a shell, unless something has already failed.
    pub fn new(failure: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // The cursor looks different in the active window.
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();

        let pane = match failure {
            Some(failure) => Pane::Failed(failure.into()),
            None => {
                Self::start_shell(window, cx);
                Pane::Starting(Vec::new())
            }
        };
        Self { focus, pane }
    }

    fn start_shell(window: &mut Window, cx: &mut Context<Self>) {
        let area = window.viewport_size();
        let area = size(area.width - PADDING * 2., area.height - PADDING * 2.);
        let cell = Metrics::measure(window).cell;
        let grid = GridSize::fit(area, cell, window.scale_factor());
        // In the background, because looking for the shell and creating its process can take long,
        // for example with a network drive in PATH or an antivirus.
        let start =
            cx.background_spawn(async move { Session::start_first(&shell::installed(), grid) });
        cx.spawn_in(window, async move |view, cx| {
            let (pane, updates) = match start.await {
                Ok((session, updates)) => (Pane::Running(session), Some(updates)),
                Err(failure) => (Pane::Failed(failure.into()), None),
            };
            let shown = view.update(cx, |view, cx| view.show(pane, cx));
            let (Ok(()), Some(updates)) = (shown, updates) else {
                return;
            };
            while updates.recv().await.is_ok() {
                if view.update(cx, |view, cx| view.refresh(cx)).is_err() {
                    return;
                }
            }
            // The shell has exited. Without windows, so does Termhaus.
            let _ = view.update_in(cx, |_, window, _| window.remove_window());
        })
        .detach();
    }

    fn show(&mut self, pane: Pane, cx: &mut Context<Self>) {
        if let (Pane::Running(session), Pane::Starting(typed)) = (&pane, &mut self.pane) {
            session.input(std::mem::take(typed));
        }
        self.pane = pane;
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Pane::Running(session) = &self.pane {
            session.answer_queries();
        }
        cx.notify();
    }

    fn send(&mut self, bytes: Vec<u8>) {
        match &mut self.pane {
            Pane::Starting(typed) => typed.extend(bytes),
            Pane::Running(session) => session.input(bytes),
            Pane::Failed(_) => {}
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // AltGr and dead keys look like shortcuts, but they write text.
        if event.prefer_character_input {
            return;
        }
        let application_cursor = match &self.pane {
            Pane::Running(session) => {
                session.read_screen(|screen| screen.mode().contains(TermMode::APP_CURSOR))
            }
            _ => false,
        };
        if let Some(bytes) = keys::encode(&event.keystroke, application_cursor) {
            self.send(bytes);
            cx.stop_propagation();
        }
    }

    /// Adapts the session to the available area and prepares what to paint.
    fn layout(&mut self, bounds: Bounds<Pixels>, window: &Window) -> Frame {
        let metrics = Metrics::measure(window);
        let Pane::Running(session) = &mut self.pane else {
            return Frame::default();
        };
        let grid = GridSize::fit(bounds.size, metrics.cell, window.scale_factor());
        session.resize(grid);
        let content =
            session.read_screen(|screen| visible_content(screen, window.is_window_active()));

        let bounds_of = |position: Position, width: usize| Bounds {
            origin: metrics.origin_of(position, bounds.origin),
            size: size(metrics.cell.width * width as f32, metrics.cell.height),
        };
        // Up to the edges of the window, beyond the cells.
        let background = fill(bounds.dilate(PADDING), to_gpui(content.background));
        let mut frame = Frame {
            backgrounds: vec![background],
            line_height: metrics.cell.height,
            ..Default::default()
        };
        for run in content.runs {
            let bounds = bounds_of(run.start, run.width);
            if run.style.background != content.background {
                let background = fill(bounds, to_gpui(run.style.background));
                frame.backgrounds.push(background);
            }
            if run.has_ink() {
                let line = run.shape(&metrics, window);
                frame.text.push((bounds.origin, line));
            }
        }
        frame.cursor = content.cursor.map(|cursor| {
            let bounds = bounds_of(cursor.position, cursor.width);
            let thickness = px(2.);
            match cursor.shape {
                CursorShape::Beam => {
                    let size = size(thickness, bounds.size.height);
                    fill(Bounds { size, ..bounds }, to_gpui(cursor.color))
                }
                CursorShape::Underline => {
                    let size = size(bounds.size.width, thickness);
                    let origin = point(bounds.origin.x, bounds.bottom() - thickness);
                    fill(Bounds { origin, size }, to_gpui(cursor.color))
                }
                _ => outline(bounds, to_gpui(cursor.color), BorderStyle::Solid),
            }
        });
        frame
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let content = match &self.pane {
            Pane::Failed(failure) => failure.clone().into_any_element(),
            _ => canvas(
                {
                    let view = view.clone();
                    move |bounds, window, cx| view.update(cx, |view, _| view.layout(bounds, window))
                },
                move |bounds, frame, window, cx| {
                    let focus = view.read(cx).focus.clone();
                    window.handle_input(&focus, ElementInputHandler::new(bounds, view), cx);
                    frame.paint(window, cx);
                },
            )
            .size_full()
            .into_any_element(),
        };
        div()
            .size_full()
            .p(PADDING)
            .bg(to_gpui(theme::BACKGROUND))
            .text_color(to_gpui(theme::FOREGROUND))
            .text_size(FONT_SIZE)
            .font_family(FONT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .child(content)
    }
}

/// Receives the text that the keyboard writes, after layouts, dead keys and input methods.
///
/// A terminal has no document to offer, so most of it is empty.
impl EntityInputHandler for TerminalView {
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.send(text.as_bytes().to_vec());
    }

    /// Where input methods place their window: at the cursor.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let Pane::Running(session) = &self.pane else {
            return None;
        };
        let metrics = Metrics::measure(window);
        let cursor = session.read_screen(|screen| screen.grid().cursor.point);
        Some(Bounds {
            origin: metrics.origin_of(cursor, element_bounds.origin),
            size: metrics.cell,
        })
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// The size of the text.
struct Metrics {
    font_size: Pixels,
    cell: Size<Pixels>,
}

impl Metrics {
    /// Picks the font size nearest to `FONT_SIZE` whose cells are a whole number of device pixels
    /// wide. Then all glyphs are evenly spaced and backgrounds have no seams.
    fn measure(window: &Window) -> Self {
        let text = window.text_system();
        let scale = window.scale_factor();
        let font = text.resolve_font(&font(FONT));
        let advance = text
            .em_advance(font, FONT_SIZE)
            .unwrap_or(FONT_SIZE * 0.55)
            .max(px(1.));
        let width = (advance * scale).round().max(px(1.)) / scale;
        let font_size = FONT_SIZE * (width / advance);
        // The descent is negative on Windows.
        let height = text.ascent(font, font_size) + text.descent(font, font_size).abs();
        let height = (height * scale).ceil().max(px(1.)) / scale;
        Self {
            font_size,
            cell: size(width, height),
        }
    }

    fn origin_of(&self, position: Position, origin: Point<Pixels>) -> Point<Pixels> {
        point(
            origin.x + self.cell.width * position.column.0 as f32,
            origin.y + self.cell.height * position.line.0 as f32,
        )
    }
}

/// Everything to paint, from back to front.
#[derive(Default)]
struct Frame {
    backgrounds: Vec<PaintQuad>,
    text: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<PaintQuad>,
    line_height: Pixels,
}

impl Frame {
    fn paint(self, window: &mut Window, cx: &mut App) {
        for background in self.backgrounds {
            window.paint_quad(background);
        }
        for (origin, line) in self.text {
            // It fails if a glyph can't be rasterized. The rest of the screen is still useful.
            let _ = line.paint(origin, self.line_height, TextAlign::Left, None, window, cx);
        }
        if let Some(cursor) = self.cursor {
            window.paint_quad(cursor);
        }
    }
}

/// What the screen shows.
struct Content {
    /// Programs can redefine it.
    background: Rgb,
    /// Only the ones that stand out from the background.
    runs: Vec<Run>,
    /// A solid block is part of the runs instead.
    cursor: Option<Cursor>,
}

/// Neighboring cells of a line that look the same.
#[derive(Debug, PartialEq)]
struct Run {
    start: Position,
    /// In cells.
    width: usize,
    text: String,
    style: Style,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Style {
    foreground: Rgb,
    background: Rgb,
    /// Only the ones that change the text itself.
    flags: Flags,
}

/// A cursor to draw over the text.
#[derive(Debug, PartialEq)]
struct Cursor {
    position: Position,
    width: usize,
    shape: CursorShape,
    color: Rgb,
}

fn visible_content<T: EventListener>(screen: &Term<T>, active: bool) -> Content {
    let content = screen.renderable_content();
    let cursor = content.cursor;
    let background = theme::resolve(Color::Named(NamedColor::Background), content.colors);
    let cursor_color = theme::resolve(Color::Named(NamedColor::Cursor), content.colors);
    let solid_cursor = active && cursor.shape == CursorShape::Block;

    let mut runs = Vec::<Run>::new();
    // Glyphs are placed one per cell. A run stops growing after a character that breaks the rule:
    // a wide one or one with combining marks.
    let mut one_per_cell = false;
    for cell in content.display_iter {
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        let mut style = Style::of(&cell, content.colors);
        if solid_cursor && cell.point == cursor.point {
            style.foreground = style.background;
            style.background = cursor_color;
        }
        let width = width_of(&cell);
        let marks = cell.zerowidth().unwrap_or_default();
        let marks = &marks[..marks.len().min(MAX_MARKS)];
        let character = if cell.c.is_control() { ' ' } else { cell.c };

        let last = runs.last_mut().filter(|run| {
            one_per_cell
                && run.style == style
                && run.start.line == cell.point.line
                && run.start.column + run.width == cell.point.column
        });
        if let Some(run) = last {
            run.width += width;
            run.text.push(character);
            run.text.extend(marks);
        } else {
            runs.push(Run {
                start: cell.point,
                width,
                text: [character].iter().chain(marks).collect(),
                style,
            });
        }
        one_per_cell = width == 1 && marks.is_empty();
    }
    runs.retain(|run| run.has_ink() || run.style.background != background);

    let shape = match cursor.shape {
        CursorShape::Hidden => None,
        CursorShape::Block if active => None,
        _ if !active => Some(CursorShape::HollowBlock),
        shape => Some(shape),
    };
    let cursor = shape.map(|shape| Cursor {
        position: cursor.point,
        width: width_of(&screen.grid()[cursor.point]),
        shape,
        color: cursor_color,
    });
    Content {
        background,
        runs,
        cursor,
    }
}

fn width_of(cell: &Cell) -> usize {
    1 + usize::from(cell.flags.contains(Flags::WIDE_CHAR))
}

impl Style {
    fn of(cell: &Cell, colors: &Colors) -> Self {
        let mut foreground = theme::resolve(cell.fg, colors);
        let mut background = theme::resolve(cell.bg, colors);
        if cell.flags.contains(Flags::DIM) {
            foreground = theme::dim(foreground);
        }
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut foreground, &mut background);
        }
        if cell.flags.contains(Flags::HIDDEN) {
            foreground = background;
        }
        let text_flags = Flags::BOLD_ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT;
        Self {
            foreground,
            background,
            flags: cell.flags & text_flags,
        }
    }
}

impl Run {
    fn has_ink(&self) -> bool {
        let lines = Flags::ALL_UNDERLINES | Flags::STRIKEOUT;
        self.style.flags.intersects(lines) || self.text.contains(|c| c != ' ')
    }

    fn shape(self, metrics: &Metrics, window: &Window) -> ShapedLine {
        let Style {
            foreground, flags, ..
        } = self.style;
        let color = to_gpui(foreground);
        let mut font = font(FONT);
        if flags.contains(Flags::BOLD) {
            font = font.bold();
        }
        if flags.contains(Flags::ITALIC) {
            font = font.italic();
        }
        let style = TextRun {
            len: self.text.len(),
            font,
            color,
            background_color: None,
            underline: flags
                .intersects(Flags::ALL_UNDERLINES)
                .then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy: flags.contains(Flags::UNDERCURL),
                }),
            strikethrough: flags
                .contains(Flags::STRIKEOUT)
                .then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                }),
        };
        window.text_system().shape_line(
            self.text.into(),
            metrics.font_size,
            &[style],
            Some(metrics.cell.width),
        )
    }
}

fn to_gpui(color: Rgb) -> Hsla {
    gpui::rgb(u32::from_be_bytes([0, color.r, color.g, color.b])).into()
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line},
        term::{Config, test::TermSize},
        vte::ansi::Processor,
    };

    use super::*;

    fn screen(output: &str) -> Term<VoidListener> {
        let mut screen = Term::new(Config::default(), &TermSize::new(20, 4), VoidListener);
        let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();
        parser.advance(&mut screen, output.as_bytes());
        screen
    }

    /// The line, column, width and text of every run, without the cursor.
    fn runs(output: &str) -> Vec<(i32, usize, usize, String)> {
        let content = visible_content(&screen(&format!("\x1b[?25l{output}")), true);
        let runs = content.runs.into_iter();
        runs.map(|run| {
            let Position { line, column } = run.start;
            (line.0, column.0, run.width, run.text.trim_end().to_owned())
        })
        .collect()
    }

    fn run(line: i32, column: usize, width: usize, text: &str) -> (i32, usize, usize, String) {
        (line, column, width, text.to_owned())
    }

    #[test]
    fn groups_cells_by_line_and_style() {
        assert_eq!(runs(""), []);
        assert_eq!(
            runs("one two\r\n\r\nthree"),
            [run(0, 0, 20, "one two"), run(2, 0, 20, "three")]
        );
        assert_eq!(
            runs("a\x1b[31mbc\x1b[md"),
            [run(0, 0, 1, "a"), run(0, 1, 2, "bc"), run(0, 3, 17, "d")]
        );
    }

    #[test]
    fn restarts_after_characters_that_are_not_one_per_cell() {
        assert_eq!(runs("a漢b"), [run(0, 0, 3, "a漢"), run(0, 3, 17, "b")]);
        assert_eq!(
            runs("e\u{301}x"),
            [run(0, 0, 1, "e\u{301}"), run(0, 1, 19, "x")]
        );
    }

    #[test]
    fn limits_the_combining_marks_of_a_cell() {
        let marks = |count| "\u{301}".repeat(count);
        assert_eq!(
            runs(&format!("e{}", marks(1000)))[0],
            run(0, 0, 1, &format!("e{}", marks(MAX_MARKS)))
        );
    }

    #[test]
    fn keeps_blanks_only_if_they_are_visible() {
        assert_eq!(runs("   "), []);
        assert_eq!(runs("\x1b[44m  "), [run(0, 0, 2, "")]);
        assert_eq!(runs("\x1b[4m  "), [run(0, 0, 2, "")]);
        // Inverse blanks show the foreground color.
        assert_eq!(runs("\x1b[7m  "), [run(0, 0, 2, "")]);
    }

    #[test]
    fn hides_the_text_of_hidden_cells() {
        let runs = visible_content(&screen("\x1b[8msecret"), false).runs;
        assert_eq!(runs[0].style.foreground, runs[0].style.background);
    }

    #[test]
    fn follows_the_background_that_programs_redefine() {
        let content = visible_content(&screen("\x1b[?25l\x1b]11;#ffeedd\x07text"), true);

        let redefined = Rgb {
            r: 0xff,
            g: 0xee,
            b: 0xdd,
        };
        assert_eq!(content.background, redefined);
        // The empty lines are just background.
        assert_eq!(content.runs.len(), 1);
        assert_eq!(content.runs[0].style.background, redefined);
    }

    #[test]
    fn draws_the_block_cursor_as_part_of_the_text() {
        let screen = screen("ab\x1b[D");
        let Content { runs, cursor, .. } = visible_content(&screen, true);

        assert_eq!(cursor, None);
        assert_eq!(runs[1].text, "b");
        assert_eq!(runs[1].style.foreground, theme::BACKGROUND);
        assert_eq!(runs[1].style.background, theme::FOREGROUND);
    }

    #[test]
    fn draws_other_cursors_apart() {
        let position = Position::new(Line(0), Column(2));
        let shape_of = |output: &str, active| {
            let content = visible_content(&screen(output), active);
            content.cursor.map(|cursor| {
                assert_eq!(cursor.position, position);
                (cursor.shape, cursor.width)
            })
        };

        assert_eq!(shape_of("ab", false), Some((CursorShape::HollowBlock, 1)));
        assert_eq!(shape_of("ab\x1b[6 q", true), Some((CursorShape::Beam, 1)));
        assert_eq!(
            shape_of("ab\x1b[4 q", true),
            Some((CursorShape::Underline, 1))
        );
        assert_eq!(
            shape_of("ab漢\x1b[2D", false),
            Some((CursorShape::HollowBlock, 2))
        );
        assert_eq!(shape_of("ab\x1b[?25l", false), None);
    }

    #[test]
    fn converts_colors() {
        assert_eq!(
            to_gpui(Rgb { r: 255, g: 0, b: 0 }),
            Hsla::from(gpui::rgb(0xff0000))
        );
    }
}
