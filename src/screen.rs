//! Project Ghostty's viewport into positioned text runs. There is only one
//! consumer of the terminal's dirty flags, including at DEC 2026 boundaries.
use std::{cell::RefCell, rc::Rc};

use ghostty_vt::{
    Error, RenderState, Terminal,
    error::Result,
    render::{CellIterator, Colors, Cursor, Dirty, RowId, RowIteration, RowIterator},
    screen::{CellContentTag, CellWide},
    style::{Style, StyleColor},
    terminal::Mode,
};

use crate::images::Images;

#[derive(Debug)]
pub struct Run {
    pub col: u16,
    pub width: u16,
    pub text: String,
    pub style: Style,
}

#[derive(Default)]
pub struct Line {
    id: RowId,
    pub selection: Option<(u16, u16)>,
    pub runs: Vec<Run>,
}

impl Line {
    fn read(&mut self, cells: &mut CellIterator, row: &RowIteration<'_>) -> Result<()> {
        self.runs.clear();
        let mut iter = cells.update(row)?;
        let mut col = 0;
        let mut text = String::new();
        let mut join = false;
        while let Some(cell) = iter.next() {
            let x = col;
            col += 1;
            let raw = cell.raw_cell()?;
            let styled = cell.has_styling()?;
            let content = raw.content_tag()?;
            if !styled && content == CellContentTag::Codepoint && !raw.has_text()? {
                continue;
            }
            let width = match raw.wide()? {
                CellWide::Narrow => 1,
                CellWide::Wide => 2,
                CellWide::SpacerHead | CellWide::SpacerTail => continue,
            };
            let mut style = if styled {
                cell.style()?
            } else {
                Style::default()
            };
            // Ghostty also stores background-only cells without a style id.
            match content {
                CellContentTag::BgColorPalette => {
                    style.bg_color = StyleColor::Palette(raw.bg_color_palette()?)
                }
                CellContentTag::BgColorRgb => style.bg_color = StyleColor::Rgb(raw.bg_color_rgb()?),
                _ => {}
            }
            text.clear();
            cell.graphemes_utf8(&mut text)?;
            if text.is_empty() {
                if style == Style::default() {
                    continue;
                }
                text.push(' ');
            }
            // A fallback font's advance must never move the next cell.
            let ascii = width == 1 && text.is_ascii();
            if ascii
                && join
                && let Some(last) = self.runs.last_mut()
                && last.style == style
                && last.col + last.width == x
            {
                last.text.push_str(&text);
                last.width += 1;
            } else {
                self.runs.push(Run {
                    col: x,
                    width,
                    text: text.clone(),
                    style,
                });
            }
            join = ascii;
        }
        Ok(())
    }
}

pub struct Frame {
    pub lines: Vec<Line>,
    pub cols: u16,
    pub cursor: Cursor,
    pub colors: Colors,
    pub history: usize,
    pub images: Images,
}

struct Display {
    state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    frame: Frame,
    failed: Option<Error>,
    pending: bool,
}

impl Display {
    fn capture(&mut self, vt: &Terminal) -> Result<()> {
        let snapshot = self.state.update(vt)?;
        let frame = &mut self.frame;
        // A clean grid still allows a new cursor position, style or visibility.
        frame.cols = snapshot.cols()?;
        frame.cursor = snapshot.cursor()?;
        frame.colors = snapshot.colors()?;
        frame.history = vt.scrollback_rows()?;
        frame.images.update(vt, &snapshot)?;
        let full = snapshot.dirty()? == Dirty::Full;
        frame
            .lines
            .resize_with(snapshot.rows()? as usize, Line::default);
        let mut rows = self.rows.update(&snapshot)?;
        for line in &mut frame.lines {
            let row = rows.next().ok_or(Error::InvalidValue)?;
            let id = row.id()?;
            line.selection = row.selection()?.map(|s| (s.start_x, s.end_x));
            if full || row.dirty()? || id.is_none() || line.id != id {
                line.read(&mut self.cells, row)?;
                line.id = id;
            }
        }
        snapshot.clean()?;
        self.pending = false;
        Ok(())
    }
}

pub struct Screen(Rc<RefCell<Display>>);

impl Screen {
    pub fn bind(vt: &mut Terminal) -> Result<Self> {
        let mut state = RenderState::new()?;
        let initial = state.update(vt)?;
        let frame = Frame {
            lines: Vec::new(),
            cols: 0,
            cursor: initial.cursor()?,
            colors: initial.colors()?,
            history: 0,
            images: Images::default(),
        };
        let display = Rc::new(RefCell::new(Display {
            state,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            frame,
            failed: None,
            pending: true,
        }));
        let target = display.clone();
        vt.set_render_hold(Some(Box::new(move |term, begin| {
            // This runs *inside* vt_write. The bytes before the hold can
            // include a complete frame that NSH hasn't painted yet.
            if begin {
                let mut d = target.borrow_mut();
                if let Err(e) = d.capture(term) {
                    d.failed = Some(e);
                }
                // A resize itself ends a hold, possibly between an erase
                // and the replacement image. Only the next hold starts a
                // fresh frame whose eventual clear should be visible.
                d.frame.images.resizing = false;
            }
        })));
        Ok(Self(display))
    }

    pub fn invalidate(&self) {
        self.0.borrow_mut().pending = true;
    }

    pub fn begin_image_resize(&self) -> bool {
        let images = &mut self.0.borrow_mut().frame.images;
        images.resizing = !images.visible.is_empty();
        images.resizing
    }

    pub fn end_image_resize(&self) -> bool {
        std::mem::take(&mut self.0.borrow_mut().frame.images.resizing)
    }

    pub fn read<T>(&self, vt: &Terminal, f: impl FnOnce(&Frame) -> T) -> Result<T> {
        let mut display = self.0.borrow_mut();
        if let Some(e) = display.failed.take() {
            return Err(e);
        }
        if display.pending && !vt.mode(Mode::SYNC_OUTPUT)? {
            display.capture(vt)?;
        }
        Ok(f(&display.frame))
    }
}
