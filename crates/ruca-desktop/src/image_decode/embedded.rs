//! The stock GIF/WebP texture loaders retain every frame. Use the same
//! bounded playback path in Markdown and terminal thumbnails as in a tab.
use super::Playback;
use crate::egui::{
    self,
    load::{
        BytesPoll, LoadError, SizeHint, SizedTexture, TextureLoadResult, TextureLoader, TexturePoll,
    },
};
use std::{collections::HashMap, sync::Arc};

const ID: &str = "ruca-workspace-pictures";

#[derive(Default)]
struct Embedded(egui::mutex::Mutex<HashMap<String, Playback>>);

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
        if !uri.starts_with("bytes://workspace/") && !uri.starts_with("bytes://dropped/") {
            return Err(LoadError::NotSupported);
        }
        let uri = base(uri);
        let mut cache = self.0.lock();
        if !cache.contains_key(uri) {
            // A document with many images must not start a decoder per
            // reference in one pass or pin an unlimited number of textures.
            if cache.len() >= 128
                || cache
                    .values()
                    .filter_map(|p| p.texture.as_ref())
                    .map(egui::TextureHandle::byte_size)
                    .sum::<usize>()
                    >= 96 << 20
            {
                return Err(LoadError::Loading("Too many image previews.".into()));
            }
            if cache
                .values()
                .filter(|p| p.image.is_none() && p.error.is_none())
                .count()
                >= 3
            {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
                return Ok(TexturePoll::Pending { size: None });
            }
            let bytes = match ctx.try_load_bytes(uri)? {
                BytesPoll::Ready { bytes, .. } => bytes,
                BytesPoll::Pending { size } => return Ok(TexturePoll::Pending { size }),
            };
            let vector = uri.to_ascii_lowercase().ends_with(".svg");
            cache.insert(uri.to_owned(), Playback::start(vector, move || Ok(bytes)));
        }
        let image = cache.get_mut(uri).unwrap();
        image.update(ctx, options);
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
        self.0.lock().remove(base(uri));
    }
    fn forget_all(&self) {
        self.0.lock().clear();
    }
    fn byte_size(&self) -> usize {
        self.0
            .lock()
            .values()
            .filter_map(|p| p.texture.as_ref())
            .map(|texture| 2 * texture.byte_size())
            .sum()
    }
    fn end_pass(&self, pass: u64) {
        self.0.lock().retain(|_, image| image.seen + 1 >= pass);
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use crate::image_decode::fixtures;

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
            for tick in 0..200 {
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
            assert!(frames.len() >= 2, "first two frames of {uri}");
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
}
