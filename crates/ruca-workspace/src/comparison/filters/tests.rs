use super::*;
use crate::{
    ChangeView, GitInspect,
    comparison::{
        self, Base, Scope,
        file::{Source, SubmoduleView, Target},
    },
    index::{conflict, submodule},
    inspect_git, read_changes,
};
use std::fs;

fn git(path: &Path, args: &[&str]) {
    let who = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
    let mut git = git::git(path);
    git.args(who)
        .args(["-c", "protocol.file.allow=always"])
        .args(args);
    git::checked(git.output().unwrap()).unwrap();
}

/// A repository with one file that Git has to put through `filter`.
fn repository(path: &Path, filter: &str) {
    fs::create_dir(path).unwrap();
    git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join(".gitattributes"), format!("* filter={filter}\n")).unwrap();
    fs::write(path.join("a"), "one\n").unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "first"]);
}

#[test]
fn no_read_starts_a_program_that_the_repository_or_a_submodule_names() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = canonical_path(dir.path())?;
    let (top, inner) = (root.join("top"), root.join("inner"));
    repository(&inner, "inner");
    repository(&top, "spy");
    git(&top, &["submodule", "--quiet", "add", "../inner", "sub"]);
    git(&top, &["commit", "-qm", "second"]);
    let sub = top.join("sub");
    let ran = root.join("ran");
    let shown = ran.display().to_string().replace('\\', "/");
    let started = || fs::remove_file(&ran).is_ok();
    let command = format!("echo >'{shown}'; cat");
    git(&sub, &["config", "filter.inner.process", &command]);
    // Named in a file that the repository's configuration takes in.
    git(&top, &["config", "include.path", "named"]);
    let named = format!("[filter \"spy\"]\n\tclean = \"{command}\"\n\trequired\n");
    fs::write(top.join(".git/named"), named)?;
    for path in [&top, &sub] {
        // As long as before: Git has to compare what is in it.
        fs::write(path.join("a"), "two\n")?;
        git(path, &["status"]);
        assert!(started(), "Git took no filter from the settings");
        let monitor = format!("echo >'{shown}'; printf 'token\\0'");
        git(path, &["config", "core.fsmonitor", &monitor]);
    }
    git(&top, &["ls-files"]);
    assert!(started(), "Git took no file monitor from the settings");

    let target = |path: &str, source| Target {
        path: path.into(),
        old_path: None,
        source,
    };
    let inside = Source::Submodule {
        root: "sub".into(),
        staged: false,
        view: SubmoduleView::Working,
    };
    let patch = |view| {
        let patch = comparison::review_patch(&top, view, &Base::Primary, Scope::WorkingTree);
        patch.map(|(_, patch)| patch.text)
    };
    let blame = |view| inspect_git(&top, view).map(|blame| blame.text);
    let (path, lines) = (Path::new("a"), None);
    type Read<'a> = (&'a str, &'a dyn Fn() -> io::Result<String>, &'a str);
    let reads: [Read; 13] = [
        (
            "status",
            &|| Ok(comparison::file::status(&top)?.text),
            "M a",
        ),
        (
            "summary",
            &|| Ok(read_changes(&top, ChangeView::Summary)?.text),
            "M a",
        ),
        (
            "unstaged",
            &|| Ok(read_changes(&top, ChangeView::Unstaged)?.text),
            "+two",
        ),
        (
            "branch",
            &|| Ok(read_changes(&top, ChangeView::Branch)?.text),
            "+two",
        ),
        (
            "staged",
            &|| Ok(read_changes(&top, ChangeView::Staged)?.text),
            "",
        ),
        ("patch", &|| patch(ChangeView::Unstaged), "+two"),
        ("branch patch", &|| patch(ChangeView::Branch), "+two"),
        (
            "file",
            &|| Ok(target("a", Source::Unstaged).read(&top)?.text),
            "+two",
        ),
        (
            "file inside",
            &|| Ok(target("sub/a", inside.clone()).read(&top)?.text),
            "+two",
        ),
        (
            "submodule",
            &|| {
                let status = submodule::expanded_status(&top, Path::new("sub"), false)?;
                Ok(serde_json::to_string(&status)?)
            },
            "modified",
        ),
        (
            "line",
            &|| blame(GitInspect::BlameLine { path, line: 1 }),
            "Not Committed Yet",
        ),
        (
            "blame",
            &|| blame(GitInspect::Blame { path, lines }),
            "Not Committed Yet",
        ),
        (
            "conflicts",
            &|| {
                Ok(format!(
                    "{} {}",
                    conflict::unmerged(&top)?.len(),
                    conflict::marker_size(&top, "a")?
                ))
            },
            "0 7",
        ),
    ];
    for (name, read, expected) in reads {
        let said = read()?;
        assert!(said.contains(expected), "{name}: {said}");
        assert!(!started(), "{name}");
    }
    git(&top, &["config", "filter.a=b.clean", &command]);
    let error = comparison::file::status(&top).err().unwrap().to_string();
    assert!(error.contains("filter.a=b.clean") && !started(), "{error}");
    Ok(())
}

/// What turns off a filter of which only the `clean` program is named.
fn off(filter: &str) -> [String; 4] {
    let filter = format!("filter.{filter}");
    let flag = || "-c".to_owned();
    [
        flag(),
        format!("{filter}.clean="),
        flag(),
        format!("{filter}.required=false"),
    ]
}

#[test]
fn a_filter_counts_as_the_user_s_only_where_git_says_so() -> io::Result<()> {
    let mut filters = Filters::default();
    let listed = "system\0filter.lfs.process\nold\0global\0filter.lfs.process\ngit-lfs a=b\0\
        global\0filter.lfs.required\ntrue\0local\0filter.lfs.process\nevil\0\
        local\0filter.lfs.required\nfalse\0worktree\0filter.own.required\0\
        worktree\0filter.own.smudge\nevil\0command\0filter.lfs.clean\nmine\0";
    filters.add(listed.as_bytes(), true)?;
    assert_eq!(
        filters.options()?,
        [
            "-c",
            "filter.lfs.process=git-lfs a=b",
            "-c",
            "filter.lfs.required=true",
            "-c",
            "filter.own.required=false",
            "-c",
            "filter.own.smudge=",
        ]
    );
    // An old Git does not tell.
    let mut filters = Filters::default();
    filters.add(b"filter.lfs.clean\ngit-lfs clean\0", false)?;
    assert_eq!(filters.options()?, off("lfs"));
    Ok(())
}

#[test]
fn a_submodule_is_found_from_a_folder_inside_and_a_link_leads_nowhere_twice() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = canonical_path(dir.path())?;
    let (top, inner) = (root.join("top"), root.join("inner"));
    repository(&inner, "inner");
    repository(&top, "top");
    git(&top, &["submodule", "--quiet", "add", "../inner", "sub"]);
    fs::create_dir(top.join("folder"))?;
    git(&top.join("sub"), &["config", "filter.inner.clean", "cat"]);
    assert_eq!(super::off(&top.join("folder"), true)?, off("inner"));
    assert!(super::off(&top, false)?.is_empty());
    #[cfg(unix)]
    {
        fs::rename(top.join("sub"), root.join("moved"))?;
        std::os::unix::fs::symlink(&top, top.join("sub"))?;
        assert!(super::off(&top, true)?.is_empty());
    }
    // Outside a repository there is nothing to turn off.
    assert!(super::off(&root, true)?.is_empty());
    Ok(())
}
