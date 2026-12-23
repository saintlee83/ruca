use super::*;
use crate::Store;
use std::io::{self, Write};

const THREAD: &str = "01a1af45-f418-7822-a653-73a6091714bd";

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    chat: Uuid,
}

fn fixture() -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    Ok(Fixture { root, chats, chat })
}

impl Fixture {
    fn home(&self) -> PathBuf {
        self.root.path().join("codex")
    }

    /// Writes to the session file as Codex does, in the folder of the day the thread began.
    fn write(&self, text: &str) -> io::Result<()> {
        let day = &days(&self.home(), THREAD)[0];
        fs::create_dir_all(day)?;
        let path = day.join(format!("rollout-2026-11-06T05-12-39-{THREAD}.jsonl"));
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        file.write_all(text.as_bytes())
    }

    fn reading(&self) -> io::Result<Option<(u64, u64)>> {
        let usage = self.chats.context_usage(self.chat)?;
        Ok(usage.map(|usage| (usage.used, usage.window)))
    }
}

fn event(payload: Value) -> String {
    let record = json!({"timestamp": "2026-11-06T05:12:39.865Z", "ordinal": 1,
        "type": "event_msg", "payload": payload});
    format!("{record}\n")
}

fn tokens(used: u64, spent: u64, window: Value) -> String {
    let usage = |total: u64| {
        json!({"input_tokens": total, "cached_input_tokens": 0, "output_tokens": 0,
            "reasoning_output_tokens": 0, "total_tokens": total})
    };
    event(json!({"type": "token_count", "rate_limits": null, "info": {
        "total_token_usage": usage(spent), "last_token_usage": usage(used),
        "model_context_window": window}}))
}

fn compactions(steps: &[Step]) -> Vec<(&str, &str)> {
    let said = |step: &'_ Step| step.action == steps::COMPACTED;
    assert!(steps.iter().all(said));
    steps
        .iter()
        .map(|step| (step.action.as_str(), step.target.as_str()))
        .collect()
}

#[test]
fn a_turn_reads_its_own_records_as_codex_writes_them() -> io::Result<()> {
    let f = fixture()?;
    let mut context = Tracker::new(&f.chats.db, f.chat);
    let mut kept = vec![];
    let mut rollout = Rollout::at(Some(f.home()), None);
    let mut follow = |thread, kept: &mut Vec<Step>| rollout.follow(thread, &mut context, kept);
    // Neither the thread nor its file is there from the start.
    assert!(!follow(None, &mut kept) && !follow(Some(THREAD), &mut kept));
    let record = tokens(24_000, 24_000, json!(258_400));
    let (start, rest) = record.split_at(60);
    f.write(start)?;
    assert!(!follow(Some(THREAD), &mut kept));
    assert_eq!(f.reading()?, None);
    f.write(rest)?;
    assert!(!follow(Some(THREAD), &mut kept));
    assert_eq!(f.reading()?, Some((24_000, 258_400)));
    // The summary's own request spends tokens, the size it leaves does not.
    f.write(&tokens(230_000, 254_000, json!(258_400)))?;
    f.write(&tokens(231_000, 485_000, json!(258_400)))?;
    f.write(&tokens(9_800, 485_000, json!(258_400)))?;
    f.write(&event(json!({"type": "item_completed",
        "item": {"type": "ContextCompaction", "id": "c1"}})))?;
    assert!(follow(Some(THREAD), &mut kept));
    assert_eq!(compactions(&kept), [(steps::COMPACTED, "now 9.8k tokens")]);
    assert_eq!(f.reading()?, Some((9_800, 258_400)));
    // An older history says it in another word, here without a size.
    f.write(&tokens(12_000, 497_000, json!(258_400)))?;
    f.write(&event(json!({"type": "context_compacted"})))?;
    assert!(follow(Some(THREAD), &mut kept));
    assert_eq!(compactions(&kept)[1], (steps::COMPACTED, ""));
    assert!(!follow(Some(THREAD), &mut kept));
    Ok(())
}

#[test]
fn a_resumed_turn_leaves_out_what_came_before_and_an_unmeasured_one_drops_it() -> io::Result<()> {
    let f = fixture()?;
    f.write(&tokens(50_000, 50_000, json!(200_000)))?;
    f.write(&event(json!({"type": "context_compacted"})))?;
    let turn = |more: &str| -> io::Result<usize> {
        let mut context = Tracker::new(&f.chats.db, f.chat);
        let mut kept = vec![];
        let mut rollout = Rollout::at(Some(f.home()), Some(THREAD));
        f.write(more)?;
        rollout.follow(Some(THREAD), &mut context, &mut kept);
        context.finish(Provider::Codex);
        Ok(kept.len())
    };
    assert_eq!((turn("")?, f.reading()?), (0, None));
    assert_eq!(turn(&tokens(60_000, 110_000, json!(200_000)))?, 0);
    assert_eq!(f.reading()?, Some((60_000, 200_000)));
    // Without a window there is nothing to measure against.
    assert_eq!(turn(&tokens(61_000, 171_000, Value::Null))?, 0);
    assert_eq!(f.reading()?, None);
    Ok(())
}

#[test]
fn odd_records_cost_nothing_and_do_not_hide_the_next() -> io::Result<()> {
    let f = fixture()?;
    let mut context = Tracker::new(&f.chats.db, f.chat);
    let mut kept = vec![];
    let mut rollout = Rollout::at(Some(f.home()), None);
    f.write("not json\n\n[1]\n{\"type\":\"event_msg\"}\n")?;
    f.write(&event(json!({"type": "token_count", "info": null})))?;
    f.write(&event(
        json!({"type": "token_count", "info": {"last_token_usage": -1}}),
    ))?;
    f.write(&event(json!({"type": "item_completed", "item": 3})))?;
    // Records past the limit, one of which ends in what reads as a record of its own.
    let long = "x".repeat(RECORD_LIMIT);
    f.write(&format!("{long}{}", tokens(1, 1, json!(2))))?;
    f.write(&event(json!({"type": "context_compacted", "pad": long})))?;
    f.write(&tokens(7_000, 7_000, json!(100_000)))?;
    assert!(!rollout.follow(Some(THREAD), &mut context, &mut kept));
    assert_eq!((kept.len(), f.reading()?), (0, Some((7_000, 100_000))));
    // An id that does not say when it began is not looked for.
    assert!(days(&f.home(), &Uuid::new_v4().to_string()).is_empty());
    assert!(days(&f.home(), "../../etc").is_empty());
    Ok(())
}
