//! No test reaches GitHub: every upload goes to the fake of its window.
use super::*;
use crate::{
    issues::details::Editor,
    terminal::{finish_paste_frame, install_image_paste},
};
use eframe::egui::{self, Context, Event, accesskit::Role};
use egui_commonmark::CommonMarkCache;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

/// Takes the repository, the name of the picture and its size when it was pasted.
pub(super) type Fake = Arc<dyn Fn(&str, &str, usize) -> io::Result<Value> + Send + Sync>;

pub(super) fn github(ctx: &Context) -> Fake {
    ctx.data(|d| d.get_temp(Id::new("fake-image-upload")))
        .expect("a test must not reach GitHub")
}

/// A picture on its way, and its answer.
pub(crate) fn uploading(ctx: &Context) -> (Images, mpsc::Sender<io::Result<String>>) {
    let (answer, result) = mpsc::channel::<io::Result<String>>();
    let sending = Some(Job::start(ctx, move || {
        result.recv().unwrap_or_else(|e| Err(io::Error::other(e)))
    }));
    let images = Images {
        sending,
        ..Default::default()
    };
    (images, answer)
}

struct Page {
    editors: [Editor; 2],
    at: usize,
}

type Uploads = Arc<Mutex<Vec<(String, String, usize)>>>;

fn window() -> (
    Harness<'static, Page>,
    Uploads,
    mpsc::Sender<io::Result<Value>>,
) {
    let mut markdown = CommonMarkCache::default();
    let mut ui = Harness::builder()
        .with_size(egui::vec2(700.0, 400.0))
        .build_ui_state(
            move |ui, page: &mut Page| {
                let editor = &mut page.editors[page.at];
                let field = editor.show(ui, &mut markdown, false, "Comment body");
                ui.horizontal(|ui| {
                    editor.attach(ui, Path::new("offline"), "owner/repo", field, true);
                });
                finish_paste_frame(ui.ctx());
            },
            Page {
                editors: Default::default(),
                at: 0,
            },
        );
    install_image_paste(&ui.ctx);
    let uploads = Uploads::default();
    let (answer, answers) = mpsc::channel();
    let (log, answers) = (uploads.clone(), Mutex::new(answers));
    let fake: Fake = Arc::new(move |repo, name, size| {
        let sent = (repo.to_owned(), name.to_owned(), size);
        log.lock().unwrap().push(sent);
        answers.lock().unwrap().recv().unwrap()
    });
    ui.ctx
        .data_mut(|d| d.insert_temp(Id::new("fake-image-upload"), fake));
    ui.run_steps(2);
    (ui, uploads, answer)
}

const PNG: &[u8] = include_bytes!("../../../assets/ruca.png");

/// Types into the field, then pastes the picture on the clipboard.
fn paste(ui: &mut Harness<'static, Page>) {
    ui.get_by_role(Role::MultilineTextInput).focus();
    ui.run_steps(2);
    ui.input_mut().events.push(Event::Text("Look".into()));
    ui.run_steps(2);
    image_paste::inject(&ui.ctx, Box::new(|| Ok(PNG.to_vec())));
    let event = egui_winit::clipboard::paste_event(&ui.ctx, None, false);
    ui.input_mut().events.push(event.expect("an armed field"));
    ui.run_steps(2);
}

fn settle(ui: &mut Harness<'static, Page>) {
    let until = Instant::now() + Duration::from_secs(60);
    while ui.query_by_label("Uploading image…").is_some() {
        assert!(Instant::now() < until, "the upload never ended");
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

#[test]
fn a_pasted_picture_is_sent_once_and_reaches_only_its_own_text() {
    let (mut ui, uploads, answer) = window();
    paste(&mut ui);
    ui.get_by_label("Uploading image…");
    assert!(!ui.state().editors[0].valid(false), "it must wait");
    // Another text is shown when the answer arrives.
    ui.state_mut().at = 1;
    let url = "https://github.com/user-attachments/assets/1";
    answer.send(Ok(json!({"url":url}))).unwrap();
    ui.run_steps(5);
    assert!(ui.query_by_label("Uploading image…").is_none());
    ui.state_mut().at = 0;
    ui.run_steps(1);
    settle(&mut ui);
    let page = ui.state();
    let text = format!("Look\n![Pasted image.png]({url})\n");
    assert_eq!(page.editors[0].text, text);
    assert!(page.editors[0].valid(false));
    assert_eq!(page.editors[1].text, "");
    let sent = ("owner/repo".into(), "Pasted image.png".into(), PNG.len());
    assert_eq!(*uploads.lock().unwrap(), [sent]);
}

#[test]
fn text_on_the_clipboard_is_pasted_without_the_picture_beside_it() {
    let (mut ui, uploads, _) = window();
    ui.get_by_role(Role::MultilineTextInput).focus();
    ui.run_steps(2);
    image_paste::inject(&ui.ctx, Box::new(|| Ok(PNG.to_vec())));
    let event = egui_winit::clipboard::paste_event(&ui.ctx, Some("Cells".into()), false);
    ui.input_mut().events.push(event.unwrap());
    ui.run_steps(3);
    assert_eq!(ui.state().editors[0].text, "Cells");
    assert!(ui.query_by_label("Uploading image…").is_none());
    assert!(uploads.lock().unwrap().is_empty());
}

#[test]
fn one_copied_picture_file_is_uploaded_and_other_files_are_named() {
    let (mut ui, uploads, answer) = window();
    ui.get_by_role(Role::MultilineTextInput).focus();
    ui.run_steps(2);
    let mut paste = |names: &[&str]| {
        let files: Vec<_> = names.iter().map(|n| Path::new("copied").join(n)).collect();
        image_paste::copy_files(&ui.ctx, &files);
        let text = Some(names.join("\n"));
        let event = egui_winit::clipboard::paste_event(&ui.ctx, text, false);
        ui.input_mut().events.push(event.unwrap());
        ui.run_steps(2);
    };
    paste(&["a.png", "b.png"]);
    paste(&[" c.txt"]);
    paste(&["Shot 1.PNG"]);
    answer
        .send(Ok(json!({"url":"https://x.invalid/1"})))
        .unwrap();
    settle(&mut ui);
    let text = "a.png\nb.png c.txt\n![Shot 1.PNG](https://x.invalid/1)\n";
    assert_eq!(ui.state().editors[0].text, text);
    let sent = ("owner/repo".into(), "Shot 1.PNG".into(), 0);
    assert_eq!(*uploads.lock().unwrap(), [sent]);
}

#[test]
fn a_refused_picture_leaves_the_text_and_says_why() {
    let (mut ui, _, answer) = window();
    paste(&mut ui);
    answer.send(Err(io::Error::other("Not here."))).unwrap();
    settle(&mut ui);
    ui.get_by_label("The image was not attached. Not here.");
    assert_eq!(ui.state().editors[0].text, "Look");
    assert!(ui.state().editors[0].valid(false));
}

#[test]
fn the_name_of_a_picture_stays_inside_its_markdown() {
    let url = "https://github.com/user-attachments/assets/1";
    assert_eq!(markdown("shot.png", url), format!("![shot.png]({url})"));
    let sent = markdown("a](https://x.invalid)`.png", url);
    assert_eq!(sent, format!("![a (https://x.invalid) .png]({url})"));
}
