//! No test reaches the web: every picture comes from the fake of its window.
use super::*;
use crate::{image_decode::fixtures, markdown};
use egui_commonmark::CommonMarkCache;
use egui_kittest::{Harness, kittest::Queryable};
use std::{io, sync::mpsc};

pub(crate) type Web = Arc<dyn Fn(&str) -> io::Result<Vec<u8>> + Send + Sync>;

fn web_id() -> Id {
    Id::new("fake-web")
}

pub(super) fn web(ctx: &egui::Context) -> Web {
    ctx.data(|d| d.get_temp(web_id()))
        .expect("a test must not reach the web")
}

pub(crate) fn use_web(ctx: &egui::Context, web: Web) {
    ctx.data_mut(|d| d.insert_temp(web_id(), web));
}

fn png(width: u32, height: u32) -> Vec<u8> {
    fixtures::raster(image::ImageFormat::Png, width, height)
}

/// A page as a comment on GitHub is drawn, and the addresses it asked for.
fn page(
    text: &'static str,
    answer: impl Fn(&str) -> io::Result<Vec<u8>> + Send + Sync + 'static,
) -> (Harness<'static>, mpsc::Receiver<String>) {
    let mut cache = CommonMarkCache::default();
    let mut h = Harness::builder()
        .with_size(egui::vec2(700.0, 500.0))
        .build_ui(move |ui| markdown::text(ui, &mut cache, text));
    crate::image_decode::install(&h.ctx);
    let (sent, asked) = mpsc::channel();
    let sent = Mutex::new(sent);
    use_web(
        &h.ctx,
        Arc::new(move |url| {
            let _ = sent.lock().unwrap().send(url.to_owned());
            answer(url)
        }),
    );
    h.run_steps(3);
    (h, asked)
}

fn settle(h: &mut Harness<'_>, what: &str, mut done: impl FnMut(&Harness<'_>) -> bool) {
    for _ in 0..6_000 {
        h.step();
        if done(h) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("waiting for {what}");
}

/// The pictures on the page, by their size.
fn painted(h: &Harness<'_>) -> Vec<(f32, f32)> {
    let shapes = &h.output().shapes;
    let textures = shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect.size()),
        _ => None,
    });
    textures
        .filter(|size| size.x != 14.0)
        .map(|size| (size.x.round(), size.y.round()))
        .collect()
}

fn opened(h: &Harness<'_>) -> Vec<String> {
    let commands = &h.output().platform_output.commands;
    let urls = commands.iter().filter_map(|command| match command {
        egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
        _ => None,
    });
    urls.collect()
}

#[test]
fn nothing_is_asked_for_before_its_own_button_is_pressed() {
    let (mut h, asked) = page(
        "![one](https://a.example/1.png) <img src=\"https://b.example:8443/2.gif\" alt=two>\n\n\
         [![three](//c.example/3)](https://d.example/) ![four][4]\n\n\
         <p><img src=\"https://xn--pypal-4ve.example/5.webp\" alt=\"five\"></p>\n\n\
         ![one again](https://a.example/1.png)\n\n[4]: https://e.example/4.jpg\n",
        |_| Ok(png(40, 20)),
    );
    h.run_steps(20);
    assert!(asked.try_recv().is_err());
    assert!(painted(&h).is_empty());
    // Where each comes from is said in the network's own letters.
    for host in [
        "b.example:8443",
        "c.example",
        "e.example",
        "xn--pypal-4ve.example",
    ] {
        h.get_by_value(host);
    }
    h.get_by_label("Load image: one").click();
    settle(&mut h, "the picture", |h| painted(h).len() == 2);
    // The same address stands twice on the page and was asked for once.
    assert_eq!(
        asked.try_iter().collect::<Vec<_>>(),
        ["https://a.example/1.png"]
    );
    assert_eq!(painted(&h), [(40.0, 20.0), (40.0, 20.0)]);
    for name in ["two", "three", "four", "five"] {
        h.get_by_label(&format!("Load image: {name}"));
    }
    h.get_by_label("one again");
    h.get_by_label("Load image: five").click();
    settle(&mut h, "the other picture", |h| painted(h).len() == 3);
    assert_eq!(
        asked.try_iter().collect::<Vec<_>>(),
        ["https://xn--pypal-4ve.example/5.webp"]
    );
}

#[test]
fn what_cannot_be_loaded_here_opens_in_the_browser_or_says_why() {
    let (mut h, asked) = page(
        "![plain](http://a.example/1.png) ![drawing](https://b.example/logo.SVG?x)\n\n\
         ![file](file:///etc/passwd) ![inside](data:image/png;base64,AAAA) ![rel](img/a.png) \
         ![own](bytes://web/1) ![other](bytes://workspace/w/a.png)\n",
        |_| Ok(png(4, 4)),
    );
    assert!(h.query_by_label_contains("Load image").is_none());
    assert_eq!(
        h.get_all_by_value("Its address does not lead to the web.")
            .count(),
        4
    );
    h.get_by_value("Pictures written into the text itself are not drawn here.");
    for (name, url) in [
        ("plain", "http://a.example/1.png"),
        ("drawing", "https://b.example/logo.SVG?x"),
    ] {
        h.get_by_label(&format!("Open in browser: {name}")).click();
        h.step();
        let mut open = opened(&h);
        h.step();
        open.extend(opened(&h));
        assert_eq!(open, [url]);
    }
    assert!(asked.try_recv().is_err());
}

#[test]
fn a_failure_says_why_and_can_be_tried_again() {
    let tries = std::sync::atomic::AtomicUsize::new(0);
    let (mut h, asked) = page("![shot](https://a.example/private)", move |_| {
        match tries.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
            0 => Err(io::Error::other("It is gone, or it needs a sign-in.")),
            1 => Ok(b"<html>Sign in</html>".to_vec()),
            _ => Ok(png(30, 10)),
        }
    });
    h.get_by_label("Load image: shot").click();
    settle(&mut h, "the refusal", |h| {
        h.query_by_value("a.example · It is gone, or it needs a sign-in.")
            .is_some()
    });
    h.get_by_label("Open in browser: shot");
    h.run_steps(20);
    assert_eq!(asked.try_iter().count(), 1, "it was tried again by itself");
    h.get_by_label("Try again: shot").click();
    settle(&mut h, "the page that is no picture", |h| {
        h.query_by_value("a.example · It is not a PNG, JPEG, GIF or WebP picture.")
            .is_some()
    });
    h.get_by_label("Try again: shot").click();
    settle(&mut h, "the picture", |h| painted(h) == [(30.0, 10.0)]);
}

#[test]
fn a_picture_in_a_link_leads_where_the_link_does() {
    let (mut h, asked) = page(
        "[![badge](https://a.example/b)](https://ci.example/run)",
        |_| Ok(png(60, 20)),
    );
    h.get_by_label("badge").click();
    h.step();
    let mut open = opened(&h);
    h.step();
    open.extend(opened(&h));
    assert_eq!(open, ["https://ci.example/run"]);
    assert!(asked.try_recv().is_err());
    h.get_by_label("Load image: badge").click();
    settle(&mut h, "the badge", |h| painted(h) == [(60.0, 20.0)]);
    let badge = h.get_by_role_and_label(egui::accesskit::Role::Link, "badge");
    badge.click();
    h.step();
    let mut open = opened(&h);
    h.step();
    open.extend(opened(&h));
    assert_eq!(open, ["https://ci.example/run"]);
    assert_eq!(asked.try_iter().count(), 1);
}

#[test]
fn only_a_few_load_at_once_and_the_others_follow() {
    let (go, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let (mut h, asked) = page(
        "![1](https://a.example/1) ![2](https://a.example/2) ![3](https://a.example/3) \
         ![4](https://a.example/4) ![5](https://a.example/5) ![6](https://a.example/6)",
        move |_| {
            let _ = gate
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(60));
            Ok(png(5, 5))
        },
    );
    for name in 1..=6 {
        h.get_by_label(&format!("Load image: {name}")).click();
        h.run_steps(3);
    }
    // Shorter than the gate waits: none of them ends before the count.
    let soon = std::time::Duration::from_secs(30);
    let began = (0..MAX_LOADING).take_while(|_| asked.recv_timeout(soon).is_ok());
    let began = began.count();
    h.run_steps(20);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let mut seen = began + asked.try_iter().count();
    assert_eq!(seen, MAX_LOADING);
    for _ in 0..6 {
        go.send(()).unwrap();
    }
    settle(&mut h, "all of them", |h| painted(h).len() == 6);
    seen += asked.try_iter().count();
    assert_eq!(seen, 6);
}

#[test]
fn a_picture_that_still_waits_when_its_page_goes_needs_another_click() {
    let ctx = egui::Context::default();
    let (go, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    use_web(
        &ctx,
        Arc::new(move |_| {
            let wait = std::time::Duration::from_secs(60);
            let _ = gate.lock().unwrap().recv_timeout(wait);
            Ok(png(5, 5))
        }),
    );
    let mut kept = Kept::default();
    let mut pass = |act: &mut dyn FnMut(&mut Kept)| {
        let _ = ctx.run(Default::default(), |_| act(&mut kept));
    };
    let urls: Vec<_> = (0..=MAX_LOADING).map(|n| n.to_string()).collect();
    pass(&mut |kept| urls.iter().for_each(|url| kept.ask(&ctx, url)));
    let last = &urls[MAX_LOADING];
    for _ in 0..3 {
        pass(&mut |kept| {
            for url in &urls {
                assert!(matches!(kept.look(&ctx, url), Known::Coming));
            }
            assert!(matches!(kept.pictures[last].state, State::Waiting));
        });
    }
    // Another page is open meanwhile, and there is room again.
    pass(&mut |_| {});
    for _ in &urls {
        go.send(()).unwrap();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut came = false;
    while !came {
        assert!(
            std::time::Instant::now() < deadline,
            "the others never came"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        pass(&mut |kept| came = matches!(kept.look(&ctx, &urls[0]), Known::Here { .. }));
    }
    pass(&mut |kept| {
        assert!(matches!(kept.look(&ctx, last), Known::Nothing));
        assert!(!kept.pictures.contains_key(last));
    });
}

#[test]
fn the_oldest_pictures_off_the_page_make_room() {
    let ctx = egui::Context::default();
    let mut kept = Kept::default();
    let here = |n: usize, bytes| Picture {
        state: State::Here {
            uri: format!("bytes://web/{n}"),
            bytes,
            size: Vec2::splat(1.0),
        },
        seen: n as u64,
    };
    for n in 0..5 {
        ctx.include_bytes(format!("bytes://web/{n}"), vec![0; 3]);
        kept.pictures.insert(n.to_string(), here(n, MAX_BYTES / 4));
    }
    let urls = |kept: &Kept| {
        let mut urls: Vec<_> = kept.pictures.keys().cloned().collect();
        urls.sort();
        urls
    };
    kept.make_room(&ctx, 100);
    assert_eq!(urls(&kept), ["1", "2", "3", "4"]);
    assert!(ctx.try_load_bytes("bytes://web/0").is_err());
    assert!(ctx.try_load_bytes("bytes://web/1").is_ok());
    // What is on the page stays, whatever its size.
    for picture in kept.pictures.values_mut() {
        picture.seen = 100;
    }
    kept.pictures.insert("5".into(), here(101, 2 * MAX_BYTES));
    kept.make_room(&ctx, 101);
    assert_eq!(urls(&kept), ["1", "2", "3", "4", "5"]);
    kept.make_room(&ctx, 200);
    assert!(kept.pictures.is_empty());
}

#[test]
fn a_picture_keeps_its_proportions_and_the_width_of_the_page() {
    let natural = egui::vec2(200.0, 100.0);
    for (asked, size) in [
        ("", (200.0, 100.0)),
        ("x", (200.0, 100.0)),
        ("400x", (400.0, 200.0)),
        ("x50", (100.0, 50.0)),
        ("50%x", (250.0, 125.0)),
        ("100x100", (100.0, 50.0)),
        ("99999x", (500.0, 250.0)),
        ("x99999", (500.0, 250.0)),
    ] {
        assert_eq!(fit(asked, natural, 500.0), size.into(), "{asked}");
    }
    assert_eq!(fit("", Vec2::ZERO, 500.0), Vec2::splat(1.0));
}
