use super::*;
use crate::github::service_test::{Request, serve_raw};
use serde_json::json;

fn revision(base: &str, head: &str) -> Revision {
    let item = json!({"id":42,"number":7,"head":{"sha":head},
        "base":{"sha":base,"repo":{"full_name":"owner/repo"}}});
    Revision::from_item("owner/repo", 7, &item).unwrap()
}

fn row(status: &str, path: &str) -> File {
    listed(
        &json!({"filename":path,"status":status,"sha":"c".repeat(40),
        "additions":4000,"deletions":0}),
    )
    .unwrap()
}

fn numbered(range: std::ops::Range<u32>) -> String {
    range.map(|n| format!("line {n}\n")).collect()
}

fn run(path: &Path, args: &[&str]) -> String {
    let mut git = git::git(path);
    git.args(["-c", "user.name=Test", "-c", "commit.gpgSign=false"]);
    git.args(["-c", "user.email=test@example.invalid"]);
    let out = git::checked(git.args(args).output().unwrap()).unwrap();
    String::from_utf8(out).unwrap().trim().to_owned()
}

/// A branch that left main before main went on, and the commits of both.
fn repo() -> (tempfile::TempDir, std::path::PathBuf, Revision) {
    let tmp = tempfile::tempdir().unwrap();
    let path = crate::canonical_path(tmp.path()).unwrap();
    let git = |args: &[&str]| run(&path, args);
    let write = |name: &str, text: &str| fs::write(path.join(name), text).unwrap();
    let commit = || {
        git(&["add", "-A"]);
        git(&["commit", "-qm", "Change"]);
        git(&["rev-parse", "HEAD"])
    };
    git(&["init", "-q", "-b", "main"]);
    // The user's own Git shows more around a change than GitHub does.
    git(&["config", "diff.context", "9"]);
    write("old name.txt", &numbered(0..60));
    commit();
    git(&["switch", "-qc", "topic"]);
    git(&["mv", "old name.txt", "new name.txt"]);
    write(
        "new name.txt",
        &numbered(0..60)
            .replace("line 20\n", "changed\n")
            .replace("line 29\n", ""),
    );
    let head = commit();
    git(&["switch", "-q", "main"]);
    write("old name.txt", &numbered(0..61));
    let base = commit();
    let revision = revision(&base, &head);
    (tmp, path, revision)
}

fn renamed() -> File {
    File {
        old_path: Some("old name.txt".to_owned()),
        ..row("renamed", "new name.txt")
    }
}

#[test]
fn a_row_keeps_what_github_says_of_the_file_and_its_patch() {
    let file = listed(
        &json!({"filename":"b","previous_filename":"a","status":"renamed",
        "sha":"5e","additions":1,"deletions":2,"patch":"@@ -1 +1 @@\n-a\n+b"}),
    )
    .unwrap();
    assert_eq!((&*file.path, file.old_path.as_deref()), ("b", Some("a")));
    assert_eq!((file.lines, &*file.record), (Some((1, 2)), "renamed 5e"));
    let shown = revision(&"b".repeat(40), &"a".repeat(40))
        .file_patch(Path::new("nowhere"), &file)
        .unwrap();
    assert_eq!(shown.text, "@@ -1 +1 @@\n-a\n+b\n");
    assert!(listed(&json!({"status":"added"})).is_none());
}

#[test]
fn a_patch_left_out_comes_from_local_commits_with_the_lines_github_has() {
    let (_tmp, path, revision) = repo();
    let changes = revision.file_patch(&path, &renamed()).unwrap();
    let headers: Vec<_> = (changes.text.lines())
        .filter(|line| line.starts_with("@@"))
        .collect();
    // Against the commit where the branch left main, not main as it is now.
    assert_eq!(headers.len(), 2, "{}", changes.text);
    assert!(
        headers[0].starts_with("@@ -18,7 +18,7 @@"),
        "{}",
        changes.text
    );
    assert!(
        headers[1].starts_with("@@ -27,7 +27,6 @@"),
        "{}",
        changes.text
    );
    assert!(changes.text.starts_with("@@ ") && !changes.truncated);
    // Something else in the place of the file is of this repository only.
    let (file, other) = ("topic:new name.txt", "main:old name.txt");
    run(&path, &["replace", file, other]);
    let again = revision.file_patch(&path, &renamed()).unwrap();
    assert_eq!(again.text, changes.text);
}

#[test]
fn a_local_patch_has_the_lines_around_it_that_github_shows_or_there_is_none() {
    let tmp = tempfile::tempdir().unwrap();
    let path = crate::canonical_path(tmp.path()).unwrap();
    run(&path, &["init", "-q", "-b", "main"]);
    run(&path, &["config", "diff.indentHeuristic", "false"]);
    let block = |name: &str| format!("\n/*\n * {name}\n */\n{name}\n");
    let commit = |text: String| {
        fs::write(path.join("f"), text).unwrap();
        run(&path, &["add", "f"]);
        run(&path, &["commit", "-qm", "Change"]);
        run(&path, &["rev-parse", "HEAD"])
    };
    let base = commit(format!("a\n{}", block("c")));
    let head = commit(format!("a\n{}{}", block("b"), block("c")));
    let revision = revision(&base, &head);
    let text = revision.file_patch(&path, &row("modified", "f"));
    let text = text.unwrap().text;
    // Without the last line, on which GitHub would refuse a comment.
    assert!(text.starts_with("@@ -1,5 +1,10 @@\n a\n \n+/*\n"), "{text}");

    let mut git = comparison::command(&path);
    git.env("GIT_DIFF_OPTS", "--unified=0").arg("diff");
    let output = file::around(&mut git).args([&base, &head]).output();
    let text = String::from_utf8(output.unwrap().stdout).unwrap();
    assert!(text.contains("@@ -1,5 +1,10 @@\n"), "{text}");

    // Of a part of the history Git finds an older merge base than GitHub.
    let pull = || file::pull(&path, [&base, &head], "f", None);
    assert!(pull().is_ok());
    fs::write(path.join(".git/shallow"), format!("{base}\n")).unwrap();
    assert!(pull().is_err());
}

fn fetch(file: &File, replies: Vec<(u16, Vec<u8>)>) -> (io::Result<Changes>, Vec<Request>) {
    let replies = replies.into_iter().map(|(s, body)| (s, vec![], body));
    serve_raw(replies.collect(), |origin| {
        revision(&"b".repeat(40), &"a".repeat(40)).fetch_patch(
            &format!("{origin}/repos/owner/repo"),
            Some("local-test"),
            file,
        )
    })
}

/// What GitHub says of a file: the object of the link itself, if it is one.
fn object(id: &str) -> (u16, Vec<u8>) {
    (
        200,
        json!({"type":"file","sha":id}).to_string().into_bytes(),
    )
}

#[test]
fn a_patch_whose_commits_are_not_here_is_made_from_both_versions_on_github() {
    let mut file = renamed();
    file.path = "a#b?/new\n100%.txt".to_owned();
    file.record = "renamed 814f4a422927b82f5f8a43f8fab6d3839e3983f2".to_owned();
    let left = json!({"merge_base_commit":{"sha":"d".repeat(40)}});
    let (old, new) = ("one\r\ntwo\n", "one\ntwo\n");
    let replies = vec![
        (200, left.to_string().into_bytes()),
        object("820afe59c1653a8dc2e4dea8be8d5e4eda6a5b19"),
        (200, old.into()),
        (200, new.into()),
    ];
    let (changes, requests) = fetch(&file, replies);
    let changes = changes.unwrap();
    // The line endings count, whatever Git on this computer does with them.
    assert_eq!(
        hunks(&changes.text),
        "@@ -1,2 +1,2 @@\n-one\r\n+one\n two\n"
    );
    let targets: Vec<_> = requests.iter().map(|r| r.target.as_str()).collect();
    let (a, b, d) = ("a".repeat(40), "b".repeat(40), "d".repeat(40));
    assert_eq!(
        targets,
        [
            format!("/repos/owner/repo/compare/{b}...{a}?per_page=1&page=2"),
            format!("/repos/owner/repo/contents/old%20name.txt?ref={d}"),
            format!("/repos/owner/repo/contents/old%20name.txt?ref={d}"),
            format!("/repos/owner/repo/contents/a%23b%3F/new%0A100%25.txt?ref={a}"),
        ]
    );
    assert!(requests.iter().all(|r| r.method == "GET"));
    assert!(requests[1].headers.contains("vnd.github.object"));
    assert!(requests[2].headers.contains("vnd.github.raw"));
}

#[test]
fn a_new_or_deleted_file_has_one_version_and_an_error_is_passed_on() {
    let mut file = row("added", "new");
    let sent = || vec![(200, "a\nb\n".into())];
    // GitHub follows a link, whose own text is what the pull request changes.
    let (changes, _) = fetch(&file, sent());
    assert!(changes.is_err_and(|error| error.to_string().contains("happens with links")));
    file.record = "added 422c2b7ab3b3c668038da977e4e93a5fc623169c".to_owned();
    let (changes, requests) = fetch(&file, sent());
    assert_eq!(hunks(&changes.unwrap().text), "@@ -0,0 +1,2 @@\n+a\n+b\n");
    assert_eq!(requests.len(), 1);
    let left = json!({"merge_base_commit":{"sha":"d".repeat(40)}}).to_string();
    let replies = |id: &str, text: &[u8]| {
        let left = left.clone().into_bytes();
        vec![(200, left), object(id), (200, text.to_vec())]
    };
    let was = replies("20b5be91886d0b6f26dc98a225c0dac05fe2c86e", b"a\0b");
    let (changes, _) = fetch(&row("removed", "old"), was);
    assert!(hunks(&changes.unwrap().text).starts_with("Binary files "));
    // A link that was there before leads to a file too: a deleted one, and one that became a file.
    let link = "1a010b1c0f081b2e8901d55307a15c29ff30af0e";
    let (changes, _) = fetch(&row("removed", "old"), replies(link, b"a\nb\n"));
    assert!(changes.is_err_and(|error| error.to_string().contains("happens with links")));
    let mut file = row("modified", "old");
    file.record = "modified 422c2b7ab3b3c668038da977e4e93a5fc623169c".to_owned();
    let mut both = replies(link, b"target\n");
    both.push((200, "a\nb\n".into()));
    let (changes, _) = fetch(&file, both);
    assert!(changes.is_err_and(|error| error.to_string().contains("happens with links")));
    let (changes, _) = fetch(&row("modified", "x"), vec![(403, b"{}".to_vec())]);
    assert!(changes.is_err_and(|error| error.to_string().contains("HTTP 403")));
    let (changes, requests) = fetch(&row("added", "a/../../user"), vec![]);
    assert!(changes.is_err() && requests.is_empty());
    let (changes, _) = fetch(&row("modified", "x"), vec![(200, b"{}".to_vec())]);
    assert!(changes.is_err_and(|error| error.to_string().contains("left its base")));
}

#[test]
fn a_picture_has_the_versions_that_the_change_leaves() {
    let revision = revision(&"b".repeat(40), &"a".repeat(40));
    let sides = |status| {
        let file = File {
            old_path: (status == "renamed").then(|| "old.png".to_owned()),
            ..row(status, "a.png")
        };
        revision.picture(&file).map(|side| match side {
            Some(Side::Pull { base, path, .. }) => Some((base.is_some(), path)),
            _ => None,
        })
    };
    let side = |base, path: &str| Some((base, path.to_owned()));
    assert_eq!(sides("added"), [None, side(false, "a.png")]);
    assert_eq!(sides("removed"), [side(true, "a.png"), None]);
    assert_eq!(
        sides("renamed"),
        [side(true, "old.png"), side(false, "a.png")]
    );
}
