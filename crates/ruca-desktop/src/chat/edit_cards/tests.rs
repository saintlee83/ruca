use super::*;
use crate::chat::Chat;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, Uuid, chat::Provider};
use rusqlite::{Connection, params};
use std::io;

pub(in crate::chat) const PATCH: &str = "@@ -7,2 +7,3 @@\n one\n-two\n+2\n+3\n";

pub(in crate::chat) fn edit(path: &str, kind: Kind, patch: &str) -> Step {
    let count = |sign| patch.lines().filter(|l| l.starts_with(sign)).count();
    Step {
        action: "Edited".into(),
        target: name(path).into(),
        edit: Some(Edit {
            path: path.into(),
            kind,
            landed: true,
            added: count('+'),
            removed: count('-'),
            patch: patch.into(),
            cut: false,
        }),
        ..Step::default()
    }
}

fn failed(path: &str) -> Step {
    let mut step = edit(path, Kind::Edited, "");
    step.failed = true;
    step.edit.as_mut().unwrap().landed = false;
    step
}

pub(in crate::chat) struct Window {
    pub chat: Chat,
    pub asked: Vec<String>,
}

/// A conversation whose finished turns took these steps, in a pane of its own.
pub(in crate::chat) fn window(
    root: &Path,
    turns: &[Vec<Step>],
) -> io::Result<Harness<'static, Window>> {
    let store = Store::at(&root.join("profile"))?;
    let id = store.chats()?.create(root, Provider::Claude)?;
    let db = Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    for steps in turns {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,finished,steps)
             VALUES(?,?,'go','done','completed',1,2001,?)",
            params![
                id.to_string(),
                Uuid::new_v4().to_string(),
                serde_json::to_string(steps)?
            ],
        )
        .unwrap();
    }
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    let (cwd, mut width) = (root.to_owned(), "comfortable".to_owned());
    let mut h = Harness::builder()
        .with_size(egui::vec2(820., 900.))
        .build_ui_state(
            move |ui, view: &mut Window| {
                view.chat.show(ui, &store, &cwd, &mut width, None);
                match view.chat.file_action.take() {
                    Some(FileAction::Open(link)) => view.asked.push(link),
                    Some(FileAction::Preview(link)) => view.asked.push(format!("preview {link}")),
                    Some(FileAction::Copy(link)) => view.asked.push(format!("copy {link}")),
                    None => {}
                }
            },
            Window {
                chat,
                asked: vec![],
            },
        );
    h.run_steps(6);
    Ok(h)
}

pub(in crate::chat) fn click(h: &mut Harness<'static, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

pub(in crate::chat) fn drawn(h: &Harness<'static, Window>, text: &str) -> bool {
    h.query_all_by(|node| {
        node.label().is_some_and(|l| l.contains(text))
            || node.value().is_some_and(|v| v.contains(text))
    })
    .next()
    .is_some()
}

#[test]
fn a_card_unfolds_its_diff_and_its_path_opens_the_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = ruca_workspace::canonical_path(root.path())?.join("src/50% #a.rs");
    let step = edit(path.to_str().unwrap(), Kind::Edited, PATCH);
    let mut h = window(root.path(), &[vec![step]])?;
    // Folded with the turn's other work; the turn's one file stands alone under the reply.
    assert!(!drawn(&h, "changed file"));
    assert!(!drawn(&h, "Copy diff"));
    click(&mut h, "Worked for 2s");
    h.get_by_label("Edited");
    h.get_by_label("Copy diff");
    assert_eq!(h.get_all_by_label("+2").count(), 2);
    assert!(!drawn(&h, "@@ -7,2 +7,3 @@"));
    let shown = format!("Show diff: {}", path.display());
    click(&mut h, &shown);
    assert!(drawn(&h, "@@ -7,2 +7,3 @@\n one\n-two\n+2\n+3"));
    // Parsed and laid out once for all the frames it is open.
    let diffs = &h.state().chat.edit_cards.diffs;
    assert_eq!(diffs.len(), 1);
    click(&mut h, &format!("Hide diff: {}", path.display()));
    assert!(!drawn(&h, "@@ -7,2 +7,3 @@"));
    assert!(h.state().chat.edit_cards.diffs.is_empty());
    h.get_all_by_label("50% #a.rs").next().unwrap().click();
    h.run_steps(2);
    let link = "#orca-native-chat-file-path=src/50%25%20#a.rs";
    assert_eq!(h.state().asked, [link]);
    // The link finds the file as other chat paths do.
    std::fs::create_dir(root.path().join("src"))?;
    std::fs::write(&path, "")?;
    let folder = cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority())?;
    let scope = crate::terminal::LinkWorkspace {
        path: root.path(),
        root: &folder,
    };
    let found = crate::chat::file_link_from(link, scope, scope.path).unwrap();
    assert_eq!(found.path, Path::new("src/50% #a.rs"));
    Ok(())
}

#[test]
fn the_rollup_counts_a_file_once_and_only_edits_that_were_made() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let absolute = ruca_workspace::canonical_path(root.path())?.join("a.rs");
    let mut h = window(
        root.path(),
        &[vec![
            edit("a.rs", Kind::Edited, PATCH),
            edit(
                absolute.to_str().unwrap(),
                Kind::Edited,
                "@@ -0,1 +0,0 @@\n-x\n",
            ),
            failed("denied.rs"),
            edit("gone.rs", Kind::Deleted, ""),
        ]],
    )?;
    h.get_by_label("2 changed files");
    h.get_by_label("Deleted");
    assert_eq!(h.get_all_by_label("+2").count(), 2);
    assert_eq!(h.get_all_by_label("-2").count(), 2);
    assert!(!drawn(&h, "denied.rs"));
    // A file the provider named without its lines has nothing to unfold.
    assert!(!drawn(&h, "Show diff: gone.rs"));
    // Its row holds both of its edits, open.
    click(&mut h, "Show diff: a.rs");
    assert!(drawn(&h, "@@ -7,2 +7,3 @@"));
    assert_eq!(h.get_all_by_label("Copy diff").count(), 2);
    // Among the steps, the edit that failed is no card.
    // The row's own chevron comes before those of its cards.
    let row = h.get_all_by_label("Hide diff: a.rs").next().unwrap();
    row.click();
    h.run_steps(4);
    assert!(!drawn(&h, "Copy diff"));
    click(&mut h, "Worked for 2s");
    h.get_by_label("Tried to edit");
    h.get_by_label("denied.rs");
    Ok(())
}

#[test]
fn a_long_list_and_a_cut_diff_say_what_is_missing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut files: Vec<_> = (1..=7)
        .map(|n| edit(&format!("f{n}.rs"), Kind::Added, "@@ -0,0 +1,1 @@\n+a\n"))
        .collect();
    files[0].edit.as_mut().unwrap().cut = true;
    let mut h = window(root.path(), &[files])?;
    h.get_by_label("7 changed files");
    h.get_by_label("Partial diff");
    assert!(!drawn(&h, "f6.rs"));
    click(&mut h, "Show 2 more");
    h.get_by_label("f7.rs");
    click(&mut h, "Show diff: f1.rs");
    h.get_by_label("Diff truncated");
    Ok(())
}

#[test]
fn a_turn_kept_before_edits_were_looks_as_it_did() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let old = |failed| Step {
        action: "Edited".into(),
        target: "old.rs".into(),
        failed,
        ..Step::default()
    };
    let mut h = window(root.path(), &[vec![old(false)], vec![old(true)]])?;
    assert!(!drawn(&h, "old.rs"));
    for turn in 0..2 {
        let worked = h.get_all_by_label("Worked for 2s").nth(turn).unwrap();
        worked.click();
        h.run_steps(4);
    }
    assert_eq!(h.get_all_by_label("old.rs").count(), 2);
    assert_eq!(h.get_all_by_label("Edited").count(), 2);
    assert!(!drawn(&h, "Show diff"));
    assert_eq!(super::super::timing::verb(&old(true), false), "Edited");
    let mut waiting = edit("a.rs", Kind::Edited, PATCH);
    waiting.edit.as_mut().unwrap().landed = false;
    assert_eq!(super::super::timing::verb(&waiting, true), "Editing");
    assert_eq!(super::super::timing::verb(&waiting, false), "Tried to edit");
    assert!(landed(&waiting).is_none());
    Ok(())
}

#[test]
fn a_file_s_menu_previews_a_page_or_markdown_and_copies_its_path() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let full = ruca_workspace::canonical_path(root.path())?.join("docs/my page.html");
    let steps = vec![
        edit(full.to_str().unwrap(), Kind::Added, PATCH),
        edit("notes.md", Kind::Edited, PATCH),
        edit("a.rs", Kind::Edited, PATCH),
        edit("gone.md", Kind::Deleted, PATCH),
    ];
    let mut h = window(root.path(), &[steps])?;
    // The rows of the turn's files first, then the cards among its steps.
    for cards in [false, true] {
        if cards {
            click(&mut h, "Worked for 2s");
        }
        for (name, item, asked) in [
            (
                "my page.html",
                "Open in Ruca Browser",
                "preview #orca-native-chat-file-path=docs/my%20page.html",
            ),
            (
                "notes.md",
                "Open Markdown Preview",
                "preview #orca-native-chat-file-path=notes.md",
            ),
            ("a.rs", "Copy Path", "copy #orca-native-chat-file-path=a.rs"),
        ] {
            let link = h.get_all_by_label(name).next().unwrap();
            link.click_secondary();
            h.run_steps(4);
            assert_eq!(drawn(&h, "Open "), item != "Copy Path");
            click(&mut h, item);
            assert_eq!(std::mem::take(&mut h.state_mut().asked), [asked]);
        }
    }
    let gone = h.get_all_by(|node| node.value().is_some_and(|v| v == "gone.md"));
    gone.into_iter().next().unwrap().click_secondary();
    h.run_steps(4);
    assert!(!drawn(&h, "Copy Path"));
    Ok(())
}
