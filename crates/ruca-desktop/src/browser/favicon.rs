//! The page's icon on its tab. The page's own web view fetches it, in a script world the page
//! has no part in, so an icon's address reaches nothing the page could not reach itself and the
//! app makes no request of its own. Only the bytes come here, and only as a small picture.
use super::{Url, annotate, egui};
use crate::{image_decode, job::Job};
use base64::Engine;
use objc2::sel;
use objc2_foundation::NSObjectProtocol;
use wry::WebViewExtMacOS;

const SCRIPT: &str = include_str!("favicon.js");
const BYTES: usize = 256 << 10;

/// Asks the page in `view` for its icon, in Base64.
pub(super) fn fetch(view: &wry::WebView, done: impl Fn(Option<String>) + 'static) {
    let web = view.webview();
    if web.respondsToSelector(sel!(
        callAsyncJavaScript:arguments:inFrame:inContentWorld:completionHandler:
    )) {
        let script = format!("const LIMIT = {BYTES};\n{SCRIPT}");
        annotate::page::run(&web, &script, BYTES.div_ceil(3) * 4, done);
    }
}

#[derive(Default)]
pub(super) struct Icon {
    turn: u64,
    /// The site the current question went to.
    asked: Option<url::Origin>,
    decoding: Option<Job<egui::ColorImage>>,
    shown: Option<(url::Origin, egui::TextureHandle)>,
}

impl Icon {
    /// The number of a new question to `page`. What is still to come for an earlier one is
    /// ignored from here on.
    pub fn ask(&mut self, page: Option<&Url>) -> u64 {
        self.turn += 1;
        self.asked = page.map(Url::origin);
        self.decoding = None;
        self.turn
    }

    pub fn answered(&mut self, ctx: &egui::Context, turn: u64, answer: Option<String>) {
        if turn != self.turn {
            return;
        }
        let Some(text) = answer else {
            self.shown = None;
            return;
        };
        self.decoding = Some(Job::start(ctx, move || {
            let data = base64::prelude::BASE64_STANDARD
                .decode(text)
                .map_err(std::io::Error::other)?;
            image_decode::icon(&data)
        }));
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(done) = self.decoding.as_ref().and_then(Job::poll) {
            self.decoding = None;
            self.shown = done.ok().zip(self.asked.clone()).map(|(image, site)| {
                let options = egui::TextureOptions::LINEAR;
                (site, ctx.load_texture("browser-icon", image, options))
            });
        }
    }

    /// The icon while the tab is at the site it came from.
    pub fn of(&self, page: Option<&Url>) -> Option<egui::TextureId> {
        let (site, texture) = self.shown.as_ref()?;
        (page?.origin() == *site).then(|| texture.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn settle(icon: &mut Icon, ctx: &egui::Context) {
        let start = Instant::now();
        while icon.decoding.is_some() {
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
            icon.poll(ctx);
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 10, 10, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn an_icon_shows_only_at_the_site_that_was_asked_and_for_the_last_question() {
        let ctx = egui::Context::default();
        let url = |text: &str| Url::parse(text).unwrap();
        let (home, next) = (url("https://a.example/one"), url("https://a.example/two"));
        let other = url("https://b.example/");
        let answer = || Some(base64::prelude::BASE64_STANDARD.encode(png(16, 16)));
        let mut icon = Icon::default();
        let first = icon.ask(Some(&home));
        icon.answered(&ctx, first, answer());
        settle(&mut icon, &ctx);
        assert!(icon.of(Some(&home)).is_some() && icon.of(Some(&next)).is_some());
        assert!(icon.of(Some(&other)).is_none() && icon.of(None).is_none());
        // The next page is asked before the first question's second answer comes in.
        let second = icon.ask(Some(&other));
        icon.answered(&ctx, first, answer());
        assert!(icon.decoding.is_none() && icon.of(Some(&other)).is_none());
        // Bytes that are no picture leave the globe.
        icon.answered(&ctx, second, Some("bm90IGEgcGljdHVyZQ==".into()));
        settle(&mut icon, &ctx);
        assert!(icon.of(Some(&other)).is_none() && icon.of(Some(&home)).is_none());
    }

    #[test]
    fn icons_become_small_squares_and_an_svg_reads_no_file() {
        assert_eq!(image_decode::icon(&png(400, 100)).unwrap().size, [32, 32]);
        assert_eq!(image_decode::icon(&png(16, 8)).unwrap().size, [16, 16]);
        assert!(image_decode::icon(&png(9000, 1)).is_err());
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        std::fs::write(&file, png(8, 8)).unwrap();
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='90000' height='90000'>\
             <image href='{}' width='90000' height='90000'/></svg>",
            file.display()
        );
        let icon = image_decode::icon(svg.as_bytes()).unwrap();
        assert_eq!(icon.size, [32, 32]);
        assert!(icon.pixels.iter().all(|p| *p == egui::Color32::TRANSPARENT));
    }
}
