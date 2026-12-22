//! One libghostty-vt terminal per mounted attachment. No socket, process or PTY.
use crate::screen::Screen;
use ghostty_vt::{
    Event, Terminal, TerminalOptions,
    error::Result,
    key,
    kitty::graphics::{self, RustPngDecoder},
    mouse, paste,
    search::Search,
    selection::{FormatOptions, Selection},
    style::{Palette, RgbColor},
    terminal::{
        ClipboardLocation, ClipboardWritePolicy, ColorScheme, Mode, PointCoordinate, PointSpace,
    },
};
use nsh_core::element::Tokens;

pub enum Effect {
    Reply(Vec<u8>),
    Clipboard(String),
    Hold(bool),
}

pub struct Session {
    pub vt: Terminal,
    pub screen: Screen,
    pub keys: key::Encoder,
    pub mouse: mouse::Encoder,
    pub gesture: ghostty_vt::selection::gesture::Gesture,
    search: Option<Search>,
}

pub fn rgb8(value: u32) -> RgbColor {
    let [_, r, g, b] = value.to_be_bytes();
    RgbColor { r, g, b }
}

impl Session {
    #[cfg(test)]
    pub fn new(tui: bool, clipboard: bool, dark: bool) -> Result<Self> {
        Self::with_tokens(tui, clipboard, dark, &Tokens::default())
    }

    pub fn with_tokens(tui: bool, clipboard: bool, dark: bool, tokens: &Tokens) -> Result<Self> {
        let mut vt = Terminal::new(TerminalOptions::default())?;
        vt.set_scrollback_max_lines(Some(10_000))?;
        vt.set_clipboard_write_policy(if clipboard {
            ClipboardWritePolicy::Allow
        } else {
            ClipboardWritePolicy::Deny
        });
        vt.set_clipboard_write_max_bytes(Some(96 * 1024))?;
        vt.set_kitty_image_from_file_allowed(false)?
            .set_kitty_image_from_shared_mem_allowed(false)?
            .set_kitty_image_temp_file_dir(None)?;
        if tui {
            vt.set_kitty_image_storage_limit(0)?;
        } else {
            graphics::set_png_decoder(Some(Box::new(RustPngDecoder::new())))?;
        }
        let mut mouse = mouse::Encoder::new()?;
        mouse.set_track_last_cell(true);
        let mut session = Self {
            screen: Screen::bind(&mut vt)?,
            keys: key::Encoder::new()?,
            gesture: ghostty_vt::selection::gesture::Gesture::new()?,
            mouse,
            search: None,
            vt,
        };
        session.appearance(dark, tokens)?;
        Ok(session)
    }

    pub fn appearance(&mut self, dark: bool, tokens: &Tokens) -> Result<Option<Vec<u8>>> {
        let resolve = |name: &str, fallback: u32| {
            tokens.color(name).map_or(fallback, |pair| {
                let color = if dark { pair.dark } else { pair.light };
                u32::from(color.to_rgb()) >> 8
            })
        };
        let (fg, bg) = crate::default_colors(dark);
        let fg = resolve("terminal-foreground", fg);
        let bg = resolve("terminal-background", bg);
        let cursor = resolve("terminal-cursor", fg);
        let scheme = if dark {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        };
        let mut palette = Palette::default();
        let ansi = if dark {
            [
                0x242936, 0xff747e, 0x95d896, 0xe8c876, 0x80adff, 0xd79afd, 0x66d4df, 0xdce3ef,
                0x778499, 0xff9697, 0xb1efa5, 0xffe09c, 0xa2c6ff, 0xe8baff, 0x8ce4ed, 0xffffff,
            ]
        } else {
            [
                0x181c26, 0xb52937, 0x1a7438, 0x8b5d00, 0x205ac5, 0x8536aa, 0x006e81, 0x5f6068,
                0x576881, 0xd82838, 0x138044, 0xaa6900, 0x1866df, 0x9d48c9, 0x008094, 0x111214,
            ]
        };
        for (index, fallback) in ansi.into_iter().enumerate() {
            palette.0[index] = rgb8(resolve(&format!("terminal-ansi-{index}"), fallback));
        }
        // Change defaults only. OSC 4/10/11/12 overrides last until the program resets them.
        self.vt
            .set_default_fg_color(Some(rgb8(fg)))?
            .set_default_bg_color(Some(rgb8(bg)))?
            .set_default_cursor_color(Some(rgb8(cursor)))?
            .set_default_color_palette(Some(palette))?;
        self.vt.set_color_scheme(Some(scheme));
        self.screen.invalidate();
        if self.vt.mode(Mode::COLOR_SCHEME_REPORT)? {
            let mut bytes = [0; 32];
            let n = scheme.encode_report(&mut bytes)?;
            return Ok(Some(bytes[..n].to_vec()));
        }
        Ok(None)
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.vt.vt_write(bytes);
        self.screen.invalidate();
        self.effects()
    }

    pub fn effects(&mut self) -> Vec<Effect> {
        self.vt
            .events()
            .filter_map(|e| match e {
                Event::PtyWrite(bytes) => Some(Effect::Reply(bytes)),
                Event::RenderHold(held) => Some(Effect::Hold(held)),
                Event::ClipboardWrite(write) if write.location == ClipboardLocation::Standard => {
                    let part = write.contents.into_iter().find(|p| {
                        p.mime.is_empty() || p.mime.split(';').next() == Some("text/plain")
                    })?;
                    String::from_utf8(part.data).ok().map(Effect::Clipboard)
                }
                _ => None,
            })
            .collect()
    }

    pub fn resize(&mut self, cols: u16, rows: u16, w: u32, h: u32) -> Result<()> {
        self.vt.resize(cols, rows, w, h)?;
        self.mouse.set_size(mouse::EncoderSize {
            screen_width: cols as u32 * w,
            screen_height: rows as u32 * h,
            cell_width: w,
            cell_height: h,
            padding_top: 0,
            padding_left: 0,
            padding_bottom: 0,
            padding_right: 0,
        });
        self.screen.invalidate();
        Ok(())
    }

    pub fn paste(&self, text: String) -> Result<Vec<u8>> {
        let mut data = text.into_bytes();
        let mut bytes = vec![0; data.len() + 12];
        let n = paste::encode(&mut data, self.vt.mode(Mode::BRACKETED_PASTE)?, &mut bytes)?;
        bytes.truncate(n);
        Ok(bytes)
    }

    pub fn selection_text(&self) -> Result<String> {
        let opts = FormatOptions::new().with_unwrap(true).with_trim(true);
        Ok(self
            .vt
            .format_selection_alloc(opts)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default())
    }

    pub fn search(&mut self, query: &str) -> Result<usize> {
        if query.is_empty() {
            self.search = None;
            return Ok(0);
        }
        let mut search = Search::new(&self.vt)?;
        search.set_needle(&self.vt, Some(query))?;
        search.run(&self.vt)?;
        let count = search.total_matches()?;
        if count != 0 {
            search.select_next(&self.vt)?;
        }
        self.search = Some(search);
        Ok(count)
    }

    pub fn find(&mut self, earlier: bool) -> Result<bool> {
        let Some(search) = &mut self.search else {
            return Ok(false);
        };
        search.run(&self.vt)?;
        if earlier {
            search.select_next(&self.vt)
        } else {
            search.select_prev(&self.vt)
        }
    }

    pub fn visible_range(
        &self,
        selection: Selection<'_>,
    ) -> Option<(PointCoordinate, PointCoordinate)> {
        let point = |cell| {
            self.vt
                .point_from_grid_ref(&cell, PointSpace::Viewport)
                .ok()
                .flatten()
        };
        Some((point(selection.start())?, point(selection.end())?))
    }

    pub fn highlights(&mut self) -> Result<Vec<Highlight>> {
        let Some(search) = &mut self.search else {
            return Ok(Vec::new());
        };
        search.run(&self.vt)?;
        let selected = search.selected_match(&self.vt)?;
        let matches = search.viewport_matches(&self.vt)?;
        Ok(matches
            .into_iter()
            .filter_map(|item| {
                let current = selected
                    .as_ref()
                    .is_some_and(|s| item.equals(&self.vt, s).unwrap_or(false));
                let (start, end) = self.visible_range(item)?;
                Some(Highlight {
                    start,
                    end,
                    current,
                })
            })
            .collect())
    }
}

pub struct Highlight {
    pub start: PointCoordinate,
    pub end: PointCoordinate,
    pub current: bool,
}
