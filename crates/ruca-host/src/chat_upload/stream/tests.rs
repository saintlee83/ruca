use super::*;
use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, Provider},
};
use std::sync::Arc;
use tokio::sync::Semaphore;

struct Fixture {
    owner: Chats,
    chat: Uuid,
    session: Session,
    upload: Uuid,
    slots: Arc<Semaphore>,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn new(size: u64) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let store = Store::at(&temp.path().join("profile"))?;
        let owner = store.chats()?;
        let chat = owner.create(temp.path(), Provider::Claude)?;
        let item = owner.attachment_start(chat, "fixture.bin", size, None)?;
        let slots = Arc::new(Semaphore::new(1));
        let pending = Pending {
            chat,
            id: item.id,
            size,
            mode: Mode::Fresh,
            chats: store.chats()?,
            _slot: slots.clone().try_acquire_owned()?,
            finished: false,
            last_chunk: Instant::now(),
        };
        Ok(Self {
            _root: temp,
            owner,
            chat,
            upload: item.id,
            slots,
            session: Session {
                pending: Some(pending),
                aborted: None,
            },
        })
    }
    fn begin(&mut self) -> Result<bool, Fault> {
        self.session
            .begin_stream("selected", &json!({"uploadId":self.upload}))
    }
}

#[test]
fn a_stalled_body_releases_only_its_uncommitted_rows_and_slot() -> Result<()> {
    let mut f = Fixture::new(CHAT_STREAM_BYTES as u64 + 4)?;
    let prior = f.owner.attachment_start(f.chat, "saved", 0, None)?;
    f.owner.attachment_commit(f.chat, prior.id)?;
    assert!(!f.begin().unwrap());
    let pending = f.session.pending.as_mut().unwrap();
    pending.receive(&vec![0x74; CHAT_STREAM_BYTES]).unwrap();
    let last = pending.last_chunk;
    let deadline = last + STALL;
    assert_eq!(f.session.deadline().into_std(), deadline);
    assert_eq!(f.begin().unwrap_err(), STARTED);
    assert_eq!(f.session.deadline().into_std(), deadline);
    assert!(
        f.session
            .take_expired(deadline - Duration::from_millis(1))
            .is_none()
    );
    let expired = f.session.take_expired(deadline).unwrap();
    assert_eq!(expired.stream_id(), Some("selected"));
    drop(expired);
    assert!(!f.session.streaming());
    assert_eq!(f.slots.available_permits(), 1);
    let rows = f.owner.attachments(f.chat)?;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].ready && rows[0].id == prior.id);
    Ok(())
}

#[test]
fn verification_uses_the_received_digest_even_if_commit_omits_it() -> Result<()> {
    let mut f = Fixture::new(3)?;
    let wrong = json!({"uploadId":Uuid::new_v4()});
    assert_eq!(
        f.session.begin_stream("denied", &wrong).unwrap_err(),
        DENIED
    );
    assert!(!f.session.streaming());
    assert!(!f.begin().unwrap());
    let pending = f.session.pending.as_mut().unwrap();
    assert!(pending.commit_hash(None).is_err());
    assert_eq!(pending.receive(b"abc").unwrap(), (3, true));
    assert_eq!(
        pending.commit_hash(None).unwrap(),
        Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    );
    assert!(pending.commit_hash(Some(&"0".repeat(64))).is_err());
    assert!(!f.owner.attachments(f.chat)?[0].ready);
    assert_eq!(f.begin().unwrap_err(), STARTED);
    assert!(!f.session.streaming());
    Ok(())
}

#[test]
fn locally_appended_data_prevents_switching_to_a_stream() -> Result<()> {
    let mut f = Fixture::new(3)?;
    f.owner.attachment_append(f.chat, f.upload, 0, b"x")?;
    assert_eq!(f.begin().unwrap_err(), STARTED);
    assert!(!f.session.streaming());
    assert_eq!(f.owner.attachments(f.chat)?[0].received, 1);
    Ok(())
}
