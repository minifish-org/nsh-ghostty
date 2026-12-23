//! NSH 0.10 reduces text to six hues, even at true color. It preserves
//! pale, opaque cell fills. Use those as indices for foreground /
//! background pairs so the host can restore both colors after NSH has
//! positioned the text. No second grid or assumptions about scroll offsets.
use ghostty_vt::{render::Colors, style::RgbColor};
use nsh_base::{TerminalColor, TerminalLine};
use nsh_core::{
    element::{Registry, global},
    prelude::{AdaptiveColor, rgb},
};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

type Rgb = [u8; 3];
type Pair = (Rgb, Rgb);

/// Shared with a true-color NSH host. Each index keeps its meaning while
/// there can be cells referring to it, including scrollback and held frames.
#[derive(Clone, Default)]
pub struct TuiPalette(Arc<RwLock<Pairs>>);

#[derive(Default)]
struct Pairs {
    defaults: Pair,
    cursor: Rgb,
    colors: Vec<Pair>,
    images: Vec<Pair>,
    indices: HashMap<Pair, u16>,
}

impl TuiPalette {
    /// Install only when the terminal host will resolve the pairs before
    /// flushing a frame. Other hosts keep NSH's own depth conversion.
    pub fn install(&self, registry: &mut Registry) {
        let palette = self.clone();
        registry.setup(move || global::<Option<Self>>().set(Some(palette.clone())));
    }

    pub(super) fn current() -> Option<Self> {
        global::<Option<Self>>().get_untracked()
    }

    pub(super) fn update(&self, colors: &Colors) {
        let rgb = |color: RgbColor| [color.r, color.g, color.b];
        let mut pairs = self.0.write().unwrap_or_else(|err| err.into_inner());
        pairs.defaults = (rgb(colors.foreground), rgb(colors.background));
        pairs.cursor = rgb(colors.cursor.unwrap_or(colors.foreground));
    }

    pub(super) fn cursor() -> AdaptiveColor {
        let [r, g, b] = swatch(u16::MAX);
        rgb(u32::from_be_bytes([0, r, g, b])).into()
    }

    pub(super) fn apply(
        &self,
        line: &mut TerminalLine,
        colors: &Colors,
        minimum: f32,
        image_row: Option<usize>,
    ) {
        let mut pairs = self.0.write().unwrap_or_else(|err| err.into_inner());
        for (i, run) in line.runs.iter_mut().enumerate() {
            let style = &mut run.style;
            if style.fg.is_none() && style.bg.is_none() && !style.inverse {
                continue;
            }
            let resolve = |color, default: RgbColor| match color {
                Some(TerminalColor::Rgb(r, g, b)) => [r, g, b],
                _ => [default.r, default.g, default.b],
            };
            let fg = resolve(style.fg, colors.foreground);
            let bg = resolve(style.bg, colors.background);
            let (mut ink, paper) = if style.inverse { (bg, fg) } else { (fg, bg) };
            if minimum > 1.
                && style.fg.is_some() != style.bg.is_some()
                && !run.text.trim().is_empty()
            {
                let tone = |[r, g, b]: Rgb| rgb(u32::from_be_bytes([0, r, g, b])).to_hsla();
                let adjusted =
                    crate::canvas::readable_ink(tone(ink), tone(paper), &run.text, minimum);
                let [r, g, b, _] = u32::from(adjusted.to_rgb()).to_be_bytes();
                ink = [r, g, b];
            }
            let Some([r, g, b]) = pairs.fill((ink, paper), image_row.map(|base| base + i)) else {
                style.fg = None;
                style.bg = None;
                style.inverse = false;
                continue;
            };
            style.bg = Some(TerminalColor::Rgb(r, g, b));
            style.inverse = false;
        }
    }

    /// Resolve the terminal's fills after NSH positions its text. An
    /// unstyled cell uses the current Ghostty defaults, including OSC 10/11.
    pub fn resolve(&self) -> impl Fn(Option<Rgb>) -> Pair + '_ {
        let pairs = self.0.read().unwrap_or_else(|err| err.into_inner());
        move |color| match color.and_then(index) {
            Some(u16::MAX) => (pairs.defaults.1, pairs.cursor),
            Some(i) => pairs
                .colors
                .get(usize::from(i))
                .copied()
                .unwrap_or(pairs.defaults),
            None => color
                .and_then(|[r, g, b]| index([g, r, b]))
                .and_then(|n| pairs.images.get(usize::from(n)).copied())
                .unwrap_or(pairs.defaults),
        }
    }
}

// NSH preserves swatches with 16..51 channel spread. Seven bits
// of base brightness and four + five bits of tint fit one u16.
fn swatch(i: u16) -> Rgb {
    let base = (i >> 9) as u8;
    [
        base,
        base + 16 + ((i >> 5) as u8 & 15),
        base + (i as u8 & 31),
    ]
}

fn index([r, g, b]: Rgb) -> Option<u16> {
    let g = g.checked_sub(r)?.checked_sub(16)?;
    let b = b.checked_sub(r)?;
    if r > 127 || g > 15 || b > 31 {
        return None;
    }
    Some((u16::from(r) << 9) | (u16::from(g) << 5) | u16::from(b))
}

impl Pairs {
    fn fill(&mut self, pair: Pair, live: Option<usize>) -> Option<Rgb> {
        // Swap red and green for live graphics rows. These fills are
        // disjoint from the permanent text palette and are reused by
        // position, so animation cannot exhaust scrollback colors.
        if let Some(pos) = live {
            let [g, r, b] = swatch(u16::try_from(pos).ok()?);
            if self.images.len() <= pos {
                self.images.resize(pos + 1, Pair::default());
            }
            self.images[pos] = pair;
            return Some([r, g, b]);
        }
        self.index(pair).map(swatch)
    }

    fn index(&mut self, pair: Pair) -> Option<u16> {
        if let Some(index) = self.indices.get(&pair) {
            return Some(*index);
        }
        // Bound the table. On exhaustion use the active defaults without
        // reusing an index that might still be visible.
        let index = u16::try_from(self.colors.len()).ok()?;
        if index == u16::MAX {
            return None;
        }
        self.colors.push(pair);
        self.indices.insert(pair, index);
        Some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_live_image_colors_leaves_text_and_cursor_indices_alone() {
        let palette = TuiPalette::default();
        let text = ([7; 3], [5; 3]);
        let first = ([3; 3], [2; 3]);
        let last = ([1; 3], [0; 3]);
        let (fixed, live) = {
            let mut pairs = palette.0.write().unwrap();
            let fixed = pairs.fill(text, None);
            let live = pairs.fill(first, Some(0));
            assert_eq!(pairs.fill(last, Some(0)), live);
            assert_eq!(pairs.images.len(), 1);
            assert_eq!(pairs.colors.len(), 1);
            assert!(pairs.fill(last, Some(65536)).is_none());
            (fixed, live)
        };
        let resolve = palette.resolve();
        assert_eq!(resolve(fixed), text);
        assert_eq!(resolve(live), last);
        assert_eq!(resolve(Some(swatch(u16::MAX))), Pair::default());
    }

    #[test]
    fn palette_keys_are_distinct_literal_tints_including_the_cursor() {
        assert_eq!(index([0; 3]), None);
        assert_eq!(index([255; 3]), None);
        for i in 0..=u16::MAX {
            let fill = swatch(i);
            assert_eq!(index(fill), Some(i));
            let spread = fill.iter().max().unwrap() - fill.iter().min().unwrap();
            assert!((16..51).contains(&spread));
        }
    }
}
