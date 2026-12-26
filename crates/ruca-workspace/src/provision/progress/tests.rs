use super::*;
use crate::{CloneTargetCheck, Store, canonical_path};
use std::{cell::Cell, fs, path::PathBuf};

#[test]
fn only_the_words_of_git_and_a_whole_percentage_are_progress() {
    let said = |line: &str| parse(line).map(|now| (now.phase, now.percent));
    assert_eq!(
        said("Receiving objects:  45% (450/1000), 12.30 MiB | 1.20 MiB/s"),
        Some(("Receiving objects", 45))
    );
    assert_eq!(
        said("remote: Counting objects: 100% (12/12), done."),
        Some(("Counting objects", 100))
    );
    for line in [
        "Receiving objects:  4",
        "Receiving objects: 101% (2/1)",
        "Receiving objects: many% (2/1)",
        "remote: Your account is blocked: 50% of it",
        "remote: remote: Counting objects: 1%",
    ] {
        assert_eq!(parse(line), None, "{line}");
    }
}

#[test]
fn a_failure_is_said_without_progress_and_without_a_login() {
    let said = b"Cloning into '/clones/.ruca-project-x'...\n\
        remote: Counting objects:  50% (1/2)\rremote: Counting objects: 100% (2/2), done.\n\
        remote: Use https://other:secret@mirror.example/a, it is\x1b[31m red.\n\
        fatal: could not read Password for 'https://ghp_secret@host.example': terminal prompts disabled\n";
    let shown = reason(said, "https://ghp_secret@host.example/owner/name.git");
    assert_eq!(
        shown,
        "remote: Use https://mirror.example/a, it is[31m red.\n\
        fatal: could not read Password for 'https://host.example': terminal prompts disabled"
    );
    // A token cut in two, a slash in a password, which Git takes for a path, and an SSH address.
    let long = format!("fatal: {} https://ghp_secret@host/", "x".repeat(480));
    assert!(!reason(long.as_bytes(), "https://host/a").contains("ghp"));
    let token = "https://host.example/a.git?private_token=secret";
    assert_eq!(
        reason(
            format!("fatal: unable to access '{token}/': no? try https://b/c?d again").as_bytes(),
            token,
        ),
        "fatal: unable to access 'https://host.example/a.git': no? try https://b/c again"
    );
    let odd = "https://me:pa/ss@host.example/name.git";
    let shown = reason(
        format!("fatal: unable to access '{odd}/': bad port").as_bytes(),
        odd,
    );
    assert_eq!(
        shown,
        "fatal: unable to access 'https://host.example/name.git/': bad port"
    );
    let shown = reason(
        b"me@host: Permission denied (publickey).",
        "me@host:a/b.git",
    );
    assert_eq!(shown, "host: Permission denied (publickey).");
    // Nothing is taken from an address without one.
    for plain in [
        "https://host:8443/a@v1/b.git",
        "https://host/a",
        "host:a/b@c.git",
    ] {
        assert_eq!(login(plain), None, "{plain}");
        assert_eq!(reason(plain.as_bytes(), plain), plain);
    }
}

fn source(root: &Path) -> io::Result<PathBuf> {
    let source = root.join("source");
    fs::create_dir(&source)?;
    fs::write(source.join("file"), "text")?;
    let run = |args: &[&str]| git::checked(git::git(&source).args(args).output()?);
    run(&["init", "-q", "-b", "main"])?;
    run(&["add", "."])?;
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    run(&[&who[..], &["commit", "-qm", "first"]].concat())?;
    Ok(source)
}

#[test]
fn a_clone_says_how_far_it_is_and_takes_another_name() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let url = source(&root)?.display().to_string();
    let clones = root.join("clones");
    fs::create_dir(&clones)?;
    let store = Store::new(root.join("profile"));
    // What is there is no clone of it, and stays as it is.
    fs::create_dir(clones.join("source"))?;
    fs::write(clones.join("source/mine"), "kept")?;
    let suggested = |folder| {
        Ok::<_, io::Error>(match store.check_clone_target(&url, &clones, folder)? {
            CloneTargetCheck::Free { .. } => None,
            CloneTargetCheck::Taken {
                suggested_folder_name,
                ..
            } => suggested_folder_name,
        })
    };
    assert!(store.clone_under(&url, &clones, None).is_err());
    let name = suggested(None)?.unwrap();
    let (never, heard) = (AtomicBool::new(false), Cell::new(None));
    let mut hear = |now| heard.set(Some(now));
    let made = store.clone_until(&url, &clones, Some(&name), &never, &mut hear)?;
    assert_eq!(made.path, clones.join(&name));
    assert_eq!(fs::read_to_string(made.path.join("file"))?, "text");
    assert_eq!(heard.get().map(|now| now.percent), Some(100));
    assert_eq!(fs::read_to_string(clones.join("source/mine"))?, "kept");
    // The same clone again is the project that is there.
    assert_eq!(suggested(Some(&name))?, None);
    assert_eq!(store.clone_under(&url, &clones, Some(&name))?, made);
    assert_eq!(fs::read_dir(&clones)?.count(), 2);
    for bad in ["../out", "a/b", ".git", "a\nb", "-", ".."] {
        let refused = store.clone_under(&url, &clones, Some(bad)).is_err();
        assert_eq!(refused, bad != "-", "{bad}");
    }
    Ok(())
}

/// Where the disk takes both spellings of a Hangul name for one, so does Ruca.
#[test]
fn a_hangul_folder_is_found_in_either_spelling() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let url = source(&root)?.display().to_string();
    let store = Store::new(root.join("profile"));
    let (whole, parts) = ("한글", "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}");
    let first = store.clone_under(&url, &root, Some(parts))?;
    assert_eq!(first.path, canonical_path(&root.join(parts))?);
    let second = store.clone_under(&url, &root, Some(whole))?;
    let one = fs::read_dir(&root)?.count() == 3;
    assert_eq!(first == second, one);
    assert_eq!(store.list()?.len(), if one { 1 } else { 2 });
    Ok(())
}

#[test]
fn an_address_names_no_program_and_no_option() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::new(temp.path().join("profile"));
    let ran = temp.path().join("ran");
    let ran = ran.display();
    for address in [
        format!("ext::sh -c \"touch {ran}\""),
        format!("ext::sh://-c%20touch%20{ran}/a"),
        format!("--upload-pack=touch {ran}"),
        format!("-uhost:touch {ran}"),
        format!("ssh://-oProxyCommand=touch {ran}/a"),
        format!("ssh://me@-oProxyCommand=touch%20{ran}/a"),
        format!("-oProxyCommand=touch {ran}:a/b"),
        "fd::17/a".into(),
        "https://host.example/a\nb".into(),
    ] {
        let failed = store.clone_under(&address, temp.path(), Some("clone"));
        assert!(failed.is_err(), "{address}");
        assert!(!temp.path().join("ran").exists(), "{address}");
        let left = fs::read_dir(temp.path()).unwrap().flatten();
        let left: Vec<_> = left.map(|entry| entry.file_name()).collect();
        assert!(left.iter().all(|name| name == "profile"), "{left:?}");
    }
}
