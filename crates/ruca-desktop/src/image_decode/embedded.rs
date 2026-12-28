//! The stock GIF/WebP texture loaders retain every frame. Use the same
//! bounded playback path in Markdown and terminal thumbnails as in a tab.
use super::Playback;
use crate::egui::{
    self,
    load::{
        BytesPoll, LoadError, SizeHint, SizedTexture, TextureLoadResult, TextureLoader, TexturePoll,
    },
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const ID: &str = "ruca-workspace-pictures";

const MAX_DECODERS: usize = 3;

#[derive(Default)]
struct Embedded {
    cache: egui::mutex::Mutex<HashMap<String, Playback>>,
    workers: Arc<AtomicUsize>,
}

/// A live decoder holds its slot until the thread actually exits, including
/// time spent waiting for a frame to be presented or a dropped pane to close.
pub(super) struct Slot {
    workers: Arc<AtomicUsize>,
    pub poster_only: bool,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.workers.fetch_sub(1, Ordering::Release);
    }
}

impl Embedded {
    fn reserve(&self, resuming: bool) -> Option<Slot> {
        // Reserve the last slot for new files. If that file is animated,
        // release its decoder after a poster frame so static images progress.
        let limit = MAX_DECODERS - usize::from(resuming);
        let prior = self
            .workers
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |workers| {
                (workers < limit).then_some(workers + 1)
            })
            .ok()?;
        Some(Slot {
            workers: self.workers.clone(),
            poster_only: prior == MAX_DECODERS - 1,
        })
    }
}

pub(crate) fn install(ctx: &egui::Context) {
    if !ctx.is_loader_installed(ID) {
        ctx.add_texture_loader(Arc::new(Embedded::default()));
    }
}

fn base(uri: &str) -> &str {
    // egui appends a virtual frame index to GIF and WebP URIs.
    match egui::decode_animated_image_uri(uri) {
        Ok((name, _)) if name.ends_with(".gif") || name.ends_with(".webp") => name,
        _ => uri,
    }
}

impl TextureLoader for Embedded {
    fn id(&self) -> &str {
        ID
    }

    fn load(
        &self,
        ctx: &egui::Context,
        uri: &str,
        options: egui::TextureOptions,
        _: SizeHint,
    ) -> TextureLoadResult {
        if !["bytes://workspace/", "bytes://dropped/", "bytes://web/"]
            .iter()
            .any(|kind| uri.starts_with(kind))
        {
            return Err(LoadError::NotSupported);
        }
        let uri = base(uri);
        let mut cache = self.cache.lock();
        let new = !cache.contains_key(uri);
        let resume = cache.get(uri).is_some_and(Playback::paused);
        if new
            && (cache.len() >= 128
                || cache
                    .values()
                    .filter_map(|p| p.texture.as_ref())
                    .map(egui::TextureHandle::byte_size)
                    .sum::<usize>()
                    >= 96 << 20)
        {
            return Err(LoadError::Loading("Too many image previews.".into()));
        }
        if new || resume {
            if let Some(slot) = self.reserve(resume) {
                let bytes = match ctx.try_load_bytes(uri)? {
                    BytesPoll::Ready { bytes, .. } => bytes,
                    BytesPoll::Pending { size } => return Ok(TexturePoll::Pending { size }),
                };
                let vector = uri.to_ascii_lowercase().ends_with(".svg");
                let mut next = Playback::limited(vector, move || Ok(bytes), Some(slot));
                if let Some(poster) = cache.get_mut(uri) {
                    next.texture = poster.texture.take();
                    next.image = poster.image.take();
                }
                cache.insert(uri.to_owned(), next);
            } else if new {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
                return Ok(TexturePoll::Pending { size: None });
            }
        }
        let image = cache.get_mut(uri).unwrap();
        image.update(ctx, options);
        if image.paused() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        if let Some(err) = &image.error {
            return Err(LoadError::Loading(err.clone()));
        }
        Ok(match &image.texture {
            Some(handle) => TexturePoll::Ready {
                texture: SizedTexture::from_handle(handle),
            },
            None => TexturePoll::Pending { size: None },
        })
    }
    fn forget(&self, uri: &str) {
        self.cache.lock().remove(base(uri));
    }
    fn forget_all(&self) {
        self.cache.lock().clear();
    }
    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .values()
            .filter_map(|p| p.texture.as_ref())
            .map(|texture| 2 * texture.byte_size())
            .sum()
    }
    fn end_pass(&self, pass: u64) {
        self.cache.lock().retain(|_, image| image.seen + 1 >= pass);
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use crate::image_decode::fixtures;
    use std::time::{Duration, Instant};

    #[test]
    fn markdown_and_terminal_image_uris_share_bounded_playback_and_evict_unused_textures() {
        for (uri, data) in [
            ("bytes://workspace/docs/demo.gif", fixtures::gif()),
            ("bytes://workspace/docs/demo.WEBP", fixtures::webp(0, 2)),
            ("bytes://dropped/dropped.gif", fixtures::gif()),
        ] {
            let ctx = egui::Context::default();
            crate::configure_style(&ctx);
            ctx.include_bytes(uri, data);
            let mut frames = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(90);
            for tick in 0.. {
                assert!(Instant::now() < deadline, "first two frames of {uri}");
                let input = egui::RawInput {
                    time: Some(tick as f64 * 0.05),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.image(uri);
                    });
                });
                for (id, delta) in output.textures_delta.set {
                    if let egui::ImageData::Color(pixels) = delta.image
                        && pixels.size == [2, 2]
                    {
                        frames.push((id, pixels.pixels[0].to_array()));
                    }
                }
                if frames.len() >= 2 {
                    break;
                }
                std::thread::yield_now();
            }
            assert_eq!(
                frames[0].0, frames[1].0,
                "{uri} must reuse the same GPU texture"
            );
            assert_eq!(frames[0].1, fixtures::RED);
            assert_eq!(frames[1].1, fixtures::BLUE);
            for _ in 0..4 {
                let _ = ctx.run(Default::default(), |_| {});
            }
            let loaders = ctx.loaders();
            let textures = loaders.texture.lock();
            assert_eq!(
                textures
                    .iter()
                    .find(|loader| loader.id() == ID)
                    .unwrap()
                    .byte_size(),
                0
            );
        }
    }
    #[test]
    fn animated_workers_stay_bounded_while_stills_load_and_posters_resume_on_eviction() {
        let ctx = egui::Context::default();
        let loader = Arc::new(Embedded::default());
        ctx.add_texture_loader(loader.clone());
        let mut uris = Vec::new();
        for i in 0..10 {
            let (kind, bytes) = if i % 2 == 0 {
                ("gif", fixtures::gif())
            } else {
                ("webp", fixtures::webp(0, 2))
            };
            let uri = format!("bytes://workspace/doc/{i}.{kind}");
            ctx.include_bytes(uri.clone(), bytes);
            uris.push(uri);
        }
        let still = "bytes://workspace/doc/final.png".to_owned();
        ctx.include_bytes(
            still.clone(),
            fixtures::raster(image::ImageFormat::Png, 3, 3),
        );
        uris.push(still.clone());
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut time = 0.;
        let mut draw = |paths: &[String]| {
            assert!(Instant::now() < deadline, "waiting for embedded previews");
            time += 0.06;
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for uri in paths {
                        ui.image(uri.as_str());
                    }
                });
            });
            assert!(loader.workers.load(Ordering::Acquire) <= MAX_DECODERS);
            std::thread::yield_now();
        };
        let poster = loop {
            draw(&uris);
            let cache = loader.cache.lock();
            if cache.len() == uris.len() && cache.values().all(|p| p.texture.is_some()) {
                assert!(!cache[&still].paused());
                assert_eq!(cache[&still].image.as_ref().unwrap().size, [3, 3]);
                assert_eq!(cache.values().filter(|p| p.paused()).count(), 8);
                break cache.iter().find(|(_, p)| p.paused()).unwrap().0.clone();
            }
        };
        for _ in 0..20 {
            draw(&uris);
        }
        assert!(loader.cache.lock()[&poster].paused());
        loop {
            draw(std::slice::from_ref(&poster));
            let cache = loader.cache.lock();
            if cache.len() == 1
                && !cache[&poster].paused()
                && cache[&poster]
                    .image
                    .as_ref()
                    .is_some_and(|img| img.pixels[0].to_array() == fixtures::BLUE)
            {
                break;
            }
        }
        loop {
            draw(&[]);
            if loader.cache.lock().is_empty() && loader.workers.load(Ordering::Acquire) == 0 {
                break;
            }
        }
    }
}
