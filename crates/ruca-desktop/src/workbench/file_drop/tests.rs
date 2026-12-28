use super::*;
use crate::{Store, configure_style, split::Split, terminal::Terminal};
use egui::{Modifiers, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs,
    time::{Duration, Instant},
};
type Panel = Harness<'static, Desktop>;

fn fixture(root: &Path, git_repo: bool) -> io::Result<(Panel, PathBuf)> {
    let workspace = root.join("project");
    fs::create_dir_all(workspace.join("target"))?;
    for name in [
        "left.md",
        "right.md",
        "alpha.txt",
        "beta.txt",
        "picture.png",
        "gone.txt",
    ] {
        fs::write(workspace.join(name), format!("body of {name}"))?;
    }
    if git_repo {
        git(&workspace, &["init", "-q", "-b", "main"]);
        git(&workspace, &["add", "."]);
        git(&workspace, &["commit", "-qm", "base"]);
        git(&workspace, &["switch", "-qc", "feature"]);
        git(&workspace, &["mv", "alpha.txt", "renamed.txt"]);
        fs::write(workspace.join("beta.txt"), "changed")?;
        fs::remove_file(workspace.join("gone.txt"))?;
    }
    let store = Store::new(root.join("state"));
    store.add(&workspace)?;
    let mut app = Desktop::new(store)?;
    let workspace = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = true;
    app.settings.autosave = false;
    app.settings.status_bar = false;
    app.follows_disk = false;
    app.installed_agents.clear();
    app.activity = if git_repo {
        Activity::SourceControl
    } else {
        Activity::Explorer
    };
    let mut tabs = Tabs::default();
    for file in ["left.md", "right.md"] {
        app.explorer.as_mut().unwrap().preview(file.into())?;
        tabs.reveal(Tab::File(file.into()));
    }
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    app.benches.insert(workspace.clone(), tabs);
    let mut h = Harness::builder()
        .with_size(vec2(1600., 980.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    crate::job::calm::settle(&mut h);
    Ok((h, workspace))
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn row(h: &Panel, label: &str) -> Pos2 {
    h.get_all_by_label(label)
        .filter(|n| n.rect().left() > 1100.)
        .max_by(|a, b| a.rect().width().total_cmp(&b.rect().width()))
        .unwrap_or_else(|| panic!("missing sidebar row {label}"))
        .rect()
        .center()
}

fn tabs(h: &Panel) -> &Tabs {
    &h.state().benches[h.state().workspace.as_ref().unwrap()]
}

fn editor(h: &Panel, file: &str) -> Pos2 {
    let workspace = h.state().workspace.as_ref().unwrap();
    let id = tabs(h).editor_id(workspace, Path::new(file)).with("source");
    h.ctx.read_response(id).unwrap().interact_rect.center()
}

fn point(h: &mut Panel, pos: Pos2, pressed: Option<bool>, key: Modifiers) {
    h.input_mut().modifiers = key;
    h.input_mut().events.push(Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            pressed,
            modifiers: key,
            button: PointerButton::Primary,
        });
    }
    h.step();
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(2);
}

fn select(h: &mut Panel, file: &str) {
    let at = row(h, file);
    for down in [true, false] {
        point(h, at, Some(down), Modifiers::COMMAND);
    }
}

fn start(h: &mut Panel, source: &str, to: Pos2) {
    let at = row(h, source);
    point(h, at, Some(true), Modifiers::NONE);
    point(h, at - vec2(18., 0.), None, Modifiers::NONE);
    assert!(DragAndDrop::has_payload_of_type::<Drag>(&h.ctx), "{source}");
    point(h, to, None, Modifiers::NONE);
}

fn release(h: &mut Panel, to: Pos2) {
    point(h, to, Some(false), Modifiers::NONE);
    h.run_steps(3);
    assert!(!DragAndDrop::has_payload_of_type::<Drag>(&h.ctx));
}

fn drop_to(h: &mut Panel, file: &str, to: Pos2) {
    start(h, file, to);
    release(h, to);
}

#[test]
fn selected_files_open_in_drop_order_in_the_background_group_and_reuse_the_original_tab()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = fixture(root.path(), false)?;
    select(&mut h, "beta.txt");
    select(&mut h, "alpha.txt");
    assert_eq!(
        h.state().tree_selection,
        [PathBuf::from("beta.txt"), "alpha.txt".into()]
    );
    let right = editor(&h, "right.md");
    start(&mut h, "alpha.txt", right);
    assert_eq!(tabs(&h).front, 0);
    release(&mut h, right);
    assert_eq!(tabs(&h).group_indices(true), [1, 2, 3]);
    assert_eq!(tabs(&h).list[2].title(), "beta.txt");
    assert_eq!(tabs(&h).list[3].title(), "alpha.txt");
    assert_eq!(tabs(&h).front, 3);
    assert!(tabs(&h).preview.is_none());
    let id = tabs(&h)
        .editor_id(&workspace, Path::new("alpha.txt"))
        .with("source");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
    h.input_mut().events.push(Event::Text("unsaved".into()));
    h.run_steps(3);
    let before = h.state().explorer.as_ref().unwrap().documents[3]
        .text
        .clone();
    assert!(before.contains("unsaved"));
    let left = editor(&h, "left.md");
    drop_to(&mut h, "alpha.txt", left);
    assert_eq!(tabs(&h).list.len(), 4);
    assert_eq!(tabs(&h).front, 3);
    assert!(tabs(&h).in_group(3));
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[3].text,
        before
    );
    assert_eq!(
        fs::read_to_string(workspace.join("alpha.txt"))?,
        "body of alpha.txt"
    );
    Ok(())
}

#[test]
fn a_picture_dropped_on_a_note_is_linked_and_other_files_open() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = fixture(root.path(), false)?;
    let to = editor(&h, "right.md");
    drop_to(&mut h, "picture.png", to);
    let until = Instant::now() + Duration::from_secs(10);
    while h.state().note_pictures.saving() {
        assert!(Instant::now() < until, "the picture was never found");
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
    let text = |h: &Panel| {
        let explorer = h.state().explorer.as_ref().unwrap();
        explorer.documents[1].text.clone()
    };
    assert_eq!(text(&h), "body of right.md![](picture.png)");
    assert_eq!(tabs(&h).list.len(), 2);
    assert_eq!(tabs(&h).front, 1);
    let field = tabs(&h).editor_id(&workspace, Path::new("right.md"));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field.with("source")));

    select(&mut h, "alpha.txt");
    select(&mut h, "picture.png");
    drop_to(&mut h, "picture.png", to);
    h.run_steps(3);
    assert_eq!(tabs(&h).list.len(), 3);
    assert_eq!(tabs(&h).list[2].title(), "alpha.txt");

    // A rendered note is not being edited.
    h.state_mut().previews.insert("left.md".into());
    h.run_steps(3);
    let to = to - vec2(400., 0.);
    drop_to(&mut h, "picture.png", to);
    assert!(matches!(tabs(&h).front(), Some(Tab::Image(_))));
    Ok(())
}

#[test]
fn files_of_another_app_go_to_the_note_or_the_chat_they_are_dropped_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = fixture(root.path(), false)?;
    let away = root.path().join("away");
    fs::create_dir(&away)?;
    fs::write(away.join("table.csv"), "a,b")?;
    let png = include_bytes!("../../../assets/ruca.png");
    fs::write(away.join("shot.png"), png)?;
    let draft = Uuid::new_v4();
    let files = vec![Tab::File("left.md".into()), Tab::Draft(draft)];
    let mut group = Tabs::new(files, 0);
    group.move_to_group(1, true, true, false);
    group.focus(0);
    h.state_mut().benches.insert(workspace.clone(), group);
    h.run_steps(6);
    let input = tabs(&h).chat_drafts[&draft].composer_input.unwrap();
    let chat = h.ctx.read_response(input).unwrap().interact_rect.center();
    let note = editor(&h, "left.md");
    let counts = |h: &Panel| {
        ["Remove file table.csv", "Remove the image"]
            .map(|label| h.query_all_by_label(label).count())
    };
    let text = |h: &Panel| {
        h.state().explorer.as_ref().unwrap().documents[0]
            .text
            .clone()
    };
    for (at, chat, expected) in [
        (chat, [1, 1], "body of left.md"),
        (note, [1, 1], "body of left.md![](shot.png)"),
    ] {
        h.input_mut().events.push(Event::PointerMoved(at));
        for name in ["table.csv", "shot.png"] {
            h.input_mut().dropped_files.push(egui::DroppedFile {
                path: Some(away.join(name)),
                ..Default::default()
            });
        }
        let until = Instant::now() + Duration::from_secs(10);
        h.run_steps(2);
        while h.state().note_pictures.saving() || counts(&h) != chat {
            assert!(Instant::now() < until, "{:?}", counts(&h));
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        h.run_steps(3);
        assert_eq!((counts(&h), text(&h).as_str()), (chat, expected));
        assert_eq!(workspace.join("shot.png").exists(), at == note);
        assert!(!workspace.join("table.csv").exists());
    }
    Ok(())
}

#[test]
fn explorer_move_uses_the_snapshot_and_never_moves_a_selected_child_twice() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, workspace) = fixture(temp.path(), false)?;
    fs::create_dir(workspace.join(" folder"))?;
    fs::create_dir(workspace.join("nested"))?;
    fs::write(workspace.join("nested/item"), "inside")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.reveal(Path::new("nested/item"));
    explorer.settle()?;
    h.run_steps(4);
    select(&mut h, "item");
    select(&mut h, "nested");
    let folder = row(&h, " folder");
    start(&mut h, "nested", folder);
    h.state_mut().tree_selection = vec!["right.md".into()];
    release(&mut h, folder);
    assert_eq!(
        fs::read_to_string(workspace.join(" folder/nested/item"))?,
        "inside"
    );
    assert!(workspace.join("right.md").is_file());
    assert!(!workspace.join(" folder/item").exists());
    assert!(h.state().prompt.is_none());
    Ok(())
}

#[test]
fn stale_deleted_cancelled_or_modal_drops_never_open_a_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = fixture(root.path(), false)?;
    let to = editor(&h, "right.md");
    for action in 0..5 {
        start(&mut h, "alpha.txt", to);
        match action {
            0 => h.key_press(Key::Escape),
            1 => {
                h.input_mut().events.push(Event::PointerGone);
                h.run_steps(2);
            }
            2 => {
                h.state_mut().palette = Some(String::new());
                h.run_steps(3);
            }
            3 => {
                fs::write(path.join("alpha.txt"), "a changed version")?;
            }
            _ => fs::remove_file(path.join("alpha.txt"))?,
        }
        release(&mut h, to);
        assert_eq!(tabs(&h).list.len(), 2, "case {action}");
        assert_eq!(tabs(&h).front, 0);
        h.state_mut().palette = None;
        h.run_steps(4);
    }
    Ok(())
}

#[test]
fn draft_attachments_belong_only_to_the_dropped_composer_and_are_unapproved() -> io::Result<()> {
    use ruca_sessions::chat::Provider;
    let temp = tempfile::tempdir()?;
    let (mut h, path) = fixture(temp.path(), false)?;
    let store = h.state().sessions.clone();
    let chat = store.chats()?.create(&path, Provider::Codex)?;
    let draft = Uuid::new_v4();
    let mut group = Tabs::new(
        vec![Tab::Conversation(chat, "left".into()), Tab::Draft(draft)],
        0,
    );
    group.move_to_group(1, true, true, false);
    group.focus(0);
    h.state_mut().benches.insert(path.clone(), group);
    h.run_steps(6);
    let input = tabs(&h).chat_drafts[&draft].composer_input.unwrap();
    let target = h.ctx.read_response(input).unwrap().interact_rect.center();
    select(&mut h, "picture.png");
    select(&mut h, "alpha.txt");
    start(&mut h, "picture.png", target);
    assert_eq!(tabs(&h).front, 0);
    release(&mut h, target);
    assert_eq!(tabs(&h).front, 1);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    let picture = h.get_by_label("Remove file picture.png").rect();
    let text = h.get_by_label("Remove file alpha.txt").rect();
    assert!(picture.top() < text.top());
    assert_eq!(h.get_all_by_label("Review contents").count(), 2);
    assert_eq!(h.get_all_by_label("Use @reference").count(), 2);
    assert!(h.query_by_label("Include contents").is_none());
    assert!(h.state().session_starts.is_empty());
    assert_eq!(store.chats()?.list()?.len(), 1);
    assert!(store.chats()?.attachments(chat)?.is_empty());
    assert!(store.chats()?.queue_list(chat)?.is_empty());
    assert_eq!(tabs(&h).chat_drafts[&draft].composer(), "");
    assert_eq!(h.state().conversations[&chat].composer(), "");
    // The other group is a pinned, existing conversation. Its owner
    // must never reuse the new draft's selected files or approval state.
    let input = h.state().conversations[&chat].composer_input.unwrap();
    let to = h.ctx.read_response(input).unwrap().interact_rect.center();
    drop_to(&mut h, "beta.txt", to);
    assert_eq!(tabs(&h).front, 0);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    assert!(
        h.get_by_label("Remove file beta.txt").rect().top()
            < h.get_by_label("Remove file alpha.txt").rect().top()
    );
    assert_eq!(h.get_all_by_label("Review contents").count(), 3);
    assert!(store.chats()?.queue_list(chat)?.is_empty());
    assert!(store.chats()?.attachments(chat)?.is_empty());
    assert!(h.state().session_starts.is_empty());
    Ok(())
}

#[test]
fn source_control_drags_only_the_requested_working_file_without_staging_or_moving_it()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = fixture(temp.path(), true)?;
    let until = Instant::now() + Duration::from_secs(10);
    while h.query_by_label("alpha.txt -> renamed.txt").is_none() {
        assert!(Instant::now() < until, "missing staged rename");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(12));
    }
    select(&mut h, "beta.txt");
    select(&mut h, "alpha.txt -> renamed.txt");
    let index = fs::read(path.join(".git/index"))?;
    let status = git(&path, &["status", "--porcelain"]);
    let target = editor(&h, "right.md");
    drop_to(&mut h, "alpha.txt -> renamed.txt", target);
    assert_eq!(tabs(&h).list.len(), 3);
    assert!(matches!(tabs(&h).front(),Some(Tab::File(name)) if name==Path::new("renamed.txt")));
    assert_eq!(tabs(&h).group_indices(true), [1, 2]);
    assert_eq!(git(&path, &["status", "--porcelain"]), status);
    assert_eq!(fs::read(path.join(".git/index"))?, index);
    assert_eq!(
        fs::read_to_string(path.join("renamed.txt"))?,
        "body of alpha.txt"
    );
    Ok(())
}

// Hold the test session owner ourselves. A directory as worker cannot
// launch a shell, and the real input queue lets us inspect every byte.
struct Queue {
    db: rusqlite::Connection,
    _owner: fs::File,
    input: Id,
}

impl Queue {
    fn attach(app: &Desktop, root: &Path, bracketed: bool) -> io::Result<(Terminal, Self)> {
        let store = &app.sessions;
        let prior = store.list()?;
        assert!(store.start(root, &[], root).is_err());
        let id = store
            .list()?
            .into_iter()
            .find(|s| !prior.iter().any(|old| old.id == s.id))
            .unwrap()
            .id;
        let dir = app
            .store
            .profile_dir()
            .join("sessions")
            .join(id.to_string());
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.join("owner.lock"))?;
        owner.lock()?;
        let db = rusqlite::Connection::open(dir.join("session.sqlite3")).unwrap();
        let bytes: &[u8] = if bracketed { b"\x1b[?2004h" } else { b"" };
        db.execute(
            "UPDATE session SET state='running',error=NULL,stop=0,screen=?",
            [bytes],
        )
        .unwrap();
        let pane = Terminal::attach(store.open(id)?)?;
        let input = pane.input_id();
        Ok((
            pane,
            Self {
                db,
                _owner: owner,
                input,
            },
        ))
    }

    fn bytes(&self) -> Vec<u8> {
        self.db
            .prepare("SELECT data FROM input ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .unwrap()
            .flat_map(Result::unwrap)
            .collect()
    }
}

#[test]
fn file_drop_targets_the_inactive_groups_exact_leaf_without_typing_enter() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path(), false)?;
    #[cfg(unix)]
    let name = "한글 $var's file.txt";
    #[cfg(windows)]
    let name = "한글 name's file.txt";
    fs::write(path.join(name), "body")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.settle()?;
    let (a, first) = Queue::attach(h.state(), &path, false)?;
    let (b, other) = Queue::attach(h.state(), &path, true)?;
    let split = Split::Branch {
        ratio: Default::default(),
        down: true,
        first: Box::new(Split::Leaf(a)),
        second: Box::new(Split::Leaf(b)),
    };
    let mut group = Tabs::new(
        vec![
            Tab::File("left.md".into()),
            Tab::Terminal(split),
            Tab::File("right.md".into()),
        ],
        0,
    );
    group.move_to_group(1, true, false, false);
    group.focus(0);
    h.state_mut().benches.insert(path.clone(), group);
    h.run_steps(4);
    select(&mut h, name);
    select(&mut h, "beta.txt");
    let to = h
        .ctx
        .read_response(other.input)
        .unwrap()
        .interact_rect
        .center();
    start(&mut h, "beta.txt", to);
    assert_eq!(tabs(&h).front, 0);
    assert!(first.bytes().is_empty() && other.bytes().is_empty());
    release(&mut h, to);
    assert_eq!(tabs(&h).front, 1);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(other.input));
    let quote = |path: &Path| {
        let text = path.to_str().unwrap();
        #[cfg(unix)]
        if text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./:@%+=,".contains(c))
        {
            text.to_owned()
        } else {
            format!("'{}'", text.replace('\'', "'\"'\"'"))
        }
        #[cfg(windows)]
        {
            format!("\"{text}\"")
        }
    };
    let expected = format!(
        "\x1b[200~{} {} \x1b[201~",
        quote(&path.join(name)),
        quote(&path.join("beta.txt"))
    );
    assert_eq!(other.bytes(), expected.as_bytes());
    assert!(first.bytes().is_empty());
    let to = h
        .ctx
        .read_response(first.input)
        .unwrap()
        .interact_rect
        .center();
    drop_to(&mut h, "alpha.txt", to);
    assert_eq!(
        first.bytes(),
        format!("{} ", quote(&path.join("alpha.txt"))).as_bytes()
    );
    assert_eq!(other.bytes(), expected.as_bytes());
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(first.input));
    Ok(())
}

#[test]
fn file_drop_never_follows_a_replacement_workspace_or_a_lost_window_focus() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = fixture(root.path(), false)?;
    let pos = editor(&h, "right.md");
    start(&mut h, "alpha.txt", pos);
    h.input_mut().events.push(Event::WindowFocused(false));
    h.run_steps(2);
    assert!(!DragAndDrop::has_payload_of_type::<Drag>(&h.ctx));
    h.input_mut().events.push(Event::WindowFocused(true));
    release(&mut h, pos);
    start(&mut h, "alpha.txt", pos);
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("alpha.txt"), "other")?;
    let ctx = h.ctx.clone();
    h.state_mut().workspace = Some(other.clone());
    h.state_mut().finish_file_drop(&ctx);
    assert!(!DragAndDrop::has_payload_of_type::<Drag>(&ctx));
    h.state_mut().workspace = Some(path);
    release(&mut h, pos);
    assert_eq!(tabs(&h).list.len(), 2);
    assert!(!h.state().benches.contains_key(&other));
    Ok(())
}

#[cfg(unix)]
#[test]
fn file_drop_refuses_control_characters_permissions_and_replaced_files() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir()?;
    let (mut h, path) = fixture(root.path(), false)?;
    let to = editor(&h, "right.md");
    start(&mut h, "alpha.txt", to);
    fs::set_permissions(path.join("alpha.txt"), fs::Permissions::from_mode(0o000))?;
    release(&mut h, to);
    assert_eq!(tabs(&h).list.len(), 2);
    fs::set_permissions(path.join("alpha.txt"), fs::Permissions::from_mode(0o600))?;
    start(&mut h, "alpha.txt", to);
    fs::remove_file(path.join("alpha.txt"))?;
    symlink(path.join("beta.txt"), path.join("alpha.txt"))?;
    release(&mut h, to);
    assert_eq!(tabs(&h).list.len(), 2);
    let (mut pane, queue) = Queue::attach(h.state(), &path, false)?;
    for bad in ["line\nbreak", "line\rbreak", "a\tkey", "cmd\x1b[201~"] {
        assert!(
            pane.paste_paths(&path, &["beta.txt".into(), bad.into()])
                .is_err()
        );
    }
    assert!(queue.bytes().is_empty());
    Ok(())
}

fn wait_for(h: &mut Panel, label: &str) {
    let timeout = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        if h.query_all_by_label(label).any(|n| n.rect().left() > 1100.) {
            return;
        }
        assert!(Instant::now() < timeout, "missing {label}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn editor_ignores_directories_but_opens_their_explicitly_selected_files() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, workspace) = fixture(temp.path(), false)?;
    fs::write(workspace.join("target/child.md"), "# Child")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.reveal(Path::new("target/child.md"));
    explorer.settle()?;
    h.run_steps(4);
    select(&mut h, "target");
    select(&mut h, "child.md");
    let pos = editor(&h, "right.md");
    drop_to(&mut h, "target", pos);
    assert_eq!(tabs(&h).list.len(), 3);
    assert!(matches!(tabs(&h).front(),Some(Tab::File(p)) if p==Path::new("target/child.md")));
    assert!(workspace.join("target/child.md").is_file());
    Ok(())
}

#[test]
fn filtered_explorer_drag_uses_just_the_name_hit_instead_of_the_hidden_selection() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, _) = fixture(temp.path(), false)?;
    select(&mut h, "beta.txt");
    select(&mut h, "alpha.txt");
    h.state_mut().search.draft.query = "alpha".into();
    h.state_mut().search.focus_query();
    wait_for(&mut h, "Search text for \"alpha\"");
    wait_for(&mut h, "alpha.txt");
    let to = editor(&h, "right.md");
    drop_to(&mut h, "alpha.txt", to);
    assert_eq!(tabs(&h).list.len(), 3);
    assert_eq!(tabs(&h).front().unwrap().title(), "alpha.txt");
    assert_eq!(h.state().search.draft.query, "alpha");
    Ok(())
}

#[test]
fn committed_rows_refer_to_the_current_path_and_deleted_rows_cannot_feed_a_terminal()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = fixture(temp.path(), true)?;
    git(&path, &["commit", "-qm", "renamed"]);
    h.state_mut().review.invalidate();
    let (pane, queue) = Queue::attach(h.state(), &path, false)?;
    let mut group = Tabs::new(
        vec![
            Tab::File("left.md".into()),
            Tab::Terminal(Split::Leaf(pane)),
            Tab::File("right.md".into()),
        ],
        0,
    );
    group.move_to_group(1, true, false, false);
    group.focus(0);
    h.state_mut().benches.insert(path.clone(), group);
    wait_for(&mut h, "gone.txt");
    let to = h
        .ctx
        .read_response(queue.input)
        .unwrap()
        .interact_rect
        .center();
    let from = row(&h, "gone.txt");
    point(&mut h, from, Some(true), Modifiers::NONE);
    point(&mut h, to, None, Modifiers::NONE);
    release(&mut h, to);
    assert!(queue.bytes().is_empty());
    h.get_by_label("All changes").click();
    wait_for(&mut h, "Committed renamed.txt");
    let hash = git(&path, &["rev-parse", "HEAD"]);
    drop_to(&mut h, "Committed renamed.txt", to);
    let bytes = queue.bytes();
    let pasted = String::from_utf8(bytes).unwrap();
    assert!(
        pasted.ends_with("renamed.txt ")
            || pasted.ends_with("renamed.txt' ")
            || pasted.ends_with("renamed.txt\" ")
    );
    assert!(!pasted.contains("alpha.txt") && !pasted.contains(['\n', '\r']));
    assert_eq!(hash, git(&path, &["rev-parse", "HEAD"]));
    Ok(())
}

#[test]
fn drag_limits_and_a_stale_member_abort_the_entire_selection() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = fixture(temp.path(), false)?;
    let explorer = h.state().explorer.as_ref().unwrap();
    let repeated = vec![PathBuf::from("alpha.txt"); 257];
    assert!(DragRows::capture(explorer, &path, &repeated).is_err());
    let huge = vec![PathBuf::from("x".repeat(1100)); 256];
    assert!(DragRows::capture(explorer, &path, &huge).is_err());
    let valid = DragRows::capture(explorer, &path, &repeated[..2])?;
    assert_eq!(valid.resolve(explorer, &path, true, None)?.len(), 1);
    select(&mut h, "alpha.txt");
    select(&mut h, "beta.txt");
    let to = editor(&h, "right.md");
    start(&mut h, "alpha.txt", to);
    fs::remove_file(path.join("beta.txt"))?;
    release(&mut h, to);
    assert_eq!(tabs(&h).list.len(), 2);
    assert_eq!(tabs(&h).front, 0);
    Ok(())
}

#[test]
fn markdown_drop_gives_find_to_the_rendered_preview() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = fixture(root.path(), false)?;
    fs::write(path.join("preview.md"), "# New heading")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.settle()?;
    h.state_mut().settings.markdown_view = "preview".into();
    h.run_steps(4);
    let to = editor(&h, "right.md");
    drop_to(&mut h, "preview.md", to);
    h.get_by_label("New heading");
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(4);
    assert!(h.get_by_label("Find in markdown preview").is_focused());
    assert!(h.state().find.is_none());
    Ok(())
}

#[test]
fn explorer_background_and_undo_use_the_literal_source_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = fixture(root.path(), false)?;
    fs::create_dir(path.join(" files"))?;
    fs::write(path.join(" files/child.txt"), "preserve")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.reveal(Path::new(" files/child.txt"));
    explorer.settle()?;
    h.run_steps(4);
    let to = row(&h, "Explorer background");
    drop_to(&mut h, "child.txt", to);
    assert_eq!(fs::read_to_string(path.join("child.txt"))?, "preserve");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(5);
    assert_eq!(
        fs::read_to_string(path.join(" files/child.txt"))?,
        "preserve"
    );
    assert!(!path.join("child.txt").exists());
    Ok(())
}

fn beside_fixture(root: &Path) -> io::Result<(Panel, PathBuf)> {
    let (mut h, path) = fixture(root, false)?;
    let mut layout = Tabs::new(
        vec![Tab::File("left.md".into()), Tab::File("right.md".into())],
        0,
    );
    layout.show_beside(1);
    h.state_mut().benches.insert(path.clone(), layout);
    h.run_steps(4);
    assert!(tabs(&h).group.is_none());
    assert_eq!(tabs(&h).beside(), Some(1));
    assert!(editor(&h, "left.md").x < editor(&h, "right.md").x);
    Ok((h, path))
}

#[test]
fn drop_review_show_beside_opens_in_the_target_half_and_keeps_multi_file_order() -> io::Result<()> {
    for right in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut h, _) = beside_fixture(root.path())?;
        select(&mut h, "beta.txt");
        select(&mut h, "alpha.txt");
        let to = editor(&h, if right { "right.md" } else { "left.md" });
        start(&mut h, "alpha.txt", to);
        assert_eq!(tabs(&h).beside(), Some(1));
        assert!(tabs(&h).group.is_none());
        release(&mut h, to);
        assert_eq!(tabs(&h).list.len(), 4);
        assert_eq!(tabs(&h).list[2].title(), "beta.txt");
        assert_eq!(tabs(&h).front().unwrap().title(), "alpha.txt");
        if right {
            assert_eq!(tabs(&h).group_fronts(), Some((0, 3)));
            assert_eq!(tabs(&h).group_indices(true), [1, 2, 3]);
            assert!(editor(&h, "left.md").x < editor(&h, "alpha.txt").x);
            let point = editor(&h, "alpha.txt");
            drop_to(&mut h, "left.md", point);
            assert_eq!(tabs(&h).front, 0);
            assert_eq!(tabs(&h).list.len(), 4);
            assert_eq!(tabs(&h).group_fronts(), Some((0, 3)));
        } else {
            assert_eq!(tabs(&h).beside(), Some(1));
            assert!(tabs(&h).group.is_none());
            assert!(editor(&h, "alpha.txt").x < editor(&h, "right.md").x);
        }
    }
    Ok(())
}

#[test]
fn drop_review_show_beside_defers_group_creation_through_failure_cancel_and_retry() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path) = beside_fixture(root.path())?;
    fs::write(path.join("broken.bin"), b"binary\0data")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.settle()?;
    h.run_steps(4);
    let to = editor(&h, "right.md");
    let unchanged = |h: &Panel| {
        assert_eq!(tabs(h).list.len(), 2);
        assert_eq!(tabs(h).front, 0);
        assert_eq!(tabs(h).beside(), Some(1));
        assert!(tabs(h).group.is_none());
    };
    start(&mut h, "alpha.txt", to);
    h.key_press(Key::Escape);
    release(&mut h, to);
    unchanged(&h);
    start(&mut h, "beta.txt", to);
    fs::remove_file(path.join("beta.txt"))?;
    release(&mut h, to);
    unchanged(&h);
    drop_to(&mut h, "broken.bin", to);
    unchanged(&h);
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    unchanged(&h);
    drop_to(&mut h, "broken.bin", to);
    unchanged(&h);
    h.get_by_label("Open anyway").click();
    h.run_steps(5);
    assert_eq!(tabs(&h).group_fronts(), Some((0, 2)));
    assert_eq!(tabs(&h).front().unwrap().title(), "broken.bin");
    assert!(h.state().explorer.as_ref().unwrap().documents[2].read_only);
    Ok(())
}

fn background_draft(h: &mut Panel, path: &Path) -> (Uuid, Id, Pos2) {
    let draft = Uuid::new_v4();
    let mut layout = Tabs::new(
        vec![
            Tab::File("left.md".into()),
            Tab::Draft(draft),
            Tab::File("right.md".into()),
        ],
        0,
    );
    layout.move_to_group(1, true, false, false);
    layout.focus(0);
    h.state_mut().benches.insert(path.to_owned(), layout);
    h.run_steps(5);
    let input = tabs(h).chat_drafts[&draft].composer_input.unwrap();
    let to = h.ctx.read_response(input).unwrap().interact_rect.center();
    (draft, input, to)
}

#[test]
fn drop_review_transcript_does_not_accept_a_file_or_focus_the_draft() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = fixture(temp.path(), false)?;
    let (draft, input, to) = background_draft(&mut h, &path);
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .chat_drafts
        .get_mut(&draft)
        .unwrap()
        .add_to_composer("existing draft");
    h.run_steps(3);
    let transcript = to - vec2(0., 220.);
    assert!(transcript.y > 200.);
    drop_to(&mut h, "alpha.txt", transcript);
    assert_eq!(tabs(&h).front, 0);
    assert_ne!(h.ctx.memory(|m| m.focused()), Some(input));
    assert!(h.query_by_label("Remove file alpha.txt").is_none());
    assert_eq!(tabs(&h).chat_drafts[&draft].composer(), "existing draft");
    drop_to(&mut h, "alpha.txt", to);
    assert_eq!(tabs(&h).front, 1);
    h.get_by_label("Remove file alpha.txt");
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn drop_review_composer_keeps_explicit_children_even_when_their_folder_is_selected()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = fixture(temp.path(), false)?;
    fs::write(path.join("target/child.md"), "# Child")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.reveal(Path::new("target/child.md"));
    explorer.settle()?;
    let (draft, input, to) = background_draft(&mut h, &path);
    select(&mut h, "target");
    select(&mut h, "child.md");
    select(&mut h, "alpha.txt");
    let explorer = h.state().explorer.as_ref().unwrap();
    let rows = DragRows::capture(explorer, &path, &h.state().tree_selection)?;
    // Terminal paths still coalesce descendants under a selected parent.
    assert_eq!(
        rows.resolve(explorer, &path, false, None)?,
        [(PathBuf::from("target"), true), ("alpha.txt".into(), false)]
    );
    drop_to(&mut h, "target", to);
    let child = h.get_by_label("Remove file child.md").rect();
    let other = h.get_by_label("Remove file alpha.txt").rect();
    assert!(child.top() < other.top());
    assert!(h.query_by_label("Remove file target").is_none());
    assert_eq!(h.get_all_by_label("Review contents").count(), 2);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    assert_eq!(tabs(&h).chat_drafts[&draft].composer(), "");
    Ok(())
}

#[test]
fn drop_review_existing_beside_files_keep_their_own_half_without_a_duplicate() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, _) = beside_fixture(temp.path())?;
    let right = editor(&h, "right.md");
    drop_to(&mut h, "left.md", right);
    assert_eq!(tabs(&h).front, 0);
    assert_eq!(tabs(&h).beside(), Some(1));
    let left = editor(&h, "left.md");
    drop_to(&mut h, "right.md", left);
    assert_eq!(tabs(&h).front, 1);
    assert_eq!(tabs(&h).list.len(), 2);
    assert_eq!(tabs(&h).group_fronts(), Some((0, 1)));
    assert!(editor(&h, "left.md").x < editor(&h, "right.md").x);
    Ok(())
}

#[test]
fn explorer_files_dropped_on_the_waiting_message_are_added_as_references() -> io::Result<()> {
    use crate::creation::{Composer, Opening, Progress};
    let temp = tempfile::tempdir()?;
    let (mut h, path) = fixture(temp.path(), false)?;
    let chat = Composer::new(
        ruca_sessions::chat::Provider::Codex,
        false,
        "Read".to_owned(),
    );
    let (opening, argv, title) = Opening::prepare(Some(chat), None, Some("codex"), vec![]);
    let (_held, wait) = std::sync::mpsc::channel::<()>();
    let project = h.state().project.clone().unwrap();
    h.state_mut().creation = Some(crate::Creation {
        gone: vec![],
        project,
        branch: "next".into(),
        progress: Progress::default(),
        opening,
        argv,
        title,
        result: crate::job::Job::start(&h.ctx, move || {
            let _ = wait.recv();
            Err(io::Error::other("ended"))
        }),
    });
    h.run_steps(4);
    let text = |h: &Panel| {
        let job = h.state().creation.as_ref().unwrap();
        job.opening.chat.as_ref().unwrap().text.clone()
    };
    let to = h.get_by_label("New workspace message").rect().center();
    drop_to(&mut h, "alpha.txt", to);
    assert_eq!(text(&h), "Read @alpha.txt ");
    assert_eq!(tabs(&h).list.len(), 2);
    // The new checkout of another project has no such file at that place.
    h.state_mut().creation.as_mut().unwrap().project.path = temp.path().join("other");
    let to = h.get_by_label("New workspace message").rect().center();
    drop_to(&mut h, "beta.txt", to);
    let whole =
        crate::chat::documents::reference(&temp.path().join("other"), path.join("beta.txt"))?;
    assert_eq!(text(&h), format!("Read @alpha.txt {whole} "));
    Ok(())
}
