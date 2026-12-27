use ruca_artifacts::{Artifacts, Document, PublicOrigin, Publication, PublicationAction as A};
use std::{cell::Cell, io};
fn doc(body: &str) -> Document<'_> {
    Document {
        filename: "note.md",
        mime: "text/markdown",
        title: None,
        content: body,
    }
}
#[test]
fn revision_links_old_items_and_one_shot_legacy_requests_stay_bound_to_one_source() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let owner = || Artifacts::at(home.path(), root.path()).unwrap();
    let epoch = uuid::Uuid::new_v4().to_string();
    let origin = PublicOrigin::parse("http://127.0.0.1:8034").unwrap();
    let open = |key| Publication::open(owner(), key, &epoch, origin.clone(), 60).unwrap();
    let g = open("release");
    let other = open("private");
    let initial = g.status(None).unwrap();
    assert!(initial.link.is_none());
    let (created, first) = g.apply(A::Publish(doc("first")), None, || Ok(())).unwrap();
    assert!(created);
    let original = first.metadata.as_ref().unwrap().slug.clone();
    let url = first.link.as_ref().unwrap().share_url.clone();
    assert!(g.apply(A::Unshare, None, || Ok(())).is_err());
    assert!(
        g.apply(A::Unshare, Some(&initial.condition), || Ok(()))
            .is_err()
    );
    assert!(other.status(Some(&original)).is_err());
    let (created, second) = g
        .apply(A::Publish(doc("second")), Some(&first.condition), || Ok(()))
        .unwrap();
    assert!(!created);
    assert_eq!(second.link.as_ref().unwrap().share_url, url);
    assert_eq!(second.metadata.as_ref().unwrap().revision, 2);
    let (_, latest) = g
        .apply(A::Share(doc("third")), Some(&second.condition), || Ok(()))
        .unwrap();
    let current = latest.metadata.as_ref().unwrap().slug.clone();
    assert_ne!(current, original);
    assert_ne!(latest.link.as_ref().unwrap().share_url, url);
    assert_eq!(owner().show(&original).unwrap().revision, 2);
    let old = g.status(Some(&original)).unwrap();
    assert_eq!(old.link.unwrap().share_url, url);
    assert!(
        g.apply(A::Delete(&original), Some(&latest.condition), || Ok(()))
            .is_err()
    );
    g.apply(A::Delete(&original), Some(&old.condition), || Ok(()))
        .unwrap();
    assert!(owner().show(&original).is_err());
    assert!(owner().show(&current).is_ok());
    let reopened = open("release");
    assert!(reopened.apply(A::Unshare, None, || Ok(())).is_err());
    assert!(
        reopened
            .apply(A::Unshare, Some(&latest.condition), || Ok(()))
            .is_err()
    );
    let latest = g.status(None).unwrap();
    let (_, empty) = g
        .apply(A::Unshare, Some(&latest.condition), || Ok(()))
        .unwrap();
    assert!(empty.metadata.is_none());
    assert_ne!(empty.condition, initial.condition);
    assert!(
        g.apply(
            A::Publish(doc("replayed")),
            Some(&initial.condition),
            || Ok(())
        )
        .is_err()
    );
    let (_, replacement) = g
        .apply(A::Share(doc("fresh")), Some(&empty.condition), || Ok(()))
        .unwrap();
    assert_ne!(replacement.metadata.as_ref().unwrap().slug, current);
    assert!(
        g.apply(A::Unshare, Some(&latest.condition), || Ok(()))
            .is_err()
    );
    let independent = other.status(None).unwrap().condition;
    let receipt = replacement.link.as_ref().unwrap();
    owner()
        .unshare(
            &replacement.metadata.unwrap().slug,
            1,
            &receipt.share_id,
            &epoch,
        )
        .unwrap();
    assert_ne!(g.status(None).unwrap().condition, replacement.condition);
    assert_eq!(other.status(None).unwrap().condition, independent);
}
#[test]
fn lost_grant_before_commit_and_foreign_origin_leave_owner_document_intact() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let owner = || Artifacts::at(home.path(), root.path()).unwrap();
    let origin = PublicOrigin::parse("http://127.0.0.1:8034").unwrap();
    let other = PublicOrigin::parse("http://127.0.0.1:8035").unwrap();
    let epoch = uuid::Uuid::new_v4().to_string();
    let g = Publication::open(owner(), "a", &epoch, origin.clone(), 30).unwrap();
    let before = g.status(None).unwrap();
    let active = Cell::new(true);
    let failed = g.apply(A::Publish(doc("rollback")), Some(&before.condition), || {
        if active.replace(false) {
            Ok(())
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    });
    assert!(failed.is_err());
    assert!(owner().lookup("a").is_err());
    assert_eq!(g.status(None).unwrap().condition, before.condition);
    let (_, live) = g
        .apply(A::Publish(doc("owner")), Some(&before.condition), || Ok(()))
        .unwrap();
    let meta = live.metadata.unwrap();
    let link = live.link.unwrap();
    owner()
        .unshare(&meta.slug, 1, &link.share_id, &epoch)
        .unwrap();
    owner().share(&meta.slug, 1, &other, 180, &epoch).unwrap();
    assert!(g.status(None).is_err());
    assert!(
        g.apply(A::Update(doc("discard")), Some(&live.condition), || Ok(()))
            .is_err()
    );
    assert_eq!(owner().show(&meta.slug).unwrap().revision, 1);
}

#[test]
fn an_expired_link_cannot_authorize_an_update_or_reuse_its_slug_on_publish() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let db = Artifacts::at(home.path(), root.path()).unwrap();
    let g = Publication::open(
        db,
        "notes",
        &uuid::Uuid::new_v4().to_string(),
        PublicOrigin::parse("http://127.0.0.1").unwrap(),
        1,
    )
    .unwrap();
    let (_, first) = g.apply(A::Publish(doc("first")), None, || Ok(())).unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let expired = loop {
        let view = g.status(None).unwrap();
        if view.link.is_none() {
            break view;
        }
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_ne!(expired.condition, first.condition);
    assert!(
        g.apply(A::Update(doc("expired")), Some(&expired.condition), || Ok(
            ()
        ))
        .is_err()
    );
    assert!(
        g.apply(A::Publish(doc("stale")), Some(&first.condition), || Ok(()))
            .is_err()
    );
    let (created, fresh) = g
        .apply(A::Publish(doc("new")), Some(&expired.condition), || Ok(()))
        .unwrap();
    assert!(created);
    assert_ne!(fresh.metadata.unwrap().slug, first.metadata.unwrap().slug);
    assert_ne!(fresh.link.unwrap().share_url, first.link.unwrap().share_url);
}

#[test]
fn expiry_during_a_live_update_rolls_back_without_reissuing_the_link() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let owner = || Artifacts::at(home.path(), root.path()).unwrap();
    let g = Publication::open(
        owner(),
        "notes",
        &uuid::Uuid::new_v4().to_string(),
        PublicOrigin::parse("http://127.0.0.1").unwrap(),
        1,
    )
    .unwrap();
    let (_, live) = g.apply(A::Publish(doc("first")), None, || Ok(())).unwrap();
    let first = Cell::new(true);
    let update = g.apply(A::Update(doc("late")), Some(&live.condition), || {
        if !first.replace(false) {
            std::thread::sleep(std::time::Duration::from_millis(1100));
        }
        Ok(())
    });
    assert!(update.is_err());
    assert_eq!(
        owner().show(&live.metadata.unwrap().slug).unwrap().revision,
        1
    );
    assert!(g.status(None).unwrap().link.is_none());
}

#[test]
fn a_new_number_of_the_disk_keeps_the_items_and_the_history_of_a_source() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join(".git"), "gitdir: elsewhere").unwrap();
    if root.path().metadata().unwrap().created().is_err() {
        eprintln!("skipped: this disk does not say when a folder was made");
        return;
    }
    let owner = || Artifacts::at(home.path(), root.path()).unwrap();
    let epoch = uuid::Uuid::new_v4().to_string();
    let origin = PublicOrigin::parse("http://127.0.0.1:8034").unwrap();
    let open = || Publication::open(owner(), "a", &epoch, origin.clone(), 60).unwrap();
    let g = open();
    let (_, first) = g.apply(A::Publish(doc("first")), None, || Ok(())).unwrap();
    g.apply(A::Share(doc("second")), Some(&first.condition), || Ok(()))
        .unwrap();
    drop(g);
    let db = rusqlite::Connection::open(home.path().join("published-artifacts.sqlite3")).unwrap();
    for table in [
        "artifact_folders",
        "artifact_publish_items",
        "artifact_publish_history",
        "artifacts",
    ] {
        let set = format!("UPDATE {table} SET scope=CAST('9'||scope AS BLOB)");
        db.execute(&set, []).unwrap();
    }
    let g = open();
    // It is not the first host that grants this source.
    assert!(g.apply(A::Publish(doc("third")), None, || Ok(())).is_err());
    let slug = first.metadata.unwrap().slug;
    let old = g.status(Some(&slug)).unwrap();
    assert_eq!(
        old.link.unwrap().share_url,
        first.link.unwrap().share_url,
        "the old link goes on"
    );
    g.apply(A::Delete(&slug), Some(&old.condition), || Ok(()))
        .unwrap();
    assert!(owner().show(&slug).is_err());
}
