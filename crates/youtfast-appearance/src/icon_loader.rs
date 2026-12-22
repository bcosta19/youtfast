//! The egui texture cache keys SVG URIs by physical size, including DPI.
use crate::icons::Icon;
use egui::load::{ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use egui::{ColorImage, Context};
use std::sync::Arc;

/// The largest icon (32 pt) at 4× scale, as a 2× display zoomed to 200%
/// needs; larger requests are upscaled.
const EDGE: usize = 128;
const MASKS: &[u8; EDGE * EDGE * Icon::ALL.len()] =
    include_bytes!(concat!(env!("OUT_DIR"), "/icons.alpha"));

struct Masks;

/// Install after generic decoders so embedded icon URIs take priority.
pub fn install(ctx: &Context) {
    ctx.add_image_loader(Arc::new(Masks));
}

impl ImageLoader for Masks {
    fn id(&self) -> &str {
        module_path!()
    }
    fn load(&self, _: &Context, uri: &str, hint: SizeHint) -> ImageLoadResult {
        if uri == "bytes://youtfast-thumbnail-pending.svg" {
            return Ok(ImagePoll::Ready {
                image: Arc::new(ColorImage::filled([1, 1], egui::Color32::TRANSPARENT)),
            });
        }
        if !uri.starts_with("bytes://youtfast-icon-") {
            return Err(LoadError::NotSupported);
        }
        let index = Icon::ALL
            .iter()
            .position(|icon| icon.uri() == uri)
            .ok_or(LoadError::NotSupported)?;
        let size = match hint {
            SizeHint::Width(w) | SizeHint::Height(w) => w,
            SizeHint::Size { width, height, .. } => width.max(height),
            SizeHint::Scale(scale) => (24. * scale.into_inner()).round() as u32,
        }
        .clamp(1, EDGE as u32);
        let offset = index * EDGE * EDGE;
        let mask = image::ImageBuffer::<image::Luma<u8>, _>::from_raw(
            EDGE as u32,
            EDGE as u32,
            &MASKS[offset..offset + EDGE * EDGE],
        )
        .expect("fixed-size mask");
        let pixels = image::imageops::thumbnail(&mask, size, size);
        let icon = ColorImage::new(
            [size as usize; 2],
            pixels
                .as_raw()
                .iter()
                .map(|&a| egui::Color32::from_white_alpha(a))
                .collect(),
        )
        .with_source_size(egui::Vec2::splat(24.));
        Ok(ImagePoll::Ready {
            image: Arc::new(icon),
        })
    }
    fn forget(&self, _: &str) {}
    fn forget_all(&self) {}
    fn byte_size(&self) -> usize {
        MASKS.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_icon_has_coverage_at_multiple_physical_sizes() {
        let ctx = Context::default();
        for icon in Icon::ALL {
            for size in [13, 32, 64] {
                let ImagePoll::Ready { image } =
                    Masks.load(&ctx, icon.uri(), SizeHint::Width(size)).unwrap()
                else {
                    panic!("missing icon")
                };
                assert_eq!(image.resolution(), [size as usize; 2]);
                assert!(image.pixels().iter().any(|p| p.a() > 0));
            }
        }
    }
}
