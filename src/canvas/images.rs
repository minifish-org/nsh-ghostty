//! Image views share the same point grid as the terminal canvases. NSH
//! loads a replacement asynchronously, even for an in-memory source.
use crate::{CellMetrics, Widget, images::Bitmap};
use ghostty_vt::render::{ImageLayer, ImagePlacement};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*};
use std::time::Duration;

pub(super) fn hold_during_resize(w: Widget, timer: Stored<Option<Spawned<()>>>) {
    if let Some(old) = timer.replace(None) {
        old.cancel();
    }
    if w.session.with(|s| s.screen.begin_image_resize()) {
        // A static image may never be redrawn by its owner.
        timer.replace(Some(set_timeout(Duration::from_millis(250), move || {
            timer.replace(None);
            if w.session.with(|s| s.screen.end_image_resize()) {
                w.redraw();
            }
        })));
    }
}

#[derive(Clone, PartialEq)]
struct Picture {
    id: u64,
    source: ImageSrc,
    // Destination in terminal points, and the full bitmap relative to it.
    dest: [f32; 4],
    bitmap: [f32; 4],
}

impl Picture {
    fn new(p: ImagePlacement, image: &Bitmap, cell: CellMetrics, pixels: [u32; 2]) -> Self {
        // Ghostty positions images in *rounded device pixels* per cell.
        // Dividing both dimensions by the display scale drifts on long rows.
        let sx = cell.width / pixels[0] as f32;
        let sy = cell.height / pixels[1] as f32;
        let w = p.pixel_width as f32 * sx;
        let h = p.pixel_height as f32 * sy;
        let dx = w / p.source_width as f32;
        let dy = h / p.source_height as f32;
        Self {
            id: p.image_generation,
            source: image.source.clone(),
            dest: [
                p.viewport_col as f32 * cell.width + p.cell_offset_x as f32 * sx,
                p.viewport_row as f32 * cell.height + p.cell_offset_y as f32 * sy,
                w,
                h,
            ],
            bitmap: [
                -(p.source_x as f32) * dx,
                -(p.source_y as f32) * dy,
                image.width as f32 * dx,
                image.height as f32 * dy,
            ],
        }
    }
}

pub(super) fn layer(w: Widget, layer: ImageLayer) -> impl IntoElement {
    each(
        move || {
            w.revision.get();
            let cell = w.metrics.get();
            let pixels = w.pixel_cell.get();
            w.run(|s| {
                s.screen.read(&s.vt, |f| {
                    f.images
                        .visible
                        .iter()
                        .filter(|(p, _)| p.layer == layer)
                        .enumerate()
                        .map(|(i, (p, image))| {
                            (
                                (i, p.image_id, p.placement_id),
                                Picture::new(*p, image, cell, pixels),
                            )
                        })
                        .collect::<Vec<_>>()
                })
            })
            .unwrap_or_default()
        },
        |item| item.0,
        move |item, _| {
            let current = signal(None::<Picture>);
            let dest = move |i: usize| px(item.with(|(_, next)| next.dest[i]));
            view()
                .absolute()
                .left(move || dest(0))
                .top(move || dest(1))
                .w(move || dest(2))
                .h(move || dest(3))
                .overflow_hidden()
                .pointer_events(PointerEvents::None)
                .child(each(
                    // Keep the displayed generation until the new one loads.
                    // A newer pending frame supersedes an unfinished one.
                    move || {
                        let next = item.get().1;
                        let mut frames = Vec::with_capacity(2);
                        if let Some(old) = current.get().filter(|old| old.id != next.id) {
                            frames.push(old);
                        }
                        frames.push(next);
                        frames
                    },
                    |frame| frame.id,
                    move |frame, _| {
                        let id = frame.get_untracked().id;
                        let rect = move |i: usize| px(frame.with(|f| f.bitmap[i]));
                        image(frame.get_untracked().source)
                            .absolute()
                            .left(move || rect(0))
                            .top(move || rect(1))
                            .w(move || rect(2))
                            .h(move || rect(3))
                            .object_fit(ResizeMode::Stretch)
                            .fade_duration(0.)
                            .opacity(move || {
                                if current.with(|p| p.as_ref().is_some_and(|p| p.id == id)) {
                                    1.0_f32
                                } else {
                                    0.0_f32
                                }
                            })
                            .on_load(move |_: &Size<DevicePixels>| {
                                if item.with_untracked(|(_, next)| next.id == id) {
                                    current.set(Some(frame.get_untracked()));
                                }
                            })
                    },
                ))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;

    #[test]
    fn rounded_device_pixels_map_back_to_fractional_cells_and_source_crops() {
        let mut s = Session::new(false, true).unwrap();
        s.resize(80, 24, 17, 38).unwrap();
        s.feed(b"\x1b[3;5H\x1b_Ga=T,i=1,f=24,s=2,v=1,x=1,w=1,c=72,r=20,C=1;/wAAAP8A\x1b\\");
        s.screen
            .read(&s.vt, |f| {
                let (p, image) = &f.images.visible[0];
                let cell = CellMetrics {
                    width: 8.4,
                    height: 19.,
                    font_size: 14.,
                };
                let picture = Picture::new(*p, image, cell, [17, 38]);
                let [x, y, width, height] = picture.dest;
                assert_eq!((x, y, height), (33.6, 38., 380.));
                assert!((width - 604.8).abs() < 0.001);
                assert_eq!(picture.bitmap, [-width, 0., width * 2., height]);
            })
            .unwrap();
    }
}
