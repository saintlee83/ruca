use super::*;
use crate::terminal::cells::sample;
use std::io;

/// Two workspaces beside each other, and one inside the first.
struct Tree {
    _temp: tempfile::TempDir,
    root: PathBuf,
    scope: Scope,
}

fn tree() -> io::Result<Tree> {
    let temp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(temp.path())?;
    for file in [
        "here/a.rs",
        "here/src/b.rs",
        "here/.trees/inner/a.rs",
        "there/a.rs",
        "there/only.rs",
        "there/docs/c.md",
        "there/.git/config",
        "there-2/a.rs",
        "outside/a.rs",
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, "one\ntwo\n")?;
    }
    let scope = Scope {
        here: root.join("here"),
        cwd: root.join("here"),
        home: Some(root.clone()),
        others: vec![root.join("there"), root.join("here/.trees/inner")],
    };
    Ok(Tree {
        _temp: temp,
        root,
        scope,
    })
}

/// The workspace, the path in it with its line, and whether it is a folder.
fn leads(scope: &Scope, word: &str) -> Option<(String, String, bool)> {
    let line = |source: Source| {
        let at = source
            .position
            .map(|at| format!(":{}:{}", at.line, at.column));
        let path = source.path.to_string_lossy().replace('\\', "/");
        path + &at.unwrap_or_default()
    };
    match super::super::at(&sample(word), 0, Some(scope))?.1 {
        Link::File(source) => Some((String::new(), line(source), false)),
        Link::Place(place) => {
            let name = place.workspace.file_name().unwrap().to_string_lossy();
            Some((name.into_owned(), line(place.source), place.folder))
        }
        Link::Url(url) => panic!("{url}"),
    }
}

#[test]
fn a_path_leads_into_the_innermost_workspace_that_holds_it_and_nowhere_else() -> io::Result<()> {
    let Tree {
        _temp,
        root,
        mut scope,
    } = tree()?;
    let full = |path: &str| root.join(path).display().to_string();
    let found = |workspace: &str, path: &str, folder| Some((workspace.into(), path.into(), folder));
    for (word, target) in [
        // Here, as before; and folders, which have no lines.
        ("a.rs:2:3".into(), found("", "a.rs:2:3", false)),
        (full("here/src/b.rs"), found("", "src/b.rs", false)),
        ("src".into(), found("here", "src", true)),
        ("./src/".into(), found("here", "src", true)),
        ("src/../src".into(), found("here", "src", true)),
        (full("here"), found("here", "", true)),
        ("src:3".into(), None),
        // In another one: named in full, from here, or from home.
        (full("there/a.rs:2"), found("there", "a.rs:2:1", false)),
        (full("there/docs/"), found("there", "docs", true)),
        (full("there"), found("there", "", true)),
        (
            "../there/docs/c.md:2".into(),
            found("there", "docs/c.md:2:1", false),
        ),
        ("~/there/a.rs".into(), found("there", "a.rs", false)),
        ("~//there/docs".into(), found("there", "docs", true)),
        (".trees/inner/a.rs".into(), found("inner", "a.rs", false)),
        // Files of no workspace, or that nothing shows.
        (full("outside/a.rs"), None),
        (full("there-2/a.rs"), None),
        ("../outside/a.rs".into(), None),
        ("~/outside/a.rs".into(), None),
        ("~".into(), None),
        ("~there/a.rs".into(), None),
        (full("there/.git/config"), None),
        ("../there/.git".into(), None),
        (full("there/missing.rs"), None),
        // One that is only in another workspace is not looked for there.
        ("only.rs".into(), None),
        // The prompt of a shell on another machine.
        ("user@host:~/there/a.rs".into(), None),
        (format!("host:{}", full("there/a.rs")), None),
        // Nor is a folder elsewhere looked into on the way.
        (full("outside/../there/a.rs"), None),
    ] {
        assert_eq!(leads(&scope, &word), target, "{word}");
    }
    // After `cd` a name both workspaces have is the one of the shell's folder.
    scope.cwd = root.join("there/docs");
    assert_eq!(leads(&scope, "../a.rs"), found("there", "a.rs", false));
    assert_eq!(leads(&scope, "a.rs"), None);
    let git = " rename docs/{b.md => c.md} (100%)";
    let line = sample(git);
    let link = super::super::at(&line, 10, Some(&scope)).unwrap().1;
    assert!(matches!(link, Link::Place(place) if place.source.path == Path::new("docs/c.md")));
    scope.home = None;
    assert_eq!(leads(&scope, "~/there/a.rs"), None);
    Ok(())
}

#[cfg(unix)]
#[test]
fn no_link_on_the_disk_is_followed() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let Tree { _temp, root, scope } = tree()?;
    fs::create_dir_all(root.join("outside/x/y"))?;
    symlink(root.join("outside"), root.join("there/out"))?;
    symlink(root.join("outside/a.rs"), root.join("here/alias.rs"))?;
    symlink(root.join("there/docs"), root.join("here/docs"))?;
    symlink(root.join("outside/x/y"), root.join("here/away"))?;
    symlink(root.join("here/src"), root.join("here/again"))?;
    // Where the disk tells the two apart, this link leads to its own name in lower case.
    #[cfg(target_os = "linux")]
    symlink(root.join("here/src"), root.join("here/SRC"))?;
    for word in [
        "../there/out",
        "../there/out/a.rs",
        "alias.rs",
        "docs",
        "docs/c.md",
        // Nor one that stays in the workspace, as the editor opens none.
        "again",
        "again/b.rs",
        #[cfg(target_os = "linux")]
        "SRC/b.rs",
        // Where the system goes is not where the name alone says.
        "away/../../there/a.rs",
    ] {
        assert_eq!(leads(&scope, word), None, "{word}");
    }
    Ok(())
}

/// The disk of a Mac takes a name in either case, and with its letters whole or taken apart.
#[cfg(target_os = "macos")]
#[test]
fn a_name_spelled_otherwise_leads_to_the_one_on_the_disk() -> io::Result<()> {
    let Tree {
        _temp,
        root,
        mut scope,
    } = tree()?;
    let apart: String = "한글".nfd().collect();
    fs::create_dir(root.join("here").join(&apart))?;
    fs::write(root.join("here").join(&apart).join("a.rs"), "")?;
    let name = |link: Option<Link>| match link {
        Some(Link::File(source)) => source.path,
        Some(Link::Place(place)) => place.source.path,
        other => panic!("{other:?}"),
    };
    for word in ["한글/a.rs", &format!("{apart}/a.rs")] {
        let path = name(scope.resolve(word));
        assert_eq!(path.to_str(), Some(&*format!("{apart}/a.rs")));
    }
    assert_eq!(name(scope.resolve("한글")).to_str(), Some(&*apart));
    if root.join("HERE").exists() {
        assert_eq!(name(scope.resolve("SRC")).to_str(), Some("src"));
        let full = root.join("THERE/docs/C.md");
        let Some(Link::Place(place)) = scope.resolve(full.to_str().unwrap()) else {
            panic!("{full:?}");
        };
        // The workspace keeps the name that Ruca knows it by.
        assert_eq!(place.workspace, root.join("there"));
        assert_eq!(place.source.path, Path::new("docs/c.md"));
    }
    // The workspace itself, too.
    let made = root.join(&apart);
    fs::create_dir_all(made.join("src"))?;
    scope.others.push(made.clone());
    let Some(Link::Place(place)) = scope.resolve("~/한글/src") else {
        panic!("composed");
    };
    assert_eq!((place.workspace, place.folder), (made, true));
    Ok(())
}

/// Elsewhere these are two names, and each leads to its own.
#[cfg(target_os = "linux")]
#[test]
fn names_that_the_disk_tells_apart_are_two_workspaces() -> io::Result<()> {
    let Tree {
        _temp,
        root,
        mut scope,
    } = tree()?;
    let apart: String = "한글".nfd().collect();
    for name in ["THERE", "한글", &apart] {
        fs::create_dir(root.join(name))?;
        fs::write(root.join(name).join("only.rs"), "")?;
        scope.others.push(root.join(name));
    }
    fs::write(root.join("THERE/upper.rs"), "")?;
    for name in ["there", "THERE", "한글", &apart] {
        let word = format!("~/{name}/only.rs");
        let found = Some((name.to_owned(), "only.rs".to_owned(), false));
        assert_eq!(leads(&scope, &word), found, "{word}");
    }
    assert_eq!(leads(&scope, "~/there/upper.rs"), None);
    Ok(())
}
