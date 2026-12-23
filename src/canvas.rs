//! Bind the viewport to NSH Canvas. NSH owns font shaping, drawing and input.
mod images;

use ghostty_vt::{
    render::{Colors, CursorVisualStyle, ImageLayer},
    style::{RgbColor, StyleColor, Underline},
    terminal::Scrollbar,
};
use nsh_core::{canvas::CanvasTextBaseline, prelude::*};
use std::time::Duration;

use crate::{
    CellMetrics, Widget, canvas_font, input, pointer::Pointer, screen::Frame, session::Highlight,
};

fn color(c: RgbColor) -> Hsla {
    rgb(u32::from_be_bytes([0, c.r, c.g, c.b])).into()
}

fn resolve(value: StyleColor, default: RgbColor, colors: &Colors) -> Hsla {
    color(match value {
        StyleColor::None => default,
        StyleColor::Rgb(c) => c,
        StyleColor::Palette(i) => colors.palette[usize::from(i.0)],
    })
}

// A remote program can retain RGB colors from another viewer's theme.
// Only adapt text that relies on the theme for one of its two colors.
fn text_ink(run: &crate::screen::Run, colors: &Colors, minimum: f32) -> Hsla {
    let s = run.style;
    let fg = || resolve(s.fg_color, colors.foreground, colors);
    let bg = || resolve(s.bg_color, colors.background, colors);
    let ink = if s.inverse { bg() } else { fg() };
    if minimum <= 1.
        || (s.fg_color == StyleColor::None) == (s.bg_color == StyleColor::None)
        || run.text.trim().is_empty()
    {
        return ink;
    }
    let paper = if s.inverse { fg() } else { bg() };
    readable_ink(ink, paper, &run.text, minimum)
}

pub(crate) fn readable_ink(ink: Hsla, paper: Hsla, text: &str, minimum: f32) -> Hsla {
    if ink.contrast_ratio(paper) >= minimum
        || text.chars().next().is_some_and(|c| {
            matches!(c as u32,
            0x2500..=0x259f | 0x2800..=0x28ff | 0xe000..=0xf8ff |
            0x1cc00..=0x1cebf | 0x1fb00..=0x1fbff)
        })
    {
        return ink;
    }
    let fallback = paper.readable_text();
    let tinted = ink.mix_oklab(fallback, 0.45);
    if tinted.contrast_ratio(paper) >= minimum {
        tinted
    } else {
        fallback
    }
}

struct Overlay {
    minimum_contrast: f32,
    selection: Hsla,
    bounds: Bounds<Points>,
    focused: bool,
    blink: bool,
    marked: Option<String>,
    matches: Vec<Highlight>,
    scroll: Scrollbar,
}

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Background,
    Text,
    Cursor,
}

fn backgrounds(mut p: Painter, frame: &Frame, cell: CellMetrics, overlay: &Overlay) -> Painter {
    let colors = &frame.colors;
    let (w, h) = (cell.width, cell.height);
    let width = overlay.bounds.size.width.0;
    for (row, line) in frame.lines.iter().enumerate() {
        let y = row as f32 * h;
        for run in &line.runs {
            let s = run.style;
            if s.inverse || s.bg_color != StyleColor::None {
                let fill = if s.inverse {
                    resolve(s.fg_color, colors.foreground, colors)
                } else {
                    resolve(s.bg_color, colors.background, colors)
                };
                p = p
                    .fill_color(fill)
                    .fill_rect(run.col as f32 * w, y, run.width as f32 * w, h);
            }
        }
        if let Some((a, b)) = line.selection {
            p = p.fill_color(overlay.selection).fill_rect(
                a as f32 * w,
                y,
                (b - a + 1) as f32 * w,
                h,
            );
        }
    }
    for m in &overlay.matches {
        p = p.fill_color(if m.current {
            overlay.selection.alpha(0.30)
        } else {
            overlay.selection
        });
        for row in m.start.y..=m.end.y {
            let left = if row == m.start.y {
                m.start.x as f32 * w
            } else {
                0.
            };
            let right = if row == m.end.y {
                (m.end.x + 1) as f32 * w
            } else {
                width
            };
            p = p.fill_rect(left, row as f32 * h, right - left, h);
        }
    }
    p
}

fn glyphs(
    mut p: Painter,
    frame: &Frame,
    cell: CellMetrics,
    fonts: &[String; 4],
    minimum: f32,
) -> Painter {
    let colors = &frame.colors;
    let (w, h) = (cell.width, cell.height);
    let mut font = None;
    let mut fill = None;
    for (row, line) in frame.lines.iter().enumerate() {
        let y = row as f32 * h;
        for run in &line.runs {
            let s = run.style;
            if s.invisible {
                continue;
            }
            let idx = usize::from(s.bold) + 2 * usize::from(s.italic);
            if font != Some(idx) {
                font = Some(idx);
                p = p.font(&fonts[idx]);
            }
            let mut ink = text_ink(run, colors, minimum);
            if s.faint {
                ink = ink.opacity(0.6);
            }
            if fill != Some(ink) {
                fill = Some(ink);
                p = p.fill_color(ink);
            }
            let x = run.col as f32 * w;
            let span = run.width as f32 * w;
            p = p.fill_text_max_width(&run.text, x, y + h * 0.5, px(span));
            if s.underline != Underline::None {
                p = p.fill_rect(x, y + h - 2., span, 1.);
            }
            if s.strikethrough {
                p = p.fill_rect(x, y + h * 0.5, span, 1.);
            }
            if s.overline {
                p = p.fill_rect(x, y, span, 1.);
            }
        }
    }
    p
}

fn draw(frame: &Frame, cell: CellMetrics, family: &str, overlay: Overlay, pass: Pass) -> Painter {
    let CellMetrics {
        width: w,
        height: h,
        font_size,
    } = cell;
    let colors = &frame.colors;
    let bg = color(colors.background);
    let fg = color(colors.foreground);
    let width = overlay.bounds.size.width.0;
    let height = overlay.bounds.size.height.0;
    let mut p = Painter::new().text_baseline(CanvasTextBaseline::Middle);
    let single = frame.images.visible.is_empty();
    if single {
        p = p.fill_color(bg).fill_rect(0., 0., width, height);
    }
    if single || pass == Pass::Background {
        p = backgrounds(p, frame, cell, &overlay);
        if !single {
            return p;
        }
    }
    let fonts = ["", "bold ", "italic ", "italic bold "]
        .map(|prefix| canvas_font(prefix, font_size, family));
    if pass == Pass::Text {
        p = glyphs(p, frame, cell, &fonts, overlay.minimum_contrast);
        if !single {
            return p;
        }
    }
    let cursor = frame.cursor;
    if let Some(pos) = cursor.viewport {
        let x = pos.x as f32 * w;
        let y = pos.y as f32 * h;
        if let Some(marked) = overlay.marked.filter(|s| !s.is_empty()) {
            let length = measure_text(&fonts[0], &marked).0.max(w);
            let left = x.min((width - length).max(0.));
            p = p
                .fill_color(bg)
                .fill_rect(left, y, length, h)
                .font(&fonts[0])
                .fill_color(fg)
                .fill_text(&marked, left, y + h * 0.5)
                .fill_rect(left, y + h - 1., length, 1.);
        } else if cursor.visible && (!cursor.blinking || overlay.blink || !overlay.focused) {
            let ink = colors.cursor.map(color).unwrap_or(fg);
            let shape = if overlay.focused {
                cursor.visual_style
            } else {
                CursorVisualStyle::BlockHollow
            };
            p = match shape {
                CursorVisualStyle::Bar => p.fill_color(ink).fill_rect(x, y, 2., h),
                CursorVisualStyle::Underline => p.fill_color(ink).fill_rect(x, y + h - 2., w, 2.),
                CursorVisualStyle::BlockHollow => {
                    p.stroke_color(ink).line_width(1.).stroke_rect(bounds(
                        point(px(x + 0.5), px(y + 0.5)),
                        size(px(w - 1.), px(h - 1.)),
                    ))
                }
                _ => p.fill_color(ink.opacity(0.55)).fill_rect(x, y, w, h),
            };
        }
    }
    let bar = overlay.scroll;
    if bar.offset + bar.len < bar.total {
        let thumb = (height * bar.len as f32 / bar.total as f32)
            .max(12.)
            .min(height);
        let y = (height - thumb) * bar.offset as f32 / (bar.total - bar.len) as f32;
        p = p
            .fill_color(fg.opacity(0.4))
            .fill_rect(width - 4., y, 4., thumb);
    }
    p
}

pub fn view(w: Widget) -> impl IntoElement {
    let pointer = Pointer::new(w);
    let extent = signal(Bounds::<Points>::default());
    let resize_timer: Stored<Option<Spawned<()>>> = stored(None);
    let image_timer: Stored<Option<Spawned<()>>> = stored(None);
    let blink = signal(true);
    set_interval(Duration::from_millis(530), move || {
        if w.focused.get_untracked()
            && w.run(|s| {
                s.screen
                    .read(&s.vt, |f| f.cursor.visible && f.cursor.blinking)
            }) == Some(true)
        {
            blink.update(|b| *b = !*b);
        }
    });
    let paper = computed(move || {
        w.revision.get();
        w.run(|s| {
            s.screen.read(&s.vt, |f| {
                (!f.images.visible.is_empty()).then(|| color(f.colors.background))
            })
        })
        .flatten()
    });
    let layer = move |pass| {
        canvas(move || {
            w.revision.get();
            let focused = w.focused.get();
            let marked = w.composition.get();
            let bounds = extent.get();
            let blink = blink.get();
            w.run(|s| {
                let overlay = Overlay {
                    minimum_contrast: w.minimum_contrast.get(),
                    selection: nsh_core::element::color(nsh_base::theme().selection()),
                    bounds,
                    focused,
                    marked,
                    blink,
                    matches: if pass == Pass::Cursor {
                        Vec::new()
                    } else {
                        s.highlights()?
                    },
                    scroll: s.vt.scrollbar()?,
                };
                s.screen.read(&s.vt, |f| {
                    draw(f, w.metrics.get(), &w.font_family.get(), overlay, pass)
                })
            })
            .unwrap_or_default()
        })
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
    };
    // A zoom or a display change can alter cell metrics even when the
    // layout engine assigns the same outer bounds.
    effect(move || {
        let b = extent.get();
        let cell = w.metrics.get();
        let pixels = w.pixels_per_cell();
        if b.size.width.0 <= 0. || b.size.height.0 <= 0. {
            return;
        }
        let cols = ((b.size.width.0 / cell.width) as u16).max(1);
        let rows = ((b.size.height.0 / cell.height) as u16).max(1);
        if let Some(timer) = resize_timer.replace(None) {
            timer.cancel();
        }
        match w.grid.get() {
            None => w.resize(cols, rows),
            Some(old) if old != (cols, rows) => {
                resize_timer.replace(Some(set_timeout(Duration::from_millis(60), move || {
                    resize_timer.replace(None);
                    images::hold_during_resize(w, image_timer);
                    w.resize(cols, rows);
                })));
            }
            _ if w.pixel_cell.get() != pixels => w.resize(cols, rows),
            _ => {}
        }
    });
    let pane = nsh_core::element::view()
        .relative()
        .w_full()
        .h_full()
        .overflow_hidden()
        .label("Terminal")
        // NSH otherwise blurs the native input on mouse-down, just before
        // Pointer::down refocuses it. A focus-out mid-drag cancels selection
        // in programs that track the mouse.
        .when(
            cfg!(target_os = "macos") && !w.read_only.get_untracked(),
            |pane| pane.focusable(false),
        )
        .on_layout(move |b: &Bounds<Points>| {
            if b.size == extent.get_untracked().size {
                return;
            }
            extent.set(*b);
        })
        .capture_keys(move || {
            if w.focused.get() {
                KeyCapture::All
            } else {
                KeyCapture::None
            }
        })
        .on_key_down(move |e: &KeyEvent| w.hardware(e, false))
        .on_key_up(move |e: &KeyEvent| w.hardware(e, true))
        .on_wheel(move |e: &WheelEvent| pointer.wheel(e))
        .on_press_down(move |e: &PressEvent| pointer.down(e))
        .on_press_up(move |e: &PressEvent| {
            if !cfg!(target_os = "macos") {
                pointer.end(e.position, e.modifiers);
            }
        })
        .on_mouse_move(move |e: &MouseEvent| pointer.motion(e))
        .on_mouse_up(move |e: &MouseEvent| {
            if matches!(e.button, None | Some(MouseButton::Left)) {
                pointer.end(e.position, e.modifiers);
            }
        })
        .on_context_menu(move |e: &ContextMenuEvent| pointer.menu(e))
        .on_touch(move |e: &nsh_core::TouchEvent| pointer.touch(e))
        // Text-only terminals still use a single canvas. Split at the
        // Kitty layer boundaries only while pictures are visible.
        .child(when(
            move || paper.get().is_some(),
            move || {
                nsh_core::element::view()
                    .absolute()
                    .inset_0()
                    .pointer_events(PointerEvents::None)
                    .bg(move || paper.get().unwrap_or_default())
                    .child(images::layer(w, ImageLayer::BelowBackground))
                    .child(layer(Pass::Background))
                    .child(images::layer(w, ImageLayer::BelowText))
            },
        ))
        .child(layer(Pass::Text))
        .child(when(
            move || paper.get().is_some(),
            move || {
                nsh_core::element::view()
                    .absolute()
                    .inset_0()
                    .pointer_events(PointerEvents::None)
                    .child(images::layer(w, ImageLayer::AboveText))
                    .child(layer(Pass::Cursor))
            },
        ))
        .child(when(move || !w.read_only.get(), move || input::sink(w)));
    #[cfg(target_os = "ios")]
    let pane = crate::ios::decorate(w, pane);
    pane
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;

    #[test]
    fn contrast_protection_is_local_to_unpaired_text_colors() {
        let mut t = Session::new(true, true).unwrap();
        t.resize(60, 4, 8, 18).unwrap();
        t.appearance(false, &Default::default()).unwrap();
        t.feed(
            concat!(
                "\x1b[38;2;246;226;183mstatus█",
                "\x1b[48;2;250;250;250mpair",
                "\x1b[0;48;2;65;69;76mdraft",
                "\x1b[0;7;38;2;246;226;183minverse",
                "\x1b[0;38;2;10;55;100mnormal"
            )
            .as_bytes(),
        );
        t.screen
            .read(&t.vt, |f| {
                let colors = &f.colors;
                let runs = &f.lines[0].runs;
                let ink = |index, min| text_ink(&runs[index], colors, min);
                let bg = color(colors.background);
                assert_eq!(ink(0, 1.), rgb(0xf6e2b7).to_hsla());
                assert!(ink(0, 3.).contrast_ratio(bg) >= 3.);
                for index in [1, 2, 5] {
                    assert_eq!(ink(index, 3.), ink(index, 1.));
                }
                assert!(ink(3, 3.).contrast_ratio(rgb(0x41454c).into()) >= 3.);
                assert!(ink(4, 3.).contrast_ratio(rgb(0xf6e2b7).into()) >= 3.);
            })
            .unwrap();
    }
}
