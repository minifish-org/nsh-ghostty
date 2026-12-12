//! Ghostty owns Kitty graphics. NSH Canvas accepts image URIs, not pixel
//! buffers. Encode each visible generation once and share it across placements.
use std::{collections::HashMap, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use ghostty_vt::{
    Terminal,
    error::Result,
    kitty::graphics::{Image, ImageFormat},
    render::{ImageIterator, ImageLayer, ImagePlacement, Snapshot},
};
use nsh_core::{
    canvas::{CanvasImage, CanvasOp, Num},
    geometry::ScaledPixels,
    prelude::*,
};

#[derive(Default)]
pub struct Images {
    generation: u64,
    visible: Vec<(ImagePlacement, CanvasImage)>,
}

impl Images {
    pub fn update(&mut self, vt: &Terminal, snapshot: &Snapshot<'_>) -> Result<()> {
        let generation = snapshot.image_placements_generation()?;
        if generation == self.generation {
            return Ok(());
        }
        let mut known: HashMap<_, _> = self
            .visible
            .drain(..)
            .map(|(p, image)| ((p.image_id, p.image_generation), image))
            .collect();
        let mut iterator = ImageIterator::new()?;
        let mut placements = iterator.update(snapshot)?;
        while let Some(p) = placements.next() {
            let p = p?;
            let key = (p.image_id, p.image_generation);
            if let std::collections::hash_map::Entry::Vacant(entry) = known.entry(key) {
                let graphics = vt.kitty_graphics()?;
                let Some(image) = graphics.image(p.image_id).and_then(inline) else {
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

    pub fn paint(&self, mut out: Painter, layer: ImageLayer, w: f32, h: f32) -> Painter {
        for (p, image) in &self.visible {
            if p.layer != layer {
                continue;
            }
            let source = bounds(
                point(
                    ScaledPixels(p.source_x as f32),
                    ScaledPixels(p.source_y as f32),
                ),
                size(
                    ScaledPixels(p.source_width as f32),
                    ScaledPixels(p.source_height as f32),
                ),
            );
            let dest = [
                p.viewport_col as f32 * w + p.cell_offset_x as f32,
                p.viewport_row as f32 * h + p.cell_offset_y as f32,
                p.pixel_width as f32,
                p.pixel_height as f32,
            ]
            .map(Num::Const);
            out = out.op(CanvasOp::DrawImage {
                image: image.clone(),
                source: Some(source),
                dest,
            });
        }
        out
    }
}

fn inline(image: Image<'_>) -> Option<CanvasImage> {
    let color = match image.format().ok()? {
        ImageFormat::Rgba => png::ColorType::Rgba,
        ImageFormat::Rgb => png::ColorType::Rgb,
        ImageFormat::Gray => png::ColorType::Grayscale,
        ImageFormat::GrayAlpha => png::ColorType::GrayscaleAlpha,
        _ => return None,
    };
    let mut buf = Vec::new();
    let mut encoder = png::Encoder::new(&mut buf, image.width().ok()?, image.height().ok()?);
    encoder.set_color(color);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .ok()?
        .write_image_data(image.data().ok()?)
        .ok()?;
    let mut uri = String::from("data:image/png;base64,");
    STANDARD.encode_string(buf, &mut uri);
    Some(CanvasImage {
        uri: Arc::from(uri),
    })
}

#[cfg(test)]
mod tests {
    use crate::Session;

    #[test]
    fn inline_graphics_follow_the_visible_placements() {
        let mut s = Session::new(false, false, true).unwrap();
        s.resize(40, 8, 8, 18).unwrap();
        s.feed(b"\x1b_Ga=T,f=24,s=1,v=1,i=42,c=2,r=2;/wAA\x1b\\");
        s.screen
            .read(&s.vt, |frame| {
                let [(p, image)] = frame.images.visible.as_slice() else {
                    panic!("expected one inline placement");
                };
                assert_eq!((p.image_id, p.pixel_width, p.pixel_height), (42, 16, 36));
                assert!(image.uri.starts_with("data:image/png;base64,iVBOR"));
            })
            .unwrap();
        s.feed(b"\x1b_Ga=d,d=A\x1b\\");
        s.screen
            .read(&s.vt, |frame| assert!(frame.images.visible.is_empty()))
            .unwrap();
    }
}
