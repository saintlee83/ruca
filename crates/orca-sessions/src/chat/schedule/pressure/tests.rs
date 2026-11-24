use super::*;
use rusqlite::Transaction;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn fixture_counts(a: u32, b: u32) -> BTreeMap<Uuid, u32> {
    count_tree(
        &[(Uuid::from_u128(1), 11), (Uuid::from_u128(2), 22)],
        |pid| {
            Ok(match pid {
                11 => (1000..1000 + a).collect(),
                22 => (100_000..100_000 + b).collect(),
                _ => vec![],
            })
        },
    )
    .unwrap()
}

#[test]
fn scheduler_pressure_requires_sustained_growth_and_detects_a_scope_while_its_host_total_is_flat() {
    let mut growth = Growth::default();
    let mut take = |t, a, b| growth.sample(t, Some(fixture_counts(a, b))).0;
    assert_eq!(take(0, 0, 1600), Level::Elevated);
    assert_eq!(take(5000, 199, 1401), Level::Elevated);
    assert_eq!(take(10_000, 399, 1201), Level::Elevated);
    assert_eq!(take(15_000, 599, 1001), Level::Elevated);
    assert_eq!(take(20_000, 799, 801), Level::Critical);
    assert_eq!(take(25_000, 799, 0), Level::Ok);
    assert_eq!(take(26_000, 839, 0), Level::Elevated);
    assert_eq!(take(27_000, 879, 0), Level::Elevated);
    assert_eq!(take(28_000, 919, 0), Level::Elevated);
    assert_eq!(growth.sample(29_000, None), (Level::Unknown, true));
    assert_eq!(
        growth.sample(36_000, Some(fixture_counts(1239, 0))).0,
        Level::Critical
    );
}

#[test]
fn scheduler_pressure_counts_only_scoped_descendants_and_drops_a_missing_scope() {
    let a = Uuid::from_u128(1);
    let b = Uuid::from_u128(2);
    let counts = count_tree(&[(a, 10), (b, 25)], |p| {
        Ok(match p {
            10 => vec![10, 11, 11, 12],
            11 => vec![12],
            12 => vec![10, 13],
            25 => vec![26],
            999 => panic!("outside scope"),
            _ => vec![],
        })
    })
    .unwrap();
    assert_eq!(counts, BTreeMap::from([(Uuid::nil(), 6), (a, 3), (b, 1)]));
    let mut growth = Growth::default();
    for t in [0, 5000, 10000] {
        growth.sample(t, Some(BTreeMap::from([(a, (t / 25) as u32)])));
    }
    growth.sample(15_000, Some(BTreeMap::new()));
    assert_eq!(
        growth.sample(20_000, Some(BTreeMap::from([(a, 5000)]))).0,
        Level::Ok
    );
}

#[test]
fn scheduler_pressure_cadence_skips_early_samples_then_rechecks_rising_growth_at_five_seconds() {
    let mut monitor = Monitor::default();
    assert_eq!(monitor.advance(4999, None), None);
    assert_eq!(
        monitor.advance(5000, Some(fixture_counts(0, 0))),
        Some(Level::Ok)
    );
    assert_eq!(monitor.advance(5900, None), None);
    assert_eq!(
        monitor.advance(RECENT, Some(fixture_counts(0, 0))),
        Some(Level::Ok)
    );
    assert_eq!(monitor.advance(RECENT + 5000, None), None);
    assert_eq!(
        monitor.advance(RECENT + IDLE, Some(fixture_counts(1200, 0))),
        Some(Level::Elevated)
    );
    assert_eq!(
        monitor.advance(RECENT + IDLE + ACTIVE, None),
        Some(Level::Unknown)
    );
    assert_eq!(monitor.next, RECENT + IDLE + 2 * ACTIVE);
}

#[test]
fn scheduler_pressure_upgrade_v3_preserves_manual_pause_and_removes_stale_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::Store::at(&dir.path().join("profile")).unwrap();
    let chats = store.chats().unwrap();
    let operator = chats.pause_scheduler().unwrap();
    chats
        .db
        .execute_batch(
            "DROP VIEW scheduler_blocked; DROP TRIGGER release_scheduler_pressure;
         DROP TABLE scheduler_pressure; PRAGMA user_version=3;
         INSERT INTO scheduler_runs VALUES(15,'stale-fixture','unknown');",
        )
        .unwrap();
    drop(chats);
    let upgraded = store.chats().unwrap();
    assert_eq!(
        upgraded.scheduler_snapshot(false).unwrap(),
        (Some(operator), false)
    );
    for table in ["scheduler_runs", "scheduler_pressure"] {
        assert_eq!(
            upgraded
                .db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            0
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn scheduler_pressure_native_inventory_follows_only_a_disposable_child() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "/bin/sleep 3 & wait"])
        .current_dir(dir.path())
        .spawn()
        .unwrap();
    let sid = Uuid::new_v4();
    let deadline = Instant::now() + Duration::from_secs(2);
    let observed = loop {
        let counts = children::sample(&[(sid, child.id())]).unwrap();
        if counts.get(&sid) == Some(&1) {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    assert!(child.wait().unwrap().success());
    assert!(observed);
}

// This ignored test is the local pressure source for the owner/paired/OpenSSH integration fixture.
// Only the Rust test executable accepts synthetic samples. Production clients cannot set host pressure.
#[test]
#[ignore = "requires an isolated scheduler profile and synthetic samples on stdin"]
fn scheduler_pressure_fixture_driver() {
    let store = crate::Store::open_default().unwrap();
    let mut chats = store.chats().unwrap();
    chats.observe_scheduler_pressure(std::env::var_os("RUCA_PRESSURE_FIXTURE_OBSERVE").is_some());
    let tx = Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate).unwrap();
    let lease = chats.prepare_scheduler_lease(&tx).unwrap().unwrap();
    tx.commit().unwrap();
    *chats.scheduler_run.borrow_mut() = Some(lease);
    println!("PRESSURE_FIXTURE_READY");
    io::stdout().flush().unwrap();
    for line in io::stdin().lock().lines() {
        let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(command) = row["native"].as_str() {
            if command == "dispatch" {
                let worker =
                    PathBuf::from(std::env::var_os("RUCA_PRESSURE_FIXTURE_WORKER").unwrap());
                let jobs = chats.dispatch_due(&worker).unwrap();
                assert_eq!(jobs.len(), 1);
                assert!(jobs[0].error.is_none());
            } else {
                assert_eq!(command, "inspect");
            }
            let mut run = chats.scheduler_run.borrow_mut();
            let counts = run.as_mut().unwrap().monitor.inventory().unwrap();
            println!(
                "PRESSURE_FIXTURE {}",
                json!({"workers":counts.keys().filter(|id| !id.is_nil()).count(), "processes":counts.get(&Uuid::nil()).copied().unwrap_or(0)})
            );
            io::stdout().flush().unwrap();
            continue;
        }
        let at = row["at"].as_u64().unwrap();
        let sample = row["counts"].as_array().map(|v| {
            let a = u32::try_from(v[0].as_u64().unwrap()).unwrap();
            let b = u32::try_from(v[1].as_u64().unwrap()).unwrap();
            assert!(a <= 5000 && b <= 5000);
            fixture_counts(a, b)
        });
        let mut run = chats.scheduler_run.borrow_mut();
        let lease = run.as_mut().unwrap();
        let result = match lease.monitor.advance(at, sample) {
            Some(level) => {
                chats.apply_sample(lease, level).unwrap();
                format!("{level:?}")
            }
            None => "Skipped".into(),
        };
        println!("PRESSURE_FIXTURE {}", json!({"level":result}));
        io::stdout().flush().unwrap();
    }
}

#[test]
fn scheduler_pressure_multiple_writers_have_independent_critical_levels_and_latches() {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let store = crate::Store::at(&temp.path().join("profile")).unwrap();
    let a = store.chats().unwrap();
    let b = store.chats().unwrap();
    let owner = store.chats().unwrap();
    let open = |c: &Chats| {
        let tx = Transaction::new_unchecked(&c.db, TransactionBehavior::Immediate).unwrap();
        let lease = c.prepare_scheduler_lease(&tx).unwrap().unwrap();
        let token = lease.token;
        tx.commit().unwrap();
        *c.scheduler_run.borrow_mut() = Some(lease);
        token
    };
    let first = open(&a);
    let second = open(&b);
    let normal = (None, false);
    assert_eq!(owner.scheduler_snapshot(false).unwrap(), normal);
    a.record_pressure(first, Level::Critical).unwrap();
    let (pressure, critical) = owner.scheduler_snapshot(false).unwrap();
    assert!(critical);
    assert_eq!(
        pressure.unwrap().reason,
        super::super::PauseReason::Pressure
    );
    a.record_pressure(first, Level::Ok).unwrap();
    assert_eq!(owner.scheduler_snapshot(false).unwrap(), (pressure, false));
    b.record_pressure(second, Level::Critical).unwrap();
    assert_eq!(owner.scheduler_snapshot(true).unwrap(), (pressure, true));
    assert_eq!(owner.scheduler_snapshot(false).unwrap(), (None, true));
    b.record_pressure(second, Level::Critical).unwrap();
    assert_eq!(owner.scheduler_snapshot(false).unwrap(), (None, true));
    a.record_pressure(first, Level::Critical).unwrap();
    drop(a);
    assert_eq!(owner.scheduler_snapshot(false).unwrap(), (None, true));
    b.record_pressure(second, Level::Ok).unwrap();
    b.record_pressure(second, Level::Critical).unwrap();
    let operator = owner.pause_scheduler().unwrap();
    drop(b);
    assert_eq!(
        owner.scheduler_snapshot(false).unwrap(),
        (Some(operator), false)
    );
    assert_eq!(
        owner.scheduler_snapshot(true).unwrap(),
        (Some(operator), false)
    );
    assert_eq!(owner.scheduler_snapshot(false).unwrap(), normal);
}
