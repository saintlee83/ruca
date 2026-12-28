use super::super::put_back::tests::{Window, window};
use super::*;
use crate::{sidebar::Prompt, state::SavedTab, terminal::LinkWorkspace};
use std::{fs, io};

const APART: &str = "\u{1112}\u{1161}\u{11ab}.md";
/// The name of a file on the disk, and another that finds it there.
const NAMES: [[&str; 2]; 2] = [[APART, "\u{d55c}.md"], ["readme.md", "README.md"]];

fn open(h: &mut Window, name: &str) -> PathBuf {
    let app = h.state_mut();
    let path = app.open_document_in_group(name.into(), false, false, false);
    assert_eq!(app.error, None);
    path
}

fn texts(h: &Window) -> Vec<(&Path, &str)> {
    let documents = &h.state().explorer.as_ref().unwrap().documents;
    let texts = documents.iter().map(|doc| (&*doc.path, doc.text.as_str()));
    texts.collect()
}

fn files(h: &Window, root: &Path) -> Vec<PathBuf> {
    let tabs = h.state().benches[root].list.iter();
    let files = tabs.filter_map(|tab| match tab {
        Tab::File(path) => Some(path.clone()),
        _ => None,
    });
    files.collect()
}

#[test]
fn a_file_is_open_once_by_whichever_name_it_is_told() -> io::Result<()> {
    for [disk, told] in NAMES {
        let temp = tempfile::tempdir()?;
        let (mut h, root, _) = window(temp.path())?;
        let root = root.canonicalize()?;
        fs::write(root.join(disk), "text")?;
        assert_eq!(open(&mut h, told), Path::new(disk));
        let app = h.state_mut();
        let explorer = app.explorer.as_mut().unwrap();
        explorer.documents[0].text = "mine".into();
        let scope = LinkWorkspace {
            path: &root,
            root: &explorer.root,
        };
        for link in [told.to_owned(), root.join(told).display().to_string()] {
            let file = scope.source(&root, &link, None).unwrap();
            assert_eq!(file.path, Path::new(disk));
        }
        // What was asked for the file before it opened is asked for its tab.
        app.previews.insert(told.into());
        let tabs = app.benches.get_mut(&root).unwrap();
        tabs.changes.insert(told.into(), Default::default());
        assert_eq!(open(&mut h, told), Path::new(disk));
        assert_eq!(texts(&h), [(Path::new(disk), "mine")]);
        assert_eq!(files(&h, &root), [Path::new(disk)]);
        let app = h.state();
        assert!(app.previews.contains(Path::new(disk)));
        assert!(app.benches[&root].changes.contains_key(Path::new(disk)));

        // Git writes a file anew by its own name. The tree has that name then, and what is done
        // there is done to the open file.
        fs::rename(root.join(disk), root.join(told))?;
        assert_eq!(open(&mut h, told), Path::new(disk));
        let trash = Prompt::Trash {
            workspace: root.clone(),
            path: told.into(),
        };
        let ctx = h.ctx.clone();
        let refused = h.state_mut().throw_away(&ctx, trash).unwrap_err();
        assert!(refused.to_string().contains("Save or discard"), "{refused}");
        assert_eq!(texts(&h), [(Path::new(told), "mine")]);
        assert_eq!(files(&h, &root), [Path::new(told)]);
        h.state_mut().prompt = None;
        // A file that is gone still has its name while its text is open.
        fs::remove_file(root.join(told))?;
        let rename = |path: &str, name: &str| Prompt::Rename {
            workspace: root.clone(),
            path: path.into(),
            name: name.into(),
        };
        assert!(h.state_mut().change_entry(rename("notes", disk)).is_err());
        fs::write(root.join(disk), "text")?;
        h.state_mut().change_entry(rename(disk, "other.md"))?;
        assert_eq!(texts(&h), [(Path::new("other.md"), "mine")]);
        assert_eq!(files(&h, &root), [Path::new("other.md")]);
    }
    Ok(())
}

#[test]
fn a_strip_of_an_earlier_ruca_comes_back_with_one_tab_for_a_file() -> io::Result<()> {
    for [disk, told] in NAMES {
        let temp = tempfile::tempdir()?;
        let (mut h, root, _) = window(temp.path())?;
        let root = root.canonicalize()?;
        fs::write(root.join(disk), "text")?;
        let key = |name: &str| Tab::File(name.into()).key();
        let mut restore = |names: &[&str]| {
            let app = h.state_mut();
            app.benches.remove(&root);
            app.explorer.as_mut().unwrap().documents.clear();
            let tabs = names.iter().map(|name| SavedTab::File(name.to_string()));
            let saved = crate::state::SavedTabs {
                tabs: tabs.collect(),
                colors: [(key(told), "red".into())].into(),
                hidden_front_matter: [told.to_owned()].into(),
                ..Default::default()
            };
            let strips = &mut app.saved.workspaces;
            strips.insert(root.to_str().unwrap().into(), saved);
            app.restore_sessions(&root).unwrap();
            let tabs = &app.benches[&root];
            let Some(Tab::File(front)) = tabs.front() else {
                panic!("no file in front");
            };
            let hidden = tabs.hidden_front_matter.contains(Path::new(disk));
            let color = tabs.colors.get(&key(disk)).cloned();
            (
                front.clone(),
                files(&h, &root),
                texts(&h).len(),
                color,
                hidden,
            )
        };
        let both = restore(&[told, "notes", disk]);
        let open = vec![PathBuf::from("notes"), disk.into()];
        assert_eq!((both.0, both.1, both.2), (disk.into(), open, 2));
        let one = restore(&[told, "notes"]);
        let open = vec![PathBuf::from(disk), "notes".into()];
        assert_eq!(one, (disk.into(), open, 2, Some("red".into()), true));
    }
    Ok(())
}
