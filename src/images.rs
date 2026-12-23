//! Ghostty owns image decoding, placement, cropping and layer order. Retain
//! only the pixels referenced by its last complete render snapshot.
use std::{collections::HashMap, sync::Arc};

use ghostty_vt::{
    Terminal,
    error::Result,
    kitty::graphics::{Image, ImageFormat},
    render::{ImageIterator, ImagePlacement, Snapshot},
};
use nsh_core::element::ImageSrc;

#[derive(Clone)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u8]>,
    pub source: ImageSrc,
}

impl Bitmap {
    fn read(image: Image<'_>) -> Option<Self> {
        let width = image.width().ok()?;
        let height = image.height().ok()?;
        let data = image.data().ok()?;
        let channels = match image.format().ok()? {
            ImageFormat::Rgba => 4,
            ImageFormat::Rgb => 3,
            ImageFormat::GrayAlpha => 2,
            ImageFormat::Gray => 1,
            _ => return None,
        };
        let len = (width as usize).checked_mul(height as usize)?;
        if len == 0 || len.checked_mul(channels)? != data.len() {
            return None;
        }
        let pixels: Arc<[u8]> = if channels == 4 {
            data.into()
        } else {
            let mut rgba = Vec::with_capacity(len.checked_mul(4)?);
            for pixel in data.chunks_exact(channels) {
                rgba.extend_from_slice(&match *pixel {
                    [r, g, b] => [r, g, b, 255],
                    [g, a] => [g, g, g, a],
                    [g] => [g, g, g, 255],
                    _ => unreachable!(),
                });
            }
            rgba.into()
        };
        let source = ImageSrc::rgba(width, height, pixels.clone());
        Some(Self {
            width,
            height,
            pixels,
            source,
        })
    }
}

#[derive(Default)]
pub struct Images {
    generation: u64,
    pub visible: Vec<(ImagePlacement, Bitmap)>,
    pub resizing: bool,
}

impl Images {
    pub fn update(&mut self, vt: &Terminal, snapshot: &Snapshot<'_>) -> Result<()> {
        let generation = snapshot.image_placements_generation()?;
        if generation == self.generation {
            return Ok(());
        }
        let mut iterator = ImageIterator::new()?;
        let mut placements = iterator.update(snapshot)?;
        let mut placements = std::iter::from_fn(|| placements.next()).peekable();
        // A grid resize may evict every placement before the PTY has
        // even received its new size. Keep the last complete picture.
        if self.resizing && placements.peek().is_none() {
            return Ok(());
        }
        self.resizing = false;
        let mut known: HashMap<_, _> = self
            .visible
            .drain(..)
            .map(|(p, image)| ((p.image_id, p.image_generation), image))
            .collect();
        for p in placements {
            let p = p?;
            if [
                p.source_width,
                p.source_height,
                p.pixel_width,
                p.pixel_height,
            ]
            .contains(&0)
            {
                continue;
            }
            let key = (p.image_id, p.image_generation);
            if let std::collections::hash_map::Entry::Vacant(entry) = known.entry(key) {
                let graphics = vt.kitty_graphics()?;
                let Some(image) = graphics.image(p.image_id).and_then(Bitmap::read) else {
                    continue;
                };
                entry.insert(image);
            }
            self.visible.push((p, known[&key].clone()));
        }
        self.visible.sort_by_key(|(p, _)| p.z);
        self.generation = generation;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::Session;

    #[test]
    fn inline_graphics_follow_the_visible_placements() {
        let mut s = Session::new(false, true).unwrap();
        s.resize(40, 8, 8, 18).unwrap();
        s.feed(b"\x1b_Ga=T,f=24,s=1,v=1,i=42,c=2,r=2;/wAA\x1b\\");
        s.screen
            .read(&s.vt, |frame| {
                let [(p, image)] = frame.images.visible.as_slice() else {
                    panic!("expected one inline placement");
                };
                assert_eq!((p.image_id, p.pixel_width, p.pixel_height), (42, 16, 36));
                assert_eq!(&*image.pixels, &[255, 0, 0, 255]);
            })
            .unwrap();
        s.feed(b"\x1b_Ga=d,d=A\x1b\\");
        s.screen
            .read(&s.vt, |frame| assert!(frame.images.visible.is_empty()))
            .unwrap();
    }
}
