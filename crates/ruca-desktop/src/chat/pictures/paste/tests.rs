//! Synthetic clipboard offers only. Exercise the platform adapter's marker,
//! selection and frame expiration together with actual desktop focus changes.
use super::*;
use crate::{
    Desktop, Store,
    chat::Chat,
    configure_style,
    image_decode::fixtures::raster,
    navigation::Navigation,
    tabs::{Tab, Tabs},
    terminal::finish_paste_frame,
};
use egui::{Event, ImeEvent, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use egui_winit::clipboard;
use image::ImageFormat;
use ruca_sessions::chat::Provider;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn window(root: &Path, split: bool) -> io::Result<(Window, PathBuf)> {
    let project = root.join("project");
    fs::create_dir(&project)?;
    fs::write(project.join("notes.txt"), "ordinary editor")?;
    let store = Store::new(root.join("profile"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.autosave = false;
    app.installed_agents.clear();
    let mut tabs = Tabs::new(vec![Tab::new_chat(), Tab::new_chat()], 0);
    if split {
        tabs.move_to_group(1, true, false, false);
        tabs.focus(0);
    }
    app.benches.insert(path.clone(), tabs);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1480., 900.))
        .build_state(
            |ctx, app: &mut Desktop| {
                if ctx
                    .data_mut(|d| d.remove_temp::<bool>(Id::new("test-menu-paste")))
                    .is_some()
                {
                    crate::app_menu::paste_for_test(app, ctx);
                }
                app.show(ctx);
                finish_paste_frame(ctx);
            },
            app,
        );
    configure_style(&h.ctx);
    h.run_steps(4);
    focus(&mut h, 0);
    Ok((h, path))
}

fn draft(h: &Window, index: usize) -> &Chat {
    let tabs = &h.state().benches[h.state().workspace.as_ref().unwrap()];
    let Tab::Draft(id) = &tabs.list[index] else {
        panic!("expected a draft")
    };
    &tabs.chat_drafts[id]
}

fn focus(h: &mut Window, index: usize) {
    let path = h.state().workspace.clone().unwrap();
    h.state_mut().benches.get_mut(&path).unwrap().focus(index);
    h.run_steps(3);
    let id = draft(h, index).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(id));
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
}

fn png() -> Vec<u8> {
    raster(ImageFormat::Png, 13, 17)
}

fn marker(h: &Window, read: image_paste::Reader) -> Event {
    image_paste::inject(&h.ctx, read);
    clipboard::paste_event(&h.ctx, None, false).expect("the focused draft must arm image paste")
}

fn enter() -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[track_caller]
fn wait(h: &mut Window, ready: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(3);
        if ready(h) {
            break;
        }
        assert!(Instant::now() < until, "clipboard UI did not settle");
        std::thread::sleep(Duration::from_millis(8));
    }
}

fn held(h: &mut Window) -> mpsc::Sender<Vec<u8>> {
    let (started, wait_started) = mpsc::channel();
    let (release, accept) = mpsc::channel();
    let event = marker(
        h,
        Box::new(move || {
            started.send(()).unwrap();
            accept
                .recv_timeout(Duration::from_secs(60))
                .map_err(io::Error::other)
        }),
    );
    h.input_mut().events.push(event);
    h.run_steps(3);
    wait_started.recv_timeout(Duration::from_secs(60)).unwrap();
    h.get_by_label("Saving pasted image…");
    release
}

#[test]
fn a_paste_of_words_and_a_picture_brings_both_and_is_not_sent_with_its_enter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    image_paste::inject_beside(&h.ctx, Box::new(|| Ok(png())));
    let paste = |h: &Window| clipboard::paste_event(&h.ctx, Some("See".into()), false).unwrap();
    let text = paste(&h);
    assert_eq!(text, Event::Paste("See".into()));
    h.input_mut().events.extend([text, enter()]);
    wait(&mut h, |h| {
        !draft(h, 0).pictures.is_empty() && draft(h, 0).pictures.ready()
    });
    assert_eq!(draft(&h, 0).composer(), "See");
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    assert!(draft(&h, 0).pending.is_none());
    // The next words come alone, and an editor takes no picture.
    let text = paste(&h);
    h.input_mut().events.push(text);
    h.run_steps(3);
    assert_eq!(draft(&h, 0).composer(), "SeeSee");
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    // One whose field was left before its frame is gone.
    image_paste::inject_beside(&h.ctx, Box::new(|| panic!("nobody asked for it")));
    let _left = paste(&h);
    h.ctx.memory_mut(|m| m.request_focus(Id::new("elsewhere")));
    h.run_steps(3);
    focus(&mut h, 0);
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    Ok(())
}

#[test]
fn text_keeps_priority_and_only_one_marker_adds_an_unsent_image_before_enter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    image_paste::inject(&h.ctx, Box::new(|| Ok(png())));
    let text = clipboard::paste_event(&h.ctx, Some("before\r\n".into()), false).unwrap();
    assert_eq!(text, Event::Paste("before\n".into()));
    assert!(clipboard::paste_event(&h.ctx, None, true).is_none());
    let image = clipboard::paste_event(&h.ctx, None, false).unwrap();
    assert!(clipboard::paste_event(&h.ctx, None, false).is_none());
    h.input_mut().events.extend([
        text,
        image.clone(),
        image,
        Event::Text("after".into()),
        enter(),
    ]);
    wait(&mut h, |h| {
        !draft(h, 0).pictures.is_empty() && draft(h, 0).pictures.ready()
    });
    let chat = draft(&h, 0);
    assert_eq!(chat.composer(), "before\nafter");
    let saved = chat.pictures.snapshot()?;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0.name, "Pasted image.png");
    assert_eq!(saved[0].0.bytes.as_ref(), png());
    assert!(chat.pending.is_none());
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    h.get_by_label("Preview image 1").click();
    h.run_steps(4);
    h.get_by_label("Annotate");
    h.key_press(Key::Escape);
    h.run_steps(4);
    h.get_by_label("Remove the image").click();
    h.run_steps(3);
    assert!(draft(&h, 0).pictures.is_empty());
    assert_eq!(draft(&h, 0).composer(), "before\nafter");
    Ok(())
}

#[test]
fn focus_changes_between_capture_and_dispatch_cannot_redirect_or_reuse_a_reader() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path) = window(root.path(), true)?;
    assert_eq!(h.get_all_by_role(Role::MultilineTextInput).count(), 2);
    let used = Arc::new(AtomicBool::new(false));
    let read = used.clone();
    let old = marker(
        &h,
        Box::new(move || {
            read.store(true, Ordering::Release);
            Ok(png())
        }),
    );
    let right = draft(&h, 1).composer_input.unwrap();
    h.state_mut().benches.get_mut(&path).unwrap().focus(1);
    h.ctx.memory_mut(|m| m.request_focus(right));
    h.input_mut().events.push(old);
    h.run_steps(4);
    assert!(!used.load(Ordering::Acquire));
    assert!(draft(&h, 0).pictures.is_empty() && draft(&h, 1).pictures.is_empty());
    let event = marker(&h, Box::new(|| Ok(png())));
    h.input_mut().events.push(event);
    wait(&mut h, |h| {
        !draft(h, 1).pictures.is_empty() && draft(h, 1).pictures.ready()
    });
    assert!(draft(&h, 0).pictures.is_empty());
    assert_eq!(draft(&h, 1).pictures.snapshot()?.len(), 1);
    Ok(())
}

#[test]
fn a_late_result_belongs_to_the_original_tab_and_removed_slots_cannot_reappear() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    let release = held(&mut h);
    focus(&mut h, 1);
    release.send(png()).unwrap();
    h.input_mut().events.push(Event::Text("other draft".into()));
    h.run_steps(4);
    assert!(draft(&h, 1).pictures.is_empty());
    assert_eq!(draft(&h, 1).composer(), "other draft");
    focus(&mut h, 0);
    wait(&mut h, |h| draft(h, 0).pictures.ready());
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    let blocked = held(&mut h);
    let cancelled = draft(&h, 0).pictures.draft[1]
        .paste
        .as_ref()
        .unwrap()
        .cancelled
        .clone();
    h.get_all_by_label("Remove the image")
        .last()
        .unwrap()
        .click();
    h.run_steps(3);
    assert!(cancelled.load(Ordering::Acquire));
    blocked.send(raster(ImageFormat::Png, 21, 21)).unwrap();
    focus(&mut h, 0);
    let replacement = marker(&h, Box::new(|| Ok(raster(ImageFormat::Png, 12, 22))));
    h.input_mut().events.push(replacement);
    wait(&mut h, |h| draft(h, 0).pictures.ready());
    let picks = draft(&h, 0).pictures.snapshot()?;
    assert_eq!(picks.len(), 2);
    assert_eq!(picks[1].0.bytes.as_ref(), raster(ImageFormat::Png, 12, 22));
    Ok(())
}

#[test]
fn provider_replacement_cancels_an_in_flight_paste_and_never_assigns_it_to_the_next_owner()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = window(root.path(), false)?;
    let release = held(&mut h);
    let cancelled = draft(&h, 0).pictures.draft[0]
        .paste
        .as_ref()
        .unwrap()
        .cancelled
        .clone();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let Tab::Draft(id) = tabs.list[0] else {
        unreachable!()
    };
    let chat = tabs.chat_drafts.get_mut(&id).unwrap();
    chat.providers = Some(vec![Provider::Claude]);
    chat.provider = Provider::Claude;
    h.run_steps(3);
    assert!(cancelled.load(Ordering::Acquire));
    release.send(png()).unwrap();
    h.run_steps(4);
    assert!(draft(&h, 0).pictures.is_empty());
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn image_only_commands_leave_ime_and_ordinary_file_paste_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    let used = Arc::new(AtomicBool::new(false));
    let read = used.clone();
    let event = marker(
        &h,
        Box::new(move || {
            read.store(true, Ordering::Release);
            Ok(png())
        }),
    );
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("한".into())),
        event,
    ]);
    h.run_steps(2);
    assert!(draft(&h, 0).pictures.is_empty());
    assert!(!used.load(Ordering::Acquire));
    let event = marker(&h, Box::new(|| Ok(png())));
    h.input_mut().events.push(event);
    h.run_steps(2);
    assert!(draft(&h, 0).pictures.is_empty());
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Commit("한".into())),
        Event::Ime(ImeEvent::Disabled),
    ]);
    h.run_steps(3);
    assert_eq!(draft(&h, 0).composer(), "한");
    h.state_mut().next = Some(Navigation::File("notes.txt".into()));
    h.run_steps(4);
    h.get_by_role_and_label(Role::MultilineTextInput, "notes.txt")
        .focus();
    h.run_steps(3);
    image_paste::inject(&h.ctx, Box::new(|| Ok(png())));
    assert!(clipboard::paste_event(&h.ctx, None, false).is_none());
    let text = clipboard::paste_event(&h.ctx, Some("plain text".into()), false).unwrap();
    h.input_mut().events.push(text);
    h.run_steps(3);
    let explorer = h.state().explorer.as_ref().unwrap();
    assert!(
        explorer.documents[explorer.active]
            .text
            .contains("plain text")
    );
    assert!(draft(&h, 0).pictures.is_empty());
    Ok(())
}

#[test]
fn full_and_failed_transfers_never_submit_a_draft_or_read_an_extra_image() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    for count in 1..=super::super::MAX {
        let event = marker(&h, Box::new(|| Ok(png())));
        h.input_mut().events.push(event);
        wait(&mut h, |h| {
            draft(h, 0).pictures.ready() && draft(h, 0).pictures.draft.len() == count
        });
    }
    let used = Arc::new(AtomicBool::new(false));
    let read = used.clone();
    let extra = marker(
        &h,
        Box::new(move || {
            read.store(true, Ordering::Release);
            Ok(png())
        }),
    );
    h.input_mut()
        .events
        .extend([Event::Text("not submitted".into()), extra, enter()]);
    h.run_steps(4);
    assert!(!used.load(Ordering::Acquire));
    assert!(draft(&h, 0).pending.is_none());
    assert_eq!(draft(&h, 0).composer(), "not submitted");
    h.get_by_label_contains("at most four images");
    h.get_all_by_label("Remove the image")
        .last()
        .unwrap()
        .click();
    h.run_steps(3);
    focus(&mut h, 0);
    let failed = marker(&h, Box::new(|| Err(io::Error::other("transfer timed out"))));
    h.input_mut().events.extend([failed, enter()]);
    wait(&mut h, |h| {
        h.query_by_label_contains("Image paste failed").is_some()
    });
    assert!(draft(&h, 0).pending.is_none());
    assert!(!draft(&h, 0).pictures.ready());
    assert_eq!(draft(&h, 0).composer(), "not submitted");
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn clipboard_conversions_keep_supported_bytes_and_reject_unbounded_pixels() -> io::Result<()> {
    let ctx = egui::Context::default();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::RgbImage::new(12, 13))
        .unwrap();
    for original in [jpeg, png()] {
        let file = File::clipboard(original.clone())?;
        assert_eq!(file.bytes.as_ref(), original);
        Ready::new(&ctx, file)?;
    }
    for kind in [ImageFormat::Bmp, ImageFormat::Tiff] {
        let packed = raster(kind, 20, 17);
        let file = File::clipboard(packed)?;
        assert_eq!(image::guess_format(&file.bytes).unwrap(), ImageFormat::Png);
        assert_eq!(Ready::new(&ctx, file)?.size, [20, 17]);
    }
    let too_wide = raster(ImageFormat::Png, 8193, 1);
    assert!(Ready::new(&ctx, File::clipboard(too_wide)?).is_err());
    assert!(File::clipboard(b"unknown".to_vec()).is_err());
    assert!(File::clipboard(vec![0; image_paste::MAX_BYTES + 1]).is_err());
    let mut large = png();
    large.resize(data::BYTES as usize + 1, 0);
    let packed = File::clipboard(large)?;
    assert!(packed.bytes.len() <= data::BYTES as usize);
    assert_eq!(Ready::new(&ctx, packed)?.size, [13, 17]);
    Ok(())
}

#[test]
fn menu_image_uses_the_focused_chat_and_falls_through_without_a_fixture() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    assert!(!image_paste::menu_image(&h.ctx));
    image_paste::inject(&h.ctx, Box::new(|| Ok(png())));
    h.ctx
        .data_mut(|d| d.insert_temp(Id::new("test-menu-paste"), true));
    wait(&mut h, |h| {
        !draft(h, 0).pictures.is_empty() && draft(h, 0).pictures.ready()
    });
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    Ok(())
}

#[test]
fn a_reused_input_cannot_claim_an_offer_captured_for_a_previous_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = window(root.path(), false)?;
    let previous = draft(&h, 0).composer_input;
    let used = Arc::new(AtomicBool::new(false));
    let flag = used.clone();
    let event = marker(
        &h,
        Box::new(move || {
            flag.store(true, Ordering::Release);
            Ok(png())
        }),
    );
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let Tab::Draft(id) = tabs.list[0] else {
        unreachable!()
    };
    tabs.chat_drafts
        .get_mut(&id)
        .unwrap()
        .start_new(Provider::Codex);
    h.input_mut()
        .events
        .extend([Event::Text("other request".into()), event, enter()]);
    h.run_steps(4);
    assert_eq!(draft(&h, 0).composer_input, previous);
    assert_eq!(draft(&h, 0).composer(), "other request");
    assert!(draft(&h, 0).pictures.is_empty());
    assert!(!used.load(Ordering::Acquire));
    assert!(draft(&h, 0).pending.is_none());
    Ok(())
}

#[test]
fn a_parked_history_draft_gets_only_its_own_completed_transfer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = window(root.path(), false)?;
    let chats = h.state().sessions.chats()?;
    let a = chats.create(&path, Provider::Codex)?;
    let b = chats.create(&path, Provider::Claude)?;
    let mut chat = Chat::of(a);
    chat.providers = Some(vec![Provider::Codex, Provider::Claude]);
    h.state_mut().chat_panes.insert(path.clone(), chat);
    h.state_mut()
        .benches
        .insert(path.clone(), Tabs::new(vec![Tab::Chat], 0));
    h.run_steps(4);
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    let release = held(&mut h);
    h.state_mut().chat_panes.get_mut(&path).unwrap().open(b);
    h.run_steps(3);
    release.send(png()).unwrap();
    h.run_steps(3);
    assert!(h.state().chat_panes[&path].pictures.is_empty());
    h.state_mut().chat_panes.get_mut(&path).unwrap().open(a);
    wait(&mut h, |h| h.state().chat_panes[&path].pictures.ready());
    let picks = h.state().chat_panes[&path].pictures.snapshot()?;
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].0.bytes.as_ref(), png());
    for id in [a, b] {
        assert!(chats.attachments(id)?.is_empty());
        assert!(chats.queue_list(id)?.is_empty());
        assert!(chats.history(id, None, 1)?.is_empty());
    }
    Ok(())
}

#[test]
fn aggregate_limits_follow_original_chip_order_even_when_the_second_image_finishes_first()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    let first = held(&mut h);
    let second = marker(&h, Box::new(|| Ok(raster(ImageFormat::Png, 16, 10))));
    h.input_mut().events.push(second);
    wait(&mut h, |h| {
        draft(h, 0)
            .pictures
            .draft
            .get(1)
            .is_some_and(|d| matches!(d.data, Load::Ready(_)))
    });
    assert!(!draft(&h, 0).pictures.ready());
    let mut padded = png();
    padded.resize(data::BYTES as usize, 0);
    first.send(padded).unwrap();
    wait(&mut h, |h| {
        h.query_by_label_contains("totaling at most 8 MiB")
            .is_some()
    });
    let photos = &draft(&h, 0).pictures;
    assert!(matches!(photos.draft[0].data, Load::Ready(_)));
    assert!(matches!(photos.draft[1].data, Load::Failed(_)));
    assert!(!photos.ready());
    h.get_all_by_label("Remove the image")
        .last()
        .unwrap()
        .click();
    h.run_steps(3);
    assert!(draft(&h, 0).pictures.ready());
    Ok(())
}

#[test]
fn explorer_and_chat_accept_non_text_paste_only_for_the_original_focus() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = window(root.path(), false)?;
    h.state_mut().right_sidebar_open = true;
    h.state_mut().activity = crate::right_sidebar::Activity::Explorer;
    crate::tests::tree_read(&mut h);
    h.get_by_label("Explorer background").click();
    h.run_steps(3);
    h.state_mut().tree_anchor = Some("notes.txt".into());
    h.state_mut().tree_selection = vec!["notes.txt".into()];
    h.input_mut().events.push(Event::Copy);
    h.run_steps(3);
    assert!(h.state().file_copy.can_paste());
    let tree = h.state().search.tree_id();
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(tree));
    let read = Arc::new(AtomicBool::new(false));
    let flag = read.clone();
    image_paste::inject(
        &h.ctx,
        Box::new(move || {
            flag.store(true, Ordering::Release);
            Ok(png())
        }),
    );
    let event = clipboard::paste_event(&h.ctx, None, false).unwrap();
    h.input_mut().events.push(event);
    wait(&mut h, |h| !h.state().file_copy.pasting());
    assert_eq!(
        fs::read_to_string(path.join("notes copy.txt"))?,
        "ordinary editor"
    );
    assert!(draft(&h, 0).pictures.is_empty());
    assert!(!read.load(Ordering::Acquire));
    focus(&mut h, 0);
    // Explorer did not consume or even examine the synthetic image reader.
    let event = clipboard::paste_event(&h.ctx, None, false).unwrap();
    h.input_mut().events.push(event);
    wait(&mut h, |h| {
        draft(h, 0).pictures.ready() && !draft(h, 0).pictures.is_empty()
    });
    assert!(read.load(Ordering::Acquire));
    assert!(h.state().file_copy.can_paste());
    let event = marker(&h, Box::new(|| panic!("stale offer")));
    // A focus change after dispatch must not turn the chat image marker
    // into a second file copy in the tree.
    h.state_mut().tree_keys = true;
    h.ctx.memory_mut(|m| m.request_focus(tree));
    h.input_mut().events.push(event);
    wait(&mut h, |h| !h.state().file_copy.pasting());
    assert!(!path.join("notes copy 2.txt").exists());
    assert!(!path.join("notes copy copy.txt").exists());
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    // Reverse the handoff. The tree's marker cannot read an image on
    // behalf of a newly focused chat or submit the draft with Enter.
    let event = clipboard::paste_event(&h.ctx, None, false).unwrap();
    let input = draft(&h, 0).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.input_mut()
        .events
        .extend([Event::Text("keep this".into()), event, enter()]);
    h.run_steps(4);
    assert_eq!(draft(&h, 0).composer(), "keep this");
    assert!(draft(&h, 0).pending.is_none());
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    assert!(!path.join("notes copy 2.txt").exists());
    Ok(())
}

#[test]
fn consecutive_ime_in_a_split_keeps_the_saved_draft_and_paste_target_scoped() -> io::Result<()> {
    use crate::chat::drafts::tests::body;
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), true)?;
    h.state_mut().settings.remember_chat_text = true;
    focus(&mut h, 0);
    h.input_mut().events.push(Event::Text("**".into()));
    h.run_steps(3);
    assert_eq!(body(&h).as_deref(), Some("**"));
    let used = Arc::new(AtomicBool::new(false));
    let read = used.clone();
    let image = marker(
        &h,
        Box::new(move || {
            read.store(true, Ordering::Release);
            Ok(png())
        }),
    );
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("ㅎ".into())),
        image,
    ]);
    h.run_steps(2);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Commit("한".into())),
        Event::Ime(ImeEvent::Disabled),
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("글**".into())),
        enter(),
    ]);
    h.run_steps(3);
    assert!(!used.load(Ordering::Acquire));
    assert_eq!(draft(&h, 0).composer(), "**한글**");
    assert!(draft(&h, 0).pictures.is_empty() && draft(&h, 0).pending.is_none());
    assert_eq!(body(&h).as_deref(), Some("**"));
    assert_eq!(h.ctx.memory(|m| m.focused()), draft(&h, 0).composer_input);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Commit("글**".into())),
        Event::Ime(ImeEvent::Disabled),
        enter(),
    ]);
    h.run_steps(3);
    assert_eq!(body(&h).as_deref(), Some("**한글**"));
    assert!(draft(&h, 0).pending.is_none());
    let image = marker(&h, Box::new(|| Ok(png())));
    h.input_mut().events.push(image);
    wait(&mut h, |h| {
        !draft(h, 0).pictures.is_empty() && draft(h, 0).pictures.ready()
    });
    assert_eq!(body(&h).as_deref(), Some("**한글**"));
    focus(&mut h, 1);
    assert!(draft(&h, 1).composer().is_empty() && draft(&h, 1).pictures.is_empty());
    assert_eq!(body(&h), None);
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn the_right_click_menu_pastes_an_image_and_cleans_pasted_text() -> io::Result<()> {
    use crate::text_menu::tests::{asked_to_paste, choose, empty_clipboard, right_click};
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    let field = draft(&h, 0).composer_input.unwrap();
    let at = h.ctx.read_response(field).unwrap().rect.center();
    right_click(&mut h, at);
    choose(&mut h, "Paste");
    assert!(asked_to_paste(&h));
    h.input_mut()
        .events
        .push(Event::Paste("one\u{200b}\ntwo".into()));
    h.run_steps(3);
    assert_eq!(draft(&h, 0).composer(), "one\ntwo");
    assert!(draft(&h, 0).hidden.is_some());

    // An image alone leaves Paste available, and goes through the image route.
    right_click(&mut h, at);
    empty_clipboard(&h.ctx);
    h.run_steps(2);
    image_paste::inject(&h.ctx, Box::new(|| Ok(png())));
    choose(&mut h, "Paste");
    assert!(!asked_to_paste(&h));
    wait(&mut h, |h| {
        !draft(h, 0).pictures.is_empty() && draft(h, 0).pictures.ready()
    });
    assert_eq!(draft(&h, 0).composer(), "one\ntwo");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
    Ok(())
}

#[test]
fn what_is_typed_or_pasted_with_nothing_focused_goes_to_the_new_chat_in_front() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), true)?;
    let leave = |h: &mut Window| {
        h.ctx.memory_mut(|m| {
            if let Some(focused) = m.focused() {
                m.surrender_focus(focused);
            }
        });
        h.run_steps(3);
        assert_eq!(h.ctx.memory(|m| m.focused()), None);
    };
    focus(&mut h, 0);
    focus(&mut h, 1);
    leave(&mut h);
    h.input_mut().events.push(Event::Text("Second".into()));
    h.run_steps(3);
    assert_eq!(draft(&h, 1).composer(), "Second");
    leave(&mut h);
    let image = marker(&h, Box::new(|| Ok(png())));
    h.input_mut().events.push(image);
    wait(&mut h, |h| {
        !draft(h, 1).pictures.is_empty() && draft(h, 1).pictures.ready()
    });
    assert!(draft(&h, 0).composer().is_empty() && draft(&h, 0).pictures.is_empty());
    leave(&mut h);
    let file = root.path().join("a.txt");
    fs::write(&file, "a")?;
    let files = copied(&h, &[file]);
    h.input_mut().events.push(files);
    h.run_steps(3);
    assert!(!draft(&h, 1).documents.is_empty() && draft(&h, 0).documents.is_empty());

    // Lists that have the keys without a focus keep them.
    leave(&mut h);
    h.state_mut().right_sidebar_open = true;
    h.state_mut().activity = crate::right_sidebar::Activity::Explorer;
    crate::tests::tree_read(&mut h);
    let typed = |h: &mut Window| {
        h.input_mut().events.push(Event::Text("x".into()));
        h.run_steps(4);
        draft(h, 1).composer().to_owned()
    };
    h.state_mut().tree_keys = true;
    h.run_steps(2);
    assert_eq!(typed(&mut h), "Second");
    h.state_mut().tree_keys = false;
    h.state_mut().sidebar_open = true;
    h.run_steps(3);
    let card = h.state().card_order[0].clone();
    h.state_mut().list_cursor = Some(card.clone());
    assert_eq!(typed(&mut h), "Second");
    assert_eq!(h.state().list_cursor, Some(card));
    h.state_mut().list_cursor = None;
    assert_eq!(typed(&mut h), "Secondx");
    Ok(())
}

/// What the keys make of files that were copied in a file manager, which adds their names.
fn copied(h: &Window, files: &[PathBuf]) -> Event {
    image_paste::copy_files(&h.ctx, files);
    let names = files
        .iter()
        .map(|file| file.file_name().unwrap().to_str().unwrap());
    let names = names.collect::<Vec<_>>().join("\n");
    clipboard::paste_event(&h.ctx, Some(names), false).expect("a paste")
}

#[test]
fn copied_files_are_attached_once_and_text_or_a_picture_beside_them_keeps_its_place()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    let files = ["shot.png", "\u{1106}\u{1166}\u{1106}\u{1169} 1.txt"].map(|n| root.path().join(n));
    fs::write(&files[0], png())?;
    fs::write(&files[1], "notes")?;
    // The Finder adds the icon of a file as a picture.
    image_paste::inject(&h.ctx, Box::new(|| panic!("the files go before it")));
    let event = copied(&h, &files);
    h.input_mut()
        .events
        .extend([Event::Text("Look ".into()), event, enter()]);
    wait(&mut h, |h| {
        !draft(h, 0).pictures.is_empty() && draft(h, 0).pictures.ready()
    });
    let saved = draft(&h, 0).pictures.snapshot()?;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0.name, "shot.png");
    assert!(!draft(&h, 0).documents.is_empty());
    h.get_by_label("Remove file \u{1106}\u{1166}\u{1106}\u{1169} 1.txt");
    assert_eq!(draft(&h, 0).composer(), "Look ");
    assert!(draft(&h, 0).pending.is_none());
    // A held key pastes them once.
    let held = clipboard::paste_event(&h.ctx, Some("shot.png".into()), true);
    assert_eq!(held, None);
    h.run_steps(3);
    assert_eq!(draft(&h, 0).pictures.draft.len(), 1);

    // Text of its own is the user's, whatever else is on the clipboard.
    let text = clipboard::paste_event(&h.ctx, Some("shot.png is new".into()), false);
    assert_eq!(text, Some(Event::Paste("shot.png is new".into())));
    // A screenshot tool adds the picture and its file, but no text.
    let picture = marker(&h, Box::new(|| Ok(png())));
    h.input_mut().events.push(picture);
    wait(&mut h, |h| draft(h, 0).pictures.ready());
    let saved = draft(&h, 0).pictures.snapshot()?;
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[1].0.name, "Pasted image.png");

    // The limits are those of a drop.
    let event = copied(&h, &[files[0].clone(), files[0].clone(), files[0].clone()]);
    h.input_mut().events.push(event);
    h.run_steps(4);
    h.get_by_label_contains("at most four images");
    assert_eq!(draft(&h, 0).pictures.draft.len(), 4);
    Ok(())
}

#[test]
fn copied_files_go_to_the_message_box_of_the_key_press_only() -> io::Result<()> {
    use crate::text_menu::tests::{asked_to_paste, choose, right_click};
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), true)?;
    let file = [root.path().join("a.txt")];
    fs::write(&file[0], "a")?;
    let empty = |h: &Window, index| {
        draft(h, index).documents.is_empty() && draft(h, index).composer().is_empty()
    };
    // The keyboard moves between the key and the frame that would attach it.
    let event = copied(&h, &file);
    let right = draft(&h, 1).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(right));
    h.input_mut().events.push(event);
    h.run_steps(4);
    assert!(empty(&h, 0) && empty(&h, 1));

    // Beside a syllable that is still composed, which stays.
    focus(&mut h, 1);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("한".into())),
    ]);
    h.run_steps(2);
    let event = copied(&h, &file);
    h.input_mut().events.push(event);
    h.run_steps(2);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Commit("한".into())),
        Event::Ime(ImeEvent::Disabled),
    ]);
    h.run_steps(3);
    assert!(!draft(&h, 1).documents.is_empty());
    assert_eq!(draft(&h, 1).composer(), "한");
    assert!(empty(&h, 0));

    // From the menu of the field.
    let left = draft(&h, 0).composer_input.unwrap();
    let at = h.ctx.read_response(left).unwrap().rect.center();
    right_click(&mut h, at);
    choose(&mut h, "Paste");
    assert!(asked_to_paste(&h));
    let event = copied(&h, &file);
    h.input_mut().events.push(event);
    h.run_steps(3);
    assert!(!draft(&h, 0).documents.is_empty());
    assert!(draft(&h, 0).composer().is_empty());

    // In a field that takes no files their names are text, as ever.
    h.state_mut().next = Some(Navigation::File("notes.txt".into()));
    h.run_steps(4);
    h.get_by_role_and_label(Role::MultilineTextInput, "notes.txt")
        .focus();
    h.run_steps(3);
    assert_eq!(copied(&h, &file), Event::Paste("a.txt".into()));
    Ok(())
}

fn select(h: &mut Window, part: &str) {
    let chat = draft(h, 0);
    let (id, text) = (chat.composer_input.unwrap(), chat.composer());
    let start = text[..text.find(part).unwrap()].chars().count();
    let range = egui::text::CCursorRange::two(
        egui::text::CCursor::new(start),
        egui::text::CCursor::new(start + part.chars().count()),
    );
    let mut state = egui::TextEdit::load_state(&h.ctx, id).unwrap();
    state.cursor.set_char_range(Some(range));
    state.store(&h.ctx, id);
    h.run_steps(2);
}

fn write(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(3);
}

fn paste(h: &mut Window, text: &str) {
    let event = clipboard::paste_event(&h.ctx, Some(text.into()), false).unwrap();
    h.input_mut().events.push(event);
    h.run_steps(3);
}

#[test]
fn copied_links_keep_their_addresses_beside_a_picture_and_one_undo_takes_them_back()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    write(&mut h, "문서: ");
    let page = r#"See <a href="https://a.test/1">the docs</a><img src="a.png">"#;
    image_paste::inject_html(&h.ctx, page);
    image_paste::inject_beside(&h.ctx, Box::new(|| Ok(png())));
    paste(&mut h, "See the docs");
    wait(&mut h, |h| {
        !draft(h, 0).pictures.is_empty() && draft(h, 0).pictures.ready()
    });
    let linked = "문서: See [the docs](https://a.test/1)";
    assert_eq!(draft(&h, 0).composer(), linked);
    assert_eq!(draft(&h, 0).pictures.snapshot()?.len(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(draft(&h, 0).composer(), "문서: ");
    // Also while nothing has the keyboard, when the words come a frame later.
    h.ctx.memory_mut(|m| {
        let focused = m.focused().unwrap();
        m.surrender_focus(focused);
    });
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    image_paste::inject_html(&h.ctx, page);
    paste(&mut h, "See the docs");
    assert_eq!(draft(&h, 0).composer(), linked);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(draft(&h, 0).composer(), "문서: ");
    // The next words come from no page.
    paste(&mut h, "the docs");
    assert_eq!(draft(&h, 0).composer(), "문서: the docs");

    // With Shift it is the words alone, once more also for a selection.
    let plain = |h: &mut Window, text: &str| {
        let event = clipboard::paste_event(&h.ctx, Some(text.into()), false).unwrap();
        let shifted = Modifiers::COMMAND | Modifiers::SHIFT;
        h.input_mut().modifiers = shifted;
        h.input_mut().events.push(event);
        h.step();
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(2);
    };
    select(&mut h, "the docs");
    image_paste::inject_html(&h.ctx, page);
    plain(&mut h, "See the docs");
    assert_eq!(draft(&h, 0).composer(), "문서: See the docs");
    // A menu asks for the text, which comes a frame later.
    select(&mut h, "See the docs");
    image_paste::inject_html(&h.ctx, page);
    image_paste::menu_text(&h.ctx);
    h.step();
    h.input_mut()
        .events
        .push(Event::Paste("See the docs".into()));
    h.run_steps(3);
    assert_eq!(draft(&h, 0).composer(), linked);
    Ok(())
}

#[test]
fn an_address_over_words_links_them_except_in_code() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path(), false)?;
    let url = "https://a.test/";
    write(&mut h, "Read 문서 and `code here`\n```\nlet a;");
    select(&mut h, "문서");
    paste(&mut h, "https://a.test/(1)");
    let linked = "Read [문서](https://a.test/%281%29) and `code here`\n```\nlet a;";
    assert_eq!(draft(&h, 0).composer(), linked);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    // The words are back, and selected.
    write(&mut h, "x");
    let before = "Read x and `code here`\n```\nlet a;";
    assert_eq!(draft(&h, 0).composer(), before);
    // Right behind an exclamation mark it would be a picture.
    select(&mut h, "x");
    write(&mut h, "!문서");
    select(&mut h, "문서");
    paste(&mut h, url);
    let apart = "Read ! [문서](https://a.test/) and `code here`\n```\nlet a;";
    assert_eq!(draft(&h, 0).composer(), apart);
    select(&mut h, "! [문서](https://a.test/)");
    write(&mut h, "x");
    // Without a selection it stays plain.
    select(&mut h, "x");
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    paste(&mut h, url);
    let after = "Read xhttps://a.test/ and `code here`\n```\nlet a;";
    assert_eq!(draft(&h, 0).composer(), after);
    // Code takes what is pasted as it is.
    for part in ["here", "a;"] {
        let expected = draft(&h, 0).composer().replace(part, "docs");
        select(&mut h, part);
        image_paste::inject_html(&h.ctx, &format!(r#"<a href="{url}">docs</a>"#));
        paste(&mut h, "docs");
        assert_eq!(draft(&h, 0).composer(), expected);
        select(&mut h, "docs");
        paste(&mut h, url);
        let expected = expected.replace("docs", url);
        assert_eq!(draft(&h, 0).composer(), expected);
    }
    Ok(())
}
