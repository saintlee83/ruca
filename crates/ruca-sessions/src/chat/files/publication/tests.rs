//! Temporary profiles only. Neither a provider nor a scheduler is launched.
use super::*;
use crate::{
    Store,
    chat::{Chats, Provider, Uuid, files::split},
};

struct Fixture {
    folder: tempfile::TempDir,
    chats: Chats,
    chat: Uuid,
    request: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let folder = tempfile::tempdir()?;
        let chats = Store::at(&folder.path().join("profile"))?.chats()?;
        let chat = chats.create(folder.path(), Provider::Claude)?;
        Ok(Self {
            folder,
            chats,
            chat,
            request: Uuid::new_v4(),
        })
    }

    fn upload(&self, name: &str) -> io::Result<(Uuid, PathBuf)> {
        let id = self.chats.attachment_start(self.chat, name, 5, None)?.id;
        self.chats.attachment_append(self.chat, id, 0, b"saved")?;
        self.chats
            .attachment_commit_from_peer(self.chat, id, None)?;
        let path = self.chats.copy_label(self.chat, id, name, 5)?.path.into();
        Ok((id, path))
    }

    fn send(&self, ids: &[Uuid]) -> io::Result<Uuid> {
        self.chats
            .queue_once_with_files(self.chat, self.request, "read".into(), &[], ids)
    }

    fn original(&self, id: Uuid) -> io::Result<()> {
        assert_eq!(
            self.chats.verified_attachment(self.chat, id, 5)?.1,
            b"saved"
        );
        Ok(())
    }
}

#[test]
fn a_mixed_batch_collision_preserves_older_copies_and_retries_once() -> io::Result<()> {
    let f = Fixture::new()?;
    let (old, reused) = f.upload("old.txt")?;
    let (new, fresh) = f.upload("new.txt")?;
    let (last, conflict) = f.upload("last.txt")?;
    f.chats.lay_file(f.chat, old)?;
    f.chats.lay_file(f.chat, last)?;
    fs::write(&conflict, b"edits")?;
    let ids = [old, new, last];
    assert!(f.send(&ids).is_err());
    assert!(f.chats.queue_list(f.chat)?.is_empty());
    assert_eq!(fs::read(&reused)?, b"saved");
    assert_eq!(fs::read(&conflict)?, b"edits");
    assert!(!fresh.exists());
    for id in ids {
        f.original(id)?;
    }
    // Once the user has resolved the collision a retry can create the
    // missing file. Replaying its receipt never rewrites a working copy.
    fs::write(&conflict, b"saved")?;
    let sent = f.send(&ids)?;
    assert_eq!(fs::read(&fresh)?, b"saved");
    fs::write(&fresh, b"later")?;
    assert_eq!(f.send(&ids)?, sent);
    assert_eq!(fs::read(&fresh)?, b"later");
    let queue = f.chats.queue_list(f.chat)?;
    assert_eq!(queue.len(), 1);
    assert_eq!(split(&queue[0].prompt).1.len(), 3);
    Ok(())
}

#[test]
fn a_deferred_sqlite_failure_leaves_the_original_upload_and_reused_copy() -> io::Result<()> {
    let f = Fixture::new()?;
    let (old, kept) = f.upload("keep.txt")?;
    let (new, fresh) = f.upload("fresh.txt")?;
    f.chats.lay_file(f.chat, old)?;
    f.chats.db.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE fixture_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE fixture_child(id INTEGER REFERENCES fixture_parent(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_commit AFTER INSERT ON chat_prompts
         BEGIN INSERT INTO fixture_child(id) VALUES(1); END;"
    ).map_err(db_err)?;
    assert!(f.send(&[old, new]).is_err());
    assert!(f.chats.queue_list(f.chat)?.is_empty());
    assert_eq!(fs::read(&kept)?, b"saved");
    assert!(!fresh.exists());
    f.original(old)?;
    f.original(new)?;
    f.chats
        .db
        .execute_batch("DROP TRIGGER reject_commit")
        .map_err(db_err)?;
    let sent = f.send(&[old, new])?;
    assert_eq!(f.send(&[old, new])?, sent);
    assert_eq!(fs::read(&fresh)?, b"saved");
    Ok(())
}

#[test]
fn rollback_does_not_delete_a_replacement_or_intervening_edit() -> io::Result<()> {
    let f = Fixture::new()?;
    let mut batch = vec![];
    let mut paths = vec![];
    for name in ["a", "b", "c"] {
        let (id, path) = f.upload(name)?;
        batch.push(f.chats.stage_copy(f.chat, id, name, b"saved")?);
        paths.push(path);
    }
    let placed = Publication::publish(batch)?;
    let moved = paths[0].with_file_name("away");
    fs::rename(&paths[0], &moved)?;
    fs::write(&paths[0], b"saved")?;
    fs::write(&paths[1], b"edits")?;
    drop(placed);
    assert_eq!(fs::read(&paths[0])?, b"saved");
    assert_eq!(fs::read(moved)?, b"saved");
    assert_eq!(fs::read(&paths[1])?, b"edits");
    assert!(!paths[2].exists());
    Ok(())
}

#[test]
fn a_housekeeping_pass_cannot_remove_an_uncommitted_scheduled_copy() -> io::Result<()> {
    use crate::chat::attachments;
    let f = Fixture::new()?;
    let other = Store::at(&f.folder.path().join("profile"))?.chats()?;
    other
        .db
        .busy_timeout(std::time::Duration::ZERO)
        .map_err(db_err)?;
    let tx = f.chats.db.unchecked_transaction().map_err(db_err)?;
    let id = attachments::store(&tx, f.chat, "run.txt", b"ready")?;
    let file = f.chats.stage_copy(f.chat, id, "run.txt", b"ready")?;
    let path = PathBuf::from(&file.file.path);
    let pending = Publication::publish(vec![file])?;
    other.tidy_files();
    assert_eq!(fs::read(&path)?, b"ready");
    pending.commit(tx)?;
    other.tidy_files();
    assert_eq!(fs::read(&path)?, b"ready");
    Ok(())
}
