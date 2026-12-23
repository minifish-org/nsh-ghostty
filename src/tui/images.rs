//! Sample the visible parts of Ghostty placements at two pixels per cell.
//! The host still receives regular NSH terminal rows, never remote APCs.
use super::style;
use crate::{images::Bitmap, screen::Frame};
use ghostty_vt::render::{ImageLayer, ImagePlacement};
use nsh_base::{TerminalColor, TerminalLine, TerminalRun, TerminalStyle};

type Rgb = [u8; 3];

#[derive(Clone, Copy)]
struct Cell<'a> {
    text: &'a str,
    style: TerminalStyle,
    pixels: Option<[Rgb; 2]>,
}

fn sample(pos: f64, start: i32, cell: u32, offset: u32, size: u32, source: u32) -> Option<u32> {
    let t = ((pos - f64::from(start)) * f64::from(cell) - f64::from(offset)) / f64::from(size);
    (0.0..1.0)
        .contains(&t)
        .then(|| (t * f64::from(source)) as u32)
}

fn over(image: &Bitmap, x: u32, y: u32, color: &mut Rgb) -> bool {
    if x >= image.width || y >= image.height {
        return false;
    }
    let i = (y as usize * image.width as usize + x as usize) * 4;
    let a = u16::from(image.pixels[i + 3]);
    for (channel, value) in color.iter_mut().zip(&image.pixels[i..i + 3]) {
        *channel = ((u16::from(*value) * a + u16::from(*channel) * (255 - a) + 127) / 255) as u8;
    }
    a != 0
}

fn composite(
    cells: &mut [Cell<'_>],
    row: usize,
    pixels: [u32; 2],
    paper: Rgb,
    p: &ImagePlacement,
    image: &Bitmap,
) {
    let ys = [0.25, 0.75].map(|offset| {
        sample(
            row as f64 + offset,
            p.viewport_row,
            pixels[1],
            p.cell_offset_y,
            p.pixel_height,
            p.source_height,
        )
        .and_then(|y| y.checked_add(p.source_y))
    });
    if ys == [None; 2] {
        return;
    }
    let left = p.viewport_col.max(0) as usize;
    let right = p.viewport_col.saturating_add_unsigned(p.grid_cols).max(0) as usize;
    for col in left..right.min(cells.len()) {
        let cell = &mut cells[col];
        if p.layer == ImageLayer::BelowBackground && cell.style.bg.is_some() {
            continue;
        }
        let Some(x) = sample(
            col as f64 + 0.5,
            p.viewport_col,
            pixels[0],
            p.cell_offset_x,
            p.pixel_width,
            p.source_width,
        )
        .and_then(|x| x.checked_add(p.source_x)) else {
            continue;
        };
        let bg = match cell.style.bg {
            Some(TerminalColor::Rgb(r, g, b)) => [r, g, b],
            _ => paper,
        };
        let mut colors = cell.pixels.unwrap_or([bg; 2]);
        let mut visible = false;
        for (y, color) in ys.into_iter().zip(&mut colors) {
            if let Some(y) = y {
                visible |= over(image, x, y, color);
            }
        }
        if visible {
            cell.pixels = Some(colors);
            if p.layer == ImageLayer::AboveText || cell.style.hidden {
                // A wide glyph cannot be painted in pieces. Free both
                // cells, even if only its continuation was covered.
                let tail = cell.text.is_empty();
                cell.text = " ";
                if tail && col > 0 {
                    cells[col - 1].text = " ";
                } else if let Some(next) = cells.get_mut(col + 1)
                    && next.text.is_empty()
                {
                    next.text = " ";
                }
            }
        }
    }
}

// NSH makes one view for each colored run. Coalesce visually close
// neighbours against the first sample so errors cannot accumulate.
fn close(a: Rgb, b: Rgb) -> bool {
    a.into_iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 4)
}

pub(super) fn line(frame: &Frame, row: usize, pixels: [u32; 2]) -> Option<TerminalLine> {
    if !frame.images.visible.iter().any(|(p, _)| {
        (p.viewport_row..p.viewport_row.saturating_add_unsigned(p.grid_rows))
            .contains(&(row as i32))
    }) {
        return None;
    }
    let mut cells = vec![
        Cell {
            text: " ",
            style: TerminalStyle::default(),
            pixels: None
        };
        usize::from(frame.cols)
    ];
    for run in &frame.lines[row].runs {
        let mut attr = style(run.style, &frame.colors);
        if attr.inverse {
            // Composite onto the displayed background, including when
            // one side of a reversed pair still uses a default color.
            let fg = frame.colors.foreground;
            let bg = frame.colors.background;
            let paper = attr.fg.or(Some(TerminalColor::Rgb(fg.r, fg.g, fg.b)));
            attr.fg = attr.bg.or(Some(TerminalColor::Rgb(bg.r, bg.g, bg.b)));
            attr.bg = paper;
            attr.inverse = false;
        }
        let start = usize::from(run.col);
        let end = start + usize::from(run.width);
        let Some(span) = cells.get_mut(start..end) else {
            continue;
        };
        let ascii = run.text.is_ascii() && run.text.len() == span.len();
        for (i, cell) in span.iter_mut().enumerate() {
            // Only single-column ASCII is coalesced in a Ghostty run.
            cell.text = if ascii {
                &run.text[i..i + 1]
            } else if i == 0 {
                &run.text
            } else {
                ""
            };
            cell.style = attr;
        }
    }
    let bg = frame.colors.background;
    for (p, image) in &frame.images.visible {
        composite(&mut cells, row, pixels, [bg.r, bg.g, bg.b], p, image);
    }
    while cells
        .last()
        .is_some_and(|c| c.text == " " && c.pixels.is_none() && c.style == TerminalStyle::default())
    {
        cells.pop();
    }
    let rgb = |[r, g, b]: Rgb| Some(TerminalColor::Rgb(r, g, b));
    let mut out = TerminalLine::default();
    let mut previous: Option<[Rgb; 2]> = None;
    for Cell {
        mut text,
        style: mut attr,
        pixels,
    } in cells
    {
        if text.is_empty() {
            continue;
        }
        if let Some([top, bottom]) = pixels {
            if text == " " {
                let pair = previous
                    .filter(|&[a, b]| close(a, top) && close(b, bottom))
                    .unwrap_or([top, bottom]);
                previous = Some(pair);
                attr = TerminalStyle::default();
                attr.fg = rgb(pair[0]);
                attr.bg = rgb(pair[1]);
                text = if close(pair[0], pair[1]) { " " } else { "▀" };
            } else {
                previous = None;
                attr.bg = rgb(bottom);
            }
        } else {
            previous = None;
        }
        match out.runs.last_mut() {
            Some(run) if run.style == attr => run.text.push_str(text),
            _ => out.runs.push(TerminalRun::new(text, attr)),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;

    #[test]
    fn translucent_images_blend_with_the_displayed_paper_of_reverse_video() {
        let mut s = Session::new(false, true).unwrap();
        s.resize(8, 2, 8, 18).unwrap();
        s.feed(b"\x1b[38;2;0;0;255;48;2;255;255;255;7mX\x1b[H");
        s.feed(b"\x1b_Ga=T,z=-1,i=42,f=32,s=1,v=1,c=1,r=1,C=1;/wAAgA==\x1b\\");
        s.screen
            .read(&s.vt, |f| {
                let row = line(f, 0, [8, 18]).unwrap();
                assert_eq!(row.text(), "X");
                assert_eq!(
                    row.runs[0].style.fg,
                    Some(TerminalColor::Rgb(255, 255, 255))
                );
                assert_eq!(row.runs[0].style.bg, Some(TerminalColor::Rgb(128, 0, 127)));
            })
            .unwrap();
    }

    #[test]
    fn covering_one_half_of_a_wide_character_does_not_move_the_next_cell() {
        for (column, expected) in [(1, "▀ X"), (2, " ▀X")] {
            let mut s = Session::new(false, true).unwrap();
            s.resize(8, 2, 8, 18).unwrap();
            s.feed(
                format!(
                    "中X\x1b[1;{column}H\x1b_Ga=T,z=1,i=42,f=24,s=1,v=2,c=1,r=1,C=1;AAD//wAA\x1b\\"
                )
                .as_bytes(),
            );
            s.screen
                .read(&s.vt, |f| {
                    assert_eq!(line(f, 0, [8, 18]).unwrap().text(), expected);
                })
                .unwrap();
        }
    }

    #[test]
    fn live_images_preserve_wide_captions_and_replace_at_synchronized_boundaries() {
        let mut s = Session::new(false, true).unwrap();
        s.resize(8, 2, 8, 18).unwrap();
        // An inline 1x2 RGB PNG, red over blue, behind the text.
        s.feed(concat!(
            "\x1b_Ga=T,z=-1,i=42,f=100,c=6,r=1,C=1;",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAACCAIAAAAW4yFwAAAADUlEQVR4nGP4zwAC/wEIAAH/2ZC7NQAAAABJRU5ErkJggg==",
            "\x1b\\\x1b[1;2H中a",
        ).as_bytes());
        let first = |s: &Session| {
            s.screen
                .read(&s.vt, |f| {
                    assert!(line(f, 1, [8, 18]).is_none());
                    line(f, 0, [8, 18])
                })
                .unwrap()
        };
        let before = first(&s).unwrap();
        let red = Some(TerminalColor::Rgb(255, 0, 0));
        let blue = Some(TerminalColor::Rgb(0, 0, 255));
        assert_eq!(before.text(), "▀中a▀▀");
        assert_eq!(before.runs[0].style.fg, red);
        assert_eq!(before.runs[0].style.bg, blue);
        s.feed(
            b"\x1b[?2026h\x1b[2J\x1b[H\x1b_Ga=T,z=-1,i=42,f=24,s=1,v=2,c=6,r=1,C=1;AAD//wAA\x1b\\",
        );
        assert_eq!(first(&s).unwrap(), before);
        s.feed(b"\x1b[?2026l");
        let after = first(&s).unwrap();
        assert_eq!(after.text(), "▀▀▀▀▀▀");
        assert_eq!(after.runs[0].style.fg, blue);
        assert_eq!(after.runs[0].style.bg, red);
        s.feed(b"\x1b_Ga=d,d=A\x1b\\");
        assert!(first(&s).is_none());
    }
}
