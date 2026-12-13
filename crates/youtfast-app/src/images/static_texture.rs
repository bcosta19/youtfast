//! Decode ordinary remote thumbnails on a bounded worker. Only the texture
//! survives upload; the original bytes allow a larger view to request more pixels.
use egui::load::{
    BytesPoll, LoadError, SizeHint, SizedTexture, TextureLoadResult, TextureLoader, TexturePoll,
};
use egui::{Context, TextureHandle, TextureOptions, Vec2};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};

struct Uploaded {
    handle: TextureHandle,
    source: Vec2,
    size: Vec2,
}

type ResultSlot = OnceLock<Result<Uploaded, ()>>;

struct Job {
    ctx: Context,
    uri: String,
    bytes: egui::load::Bytes,
    hint: SizeHint,
    options: TextureOptions,
    result: Weak<ResultSlot>,
}

struct Slot {
    /// The decode drawn, or the first one while it runs.
    shown: Arc<ResultSlot>,
    /// A decode for a larger view; it replaces `shown` once it succeeds, and
    /// until then `shown` stays on screen instead of a loading state.
    larger: Option<Arc<ResultSlot>>,
}

struct Loader {
    slots: Mutex<HashMap<String, Slot>>,
    jobs: mpsc::SyncSender<Job>,
}

pub(crate) fn install(ctx: &Context) {
    let (jobs, rx) = mpsc::sync_channel::<Job>(16);
    if std::thread::Builder::new()
        .name("thumbnail-decode".into())
        .spawn(move || {
            for job in rx {
                if job.result.strong_count() != 0 {
                    let decoded = job.decode();
                    if let Some(slot) = job.result.upgrade() {
                        let _ = slot.set(decoded);
                    }
                }
                job.ctx.request_repaint();
            }
        })
        .is_ok()
    {
        ctx.add_texture_loader(Arc::new(Loader {
            slots: Mutex::default(),
            jobs,
        }));
    }
}

fn target(source: Vec2, hint: SizeHint) -> Vec2 {
    let scale = match hint {
        SizeHint::Width(w) => w as f32 / source.x,
        SizeHint::Height(h) => h as f32 / source.y,
        SizeHint::Size { width, height, .. } => {
            (width as f32 / source.x).max(height as f32 / source.y)
        }
        SizeHint::Scale(_) => 1.0,
    };
    if scale <= 0.0 || scale >= 1.0 {
        source
    } else {
        (source * scale).ceil().max(Vec2::splat(1.0))
    }
}

impl Job {
    fn decode(&self) -> Result<Uploaded, ()> {
        // The backend already validated the source dimensions and byte limit.
        let image = image::load_from_memory(&self.bytes).map_err(|_| ())?;
        let source = Vec2::new(image.width() as f32, image.height() as f32);
        let size = target(source, self.hint);
        let pixels = if size == source {
            image.into_rgba8()
        } else {
            image
                .thumbnail_exact(size.x as u32, size.y as u32)
                .into_rgba8()
        };
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [pixels.width() as usize, pixels.height() as usize],
            &pixels,
        );
        Ok(Uploaded {
            handle: self.ctx.load_texture(&self.uri, image, self.options),
            source,
            size,
        })
    }
}

impl TextureLoader for Loader {
    fn id(&self) -> &str {
        module_path!()
    }

    fn load(
        &self,
        ctx: &Context,
        uri: &str,
        options: TextureOptions,
        hint: SizeHint,
    ) -> TextureLoadResult {
        if !uri.starts_with("bytes://thumbnail/") {
            return Err(LoadError::NotSupported);
        }
        let mut slots = self.slots.lock().unwrap();
        let mut shown = None;
        if let Some(slot) = slots.get_mut(uri) {
            if let Some(larger) = slot
                .larger
                .take_if(|larger| matches!(larger.get(), Some(Ok(_))))
            {
                slot.shown = larger;
            }
            match slot.shown.get() {
                None => return Ok(TexturePoll::Pending { size: None }),
                Some(Err(())) => return Err(LoadError::Loading("Invalid thumbnail".into())),
                Some(Ok(upload)) => {
                    let texture = SizedTexture::new(upload.handle.id(), upload.source);
                    let desired = target(upload.source, hint);
                    // One larger decode at a time; a failed one is not retried.
                    if slot.larger.is_some()
                        || (desired.x <= upload.size.x && desired.y <= upload.size.y)
                    {
                        return Ok(TexturePoll::Ready { texture });
                    }
                    shown = Some(texture);
                }
            }
        }
        let current = |shown: Option<SizedTexture>| match shown {
            Some(texture) => Ok(TexturePoll::Ready { texture }),
            None => Ok(TexturePoll::Pending { size: None }),
        };
        let BytesPoll::Ready { bytes, .. } = ctx.try_load_bytes(uri)? else {
            return current(shown);
        };
        if !matches!(
            image::guess_format(&bytes),
            Ok(image::ImageFormat::Jpeg | image::ImageFormat::Png)
        ) {
            return Err(LoadError::NotSupported);
        }
        let result = Arc::new(OnceLock::new());
        let job = Job {
            ctx: ctx.clone(),
            uri: uri.to_owned(),
            bytes,
            hint,
            options,
            result: Arc::downgrade(&result),
        };
        match self.jobs.try_send(job) {
            Ok(()) => match slots.get_mut(uri) {
                Some(slot) => slot.larger = Some(result),
                None => {
                    slots.insert(
                        uri.to_owned(),
                        Slot {
                            shown: result,
                            larger: None,
                        },
                    );
                }
            },
            Err(mpsc::TrySendError::Full(_)) => {} // Worker completion wakes the next pass.
            Err(mpsc::TrySendError::Disconnected(_)) => return Err(LoadError::NotSupported),
        }
        current(shown)
    }

    fn forget(&self, uri: &str) {
        self.slots.lock().unwrap().remove(uri);
    }
    fn forget_all(&self) {
        self.slots.lock().unwrap().clear();
    }
    fn byte_size(&self) -> usize {
        self.slots
            .lock()
            .unwrap()
            .values()
            .flat_map(|slot| std::iter::once(&slot.shown).chain(&slot.larger))
            .filter_map(|s| s.get()?.as_ref().ok())
            .map(|u| u.handle.byte_size())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_physical_dimensions_and_never_upscales() {
        let source = Vec2::new(480., 270.);
        assert_eq!(
            target(
                source,
                SizeHint::Size {
                    width: 240,
                    height: 135,
                    maintain_aspect_ratio: false,
                }
            ),
            Vec2::new(240., 135.)
        );
        assert_eq!(target(source, SizeHint::Height(540)), source);
        assert_eq!(target(source, SizeHint::Width(0)), source);
    }

    #[test]
    fn a_larger_view_keeps_the_current_picture_until_its_decode_is_ready() {
        use std::time::{Duration, Instant};
        let ctx = Context::default();
        install(&ctx);
        let mut png = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            &[0; 64 * 36 * 4],
            64,
            36,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
        let uri = "bytes://thumbnail/synthetic.png";
        ctx.include_bytes(uri, png);
        let poll = |width| {
            ctx.try_load_texture(uri, TextureOptions::default(), SizeHint::Width(width))
                .unwrap()
        };
        let start = Instant::now();
        let small = loop {
            if let TexturePoll::Ready { texture } = poll(16) {
                break texture.id;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        };
        // Growing never falls back to a loading state.
        loop {
            let TexturePoll::Ready { texture } = poll(64) else {
                panic!("a larger view lost its picture while decoding");
            };
            if texture.id != small {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
    }
}
