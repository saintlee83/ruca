use super::*;
use crate::{Store, chat::Provider};
use std::sync::{Arc, Barrier};

struct Fixture {
    root: tempfile::TempDir,
    store: Store,
    dir: File,
    rows: Vec<Agent>,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let store = Store::at(&root.path().join("profile"))?;
        let dir = control::open_directory(root.path())?;
        let chats = store.chats()?;
        let mut rows = vec![];
        for _ in 0..2 {
            let id = chats.create(root.path(), Provider::Claude)?;
            let session = Uuid::new_v4();
            chats.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'completed','hidden prompt',10)",
                params![id.to_string(),session.to_string()]).map_err(db_err)?;
            rows.push(Agent {
                chat: id,
                session,
                provider: "claude".into(),
                working: false,
                interrupted: false,
                created: 10,
                updated: 20,
            });
        }
        Ok(Self {
            root,
            store,
            dir,
            rows,
        })
    }
    fn request(&self, cmd: Command) -> io::Result<Value> {
        self.store.chats()?.agent_marks(
            &self.root.path().canonicalize()?,
            &self.dir,
            "registration",
            &self.rows,
            &cmd,
        )
    }
    fn snapshot(&self) -> io::Result<Value> {
        self.request(Command::Marks {
            epoch: None,
            since_revision: None,
        })
    }
    fn key(&self, index: usize) -> String {
        pane_key(self.rows[index].chat)
    }
}

#[test]
fn a_late_read_never_overwrites_a_newer_cutoff_or_an_unseen_turn() -> io::Result<()> {
    let f = Fixture::new()?;
    let key = f.key(0);
    let first = f.snapshot()?;
    let update = |read, at| Command::SetRead {
        pane_keys: vec![key.clone()],
        read,
        up_to_timestamp: Some(at),
    };
    f.request(update(true, 100))?;
    f.request(update(true, 90))?;
    let one = f.snapshot()?;
    assert_eq!(one["revision"], 1);
    assert_eq!(one["marks"]["acknowledgedAgentsByPaneKey"][&key], 100);
    let since = |v: &Value| Command::Marks {
        epoch: Some(v["epoch"].as_str().unwrap().into()),
        since_revision: v["revision"].as_u64(),
    };
    assert_eq!(f.request(since(&one))?["unchanged"], true);
    assert_eq!(f.request(since(&first))?["reset"], false);
    f.request(update(false, 19))?;
    assert_eq!(f.snapshot()?, one);
    f.request(update(false, 20))?;
    let flags = |i: usize| -> io::Result<_> {
        Ok(f.store
            .chats()?
            .worktree_marks(
                &f.root.path().canonicalize()?,
                &f.dir,
                "registration",
                &f.rows,
            )?
            .flags(&f.rows[i]))
    };
    assert_eq!(flags(0)?, (true, false));
    let marked = f.snapshot()?;
    f.request(update(true, 101))?;
    let delta = f.request(since(&marked))?;
    assert_eq!(delta["reset"], false);
    assert_eq!(
        delta["marks"]["manuallyUnreadTurnsByPaneKey"],
        json!({(key.clone()):null})
    );
    assert_eq!(flags(0)?, (false, false));
    assert_eq!(flags(1)?, (true, false));
    f.request(Command::Clear {
        pane_keys: vec![key],
        up_to_timestamp: Some(200),
    })?;
    assert_eq!(flags(0)?, (false, true));
    assert_eq!(f.store.chats()?.history(f.rows[0].chat, None, 10)?.len(), 1);
    assert_eq!(f.request(since(&first))?["reset"], true);
    Ok(())
}

#[test]
fn clearing_a_mixed_selection_leaves_a_quiet_working_turn_visible_when_it_finishes()
-> io::Result<()> {
    let mut f = Fixture::new()?;
    let active = f.key(0);
    let done = f.key(1);
    f.rows[0].working = true;
    let clear = |pane_keys| Command::Clear {
        pane_keys,
        up_to_timestamp: Some(20),
    };
    let initial = f.snapshot()?;
    f.request(clear(vec![active.clone()]))?;
    assert_eq!(f.snapshot()?, initial);
    f.request(clear(vec![active.clone(), done.clone()]))?;
    let after = f.snapshot()?;
    assert_eq!(after["revision"], 1);
    assert_eq!(
        after["marks"]["activityClearedAtByPaneKey"],
        json!({(done):20})
    );

    // No further output is required for the completion to be visible.
    f.rows[0].working = false;
    let marks = f.store.chats()?.worktree_marks(
        &f.root.path().canonicalize()?,
        &f.dir,
        "registration",
        &f.rows,
    )?;
    assert_eq!(marks.flags(&f.rows[0]), (true, false));
    assert_eq!(marks.flags(&f.rows[1]), (false, true));
    assert_eq!(f.request(clear(vec![active]))?["revision"], 2);
    Ok(())
}

#[test]
fn explicit_unread_removes_one_clear_cutoff_and_publishes_its_deletion() -> io::Result<()> {
    let f = Fixture::new()?;
    let pane = f.key(0);
    let other = f.key(1);
    let both = vec![pane.clone(), other.clone()];
    f.request(Command::SetRead {
        pane_keys: both.clone(),
        read: true,
        up_to_timestamp: Some(20),
    })?;
    f.request(Command::Clear {
        pane_keys: both,
        up_to_timestamp: Some(20),
    })?;
    let cleared = f.snapshot()?;
    let unread = |at| Command::SetRead {
        pane_keys: vec![pane.clone()],
        read: false,
        up_to_timestamp: Some(at),
    };
    f.request(unread(19))?;
    assert_eq!(f.snapshot()?, cleared);
    let applied = f.request(unread(20))?;
    assert_eq!(applied["revision"], 3);
    assert_eq!(f.request(unread(20))?, applied);
    let delta = f.request(Command::Marks {
        epoch: cleared["epoch"].as_str().map(str::to_owned),
        since_revision: cleared["revision"].as_u64(),
    })?;
    assert_eq!(delta["reset"], false);
    assert_eq!(
        delta["marks"]["activityClearedAtByPaneKey"],
        json!({(pane.clone()):null})
    );
    assert_eq!(
        delta["marks"]["manuallyUnreadTurnsByPaneKey"],
        json!({(pane):10})
    );
    let marks = f.store.chats()?.worktree_marks(
        &f.root.path().canonicalize()?,
        &f.dir,
        "registration",
        &f.rows,
    )?;
    assert_eq!(marks.flags(&f.rows[0]), (true, false));
    assert_eq!(marks.flags(&f.rows[1]), (false, true));
    assert_eq!(
        marks.activity_cleared_at_by_pane_key.get(&other),
        Some(&Some(20))
    );
    Ok(())
}

#[test]
fn marks_are_atomic_scoped_and_clamped_to_the_host_clock() -> io::Result<()> {
    let f = Fixture::new()?;
    let key = f.key(0);
    let other = pane_key(Uuid::new_v4());
    let patch = |json: Value| Command::Mark {
        patch: serde_json::from_value(json).unwrap(),
    };
    let initial = f.snapshot()?;
    assert!(
        f.request(patch(
            json!({"acknowledgedAgentsByPaneKey":{(key.clone()):75,(other):111}})
        ))
        .is_err()
    );
    assert!(
        f.request(patch(
            json!({"manuallyUnreadTurnsByPaneKey":{(key.clone()):9}})
        ))
        .is_err()
    );
    assert!(
        f.request(Command::Clear {
            pane_keys: vec![key.clone(), key.clone()],
            up_to_timestamp: None
        })
        .is_err()
    );
    assert!(
        f.request(Command::SetRead {
            read: true,
            pane_keys: vec![],
            up_to_timestamp: None
        })
        .is_err()
    );
    assert_eq!(initial, f.snapshot()?);
    f.request(patch(
        json!({"activityClearedAtByPaneKey":{(key.clone()):u64::MAX}}),
    ))?;
    assert!(
        f.snapshot()?["marks"]["activityClearedAtByPaneKey"][&key]
            .as_u64()
            .unwrap()
            <= now()
    );
    let path = f.root.path().canonicalize()?;
    let chats = f.store.chats()?;
    assert_eq!(
        chats.worktree_marks(&path, &f.dir, "replaced", &f.rows)?,
        Patch::default()
    );
    let different = tempfile::tempdir()?;
    assert!(
        chats
            .worktree_marks(different.path(), &f.dir, "registration", &f.rows)
            .is_err()
    );
    let scoped = chats.agent_marks(
        &path,
        &f.dir,
        "registration",
        &f.rows[1..],
        &Command::Marks {
            epoch: Some(initial["epoch"].as_str().unwrap().into()),
            since_revision: Some(1),
        },
    )?;
    assert_eq!(scoped["reset"], true);
    assert!(!scoped.to_string().contains(&key));
    f.request(patch(json!({"activityClearedAtByPaneKey":{(key):null}})))?;
    assert_eq!(
        chats.worktree_marks(&path, &f.dir, "registration", &f.rows)?,
        Patch::default()
    );
    Ok(())
}

#[test]
fn concurrent_changes_merge_and_a_replaced_turn_aborts_every_key() -> io::Result<()> {
    let f = Arc::new(Fixture::new()?);
    let start = Arc::new(Barrier::new(3));
    let mut jobs = vec![];
    for i in 0..2 {
        let (f, start) = (f.clone(), start.clone());
        jobs.push(std::thread::spawn(move || {
            start.wait();
            f.request(Command::SetRead {
                pane_keys: vec![f.key(i)],
                read: true,
                up_to_timestamp: Some(50),
            })
        }));
    }
    start.wait();
    for j in jobs {
        j.join().unwrap()?;
    }
    let before = f.snapshot()?;
    assert_eq!(before["revision"], 2);
    assert_eq!(
        before["marks"]["acknowledgedAgentsByPaneKey"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    f.store.chats()?.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'completed','next',100)",
        params![f.rows[1].chat.to_string(),Uuid::new_v4().to_string()]).map_err(db_err)?;
    assert!(
        f.request(Command::Clear {
            pane_keys: vec![f.key(0), f.key(1)],
            up_to_timestamp: None
        })
        .is_err()
    );
    assert_eq!(f.snapshot()?, before);
    Ok(())
}

#[test]
fn updating_one_visible_pane_preserves_cutoffs_for_absent_chats() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let path = f.root.path().canonicalize()?;
    let a = pane_key(f.rows[0].chat);
    let b = pane_key(f.rows[1].chat);
    f.request(Command::SetRead {
        pane_keys: vec![a.clone()],
        read: true,
        up_to_timestamp: Some(20),
    })?;
    let reduced = &f.rows[1..];
    let update = chats.agent_marks(
        &path,
        &f.dir,
        "registration",
        reduced,
        &Command::Clear {
            pane_keys: vec![b.clone()],
            up_to_timestamp: Some(20),
        },
    )?;
    assert_eq!(update["revision"], 2);
    let subset = chats.worktree_marks(&path, &f.dir, "registration", reduced)?;
    assert!(subset.acknowledged_agents_by_pane_key.is_empty());
    assert_eq!(
        subset.activity_cleared_at_by_pane_key.get(&b),
        Some(&Some(20))
    );
    let after = f.snapshot()?;
    assert_eq!(after["marks"]["acknowledgedAgentsByPaneKey"][&a], 20);
    assert_eq!(after["marks"]["activityClearedAtByPaneKey"][&b], 20);
    assert_ne!(update["epoch"], after["epoch"]);
    Ok(())
}
