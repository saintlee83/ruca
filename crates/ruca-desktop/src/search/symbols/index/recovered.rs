use super::*;
use crate::{
    document::kept::Kept,
    job::calm::settle,
    terminal::{Source, SourcePosition},
    tests::window,
};
use eframe::egui::{Event, Key, Modifiers, TextEdit};
use egui_kittest::kittest::Queryable;
use std::fs;

fn recover(explorer: &mut Explorer, path: &str, text: &str) {
    let kept = Kept {
        name: "recovered.txt".into(),
        replaces: vec![],
        workspace: explorer.path.display().to_string(),
        path: path.into(),
        format: Default::default(),
        base: None,
        written_ms: 1,
        text: text.into(),
    };
    explorer.expect_kept(path.into(), Arc::new(kept));
    explorer.open_expected(Path::new(path));
    let doc = explorer.documents.last().unwrap();
    assert_eq!(doc.path, Path::new(path));
    assert!(doc.recovered_source());
}

fn scan(explorer: &Explorer) -> io::Result<Index> {
    let (_keep, wanted) = Wanted::new();
    Scan::new(explorer, None).run(&wanted, Instant::now() + TIME)
}

#[test]
fn hash_search_definition_and_back_reuse_the_open_recovery_tab() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    let lost = "src/pending.py";
    let live = "caller.py";
    fs::create_dir(root.join("src"))?;
    fs::write(root.join(live), "calculate()\ndef helper(): pass\n")?;
    let text = "def calculate():\n    return helper()\n";
    let app = h.state_mut();
    app.settings.autosave = false;
    let explorer = app.explorer.as_mut().unwrap();
    recover(explorer, lost, text);
    let id = explorer.documents.last().unwrap().id;
    app.open_document_in_group(lost.into(), false, false, false);
    app.open_document_in_group(live.into(), false, false, false);
    let count = app.benches[&root].list.len();
    settle(&mut h);

    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("#calculate".into()));
    settle(&mut h);
    h.key_press(Key::Enter);
    settle(&mut h);
    let caret = |app: &crate::Desktop, path: &str| {
        let (active, editor) = app.front_editor().unwrap();
        assert_eq!(active, Path::new(path));
        let state = TextEdit::load_state(&ctx, editor.with("source")).unwrap();
        state.cursor.char_range().unwrap().primary.index
    };
    assert_eq!(caret(h.state(), lost), 4);
    let call = SourcePosition::from_one_based(2, Some(13)).unwrap();
    h.state().go_to(&ctx, &root, Path::new(lost), call);
    h.run_steps(3);
    h.key_press(Key::F12);
    settle(&mut h);
    assert_eq!(caret(h.state(), live), "calculate()\ndef ".len());
    h.key_press_modifiers(Modifiers::SHIFT, Key::F12);
    settle(&mut h);
    assert_eq!(caret(h.state(), lost), call.byte(text));
    h.state_mut()
        .open_document_in_group(live.into(), false, false, false);
    h.state().go_to(
        &ctx,
        &root,
        Path::new(live),
        SourcePosition::from_one_based(1, Some(2)).unwrap(),
    );
    h.run_steps(3);
    h.key_press(Key::F12);
    settle(&mut h);
    assert_eq!(caret(h.state(), lost), 4);
    let explorer = h.state().explorer.as_ref().unwrap();
    let doc = &explorer.documents[explorer.active];
    assert_eq!(doc.id, id);
    assert_eq!(doc.text.as_str(), text);
    assert!(doc.dirty() && doc.stale);
    assert_eq!(h.state().benches[&root].list.len(), count);
    assert!(!root.join(lost).try_exists()?);
    Ok(())
}

#[test]
fn back_cannot_follow_a_replacement_after_discarding_the_recovery_tab() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    let lost = Path::new("pending.py");
    let live = Path::new("caller.py");
    fs::write(root.join(live), "def helper(): pass\n")?;
    let app = h.state_mut();
    app.settings.autosave = false;
    recover(app.explorer.as_mut().unwrap(), "pending.py", "helper()");
    app.open_document_in_group(lost.into(), false, false, false);
    app.go_to(
        &ctx,
        &root,
        lost,
        SourcePosition::from_one_based(1, Some(2)).unwrap(),
    );
    settle(&mut h);
    h.key_press(Key::F12);
    settle(&mut h);
    assert_eq!(h.state().front_editor().unwrap().0, live);
    assert!(h.state().symbol_history.last().unwrap().1.is_some());
    let tab = h.state().benches[&root]
        .list
        .iter()
        .position(|tab| matches!(tab, crate::Tab::File(path) if path == lost))
        .unwrap();
    h.state_mut().close_tab(&root, tab);
    h.run_steps(3);
    h.get_by_label("Don't Save").click_accesskit();
    settle(&mut h);
    let absent = |app: &crate::Desktop| {
        app.explorer
            .as_ref()
            .unwrap()
            .documents
            .iter()
            .all(|d| d.path != lost)
    };
    assert!(absent(h.state()));
    fs::write(root.join(lost), "def unrelated(): pass")?;
    h.state().go_to(
        &ctx,
        &root,
        live,
        SourcePosition::from_one_based(1, None).unwrap(),
    );
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F12);
    settle(&mut h);
    assert!(h.state().symbol_history.is_empty());
    assert_eq!(h.state().front_editor().unwrap().0, live);
    assert!(absent(h.state()));
    Ok(())
}

#[test]
fn a_new_workspace_at_the_same_name_cannot_supply_a_recovered_symbol() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let mut explorer = Explorer::open(&root)?;
    recover(&mut explorer, "pending.py", "def kept(): pass");
    assert!(explorer.documents[0].can_revisit_source(&explorer));
    let before = Scan::new(&explorer, None);
    crate::job::calm::once_free(|| fs::rename(&root, temp.path().join("old")))?;
    fs::create_dir(&root)?;
    fs::write(root.join("pending.py"), "def replacement(): pass")?;
    let (_keep, wanted) = Wanted::new();
    assert!(before.run(&wanted, Instant::now() + TIME).is_err());
    assert!(!explorer.documents[0].can_revisit_source(&explorer));
    Ok(())
}

#[test]
fn terminal_links_and_late_changes_never_open_the_recovered_name() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let root = app.workspace.clone().unwrap();
    let path = "pending.py";
    recover(app.explorer.as_mut().unwrap(), path, "def kept(): pass");
    let target = Source {
        path: path.into(),
        position: SourcePosition::from_one_based(1, Some(5)),
    };
    app.open_document_in_group("notes".into(), false, false, false);
    // Even an editor in memory is not authority to make a new tab.
    app.request_symbol_file(target.clone());
    app.finish_navigation(&ctx);
    assert!(app.error.take().is_some());
    app.open_document_in_group(path.into(), false, false, false);
    app.open_document_in_group("notes".into(), false, false, false);
    app.request_terminal_file(target.clone());
    app.finish_navigation(&ctx);
    assert!(app.error.take().is_some());
    app.request_symbol_file(target.clone());
    let docs = &mut app.explorer.as_mut().unwrap().documents;
    let doc = docs
        .iter_mut()
        .find(|doc| doc.path == Path::new(path))
        .unwrap();
    doc.text = "def revised(): pass".into();
    app.finish_navigation(&ctx);
    assert!(app.error.take().is_some());
    app.request_symbol_file(target);
    fs::write(root.join(path), "def replacement(): pass")?;
    app.finish_navigation(&ctx);
    assert!(app.error.is_some());
    assert_eq!(app.front_editor().unwrap().0, Path::new("notes"));
    assert!(scan(app.explorer.as_ref().unwrap())?.symbols.is_empty());
    assert_eq!(
        fs::read_to_string(root.join(path))?,
        "def replacement(): pass"
    );
    Ok(())
}

#[test]
fn recovered_documents_obey_the_walk_and_read_limits() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(
        root.join(".gitignore"),
        "private/\n*.py\n!ok.py\n!large.py\n",
    )?;
    fs::create_dir(root.join("private"))?;
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/.ignore"), "local.rs\n")?;
    fs::write(root.join("ignored.py"), "def ignore_me(): pass")?;
    let mut explorer = Explorer::open(root)?;
    let kept = "def calculate(): pass";
    for path in ["private/ok.py", "src/absent.py", "ok.py"] {
        recover(&mut explorer, path, kept);
    }
    recover(&mut explorer, "src/local.rs", "fn excluded() {}");
    recover(&mut explorer, "credentials.rs", "fn private() {}");
    recover(&mut explorer, "tools.min.js", "function bundled() {}");
    recover(
        &mut explorer,
        "large.py",
        &format!("{kept}{}", " ".repeat(FILE)),
    );
    explorer.preview("ignored.py".into())?;
    let index = scan(&explorer)?;
    assert!(index.partial);
    assert_eq!(index.symbols.len(), 1);
    assert_eq!(index.symbols[0].path.as_path(), Path::new("ok.py"));
    let mut reader = Scan::new(&explorer, None);
    let mut left = kept.len() - 1;
    assert!(reader.read(Path::new("ok.py"), &mut left).is_none());
    let mut limited = 1;
    assert_eq!(
        ignored(&explorer.root, Path::new("ok.py"), &mut limited),
        None
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn dangling_links_and_redirected_parents_are_not_missing_files() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("src"))?;
    let mut explorer = Explorer::open(root)?;
    recover(&mut explorer, "lost.py", "def first(): pass");
    recover(&mut explorer, "src/helper.py", "def second(): pass");
    symlink("missing.py", root.join("lost.py"))?;
    fs::rename(root.join("src"), root.join("elsewhere"))?;
    symlink("elsewhere", root.join("src"))?;
    assert!(scan(&explorer)?.symbols.is_empty());
    assert!(
        explorer
            .documents
            .iter()
            .all(|d| !d.can_revisit_source(&explorer))
    );
    Ok(())
}
