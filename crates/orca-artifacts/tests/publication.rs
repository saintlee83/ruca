use base64::{Engine, engine::general_purpose::STANDARD};
use orca_artifacts::{Artifacts, Document, MAX_CHUNK, read_document};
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
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tmp.path().join("outside.md"), root.join("link.md")).unwrap();
        assert!(read_document(&root, Path::new("link.md")).is_err());
    }
    let profile = tempfile::tempdir().unwrap();
    let db = Artifacts::at(profile.path(), &root).unwrap();
    assert!(
        db.publish("source", &doc(&"x".repeat(orca_artifacts::MAX_BYTES + 1)))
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
