use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_artifacts::{Artifacts, Document, MAX_CHUNK, read_document};
use std::{
    io,
    path::Path,
    sync::{Arc, Barrier},
};
fn doc(content: &str) -> Document<'_> {
    Document {
        filename: "report.md",
        title: Some("Report"),
        mime: "text/markdown",
        content,
    }
}
#[test]
fn concurrent_updates_paging_republish_and_stale_chunks() {
    let profile = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let db = Arc::new(Artifacts::at(profile.path(), repo.path()).unwrap());
    assert!(db.list(None, 10).unwrap().artifacts.is_empty());
    let a = db.publish("local/path", &doc("한글 report")).unwrap();
    assert_eq!(a.revision, 1);
    assert_eq!(
        db.publish("local/path", &doc("한글 report")).unwrap().slug,
        a.slug
    );
    assert!(db.publish("local/path", &doc("other")).is_err());
    let chunk = db.read(&a.slug, 1, 0, 4).unwrap();
    assert_eq!(
        STANDARD.decode(chunk.data_base64).unwrap(),
        "한글".as_bytes()[0..4]
    );
    assert_eq!(chunk.next_offset, Some(4));
    let barrier = Arc::new(Barrier::new(2));
    let jobs = ["alpha", "beta"].map(|text| {
        let (db, go, slug) = (Arc::clone(&db), Arc::clone(&barrier), a.slug.clone());
        std::thread::spawn(move || {
            go.wait();
            db.update(&slug, 1, &doc(text)).map(|m| (text, m))
        })
    });
    let results = jobs.map(|j| j.join().unwrap());
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let (text, new) = results.into_iter().find_map(Result::ok).unwrap();
    assert_eq!(new.revision, 2);
    assert_eq!(db.update(&a.slug, 1, &doc(text)).unwrap().revision, 2);
    assert_eq!(
        db.read(&a.slug, 1, 4, MAX_CHUNK).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    db.publish("two", &doc("2")).unwrap();
    let first = db.list(None, 1).unwrap();
    let second = db.list(first.next_cursor.as_deref(), 1).unwrap();
    assert_eq!(second.artifacts.len(), 1);
    assert_ne!(first.artifacts[0].slug, second.artifacts[0].slug);
    assert!(second.next_cursor.is_none());
    assert!(db.unpublish(&a.slug, 1).is_err());
    db.unpublish(&a.slug, 2).unwrap();
    db.unpublish(&a.slug, 2).unwrap();
    assert_eq!(
        db.show(&a.slug).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    let new = db.publish("local/path", &doc("again")).unwrap();
    assert_ne!(a.slug, new.slug);
    assert_eq!(db.lookup("local/path").unwrap().slug, new.slug);
    let foreign = tempfile::tempdir().unwrap();
    assert!(
        Artifacts::at(profile.path(), foreign.path())
            .unwrap()
            .show(&new.slug)
            .is_err()
    );
}
#[test]
fn snapshots_are_bounded_and_document_selection_does_not_follow_links() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("qa.md"), "# QA").unwrap();
    std::fs::write(tmp.path().join("outside.md"), "private").unwrap();
    assert_eq!(read_document(&root, Path::new("qa.md")).unwrap().2, "# QA");
    assert!(read_document(&root, Path::new("../outside.md")).is_err());
    // macOS and Windows find `.git` under this name.
    std::fs::create_dir(root.join(".Git")).unwrap();
    std::fs::write(root.join(".Git/qa.md"), "# QA").unwrap();
    assert!(read_document(&root, Path::new(".Git/qa.md")).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tmp.path().join("outside.md"), root.join("link.md")).unwrap();
        assert!(read_document(&root, Path::new("link.md")).is_err());
    }
    let profile = tempfile::tempdir().unwrap();
    let db = Artifacts::at(profile.path(), &root).unwrap();
    assert!(
        db.publish("source", &doc(&"x".repeat(ruca_artifacts::MAX_BYTES + 1)))
            .is_err()
    );
    let asset = db.publish("source", &doc("baseline")).unwrap();
    std::fs::rename(&root, tmp.path().join("retained")).unwrap();
    std::fs::create_dir(&root).unwrap();
    assert!(
        Artifacts::at(profile.path(), &root)
            .unwrap()
            .show(&asset.slug)
            .is_err()
    );
}

#[test]
fn concurrent_public_links_reuse_one_token_and_remain_separate_from_the_paired_artifact() {
    use ruca_artifacts::PublicOrigin;
    let profile = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let db = Arc::new(Artifacts::at(profile.path(), root.path()).unwrap());
    let foreign = Artifacts::at(profile.path(), second.path()).unwrap();
    let epoch = uuid::Uuid::new_v4().to_string();
    let next = uuid::Uuid::new_v4().to_string();
    let origin = PublicOrigin::parse("https://guest.example.invalid").unwrap();
    let other = PublicOrigin::parse("https://other.example.invalid").unwrap();
    let id = db.publish("key", &doc("alpha")).unwrap().slug;
    let barrier = Barrier::new(6);
    let issued = std::thread::scope(|s| {
        let handles = (0..6)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    db.share(&id, 1, &origin, 80, &epoch).unwrap().share_url
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(issued.iter().all(|u| u == &issued[0]));
    let receipt = db.shared_link("key", &epoch).unwrap().unwrap().share_id;
    let token = issued[0].rsplit_once('/').unwrap().1;
    assert_ne!(token, id);
    assert!(db.share(&id, 1, &other, 100, &epoch).is_err());
    assert!(
        foreign
            .public_document(token, &origin, &epoch, || panic!("foreign scope"))
            .unwrap()
            .is_none()
    );
    assert!(
        db.public_document(token, &other, &epoch, || panic!("foreign origin"))
            .unwrap()
            .is_none()
    );
    assert!(
        db.public_document(token, &origin, &next, || panic!("foreign registration"))
            .unwrap()
            .is_none()
    );
    assert!(
        db.public_document(token, &origin, &epoch, || Ok(false))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db.public_document(token, &origin, &epoch, || Ok(true))
            .unwrap()
            .unwrap()
            .body,
        b"alpha"
    );
    db.update(&id, 1, &doc("beta")).unwrap();
    assert!(db.unshare(&id, 1, &receipt, &epoch).is_err());
    assert_eq!(db.shared_link("key", &epoch).unwrap().unwrap().revision, 2);
    // Revocation which lands between token lookup and document retrieval must win.
    assert!(
        db.public_document(token, &origin, &epoch, || {
            db.unshare(&id, 2, &receipt, &epoch)?;
            Ok(true)
        })
        .unwrap()
        .is_none()
    );
    assert!(!db.unshare(&id, 2, &receipt, &epoch).unwrap());
    let fresh = db.share(&id, 2, &origin, 30, &epoch).unwrap();
    assert_ne!(issued[0], fresh.share_url);
    assert!(db.unshare(&id, 2, &receipt, &epoch).is_err());
    assert_eq!(
        db.shared_link("key", &epoch).unwrap().unwrap().share_id,
        fresh.share_id
    );
    db.unpublish(&id, 2).unwrap();
    assert!(db.shared_link("key", &epoch).unwrap().is_none());
    let id2 = db.publish("key", &doc("new")).unwrap().slug;
    assert_ne!(id, id2);
    assert!(
        db.public_document(
            fresh.share_url.rsplit_once('/').unwrap().1,
            &origin,
            &epoch,
            || panic!("retired document")
        )
        .unwrap()
        .is_none()
    );
    for s in [
        "http://public.example.invalid",
        "https://user:secret@guest.invalid",
        "https://guest.invalid/x",
        "file:///tmp",
        "https://guest.invalid/#private",
    ] {
        assert!(PublicOrigin::parse(s).is_err(), "{s}");
    }
}

#[test]
fn existing_snapshot_database_is_readable_before_public_link_migration() {
    let profile = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let db = Artifacts::at(profile.path(), root.path()).unwrap();
    let id = db.publish("legacy", &doc("retained")).unwrap().slug;
    let c = rusqlite::Connection::open(profile.path().join("published-artifacts.sqlite3")).unwrap();
    c.execute("DROP TABLE artifact_public_links", []).unwrap();
    let epoch = uuid::Uuid::new_v4().to_string();
    assert_eq!(db.show(&id).unwrap().revision, 1);
    assert!(db.shared_link("legacy", &epoch).unwrap().is_none());
    let found: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='artifact_public_links')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!found);
    let origin = ruca_artifacts::PublicOrigin::parse("http://[::1]:8754").unwrap();
    assert!(origin.matches_authority("[::1]:8754"));
    assert!(db.share(&id, 1, &origin, 30, &epoch).is_ok());
}

/// The database of a folder with its scope there, and a way to say that its disk had had another
/// number until now. `None` if this disk does not say when a folder was made.
struct Disk {
    db: rusqlite::Connection,
    scope: Vec<u8>,
}
impl Disk {
    fn of(profile: &Path, repo: &Path) -> Option<Self> {
        if repo.metadata().unwrap().created().is_err() {
            eprintln!("skipped: this disk does not say when a folder was made");
            return None;
        }
        let db = rusqlite::Connection::open(profile.join("published-artifacts.sqlite3")).unwrap();
        let scope = db
            .query_row("SELECT scope FROM artifacts", [], |r| r.get(0))
            .unwrap();
        Some(Self { db, scope })
    }
    fn renumber(&self, number: u8) {
        let other = [&[number], &self.scope[..]].concat();
        let tables =
            "SELECT name FROM sqlite_master WHERE type='table' AND sql LIKE '%(scope BLOB%'";
        let mut tables = self.db.prepare(tables).unwrap();
        for table in tables.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            let set = format!("UPDATE {} SET scope=?1 WHERE scope=?2", table.unwrap());
            self.db
                .execute(&set, rusqlite::params![other, self.scope])
                .unwrap();
        }
    }
    fn stored(&self) -> i64 {
        let count = "SELECT COUNT(*) FROM artifacts";
        self.db.query_row(count, [], |r| r.get(0)).unwrap()
    }
}
fn slugs(artifacts: &Artifacts) -> Vec<String> {
    let listed = artifacts.list(None, 10).unwrap().artifacts;
    listed.into_iter().map(|row| row.slug).collect()
}

#[test]
fn artifacts_follow_their_folder_to_a_new_number_of_its_disk() {
    let (profile, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(repo.path().join(".git"), "gitdir: elsewhere").unwrap();
    let open = || Artifacts::at(profile.path(), repo.path()).unwrap();
    let first = open().publish("a", &doc("A")).unwrap();
    let Some(disk) = Disk::of(profile.path(), repo.path()) else {
        return;
    };
    disk.renumber(b'9');
    assert_eq!(slugs(&open()), [first.slug.as_str()]);
    assert_eq!(
        open().update(&first.slug, 1, &doc("B")).unwrap().revision,
        2
    );

    // What an earlier Ruca published gets its times with the first look.
    let forget = || disk.db.execute("DROP TABLE artifact_folders", []).unwrap();
    forget();
    assert_eq!(slugs(&open()), [first.slug.as_str()]);
    disk.renumber(b'9');
    assert_eq!(slugs(&open()), [first.slug.as_str()]);

    // An earlier Ruca published the same file again before this one looked.
    disk.renumber(b'9');
    let again = "INSERT INTO artifacts SELECT ?1,'00000000-0000-4000-8000-000000000000',source,1,filename,title,mime,content,bytes,created,updated FROM artifacts";
    disk.db.execute(again, [&disk.scope]).unwrap();
    assert_eq!(slugs(&open()), ["00000000-0000-4000-8000-000000000000"]);
    assert_eq!(disk.stored(), 2);

    // One whose times nobody kept.
    disk.renumber(b'8');
    forget();
    assert!(slugs(&open()).is_empty());
    assert_eq!(disk.stored(), 2);
}

/// Windows can give a new entry the time of the one that had its name a moment ago.
#[cfg(unix)]
#[test]
fn a_folder_gets_no_artifacts_of_another_one_that_had_its_path_and_number() {
    let (profile, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let git = repo.path().join(".git");
    let open = || Artifacts::at(profile.path(), repo.path()).unwrap();
    // Without Git nobody can tell it from the same folder of a copied disk.
    open().publish("plain", &doc("A")).unwrap();
    let Some(disk) = Disk::of(profile.path(), repo.path()) else {
        return;
    };
    disk.renumber(b'1');
    assert!(slugs(&open()).is_empty());

    std::fs::create_dir(&git).unwrap();
    let mine = open().publish("mine", &doc("A")).unwrap();
    disk.renumber(b'2');
    // A copied disk with another project in the folder. The first one stays, so that its `.git`
    // keeps its time.
    let kept = repo.path().join("kept");
    std::fs::rename(&git, &kept).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    std::fs::create_dir(&git).unwrap();
    assert!(slugs(&open()).is_empty());
    let other = open().publish("other", &doc("A")).unwrap();
    // The first one now has the number that the copy had. What it has under another one stays
    // there, or the copy would find it here.
    let copied = repo.path().join("copied");
    let change = |away: &Path, back: &Path| {
        std::fs::rename(&git, away).unwrap();
        std::fs::rename(back, &git).unwrap();
    };
    change(&copied, &kept);
    assert_eq!(slugs(&open()), [other.slug]);
    // What both published under one number is found again for neither.
    open().publish("both", &doc("A")).unwrap();
    disk.renumber(b'3');
    change(&kept, &copied);
    assert!(slugs(&open()).is_empty());
    change(&copied, &kept);
    assert_eq!(slugs(&open()), [mine.slug]);
    assert_eq!(disk.stored(), 4);
}

#[test]
fn final_delivery_rechecks_a_whole_page_after_slow_workspace_checks() -> io::Result<()> {
    use ruca_artifacts::{LinkSelection, PublicOrigin};
    let profile = tempfile::tempdir()?;
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    let first = Artifacts::at(profile.path(), a.path())?;
    let second = Artifacts::at(profile.path(), b.path())?;
    let epoch = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    let origin = PublicOrigin::parse("https://share.example.invalid")?;
    let alpha = first.publish("doc", &doc("original"))?;
    let beta = second.publish("doc", &doc("second"))?;
    let one = first.share(&alpha.slug, 1, &origin, 3600, &epoch)?;
    let two = second.share(&beta.slug, 1, &origin, 3600, &other)?;
    let page = [
        LinkSelection {
            folder: &first,
            id: &alpha.slug,
            registration: &epoch,
            share_id: &one.share_id,
        },
        LinkSelection {
            folder: &second,
            id: &beta.slug,
            registration: &other,
            share_id: &two.share_id,
        },
    ];
    let approved = Artifacts::confirm_links(&page)?;
    assert_eq!(approved.len(), 2);
    assert_eq!(approved[0].1.share_id, one.share_id);
    assert_eq!(approved[1].1.share_id, two.share_id);
    let chunk = first.read(&alpha.slug, 1, 0, MAX_CHUNK)?;
    first.confirm_revisions([(chunk.slug.as_str(), chunk.revision)])?;
    let start = first.publish("start", &doc("first on the page"))?;
    let end = first.publish("end", &doc("last on the page"))?;
    let revisions = [
        (start.slug.as_str(), start.revision),
        (chunk.slug.as_str(), chunk.revision),
        (end.slug.as_str(), end.revision),
    ];
    first.confirm_revisions(revisions)?;
    first.update(&alpha.slug, 1, &doc("new"))?;
    assert_eq!(
        first.confirm_revisions(revisions).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    first.confirm_revisions([revisions[0], revisions[2]])?;
    assert!(
        first
            .confirm_revisions([(chunk.slug.as_str(), chunk.revision)])
            .is_err()
    );
    assert_eq!(Artifacts::confirm_links(&page)?[0].0.revision, 2);
    assert!(second.unshare(&beta.slug, 1, &two.share_id, &other)?);
    assert!(Artifacts::confirm_links(&page).is_err());
    assert!(Artifacts::confirm_links(&page[..1]).is_ok());
    let new_link = second.share(&beta.slug, 1, &origin, 3600, &other)?;
    assert_ne!(two.share_id, new_link.share_id);
    assert!(Artifacts::confirm_links(&page).is_err());
    Ok(())
}
