use super::*;
use crate::{
    ChangeView, GitInspect,
    comparison::{
        self, Base, Scope,
        file::{Source, SubmoduleView, Target},
        whole,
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
        // As long as it was checked out, on Windows with CRLF: Git has to compare what is in it.
        let changed = fs::read_to_string(path.join("a"))?.replace("one", "two");
        fs::write(path.join("a"), changed)?;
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
    let listed = |view| whole::list(&top, view, &Base::Primary, Scope::WorkingTree);
    let list = |view| -> io::Result<String> {
        let files = listed(view)?.files.into_iter();
        Ok(files.map(|file| format!("{} ", file.path)).collect())
    };
    let patch = |view, path: &str| {
        let list = listed(view)?;
        let file = list.files.iter().find(|file| file.path == path).unwrap();
        list.whole.read(&top, file).map(|patch| patch.text)
    };
    let blame = |view| inspect_git(&top, view).map(|blame| blame.text);
    let (path, lines) = (Path::new("a"), None);
    type Read<'a> = (&'a str, &'a dyn Fn() -> io::Result<String>, &'a str);
    let reads: [Read; 17] = [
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
        ("list", &|| list(ChangeView::Unstaged), "a sub "),
        ("branch list", &|| list(ChangeView::Branch), "a sub "),
        ("list's file", &|| patch(ChangeView::Unstaged, "a"), "+two"),
        (
            "list's submodule",
            &|| patch(ChangeView::Unstaged, "sub"),
            "-dirty",
        ),
        ("branch file", &|| patch(ChangeView::Branch, "a"), "+two"),
        (
            "conflict",
            &|| {
                let file = comparison::file::conflict(&top, "a");
                Ok(file.err().unwrap().to_string())
            },
            "no longer matches",
        ),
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
fn off(filter: &str) -> Vec<String> {
    let options = [
        format!("filter.{filter}.clean="),
        format!("filter.{filter}.required=false"),
        "core.hooksPath=/dev/null".to_owned(),
    ];
    options
        .into_iter()
        .flat_map(|o| ["-c".to_owned(), o])
        .collect()
}

#[test]
fn a_filter_counts_as_the_user_s_only_where_git_says_so() -> io::Result<()> {
    let read = |listed: &str, scoped| {
        let mut filters = Filters::default();
        filters.add(listed.as_bytes(), scoped).map(|()| filters)
    };
    let listed = "system\0filter.lfs.process\nold\0global\0filter.lfs.process\ngit-lfs a=b\0\
        local\0filter.lfs.process\nevil\0worktree\0filter.own.smudge\nevil\0\
        command\0filter.lfs.clean\nmine\0";
    let off_now = read(listed, true)?.off(|_| true)?;
    assert_eq!(
        off_now.options,
        [
            "-c",
            "filter.lfs.process=git-lfs a=b",
            "-c",
            "filter.own.required=false",
            "-c",
            "filter.own.smudge=",
            "-c",
            "core.hooksPath=/dev/null",
        ]
    );
    // To compare a file, Git does not smudge it.
    assert!(off_now.filters.is_empty());
    // An old Git does not tell.
    let off_now = read("filter.own.clean\ntr a b\0", false)?.off(|_| true)?;
    assert_eq!(off_now.options, off("own"));
    assert_eq!(off_now.filters, ["own".to_owned()].into());
    Ok(())
}

#[test]
fn only_the_usual_commands_of_an_installed_program_run_for_a_repository() -> io::Result<()> {
    let run = |values: &[&str], also: &str, installed: bool| -> io::Result<bool> {
        let mut filters = Filters::default();
        for value in values {
            let listed = format!("local\0filter.lfs.clean\n{value}\0{also}");
            filters.add(listed.as_bytes(), true)?;
        }
        filters.off(|_| installed).map(|off| off.filters.is_empty())
    };
    let usual = [
        "git-lfs clean -- %f",
        "git-lfs smudge -- %f",
        "git-lfs smudge --skip -- %f",
        "git-lfs filter-process",
        "git-lfs filter-process --skip",
        r#""git-crypt" clean"#,
        r#""git-crypt" smudge"#,
        r#""git-crypt" clean --key-name=for_all-2"#,
    ];
    for value in usual {
        assert!(run(&[value], "", true)?, "{value}");
        assert!(!run(&[value], "", false)?, "{value}");
        for other in [
            format!("{value};evil"),
            format!("{value} "),
            format!(" {value}"),
            format!("./{value}"),
            value.replacen("git-", "git-x", 1),
        ] {
            assert!(!run(&[&other], "", true)?, "{other}");
        }
        // Another repository, as a submodule, has another command.
        assert!(!run(&[value, "evil"], "", true)? && !run(&["evil", value], "", true)?);
    }
    for value in [
        "",
        "git-lfs clean --config=evil -- %f",
        r#""git-crypt" clean --key-name=$(evil)"#,
        r#""/repo/git-crypt" clean"#,
        r#""python3" -m nbstripout"#,
    ] {
        assert!(!run(&[value], "", true)?, "{value}");
    }
    // Git LFS starts what an extension names, and also does so when the user set it up.
    let extension = "local\0lfs.Extension.spy.clean\nevil\0";
    assert!(!run(&[usual[0]], extension, true)?);
    assert!(run(&[usual[5]], extension, true)?);
    let mine = "global\0filter.lfs.clean\ngit-lfs clean -- %f\0global\0filter.up.clean\ntr a A\0";
    for (scope, runs) in [("local", false), ("global", true)] {
        let mut filters = Filters::default();
        let extension = extension.replace("local", scope);
        filters.add(format!("{mine}{extension}").as_bytes(), true)?;
        let now = filters.off(|_| true)?;
        assert_eq!(now.filters.is_empty(), runs, "{scope}");
        assert_eq!(now.options == off("lfs"), !runs, "{scope}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_program_in_the_repository_or_a_relative_folder_is_not_the_user_s() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir()?;
    let root = canonical_path(dir.path())?;
    let (repo, bin, linked) = (root.join("repo"), root.join("bin"), root.join("linked"));
    for dir in [&repo, &bin, &linked] {
        fs::create_dir(dir)?;
    }
    for dir in [&repo, &bin] {
        fs::write(dir.join("git-lfs"), "")?;
        fs::set_permissions(dir.join("git-lfs"), fs::Permissions::from_mode(0o755))?;
    }
    symlink(repo.join("git-lfs"), linked.join("git-lfs"))?;
    symlink("/bin/sh", repo.join("git-crypt"))?;
    let finds =
        |program: &str, dirs: &[&Path]| installed(program, &env::join_paths(dirs).unwrap(), &repo);
    let nowhere = root.join("nowhere");
    assert!(finds("git-lfs", &[&nowhere, &bin, Path::new("."), &repo]));
    for first in [&repo, &linked, Path::new("."), Path::new("")] {
        assert!(!finds("git-lfs", &[first, &bin]), "{first:?}");
    }
    assert!(!finds("git-crypt", &[&repo]) && !finds("git-crypt", &[&bin]));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_diff_that_refreshes_the_index_runs_no_hook_of_the_repository() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let top = canonical_path(dir.path())?.join("top");
    repository(&top, "none");
    let (hook, ran) = (
        top.join(".git/hooks/post-index-change"),
        top.join(".git/ran"),
    );
    fs::create_dir_all(hook.parent().unwrap())?;
    fs::write(&hook, format!("#!/bin/sh\necho >'{}'\n", ran.display()))?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    // Git finds only the time of the file to be another.
    let again = |time| -> io::Result<()> {
        let file = fs::File::options().write(true).open(top.join("a"))?;
        file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(time))
    };
    again(1_000_000)?;
    git(&top, &["diff"]);
    assert!(fs::remove_file(&ran).is_ok(), "Git ran no hook");
    again(2_000_000)?;
    assert_eq!(read_changes(&top, ChangeView::Unstaged)?.text, "");
    assert!(!ran.exists());
    Ok(())
}

#[test]
fn the_files_of_a_filter_that_does_not_run_are_named() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let top = canonical_path(dir.path())?.join("top");
    repository(&top, "outputs");
    let paths = ["a", " bé\n", "plain", "none"].map(PathBuf::from);
    let attributes = "* filter=outputs\nplain filter=other\nnone -filter\n";
    fs::write(top.join(".gitattributes"), attributes)?;
    assert!(unfiltered(&top, &paths)?.is_empty());
    let ran = top.join("ran");
    git(&top, &["config", "filter.outputs.clean", "echo > ran"]);
    assert_eq!(unfiltered(&top, &paths)?, paths[..2]);
    assert!(!ran.exists());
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
    let options = |path: &Path, nested| super::off(path, nested).map(|off| off.options);
    let none = &off("")[4..];
    assert_eq!(options(&top.join("folder"), true)?, off("inner"));
    assert_eq!(options(&top, false)?, none);
    #[cfg(unix)]
    {
        fs::rename(top.join("sub"), root.join("moved"))?;
        std::os::unix::fs::symlink(&top, top.join("sub"))?;
        assert_eq!(options(&top, true)?, none);
    }
    // Outside a repository there is nothing to turn off.
    assert_eq!(options(&root, true)?, none);
    Ok(())
}
