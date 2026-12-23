//! NSH controls scrollback navigation, selection, text input and cell drawing.
//! Only requests for rows above the live viewport need Ghostty grid access.
mod images;
mod palette;
pub use palette::TuiPalette;

use crate::{FONT_SIZE, LINE_HEIGHT, Widget, pointer::Pointer, screen::Frame};
use ghostty_vt::{
    Error, Terminal,
    error::Result,
    mouse::{Action, Button},
    render::Colors,
    screen::{CellContentTag, CellWide},
    style::{Style, StyleColor, Underline},
    terminal::{Mode, Point, PointCoordinate},
};
use nsh_base::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent,
    TerminalEmulatorFactory, TerminalLine, TerminalModes, TerminalRun, TerminalSize, TerminalStyle,
};
use nsh_core::{
    element::{ResponderEvent, TouchClaim},
    prelude::*,
};

// NSH's Indexed(0..15) uses its built-in palette. Resolve through
// Ghostty so history, live output and OSC overrides agree with Canvas.
fn color(value: StyleColor, colors: &Colors) -> Option<TerminalColor> {
    let c = match value {
        StyleColor::None => return None,
        StyleColor::Palette(index) => colors.palette[usize::from(index.0)],
        StyleColor::Rgb(c) => c,
    };
    Some(TerminalColor::Rgb(c.r, c.g, c.b))
}

fn style(s: Style, colors: &Colors) -> TerminalStyle {
    let mut result = TerminalStyle::default();
    result.fg = color(s.fg_color, colors);
    result.bg = color(s.bg_color, colors);
    result.bold = s.bold;
    result.dim = s.faint;
    result.italic = s.italic;
    result.underline = s.underline != Underline::None;
    result.strikethrough = s.strikethrough;
    result.inverse = s.inverse;
    result.hidden = s.invisible;
    result
}

fn history(vt: &Terminal, y: u32, colors: &Colors) -> Result<TerminalLine> {
    let mut line = TerminalLine::default();
    let mut buffer = vec![' '; 16];
    for x in 0..vt.cols()? {
        let grid = vt.grid_ref(Point::Screen(PointCoordinate { x, y }))?;
        let cell = grid.cell()?;
        if matches!(cell.wide()?, CellWide::SpacerHead | CellWide::SpacerTail) {
            continue;
        }
        let mut attr = if cell.has_styling()? {
            style(grid.style()?, colors)
        } else {
            TerminalStyle::default()
        };
        match cell.content_tag()? {
            CellContentTag::BgColorPalette => {
                attr.bg = color(StyleColor::Palette(cell.bg_color_palette()?), colors)
            }
            CellContentTag::BgColorRgb => {
                attr.bg = color(StyleColor::Rgb(cell.bg_color_rgb()?), colors)
            }
            _ => {}
        }
        if line.runs.last().is_none_or(|r| r.style != attr) {
            line.runs.push(TerminalRun::new("", attr));
        }
        let text = &mut line.runs.last_mut().unwrap().text;
        let n = match grid.graphemes(&mut buffer) {
            Err(Error::OutOfSpace { required }) => {
                buffer.resize(required, ' ');
                grid.graphemes(&mut buffer)?
            }
            result => result?,
        };
        if n == 0 {
            text.push(' ')
        } else {
            text.extend(&buffer[..n]);
        }
    }
    if let Some(run) = line.runs.last_mut()
        && run.style == TerminalStyle::default()
    {
        run.text.truncate(run.text.trim_end_matches(' ').len());
    }
    Ok(line)
}

fn line_at(term: &Terminal, frame: &Frame, index: usize) -> Result<TerminalLine> {
    if index < frame.history {
        // During a synchronized redraw the visible frame is frozen, but
        // the live grid can already have discarded its scrollback (ED 3).
        if index >= term.scrollback_rows()? {
            return Ok(TerminalLine::default());
        }
        return history(term, index as u32, &frame.colors);
    }
    let mut line = TerminalLine::default();
    let mut col = 0;
    if let Some(row) = frame.lines.get(index - frame.history) {
        for span in &row.runs {
            if col < span.col {
                line.runs.push(TerminalRun::new(
                    " ".repeat((span.col - col) as usize),
                    TerminalStyle::default(),
                ));
            }
            line.runs.push(TerminalRun::new(
                &span.text,
                style(span.style, &frame.colors),
            ));
            col = span.col + span.width;
        }
    }
    Ok(line)
}

// Ghostty evicts history a page at a time. Expose a sliding window of
// the size NSH requested so recycling a page cannot move a bottom-aligned
// virtual list away from the live rows.
struct Cells {
    widget: Widget,
    scrollback: usize,
    palette: Option<TuiPalette>,
}

impl Cells {
    fn caret(&self, hidden: bool) -> Option<TerminalCursor> {
        self.widget
            .run(|s| {
                s.screen.read(&s.vt, |f| {
                    let p = f.cursor.viewport?;
                    let mut c = TerminalCursor::default();
                    c.col = p.x;
                    c.row = p.y;
                    (hidden || f.cursor.visible).then_some(c)
                })
            })
            .flatten()
    }
}

impl TerminalEmulator for Cells {
    fn feed(&mut self, bytes: &[u8]) {
        self.widget.feed(bytes);
    }
    fn resize(&mut self, size: TerminalSize) {
        let cols = size.cols.saturating_sub(crate::TUI_SCROLLBAR_COLS).max(1);
        self.widget.resize(cols, size.rows);
    }
    fn line_count(&self) -> usize {
        self.widget
            .run(|s| {
                s.screen.read(&s.vt, |f| {
                    if let Some(palette) = &self.palette {
                        palette.update(&f.colors);
                    }
                    f.history.min(self.scrollback) + f.lines.len()
                })
            })
            .unwrap_or_default()
    }
    fn line(&self, index: usize) -> TerminalLine {
        self.widget
            .run(|s| {
                s.screen.read(&s.vt, |f| {
                    let index = index + f.history.saturating_sub(self.scrollback);
                    let image = index
                        .checked_sub(f.history)
                        .filter(|&row| row < f.lines.len() && !f.images.visible.is_empty())
                        .and_then(|row| {
                            images::line(f, row, self.widget.pixel_cell.get())
                                .map(|line| (line, Some(row * usize::from(f.cols))))
                        });
                    let (mut line, image_row) = match image {
                        Some(image) => image,
                        None => (line_at(&s.vt, f, index)?, None),
                    };
                    if let Some(palette) = &self.palette {
                        palette.apply(
                            &mut line,
                            &f.colors,
                            self.widget.minimum_contrast.get_untracked(),
                            image_row,
                        );
                    }
                    Ok(line)
                })?
            })
            .unwrap_or_default()
    }
    fn cursor(&self) -> Option<TerminalCursor> {
        self.caret(false)
    }
    fn cursor_position(&self) -> TerminalCursor {
        self.caret(true).unwrap_or_default()
    }
    fn modes(&self) -> TerminalModes {
        self.widget
            .run(|s| {
                let mut modes = TerminalModes::default();
                modes.bracketed_paste = s.vt.mode(Mode::BRACKETED_PASTE)?;
                modes.application_cursor = s.vt.mode(Mode::DECCKM)?;
                Ok(modes)
            })
            .unwrap_or_default()
    }
    // The parent emits replies as bytes. NSH's Data event accepts only text.
    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        Vec::new()
    }
}

pub fn view(widget: Widget, cells: ComponentRef<nsh_base::Terminal>) -> impl IntoElement {
    provide_context(TerminalEmulatorFactory::new(move |_, scrollback| {
        Box::new(Cells {
            widget,
            scrollback,
            palette: TuiPalette::current(),
        })
    }));
    let literal = TuiPalette::current().is_some();
    let report = move |event: &ResponderEvent, action| {
        widget.mouse(event.location, action, Some(Button::Left), event.modifiers)
    };
    let release = move |event: &ResponderEvent| report(event, Action::Release);
    nsh_core::element::view()
        .relative()
        .w_full()
        .h_full()
        .child(
            nsh_base::terminal()
                .component_ref(&cells)
                .cursor_style(move |s| {
                    s.bg(move || {
                        if literal {
                            return TuiPalette::cursor();
                        }
                        tokens()
                            .color("terminal-cursor")
                            .unwrap_or(nsh_base::theme().foreground)
                            .opacity(0.6)
                    })
                })
                .font_family("monospace")
                .font_size(px(FONT_SIZE))
                .line_height(px(LINE_HEIGHT))
                .w_full()
                .h_full()
                .on_data(move |s: &SharedString| widget.input(s.as_bytes().to_vec())),
        )
        .child(when(
            move || widget.tracking.get() && !widget.read_only.get(),
            move || {
                let pointer = Pointer::new(widget);
                nsh_core::element::view()
                    .absolute()
                    .inset_0()
                    .on_wheel(move |event: &WheelEvent| pointer.wheel(event))
                    .claim_touches(TouchClaim::on_start())
                    // A whole drag can arrive before NSH paints the responder
                    // grant. Keep parent scroll views from cancelling it then.
                    .pan_activation(Default::default())
                    .on_responder_grant(move |event: &ResponderEvent| {
                        if let Some(api) = widget.cell_api() {
                            api.focus();
                        }
                        report(event, Action::Press);
                    })
                    .on_responder_move(move |event: &ResponderEvent| report(event, Action::Motion))
                    .on_responder_release(release)
                    .on_responder_terminate(release)
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;

    #[test]
    fn clearing_history_during_a_split_redraw_keeps_the_held_screen_readable() {
        let mut s = Session::new(false, true).unwrap();
        s.resize(20, 2, 8, 18).unwrap();
        s.feed(b"1\r\n2\r\n3\r\nheld\r\nlast\x1b[?2026h\x1b[2J\x1b[H\x1b[3Jnew");
        s.screen
            .read(&s.vt, |f| {
                assert_eq!(f.history, 3);
                assert_eq!(s.vt.scrollback_rows().unwrap(), 0);
                assert_eq!(line_at(&s.vt, f, 2).unwrap().text(), "");
                assert_eq!(line_at(&s.vt, f, 3).unwrap().text(), "held");
            })
            .unwrap();
        s.feed(b"\r\nframe\x1b[?2026l");
        s.screen
            .read(&s.vt, |f| {
                assert_eq!(f.history, 0);
                assert_eq!(line_at(&s.vt, f, 0).unwrap().text(), "new");
                assert_eq!(line_at(&s.vt, f, 1).unwrap().text(), "frame");
            })
            .unwrap();
    }

    #[test]
    fn history_and_visible_rows_share_cell_coordinates() {
        let mut s = Session::new(false, true).unwrap();
        s.resize(20, 2, 8, 18).unwrap();
        s.feed("\x1b[31m甲 👋\r\nb\x1b[5Gx\r\nend\x1b]4;1;#123456\x07".as_bytes());
        s.screen
            .read(&s.vt, |f| {
                let history = line_at(&s.vt, f, 0).unwrap();
                assert_eq!(history.text(), "甲 👋");
                let middle = line_at(&s.vt, f, 1).unwrap();
                assert_eq!(middle.text(), "b   x");
                let red = Some(TerminalColor::Rgb(0x12, 0x34, 0x56));
                assert_eq!(history.runs[0].style.fg, red);
                assert_eq!(middle.runs[0].style.fg, red);
                assert_eq!(line_at(&s.vt, f, 2).unwrap().text(), "end");
            })
            .unwrap();
    }
}
