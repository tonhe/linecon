//! Paints a terminal and routes input to it.

use crate::style::scrolling_menu;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{RegexIter, RegexSearch};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Event as UiEvent, EventFilter,
    FontFamily, FontId, Key, Modifiers, PointerButton, Rect, Sense, Stroke, StrokeKind, Ui,
};

use crate::keys::{self, MouseEvent};
use crate::pane::Pane;
use crate::style;
use crate::terminal::TermSize;
use crate::themes::{Rgb8, Theme};

pub const PADDING: f32 = 6.0;
/// The strip at the right edge of a pane that holds the scrollbar.
pub const SCROLLBAR_WIDTH: f32 = 12.0;

/// Search state for one pane.
#[derive(Default)]
pub struct Search {
    pub query: String,
    pub open: bool,
    /// Grid range of the current match, for highlighting.
    pub current: Option<(Point, Point)>,
    /// What was on the current match's rows when it was found, to know it again once
    /// output has moved it.
    pub(crate) current_text: String,
    pub no_match: bool,
    /// Which match the current one is, and how many there are in the scrollback.
    pub position: Option<(usize, usize)>,
    /// The text is not a pattern that can be read (only with `regex` on).
    pub bad_pattern: bool,
    /// There are more matches than are counted.
    pub uncounted: bool,
    /// Read the text as a regular expression instead of exactly as typed.
    pub regex: bool,
    /// Capital letters must match capital letters.
    pub match_case: bool,
    /// Where the bar was drawn and where the current match is, last frame.
    pub bar: Option<Rect>,
    pub match_rect: Option<Rect>,
}

/// Room kept between the search bar and the pane's edges.
const BAR_MARGIN: f32 = 8.0;
const BAR_WIDTH: f32 = 308.0;
const BAR_HEIGHT: f32 = 38.0;

/// Where the search bar goes in a pane: the top right corner, as wide as fits inside the
/// pane, and the bottom right instead when the current match is under it.
pub fn search_bar_rect(pane: Rect, current: Option<Rect>) -> Rect {
    let width = BAR_WIDTH.min((pane.width() - 2.0 * BAR_MARGIN).max(0.0));
    let at = |top: f32| {
        Rect::from_min_size(
            pos2(pane.right() - BAR_MARGIN - width, top),
            vec2(width, BAR_HEIGHT),
        )
    };
    let top = at(pane.top() + BAR_MARGIN);
    match current {
        Some(m) if m.intersects(top.expand(2.0)) => at(pane.bottom() - BAR_MARGIN - BAR_HEIGHT),
        _ => top,
    }
}

/// Screen rectangle of the current match's first line, if it is on screen.
pub fn match_rect(
    pane: &Pane,
    rect: Rect,
    font_size: f32,
    ui: &Ui,
    search: &Search,
) -> Option<Rect> {
    let (start, end) = search.current?;
    let cell = cell_size(ui, &mono_font(font_size, false, false));
    let core = pane.shared.core.lock().unwrap();
    let row = start.line.0 + core.term.grid().display_offset() as i32;
    if row < 0 || row >= core.term.screen_lines() as i32 {
        return None;
    }
    let last = if end.line == start.line {
        end.column.0
    } else {
        core.term.last_column().0
    };
    let origin = pos2(rect.left() + PADDING, rect.top() + PADDING);
    Some(Rect::from_min_max(
        pos2(
            origin.x + start.column.0 as f32 * cell.x,
            origin.y + row as f32 * cell.y,
        ),
        pos2(
            origin.x + (last + 1) as f32 * cell.x,
            origin.y + (row + 1) as f32 * cell.y,
        ),
    ))
}

/// The pattern the search engine is given for the typed text. It is escaped unless the
/// pattern toggle is on, and its case rule is stated outright, because the engine would
/// otherwise decide by itself from whether the text has a capital letter.
fn search_pattern(search: &Search) -> String {
    let case = if search.match_case { "(?-i)" } else { "(?i)" };
    if search.regex {
        return format!("{case}{}", search.query);
    }
    let mut out = String::from(case);
    for c in search.query.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Most matches marked at once, so a pattern that matches everything stays cheap.
const MAX_MARKS: usize = 1000;

/// Every match of the search in the lines on screen, in order.
pub fn visible_matches<T>(
    term: &alacritty_terminal::Term<T>,
    search: &Search,
) -> Vec<(Point, Point)> {
    if search.query.is_empty() {
        return Vec::new();
    }
    let Ok(mut regex) = RegexSearch::new(&search_pattern(search)) else {
        return Vec::new();
    };
    let offset = term.grid().display_offset() as i32;
    let start = Point::new(Line(-offset), Column(0));
    let end = Point::new(
        Line(term.screen_lines() as i32 - 1 - offset),
        term.last_column(),
    );
    RegexIter::new(start, end, Direction::Right, term, &mut regex)
        .take(MAX_MARKS)
        .map(|m| (*m.start(), *m.end()))
        .collect()
}

/// What the view wants the app to do.
#[derive(Default)]
pub struct ViewOutput {
    pub clicked: bool,
    /// Bytes typed here, for broadcast to other panes.
    pub typed: Vec<u8>,
    /// A multi-line paste waiting for confirmation.
    pub paste_to_confirm: Option<String>,
    /// A command picked from the right-click menu, for this pane.
    pub menu_command: Option<crate::app::Command>,
}

/// Only keys that do something here. Others go to the device: Ctrl+Shift+6 is how Cisco
/// gear is escaped from.
fn is_app_shortcut(key: egui::Key, m: Modifiers) -> bool {
    use egui::Key::{Minus, Num0, Pause, Plus, B, C, D, E, F, I, J, K, O, P, R, S, T, V, W};
    if cfg!(target_os = "macos") {
        m.mac_cmd
    } else {
        // Ctrl+Break is Send Break, as in PuTTY.
        (m.ctrl && !m.shift && key == Pause)
            || (m.ctrl
                && m.shift
                && matches!(
                    key,
                    B | C
                        | D
                        | E
                        | F
                        | I
                        | J
                        | K
                        | O
                        | P
                        | R
                        | S
                        | T
                        | V
                        | W
                        | Plus
                        | Minus
                        | Num0
                        | egui::Key::Equals
                ))
    }
}

/// Character cell size for a font size.
pub fn cell_size(ui: &Ui, font: &FontId) -> egui::Vec2 {
    let ctx = ui.ctx();
    let width = ctx.fonts_mut(|f| f.glyph_width(font, 'M'));
    let height = ctx.fonts_mut(|f| f.row_height(font));
    vec2(width.max(1.0), height.max(1.0))
}

/// The height a terminal needs to show one line at a font size.
pub fn line_height(ui: &Ui, font_size: f32) -> f32 {
    cell_size(ui, &mono_font(font_size, false, false)).y + 2.0 * PADDING
}

/// The width a terminal needs to show `cols` columns at a font size.
pub fn width_for_columns(ui: &Ui, font_size: f32, cols: usize) -> f32 {
    let cell = cell_size(ui, &mono_font(font_size, false, false));
    cols as f32 * cell.x + 2.0 * PADDING
}

pub fn size_for(rect: Rect, cell: egui::Vec2) -> TermSize {
    // The scrollbar strip sits over the right edge, so the text stops before it.
    let right = PADDING.max(SCROLLBAR_WIDTH);
    let cols = ((rect.width() - PADDING - right) / cell.x).floor().max(2.0) as usize;
    let rows = ((rect.height() - 2.0 * PADDING) / cell.y).floor().max(1.0) as usize;
    TermSize { cols, rows }
}

fn mono_font(size: f32, bold: bool, italic: bool) -> FontId {
    let family = match (bold, italic) {
        (false, false) => FontFamily::Name(style::MONO_REGULAR.into()),
        (true, false) => FontFamily::Name(style::MONO_BOLD.into()),
        (false, true) => FontFamily::Name(style::MONO_ITALIC.into()),
        (true, true) => FontFamily::Name(style::MONO_BOLD_ITALIC.into()),
    };
    FontId::new(size, family)
}

fn to_color32(c: Rgb8) -> Color32 {
    style::color(c)
}

#[allow(clippy::too_many_arguments)]
fn flush_run(
    painter: &egui::Painter,
    text: &mut String,
    start_col: usize,
    y: f32,
    origin: egui::Pos2,
    cell: egui::Vec2,
    font: &FontId,
    color: Color32,
) {
    if text.trim_end().is_empty() {
        text.clear();
        return;
    }
    let pos = pos2(origin.x + start_col as f32 * cell.x, y);
    painter.text(pos, Align2::LEFT_TOP, text.as_str(), font.clone(), color);
    text.clear();
}

/// The colours a cell asks for, or the theme's own when colour is off. Reverse video still
/// swaps them, so it keeps showing.
fn cell_colours(fg: Color, bg: Color, plain: bool) -> (Color, Color) {
    if plain {
        (
            Color::Named(NamedColor::Foreground),
            Color::Named(NamedColor::Background),
        )
    } else {
        (fg, bg)
    }
}

/// Settings that change what a key or a click does, followed live.
#[derive(Debug, Clone, Copy, Default)]
pub struct Prefs {
    pub right_click: linecon_config::RightClick,
    pub backspace_key: linecon_config::BackspaceKey,
    /// Draw the output without the colours the device asks for.
    pub plain_colours: bool,
    /// The pane shares its tab with others, so it can move out to a tab of its own.
    pub in_split: bool,
}

/// The pointer over text. The system I-beam is drawn to suit the desktop, and over a light
/// terminal it can come out the colour of the background (#760), so a light theme gets one
/// drawn in the terminal's own text colour.
fn text_pointer(ui: &Ui, rect: Rect, theme: &Theme, height: f32) {
    if !theme.light {
        ui.ctx().set_cursor_icon(CursorIcon::Text);
        return;
    }
    ui.ctx().set_cursor_icon(CursorIcon::None);
    let Some(at) = ui.ctx().pointer_latest_pos().filter(|p| rect.contains(*p)) else {
        return;
    };
    let painter = egui::Painter::new(
        ui.ctx().clone(),
        egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("linecon-terminal-pointer"),
        ),
        rect,
    );
    let half = (height * 0.5).clamp(6.0, 14.0);
    let serif = 3.0;
    let ink = to_color32(theme.foreground);
    let halo = to_color32(theme.background);
    // A halo under the stroke keeps it visible over dark text and selections too.
    for (width, colour) in [(3.0, halo), (1.0, ink)] {
        let stroke = egui::Stroke::new(width, colour);
        painter.line_segment([at - vec2(0.0, half), at + vec2(0.0, half)], stroke);
        painter.line_segment([at + vec2(-serif, -half), at + vec2(serif, -half)], stroke);
        painter.line_segment([at + vec2(-serif, half), at + vec2(serif, half)], stroke);
    }
}

/// Draws one pane and handles its input if it has focus.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    pane: &Pane,
    theme: &Theme,
    font_size: f32,
    highlight: Option<&crate::highlight::Matcher>,
    prefs: Prefs,
    focused: bool,
    search: &Search,
    selection_anchor: &mut Option<Point>,
) -> ViewOutput {
    let mut output = ViewOutput::default();
    let response = ui.interact(rect, id, Sense::click_and_drag());
    if response.clicked()
        || response.drag_started()
        || response.clicked_by(PointerButton::Secondary)
        || response.clicked_by(PointerButton::Middle)
    {
        output.clicked = true;
        ui.ctx().memory_mut(|m| m.request_focus(id));
    }

    scrollbar_input(ui, rect, id, pane);

    let font = mono_font(font_size, false, false);
    let cell = cell_size(ui, &font);
    pane.resize(size_for(rect, cell));
    let origin = pos2(rect.left() + PADDING, rect.top() + PADDING);

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, to_color32(theme.background));

    if focused {
        // Claim Tab, arrows and Escape, which egui would use for navigation.
        ui.ctx().memory_mut(|m| {
            m.request_focus(id);
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        handle_keyboard(ui, pane, prefs, &mut output);
    }
    let link = hovered_link(ui, rect, origin, cell, pane);
    let mut opened = false;
    if link.is_none() && response.hovered() {
        text_pointer(ui, rect, theme, cell.y);
    }
    if let Some((_, _, _, url)) = &link {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        if response.clicked_by(PointerButton::Primary) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url.clone()));
            opened = true;
        }
    }
    if !opened {
        handle_mouse(
            ui,
            &response,
            pane,
            prefs,
            rect,
            origin,
            cell,
            selection_anchor,
            &mut output,
        );
    }

    let core = pane.shared.core.lock().unwrap();
    let term = &core.term;
    let content = term.renderable_content();
    let colors = content.colors;
    let display_offset = content.display_offset as i32;
    let selection = content.selection;
    let cursor = content.cursor;
    let mode = content.mode;
    // Every match on screen gets a quiet mark while the bar is open; the current one stays
    // strong.
    let marks = if search.open {
        visible_matches(term, search)
    } else {
        Vec::new()
    };
    let mut run = String::new();
    let mut run_start = 0usize;
    let mut run_line = i32::MIN;
    let mut run_font = font.clone();
    let mut run_color = Color32::TRANSPARENT;
    let mut run_y = origin.y;
    // The tones of what is on screen, row by row, when highlighting is on.
    let tones: Vec<Vec<Option<crate::highlight::Tone>>> = if let Some(matcher) = highlight {
        visible_rows(term, display_offset)
            .iter()
            .map(|row| crate::highlight::row_tones(row, matcher))
            .collect()
    } else {
        Vec::new()
    };

    for indexed in content.display_iter {
        let point = indexed.point;
        let c = &indexed.cell;
        if c.flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        let row = point.line.0 + display_offset;
        let y = origin.y + row as f32 * cell.y;
        let x = origin.x + point.column.0 as f32 * cell.x;

        let (cell_fg, cell_bg) = cell_colours(c.fg, c.bg, prefs.plain_colours);
        let mut fg = cell_fg;
        // Bold on the base palette traditionally means bright.
        if c.flags.contains(Flags::BOLD) {
            if let Color::Named(named) = fg {
                fg = Color::Named(named.to_bright());
            }
        }
        if c.flags.contains(Flags::DIM) {
            if let Color::Named(named) = fg {
                fg = Color::Named(named.to_dim());
            }
        }
        let mut fg = theme.resolve(fg, colors);
        // Only where the device left the color alone.
        if cell_fg == Color::Named(NamedColor::Foreground) {
            let tone = usize::try_from(row)
                .ok()
                .and_then(|r| tones.get(r))
                .and_then(|t| t.get(point.column.0))
                .copied()
                .flatten();
            if let Some(tone) = tone {
                fg = crate::highlight::color(theme, tone);
            }
        }
        let mut bg = theme.resolve(cell_bg, colors);
        if c.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let selected = selection.is_some_and(|s| s.contains(point));
        let in_match = search
            .current
            .is_some_and(|(a, b)| a <= point && point <= b);
        let marked = !in_match && {
            let first = marks.partition_point(|&(_, end)| end < point);
            marks.get(first).is_some_and(|&(start, _)| start <= point)
        };
        let width_cells = if c.flags.contains(Flags::WIDE_CHAR) {
            2.0
        } else {
            1.0
        };
        let cell_rect = Rect::from_min_size(pos2(x, y), vec2(cell.x * width_cells, cell.y));
        let is_default_bg =
            cell_bg == Color::Named(NamedColor::Background) && !c.flags.contains(Flags::INVERSE);
        if in_match {
            painter.rect_filled(cell_rect, CornerRadius::ZERO, style::current_match(theme));
            fg = theme.background;
        } else if selected {
            painter.rect_filled(cell_rect, CornerRadius::ZERO, to_color32(theme.selection));
        } else if marked {
            painter.rect_filled(
                cell_rect,
                CornerRadius::ZERO,
                to_color32(theme.ansi[3]).gamma_multiply(0.35),
            );
        } else if !is_default_bg {
            painter.rect_filled(cell_rect, CornerRadius::ZERO, to_color32(bg));
        }

        let is_cursor = point == cursor.point
            && mode.contains(TermMode::SHOW_CURSOR)
            && display_offset == 0
            && cursor.shape != CursorShape::Hidden;
        if is_cursor && focused && cursor.shape == CursorShape::Block {
            painter.rect_filled(cell_rect, CornerRadius::ZERO, to_color32(theme.cursor));
            fg = theme.background;
        }

        let glyph_font = mono_font(
            font_size,
            c.flags.contains(Flags::BOLD),
            c.flags.contains(Flags::ITALIC),
        );
        let color = if c.flags.contains(Flags::HIDDEN) {
            to_color32(bg)
        } else {
            to_color32(fg)
        };
        let wide = width_cells > 1.0;
        let wrapped_run = run_line != point.line.0
            || glyph_font != run_font
            || color != run_color
            || wide
            || is_cursor;
        if wrapped_run {
            flush_run(
                &painter, &mut run, run_start, run_y, origin, cell, &run_font, run_color,
            );
            run_start = point.column.0;
            run_line = point.line.0;
            run_font = glyph_font;
            run_color = color;
            run_y = y;
        }
        run.push(c.c);
        if let Some(extra) = c.zerowidth() {
            run.extend(extra);
        }
        if wide || is_cursor {
            flush_run(
                &painter, &mut run, run_start, run_y, origin, cell, &run_font, run_color,
            );
            run_start = point.column.0 + 1;
            run_line = i32::MIN;
        }

        if c.flags.intersects(Flags::ALL_UNDERLINES) {
            let uy = y + cell.y - 1.5;
            painter.hline(cell_rect.x_range(), uy, Stroke::new(1.0, to_color32(fg)));
        }
        if c.flags.contains(Flags::STRIKEOUT) {
            let sy = y + cell.y * 0.5;
            painter.hline(cell_rect.x_range(), sy, Stroke::new(1.0, to_color32(fg)));
        }

        if is_cursor && !(focused && cursor.shape == CursorShape::Block) {
            let stroke = Stroke::new(1.0, to_color32(theme.cursor));
            match cursor.shape {
                CursorShape::Beam => {
                    let beam = Rect::from_min_size(cell_rect.min, vec2(2.0, cell.y));
                    painter.rect_filled(beam, CornerRadius::ZERO, stroke.color);
                }
                CursorShape::Underline => {
                    let bar = Rect::from_min_size(
                        pos2(cell_rect.left(), cell_rect.bottom() - 2.0),
                        vec2(cell.x, 2.0),
                    );
                    painter.rect_filled(bar, CornerRadius::ZERO, stroke.color);
                }
                _ => {
                    painter.rect_stroke(cell_rect, CornerRadius::ZERO, stroke, StrokeKind::Inside);
                }
            }
        }
    }
    flush_run(
        &painter, &mut run, run_start, run_y, origin, cell, &run_font, run_color,
    );

    if let Some((row, from, to, _)) = &link {
        let y = origin.y + (*row as f32 + 1.0) * cell.y - 1.0;
        painter.line_segment(
            [
                pos2(origin.x + *from as f32 * cell.x, y),
                pos2(origin.x + *to as f32 * cell.x, y),
            ],
            Stroke::new(1.0, to_color32(theme.foreground)),
        );
    }

    let history = term.history_size();
    if history > 0 {
        let hovered = ui.rect_contains_pointer(scrollbar_rect(rect));
        let (top, height) = thumb(rect, history, term.screen_lines(), display_offset as usize);
        let bar = Rect::from_min_size(
            pos2(rect.right() - SCROLLBAR_WIDTH + 3.0, rect.top() + top),
            vec2(SCROLLBAR_WIDTH - 6.0, height),
        );
        let active = display_offset > 0 || hovered;
        painter.rect_filled(
            bar,
            CornerRadius::same(3),
            style::scroll_thumb(theme, active),
        );
    }
    drop(core);

    if let Some(text) = pane.shared.clipboard.lock().unwrap().take() {
        ui.ctx().copy_text(text);
    }

    output
}

fn scrollbar_rect(rect: Rect) -> Rect {
    Rect::from_min_max(
        pos2(rect.right() - SCROLLBAR_WIDTH, rect.top()),
        rect.right_bottom(),
    )
}

/// Where the scrollbar thumb sits: its distance from the top of the pane, and its height.
fn thumb(rect: Rect, history: usize, screen: usize, offset: usize) -> (f32, f32) {
    let total = (history + screen) as f32;
    let height = (screen as f32 / total * rect.height()).max(24.0);
    let top = (1.0 - (offset as f32 + screen as f32) / total) * (rect.height() - height);
    (top.max(0.0), height)
}

/// The scrollbar at the pane's right edge: drag the thumb, click the track to move a page,
/// and a button back to the newest output while scrolled back.
fn scrollbar_input(ui: &mut Ui, rect: Rect, id: egui::Id, pane: &Pane) {
    use alacritty_terminal::grid::Scroll;
    let (history, screen, offset) = {
        let core = pane.shared.core.lock().unwrap();
        let term = &core.term;
        (
            term.history_size(),
            term.screen_lines(),
            term.grid().display_offset(),
        )
    };
    if history == 0 {
        return;
    }
    let bar = ui.interact(
        scrollbar_rect(rect),
        id.with("scrollbar"),
        Sense::click_and_drag(),
    );
    let (top, height) = thumb(rect, history, screen, offset);
    let thumb_top = rect.top() + top;
    let grab_id = id.with("scrollbar-grab");
    if bar.drag_started() {
        let press = ui
            .input(|i| i.pointer.press_origin())
            .unwrap_or(rect.center());
        let grab = if press.y >= thumb_top && press.y <= thumb_top + height {
            press.y - thumb_top
        } else {
            height / 2.0
        };
        ui.ctx().data_mut(|d| d.insert_temp(grab_id, grab));
    }
    let mut scroll = None;
    if bar.dragged() {
        if let Some(pos) = bar.interact_pointer_pos() {
            let grab = ui
                .ctx()
                .data(|d| d.get_temp::<f32>(grab_id))
                .unwrap_or(height / 2.0);
            let room = (rect.height() - height).max(1.0);
            let fraction = ((pos.y - grab - rect.top()) / room).clamp(0.0, 1.0);
            let target = ((1.0 - fraction) * history as f32).round() as i32;
            scroll = Some(Scroll::Delta(target - offset as i32));
        }
    } else if bar.clicked() {
        if let Some(pos) = bar.interact_pointer_pos() {
            if pos.y < thumb_top {
                scroll = Some(Scroll::PageUp);
            } else if pos.y > thumb_top + height {
                scroll = Some(Scroll::PageDown);
            }
        }
    }
    if offset > 0 {
        let size = vec2(112.0, 22.0);
        let button = Rect::from_min_size(
            pos2(
                rect.right() - SCROLLBAR_WIDTH - 8.0 - size.x,
                rect.bottom() - 8.0 - size.y,
            ),
            size,
        );
        let response = ui.interact(button, id.with("jump-to-bottom"), Sense::click());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Jump to bottom"));
        let visuals = ui.style().interact(&response);
        let painter = ui.painter_at(rect);
        painter.rect_filled(button, CornerRadius::same(4), visuals.bg_fill);
        painter.rect_stroke(
            button,
            CornerRadius::same(4),
            visuals.bg_stroke,
            StrokeKind::Inside,
        );
        painter.text(
            button.center(),
            egui::Align2::CENTER_CENTER,
            "Jump to bottom",
            egui::FontId::proportional(12.0),
            visuals.text_color(),
        );
        if response.clicked() {
            scroll = Some(Scroll::Bottom);
        }
    }
    if let Some(scroll) = scroll {
        pane.shared.core.lock().unwrap().scroll(scroll);
    }
}

/// The web address under the pointer while the app modifier (Ctrl, Command on macOS) is held:
/// its row, first and one past its last column, and the text.
fn hovered_link(
    ui: &Ui,
    rect: Rect,
    origin: egui::Pos2,
    cell: egui::Vec2,
    pane: &Pane,
) -> Option<(usize, usize, usize, String)> {
    use alacritty_terminal::grid::Dimensions;
    if !ui.input(|i| i.modifiers.command) {
        return None;
    }
    let pos = ui.input(|i| i.pointer.latest_pos())?;
    if !rect.contains(pos) || pos.x < origin.x || pos.y < origin.y {
        return None;
    }
    let col = ((pos.x - origin.x) / cell.x).floor() as usize;
    let row = ((pos.y - origin.y) / cell.y).floor() as usize;
    let core = pane.shared.core.lock().unwrap();
    let grid = core.term.grid();
    if row >= grid.screen_lines() || col >= grid.columns() {
        return None;
    }
    let offset = grid.display_offset() as i32;
    let rows = visible_rows(&core.term, offset);
    let chars = rows.get(row)?;
    let (from, to) = url_at(chars, col)?;
    Some((row, from, to, chars[from..to].iter().collect()))
}

/// The columns of an `http://` or `https://` address that holds column `col` of a row.
fn url_at(chars: &[char], col: usize) -> Option<(usize, usize)> {
    let breaks = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | '\0');
    if col >= chars.len() || breaks(chars[col]) {
        return None;
    }
    let mut start = col;
    while start > 0 && !breaks(chars[start - 1]) {
        start -= 1;
    }
    let mut end = col + 1;
    while end < chars.len() && !breaks(chars[end]) {
        end += 1;
    }
    let token: String = chars[start..end].iter().collect();
    let lower = token.to_ascii_lowercase();
    // The address starts at the last scheme at or before the pointer.
    let scheme = ["https://", "http://"]
        .iter()
        .filter_map(|s| {
            lower
                .match_indices(s)
                .map(|(i, _)| i)
                .filter(|i| start + token[..*i].chars().count() <= col)
                .max()
        })
        .max()?;
    let from = start + token[..scheme].chars().count();
    let mut to = end;
    while to > from {
        let last = chars[to - 1];
        let open = chars[from..to].iter().filter(|c| **c == '(').count();
        let close = chars[from..to].iter().filter(|c| **c == ')').count();
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}' | '\\')
            || (last == ')' && close > open)
        {
            to -= 1;
        } else {
            break;
        }
    }
    let scheme_len = if lower[scheme..].starts_with("https://") {
        8
    } else {
        7
    };
    (col < to && to > from + scheme_len).then_some((from, to))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardEvent {
    Copy,
    Cut,
}

/// Stands for "encode the Delete key", which needs the terminal's mode.
const DELETE_KEY: &[u8] = b"<delete>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardKey {
    /// Copy the selection, as Ctrl+Insert does on Windows and Command+C on a Mac.
    Clipboard,
    Send(&'static [u8]),
    Nothing,
}

/// What a key egui turned into a clipboard event means in a terminal. Ctrl+C and Ctrl+X are
/// control characters for the host. On Windows egui also turns Ctrl+Insert into Copy and
/// Shift+Delete into Cut, and those keep their usual meaning.
fn clipboard_key(event: ClipboardEvent, mods: egui::Modifiers, insert_held: bool) -> ClipboardKey {
    if cfg!(target_os = "macos") {
        return match event {
            ClipboardEvent::Copy => ClipboardKey::Clipboard,
            ClipboardEvent::Cut => ClipboardKey::Nothing,
        };
    }
    match event {
        ClipboardEvent::Copy if insert_held => ClipboardKey::Clipboard,
        ClipboardEvent::Copy => ClipboardKey::Send(&[0x03]),
        ClipboardEvent::Cut if mods.shift && !mods.ctrl => ClipboardKey::Send(DELETE_KEY),
        ClipboardEvent::Cut => ClipboardKey::Send(&[0x18]),
    }
}

/// Whether Insert is down, which is how Ctrl+Insert is told from Ctrl+C: egui hands over
/// both as the same Copy event.
#[cfg(windows)]
fn insert_held() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetKeyState(key: i32) -> i16;
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    const VK_INSERT: i32 = 0x2D;
    // SAFETY: both only read keyboard state.
    unsafe { GetKeyState(VK_INSERT) < 0 || GetAsyncKeyState(VK_INSERT) < 0 }
}

#[cfg(not(windows))]
fn insert_held() -> bool {
    false
}

/// The characters on screen, one per column, as the device would be scrolled to now.
fn visible_rows<T: alacritty_terminal::event::EventListener>(
    term: &alacritty_terminal::Term<T>,
    display_offset: i32,
) -> Vec<Vec<char>> {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    let grid = term.grid();
    (0..grid.screen_lines() as i32)
        .map(|row| {
            let line = &grid[Line(row - display_offset)];
            (0..grid.columns())
                .map(|col| {
                    let cell = &line[Column(col)];
                    if cell
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        ' '
                    } else {
                        cell.c
                    }
                })
                .collect()
        })
        .collect()
}

/// How long a paste request waits for the clipboard's answer.
const PASTE_REQUEST_WINDOW: f64 = 2.0;

/// Asks the window for the clipboard. The answer arrives as a paste event, maybe a frame or
/// two later, so the request is remembered until it does, to tell it from Ctrl+V.
pub fn request_paste(ctx: &egui::Context) {
    let now = ctx.input(|i| i.time);
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("linecon-paste-requested"), now));
    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
}

/// Whether a paste event in this frame answers a request of ours. The request is used up by
/// the answer, and lapses if none comes (an empty clipboard sends nothing).
fn take_paste_request(ctx: &egui::Context, events: &[UiEvent]) -> bool {
    let id = egui::Id::unique("linecon-paste-requested");
    let now = ctx.input(|i| i.time);
    let Some(asked) = ctx.data(|d| d.get_temp::<f64>(id)) else {
        return false;
    };
    let answered = events
        .iter()
        .any(|e| matches!(e, UiEvent::Paste(_) | UiEvent::PasteImage(_)));
    let live = now - asked <= PASTE_REQUEST_WINDOW;
    if answered || !live {
        ctx.data_mut(|d| d.remove_temp::<f64>(id));
    }
    answered && live
}

fn handle_keyboard(ui: &mut Ui, pane: &Pane, prefs: Prefs, output: &mut ViewOutput) {
    let mode = pane.shared.core.lock().unwrap().mode();
    let events = ui.ctx().input(|i| i.events.clone());
    let current_mods = ui.ctx().input(|i| i.modifiers);
    let paste_requested = take_paste_request(ui.ctx(), &events);
    let mut out = Vec::new();
    // egui also hands over the letter of an Alt+letter as text, after the key. It is kept
    // across frames, in case the two arrive in different ones.
    let alt_id = egui::Id::unique((
        "linecon-alt-letter",
        std::sync::Arc::as_ptr(&pane.shared) as usize,
    ));
    let mut sent_with_alt: Option<u8> = ui.ctx().data(|d| d.get_temp(alt_id)).flatten();
    // egui-winit drops the press of Ctrl+V when the clipboard holds nothing it can paste, and
    // sends no event for it. The release of V still comes, so it stands in for a press that
    // sent nothing. Whether the press already sent Ctrl+V is kept across frames.
    let ctrl_v_id = egui::Id::unique("linecon-ctrl-v-sent");
    let mut ctrl_v_sent: bool = ui.ctx().data(|d| d.get_temp(ctrl_v_id)).unwrap_or(false);
    // A quick Ctrl+Insert can be let go before the frame that sees its Copy event, so a
    // release of Insert in the same frame counts as holding it.
    let insert_let_go = events.iter().any(|e| {
        matches!(
            e,
            UiEvent::Key {
                key: Key::Insert,
                pressed: false,
                ..
            }
        )
    });
    for event in events {
        match event {
            UiEvent::Text(text) => {
                if let Some(letter) = sent_with_alt.take() {
                    if text.len() == 1 && text.as_bytes()[0].eq_ignore_ascii_case(&letter) {
                        continue;
                    }
                }
                out.extend(text.into_bytes())
            }
            UiEvent::Ime(egui::ImeEvent::Commit(text)) => out.extend(text.into_bytes()),
            // egui turns these combinations into clipboard events and swallows
            // the key. In a terminal they are control characters, unless they
            // are the macOS command key, which never reaches a remote host.
            UiEvent::Copy => match clipboard_key(
                ClipboardEvent::Copy,
                current_mods,
                insert_let_go || insert_held(),
            ) {
                ClipboardKey::Clipboard => copy_selection(ui.ctx(), pane),
                ClipboardKey::Send(bytes) => out.extend(bytes),
                ClipboardKey::Nothing => {}
            },
            UiEvent::Cut => {
                if let ClipboardKey::Send(bytes) =
                    clipboard_key(ClipboardEvent::Cut, current_mods, false)
                {
                    out.extend(match bytes {
                        // Shift+Delete is the Delete key here, not a cut.
                        DELETE_KEY => {
                            keys::encode_key(Key::Delete, current_mods, mode).unwrap_or_default()
                        }
                        other => other.to_vec(),
                    });
                }
            }
            // Ctrl+V with a picture on the clipboard is still Ctrl+V to the device.
            UiEvent::PasteImage(_)
                if !cfg!(target_os = "macos")
                    && current_mods.command_only()
                    && !paste_requested =>
            {
                ctrl_v_sent = true;
                out.push(0x16)
            }
            UiEvent::Paste(text) => {
                let ctrl_v = !cfg!(target_os = "macos") && current_mods.command_only();
                if ctrl_v && !paste_requested {
                    ctrl_v_sent = true;
                    out.push(0x16);
                } else if keys::paste_needs_confirmation(&text)
                    // The box says it goes nowhere, or only to the broadcast peers.
                    || matches!(pane.status(), crate::pane::Status::Closed { .. })
                {
                    output.paste_to_confirm = Some(text);
                } else {
                    out.extend(keys::encode_paste(&text, mode));
                }
            }
            UiEvent::Key {
                key: Key::V,
                pressed: false,
                modifiers,
                ..
            } => {
                if !std::mem::take(&mut ctrl_v_sent)
                    && !cfg!(target_os = "macos")
                    && modifiers.command_only()
                {
                    out.push(0x16);
                }
            }
            UiEvent::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                // Only the text right after the Alt key repeats it.
                sent_with_alt = None;
                if is_app_shortcut(key, modifiers) {
                    continue;
                }
                // Shift+PageUp and friends drive scrollback locally.
                if modifiers.shift && !mode.contains(TermMode::ALT_SCREEN) {
                    let scroll = match key {
                        Key::PageUp => Some(Scroll::PageUp),
                        Key::PageDown => Some(Scroll::PageDown),
                        Key::Home => Some(Scroll::Top),
                        Key::End => Some(Scroll::Bottom),
                        _ => None,
                    };
                    if let Some(scroll) = scroll {
                        pane.shared.core.lock().unwrap().scroll(scroll);
                        continue;
                    }
                }
                if key == Key::Backspace {
                    out.extend(keys::encode_backspace(modifiers, prefs.backspace_key));
                } else if let Some(bytes) = keys::encode_key(key, modifiers, mode) {
                    out.extend(bytes);
                } else if modifiers.alt && !modifiers.ctrl && !cfg!(target_os = "macos") {
                    // Alt+letter is ESC then the letter.
                    let name = key.name();
                    if name.len() == 1 {
                        out.push(0x1b);
                        let letter = name.as_bytes()[0];
                        out.push(if modifiers.shift {
                            letter
                        } else {
                            letter.to_ascii_lowercase()
                        });
                        sent_with_alt = Some(letter);
                    }
                }
            }
            _ => {}
        }
    }
    ui.ctx().data_mut(|d| {
        d.insert_temp(alt_id, sent_with_alt);
        d.insert_temp(ctrl_v_id, ctrl_v_sent);
    });
    if !out.is_empty() {
        // Typing returns to the live screen.
        pane.shared.core.lock().unwrap().scroll(Scroll::Bottom);
        pane.send(&out);
        output.typed = out;
    }
}

/// A word that ends in one colon and has no other (`Password:`) is selected without it.
/// Addresses such as `fe80::` keep theirs.
fn without_trailing_colon(
    term: &alacritty_terminal::term::Term<crate::terminal::Listener>,
    selection: Selection,
) -> Selection {
    let Some(range) = selection.to_range(term) else {
        return selection;
    };
    if range.start.line != range.end.line || range.end.column.0 == 0 {
        return selection;
    }
    let grid = term.grid();
    let word: String = (range.start.column.0..=range.end.column.0)
        .map(|c| grid[Point::new(range.start.line, Column(c))].c)
        .collect();
    if !word.ends_with(':') || word.matches(':').count() != 1 || word.len() < 2 {
        return selection;
    }
    let mut trimmed = Selection::new(SelectionType::Simple, range.start, Side::Left);
    trimmed.update(
        Point::new(range.end.line, Column(range.end.column.0 - 1)),
        Side::Right,
    );
    trimmed
}

pub fn copy_selection(ctx: &egui::Context, pane: &Pane) {
    let text = pane.shared.core.lock().unwrap().term.selection_to_string();
    if let Some(text) = text {
        if !text.is_empty() {
            ctx.copy_text(text);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_mouse(
    ui: &mut Ui,
    response: &egui::Response,
    pane: &Pane,
    prefs: Prefs,
    rect: Rect,
    origin: egui::Pos2,
    cell: egui::Vec2,
    anchor: &mut Option<Point>,
    output: &mut ViewOutput,
) {
    let ctx = ui.ctx().clone();
    let pointer = ctx.input(|i| i.pointer.latest_pos());
    let mods = ctx.input(|i| i.modifiers);
    let menu_chord = mods.command || mods.ctrl;
    let menu_flag = response.id.with("menu-chord");
    let Some(pos) = pointer else { return };
    if !rect.contains(pos) && !response.dragged() && !ctx.input(|i| i.pointer.any_released()) {
        return;
    }

    let (mode, size, offset) = {
        let core = pane.shared.core.lock().unwrap();
        (
            core.mode(),
            core.size(),
            core.term.grid().display_offset() as i32,
        )
    };
    let col = (((pos.x - origin.x) / cell.x).floor().max(0.0) as usize).min(size.cols - 1);
    let row = (((pos.y - origin.y) / cell.y).floor().max(0.0) as usize).min(size.rows - 1);
    let cell_at = |at: egui::Pos2| {
        let col = (((at.x - origin.x) / cell.x).floor().max(0.0) as usize).min(size.cols - 1);
        let row = (((at.y - origin.y) / cell.y).floor().max(0.0) as usize).min(size.rows - 1);
        let side = if (at.x - origin.x) % cell.x > cell.x / 2.0 {
            Side::Right
        } else {
            Side::Left
        };
        (Point::new(Line(row as i32 - offset), Column(col)), side)
    };
    let (point, side) = cell_at(pos);
    // Where the selection began, which Shift+click extends from.
    let origin_key = response.id.with("selection-origin");

    // Shift always means local selection, even when an application took the mouse.
    let reporting = mode.intersects(TermMode::MOUSE_MODE) && !mods.shift;
    let report = |event: MouseEvent| {
        if let Some(bytes) = keys::encode_mouse(event, col, row, mods, mode) {
            pane.send(&bytes);
        }
    };

    let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
    if scroll != 0.0 && rect.contains(pos) {
        let lines = (scroll / cell.y).round() as i32;
        if lines != 0 {
            if reporting {
                let event = if lines > 0 {
                    MouseEvent::WheelUp
                } else {
                    MouseEvent::WheelDown
                };
                for _ in 0..lines.abs() {
                    report(event);
                }
            } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                let key = if lines > 0 {
                    Key::ArrowUp
                } else {
                    Key::ArrowDown
                };
                if let Some(bytes) = keys::encode_key(key, Modifiers::NONE, mode) {
                    for _ in 0..lines.abs() {
                        pane.send(&bytes);
                    }
                }
            } else {
                pane.shared
                    .core
                    .lock()
                    .unwrap()
                    .scroll(Scroll::Delta(lines));
            }
        }
    }

    if reporting {
        for button in [
            PointerButton::Primary,
            PointerButton::Middle,
            PointerButton::Secondary,
        ] {
            if ctx.input(|i| i.pointer.button_pressed(button)) && rect.contains(pos) {
                report(MouseEvent::Press(button));
            }
            if ctx.input(|i| i.pointer.button_released(button)) {
                report(MouseEvent::Release(button));
            }
            if ctx.input(|i| i.pointer.button_down(button) && i.pointer.is_moving()) {
                report(MouseEvent::Drag(button));
            }
        }
        if rect.contains(pos) && ctx.input(|i| i.pointer.is_moving() && !i.pointer.any_down()) {
            report(MouseEvent::Move);
        }
        return;
    }

    if response.double_clicked() || response.triple_clicked() {
        let ty = if response.triple_clicked() {
            SelectionType::Lines
        } else {
            SelectionType::Semantic
        };
        let mut core = pane.shared.core.lock().unwrap();
        let selection = Selection::new(ty, point, side);
        core.term.selection = Some(if ty == SelectionType::Semantic {
            without_trailing_colon(&core.term, selection)
        } else {
            selection
        });
        drop(core);
        ctx.data_mut(|d| d.insert_temp(origin_key, (point, side)));
        if pane.spec.copy_on_select {
            copy_selection(&ctx, pane);
        }
        return;
    }
    if response.drag_started_by(PointerButton::Primary) {
        // A drag is only recognised a few pixels after the press, so the selection starts
        // where the button went down, not where the pointer is by then.
        let (press_point, press_side) = ctx
            .input(|i| i.pointer.press_origin())
            .map_or((point, side), cell_at);
        *anchor = Some(press_point);
        ctx.data_mut(|d| d.insert_temp(origin_key, (press_point, press_side)));
        pane.shared.core.lock().unwrap().term.selection = Some(Selection::new(
            SelectionType::Simple,
            press_point,
            press_side,
        ));
    } else if response.dragged_by(PointerButton::Primary) && anchor.is_some() {
        // With the pointer above or below the pane the view scrolls that way, faster the
        // further out the pointer is, and the selection follows the edge row.
        let past = if pos.y < rect.top() {
            rect.top() - pos.y
        } else if pos.y > rect.bottom() {
            rect.bottom() - pos.y
        } else {
            0.0
        };
        let mut point = point;
        if past != 0.0 {
            let key = response.id.with("drag-scroll");
            let dt = ctx.input(|i| i.stable_dt).min(0.1);
            let owed =
                ctx.data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0) + (past / cell.y) * 8.0 * dt;
            let whole = owed.trunc();
            ctx.data_mut(|d| d.insert_temp(key, owed - whole));
            let mut core = pane.shared.core.lock().unwrap();
            if whole != 0.0 {
                core.scroll(Scroll::Delta(whole as i32));
            }
            let now = core.term.grid().display_offset() as i32;
            let edge = if past > 0.0 { 0 } else { size.rows as i32 - 1 };
            point = Point::new(Line(edge - now), point.column);
            drop(core);
            ctx.request_repaint();
        }
        if let Some(selection) = pane.shared.core.lock().unwrap().term.selection.as_mut() {
            selection.update(point, side);
        }
    } else if response.drag_stopped() && anchor.take().is_some() && pane.spec.copy_on_select {
        copy_selection(&ctx, pane);
    } else if response.clicked_by(PointerButton::Primary) && mods.shift {
        // Shift+click carries the selection on from where it started (or the last click)
        // to this cell. The start stays, so the next Shift+click moves only the end.
        let (start, start_side) = ctx
            .data(|d| d.get_temp::<(Point, Side)>(origin_key))
            .unwrap_or((point, side));
        let mut selection = Selection::new(SelectionType::Simple, start, start_side);
        selection.update(point, side);
        pane.shared.core.lock().unwrap().term.selection = Some(selection);
        ctx.data_mut(|d| d.insert_temp(origin_key, (start, start_side)));
        if pane.spec.copy_on_select {
            copy_selection(&ctx, pane);
        }
    } else if response.clicked_by(PointerButton::Primary) {
        pane.shared.core.lock().unwrap().term.selection = None;
        ctx.data_mut(|d| d.insert_temp(origin_key, (point, side)));
    } else if response.clicked_by(PointerButton::Secondary)
        && (prefs.right_click == linecon_config::RightClick::Menu || menu_chord)
    {
        // The menu itself is below; this click only gives the pane focus.
        ctx.memory_mut(|m| m.request_focus(response.id));
        if menu_chord {
            let pass = ctx.cumulative_pass_nr();
            ctx.data_mut(|d| d.insert_temp(menu_flag, pass));
        }
    } else if response.clicked_by(PointerButton::Middle)
        || response.clicked_by(PointerButton::Secondary)
    {
        // Right-click pastes, as in PuTTY, which is what people arrive here expecting.
        // It can land on a pane that is not focused yet, so that pane takes focus.
        ctx.memory_mut(|m| m.request_focus(response.id));
        request_paste(&ctx);
    }
    // With right-click set to paste, Ctrl+right-click (Cmd on a Mac) still opens the menu,
    // as in PuTTY. It stays open until it closes.
    let chord_since = ctx.data(|d| d.get_temp::<u64>(menu_flag));
    let chord_open = chord_since.is_some();
    if prefs.right_click == linecon_config::RightClick::Menu || chord_open {
        response.context_menu(|ui| {
            scrolling_menu(ui, |ui| {
                output.menu_command = pane_menu(ui, &ctx, pane, prefs.in_split);
            })
        });
        // The menu only counts as open from the pass after the click.
        if chord_since.is_some_and(|since| since < ctx.cumulative_pass_nr())
            && !response.context_menu_opened()
        {
            ctx.data_mut(|d| d.remove::<u64>(menu_flag));
        }
    }
}

/// The right-click menu. Returns what the app has to do, when the pick is not the pane's own.
fn pane_menu(
    ui: &mut Ui,
    ctx: &egui::Context,
    pane: &Pane,
    in_split: bool,
) -> Option<crate::app::Command> {
    use crate::app::Command;
    let mut command = None;
    let has_selection = pane
        .shared
        .core
        .lock()
        .unwrap()
        .term
        .selection_to_string()
        .is_some_and(|t| !t.is_empty());
    if ui
        .add_enabled(has_selection, egui::Button::new("Copy"))
        .clicked()
    {
        copy_selection(ctx, pane);
        ui.close();
    }
    if ui.button("Paste").clicked() {
        request_paste(ctx);
        ui.close();
    }
    if ui.button("Select All").clicked() {
        select_all(pane);
        ui.close();
    }
    ui.separator();
    for (label, pick) in [
        ("Search", Command::Search),
        ("Clear Scrollback", Command::ClearScrollback),
        (
            "Clear Screen and Scrollback",
            Command::ClearScreenAndScrollback,
        ),
        ("Reset Terminal", Command::ResetTerminal),
        ("Split Right", Command::SplitRight),
        ("Split Down", Command::SplitDown),
    ] {
        if label == "Split Right" {
            ui.separator();
        }
        if ui.button(label).clicked() {
            command = Some(pick);
            ui.close();
        }
    }
    if ui
        .add_enabled(in_split, egui::Button::new("Move Pane to New Tab"))
        .clicked()
    {
        command = Some(Command::MovePaneToNewTab);
        ui.close();
    }
    command
}

/// Selects everything the pane holds, scrollback included.
pub fn select_all(pane: &Pane) {
    let mut core = pane.shared.core.lock().unwrap();
    let start = Point::new(core.term.topmost_line(), Column(0));
    let end = Point::new(core.term.bottommost_line(), core.term.last_column());
    let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
    selection.update(end, Side::Right);
    core.term.selection = Some(selection);
}

/// How many matches the search bar counts before it stops.
pub const MAX_COUNTED: usize = 10_000;

/// The text that tells a match apart: the row above it, and its own row up to where the
/// match ends, so a line still being written stays the same line.
fn match_text<T>(term: &alacritty_terminal::Term<T>, start: Point, end: Point) -> Option<String> {
    let grid = term.grid();
    let below = end.line.0 - start.line.0;
    if start.line < grid.topmost_line()
        || start.line.0 + below > grid.bottommost_line().0
        || end.column > term.last_column()
    {
        return None;
    }
    let last = if below == 0 {
        end.column
    } else {
        term.last_column()
    };
    let row = |line: Line, to: Column| (0..=to.0).map(move |c| grid[line][Column(c)].c);
    let mut text = String::new();
    if start.line > grid.topmost_line() {
        // Without its trailing blanks, which come and go with the window's width.
        text.extend(row(start.line - 1, term.last_column()));
        text.truncate(text.trim_end().len());
    }
    text.push('\n');
    text.extend(row(start.line, last));
    Some(text)
}

/// Moves the current match to where output has taken its text, and drops it when the text
/// is gone.
fn follow<T>(term: &alacritty_terminal::Term<T>, search: &mut Search) {
    let Some((start, end)) = search.current else {
        return;
    };
    let top = term.grid().topmost_line().0;
    let bottom = term.grid().bottommost_line().0;
    // Output moves text up; a taller window brings scrollback down again.
    let raised = |point: Point, up: i32| Point::new(Line(point.line.0 - up), point.column);
    let moved = (0..=(start.line.0 - top).max(0))
        .chain((start.line.0 - bottom..0).rev())
        .map(|up| (raised(start, up), raised(end, up)))
        .find(|&(start, end)| match_text(term, start, end).as_ref() == Some(&search.current_text));
    if moved.is_some() {
        search.current = moved;
        return;
    }
    // Only the line above was redrawn, such as a progress line or a clock.
    let own_row = |text: &str| text.split_once('\n').map(|(_, row)| row.to_owned());
    if let Some(text) = match_text(term, start, end) {
        if own_row(&text) == own_row(&search.current_text) {
            search.current_text = text;
            return;
        }
    }
    // The oldest line of a full scrollback has lost the one above it.
    let oldest = |point: Point| raised(point, start.line.0 - top);
    let (first, last) = (oldest(start), oldest(end));
    let lost_above = |text: String| search.current_text.ends_with(&text);
    if top < 0 && match_text(term, first, last).is_some_and(lost_above) {
        search.current = Some((first, last));
    } else {
        search.current = None;
        search.position = None;
        search.uncounted = false;
    }
}

/// [`follow`] for a pane, before it is drawn.
pub fn follow_match(pane: &Pane, search: &mut Search) {
    if search.current.is_some() {
        follow(&pane.shared.core.lock().unwrap().term, search);
    }
}

/// Finds the next match from the current one, scrolling it into view.
pub fn search_step(pane: &Pane, search: &mut Search, forward: bool) {
    search.no_match = false;
    search.position = None;
    search.bad_pattern = false;
    search.uncounted = false;
    follow_match(pane, search);
    let previous = search.current.take();
    if search.query.is_empty() {
        return;
    }
    let Ok(mut regex) = RegexSearch::new(&search_pattern(search)) else {
        search.bad_pattern = true;
        return;
    };
    let mut core = pane.shared.core.lock().unwrap();
    let offset = core.term.grid().display_offset() as i32;
    let last_col = core.term.last_column();
    let grid = core.term.grid();
    let origin = match (forward, previous) {
        // Step off the current match, or the same one would be found again.
        (true, Some((_, end))) => end.add(grid, Boundary::None, 1),
        (false, Some((start, _))) => start.sub(grid, Boundary::None, 1),
        (true, None) => Point::new(Line(-offset), Column(0)),
        (false, None) => Point::new(Line(core.term.screen_lines() as i32 - 1 - offset), last_col),
    };
    let direction = if forward {
        Direction::Right
    } else {
        Direction::Left
    };
    let side = if forward { Side::Left } else { Side::Right };
    match core
        .term
        .search_next(&mut regex, origin, direction, side, None)
    {
        Some(found) => {
            let start = *found.start();
            let end = *found.end();
            search.current = Some((start, end));
            search.current_text = match_text(&core.term, start, end).unwrap_or_default();
            let mut total = 0;
            let mut index = 0;
            // Whether the current match is beyond the last one counted.
            let mut past = false;
            let first = Point::new(core.term.grid().topmost_line(), Column(0));
            let last = Point::new(core.term.grid().bottommost_line(), last_col);
            for m in RegexIter::new(first, last, Direction::Right, &core.term, &mut regex)
                .take(MAX_COUNTED + 1)
            {
                if total == MAX_COUNTED {
                    search.uncounted = true;
                    past = *m.start() <= start;
                    break;
                }
                total += 1;
                if *m.start() <= start {
                    index = total;
                }
            }
            if index > 0 && !past {
                search.position = Some((index, total));
            }
            let new_offset = (-start.line.0).max(0) as usize;
            let delta = new_offset as i32 - offset;
            if start.line.0 + offset < 0 || start.line.0 + offset >= core.term.screen_lines() as i32
            {
                core.scroll(Scroll::Delta(delta));
            }
        }
        None => search.no_match = true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_off_gives_every_cell_the_themes_own_colours() {
        use alacritty_terminal::vte::ansi::{Color, NamedColor};
        let red = Color::Named(NamedColor::Red);
        let blue = Color::Indexed(4);
        assert_eq!(cell_colours(red, blue, false), (red, blue), "on by default");
        assert_eq!(
            cell_colours(red, blue, true),
            (
                Color::Named(NamedColor::Foreground),
                Color::Named(NamedColor::Background)
            )
        );
    }

    #[test]
    fn clipboard_keys_in_a_terminal() {
        let ctrl = egui::Modifiers::CTRL;
        let shift = egui::Modifiers::SHIFT;
        let copy = |mods, insert| clipboard_key(ClipboardEvent::Copy, mods, insert);
        let cut = |mods| clipboard_key(ClipboardEvent::Cut, mods, false);
        if cfg!(target_os = "macos") {
            assert_eq!(
                copy(egui::Modifiers::MAC_CMD, false),
                ClipboardKey::Clipboard
            );
            assert_eq!(cut(egui::Modifiers::MAC_CMD), ClipboardKey::Nothing);
            return;
        }
        assert_eq!(
            copy(ctrl, false),
            ClipboardKey::Send(&[0x03]),
            "Ctrl+C interrupts"
        );
        assert_eq!(
            copy(ctrl, true),
            ClipboardKey::Clipboard,
            "Ctrl+Insert copies"
        );
        assert_eq!(
            cut(ctrl),
            ClipboardKey::Send(&[0x18]),
            "Ctrl+X is a control character"
        );
        assert_eq!(
            cut(shift),
            ClipboardKey::Send(DELETE_KEY),
            "Shift+Delete deletes"
        );
    }

    #[test]
    fn only_bound_keys_are_kept_from_the_device() {
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        if !cfg!(target_os = "macos") {
            for key in [egui::Key::Num6, egui::Key::Num2] {
                assert!(!is_app_shortcut(key, ctrl_shift), "{key:?}");
            }
            for key in [
                egui::Key::C,
                egui::Key::V,
                egui::Key::P,
                egui::Key::D,
                egui::Key::Plus,
                egui::Key::Minus,
                egui::Key::Num0,
            ] {
                assert!(is_app_shortcut(key, ctrl_shift), "{key:?}");
            }
        }
    }

    /// Send Break's keys are the program's, so they never reach the device as typed text.
    #[test]
    fn send_break_keys_are_kept_from_the_device() {
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        if cfg!(target_os = "macos") {
            assert!(is_app_shortcut(egui::Key::J, Modifiers::MAC_CMD));
        } else {
            assert!(is_app_shortcut(egui::Key::J, ctrl_shift));
        }
    }

    #[test]
    fn the_cisco_escape_encodes_with_shift_held() {
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        let mode = alacritty_terminal::term::TermMode::NONE;
        assert_eq!(
            keys::encode_key(egui::Key::Num6, ctrl_shift, mode).unwrap(),
            vec![0x1e]
        );
    }
}
