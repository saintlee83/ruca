//! All checks use temporary, disabled schedules. No worker or timer is started.
mod copies;
use super::*;
use crate::chat::{
    items::{Change, LinkKind, Status},
    schedule::SchedulePlan,
};

fn fixture() -> io::Result<(tempfile::TempDir, Chats, BotTarget, BotTarget)> {
    let temp = tempfile::tempdir()?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    let create = |folder: &str| -> io::Result<BotTarget> {
        let cwd = temp.path().join(folder);
        std::fs::create_dir(&cwd)?;
        let id = chats.register_bot(
            &cwd,
            Provider::Codex,
            bots::Role {
                name: "Twin".into(),
                purpose: format!("Review {folder}"),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        BotTarget::capture(&chats.bot(id)?)
    };
    let one = create("alpha")?;
    let two = create("beta")?;
    Ok((temp, chats, one, two))
}

fn calendar() -> Timing<'static> {
    Timing::Calendar {
        expression: "30 9 * * 1-5",
        timezone: Some("Asia/Seoul"),
    }
}

fn record_run(chats: &Chats, schedule: &Schedule, slot: u64) -> io::Result<Uuid> {
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    let chat = chats.insert_task(&chats.bot(schedule.bot)?, &schedule.name)?;
    tx.execute(
        "INSERT INTO scheduled_work(schedule,slot,chat) VALUES (?,?,?)",
        params![schedule.id.to_string(), slot, chat.to_string()],
    )
    .map_err(db_err)?;
    tx.execute(
        "UPDATE bot_work SET error='fixture, never dispatched' WHERE chat=?",
        [chat.to_string()],
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    Ok(chat)
}

#[test]
fn retargeting_preserves_identity_and_previous_history_without_transferring_old_chats()
-> io::Result<()> {
    let (_temp, chats, one, two) = fixture()?;
    for target in [&one, &two] {
        chats.save_prompt(target.id, "Review", "Independent reusable prompt")?;
    }
    let selected = chats.save_local_schedule(
        Save::Create { enabled: false },
        Target::Bot(&one),
        "Review",
        "first snapshot",
        calendar(),
    )?;
    let separate = chats.save_local_schedule(
        Save::Create { enabled: false },
        Target::Bot(&two),
        "Review",
        "other schedule",
        Timing::Interval(67),
    )?;
    let old_chat = record_run(&chats, &selected, 1)?;
    let item = chats.change_item(
        one.id,
        Uuid::new_v4(),
        None,
        Change::Add {
            chat: Some(old_chat),
            title: "Review task".into(),
            description: String::new(),
            done_means: String::new(),
            status: Status::Planned,
        },
    )?;
    chats.change_item(
        one.id,
        Uuid::new_v4(),
        Some(item.revision),
        Change::Link {
            number: item.number,
            kind: LinkKind::Schedule,
            reference: selected.id.to_string(),
        },
    )?;
    assert_eq!(
        chats.item_detail(one.id, item.number, 0, 4)?.links[0]
            .state
            .as_deref(),
        Some("disabled")
    );
    let moved = chats.save_local_schedule(
        Save::Edit(&selected),
        Target::Bot(&two),
        "Review",
        "second snapshot",
        calendar(),
    )?;
    assert_eq!(moved.id, selected.id);
    assert_eq!(moved.bot, two.id);
    assert!(!moved.enabled);
    assert_eq!(moved.next_ms, selected.next_ms);
    assert_eq!(moved.timezone, selected.timezone);
    assert_eq!(moved.last_chat, None);
    assert_eq!(chats.schedules(None)?.len(), 2);
    assert_eq!(chats.schedule_by_id(separate.id)?, separate);
    assert_eq!(chats.bot(one.id)?.cwd, one.cwd);
    assert_eq!(chats.bot(two.id)?.cwd, two.cwd);
    assert!(
        chats.item_detail(one.id, item.number, 0, 4)?.links[0]
            .state
            .is_none()
    );
    assert!(chats.reviewed_schedule_runs(&selected, None, 4).is_err());
    assert!(
        chats.reviewed_schedule_runs(&moved, None, 4)?["runs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let new_chat = record_run(&chats, &moved, 2)?;
    let visible = chats.reviewed_schedule_runs(&moved, None, 4)?;
    assert_eq!(visible["runs"].as_array().unwrap().len(), 1);
    assert_eq!(visible["runs"][0]["chat"], new_chat.to_string());
    assert!(!visible.to_string().contains("fixture"));
    assert!(!visible.to_string().contains("alpha"));
    let history = chats.schedule_history(selected.id, 4)?;
    assert_eq!(history.len(), 2);
    assert_eq!(
        (history[0].chat, history[0].bot, &history[0].workspace),
        (new_chat, two.id, &two.cwd)
    );
    assert_eq!(
        (history[1].chat, history[1].bot, &history[1].workspace),
        (old_chat, one.id, &one.cwd)
    );
    assert_eq!(chats.work(one.id, 10)?[0].chat, old_chat);
    assert_eq!(chats.work(two.id, 10)?[0].chat, new_chat);
    for target in [&one, &two] {
        assert_eq!(
            chats.prompts(target.id)?,
            [("Review".into(), "Independent reusable prompt".into())]
        );
    }
    Ok(())
}

#[test]
fn stale_edits_or_actions_never_change_another_definition_and_invalid_forms_have_no_side_effects()
-> io::Result<()> {
    let (_temp, chats, one, two) = fixture()?;
    let helper = || Target::Workspace {
        cwd: &one.cwd,
        provider: Provider::Gemini,
    };
    let create = || Save::Create { enabled: false };
    for bad in [
        Timing::Interval(0),
        Timing::Calendar {
            expression: "not valid",
            timezone: None,
        },
        Timing::Calendar {
            expression: "0 3 31 2 *",
            timezone: Some("UTC"),
        },
    ] {
        assert!(
            chats
                .save_local_schedule(create(), helper(), "A", "x", bad)
                .is_err()
        );
    }
    assert_eq!(chats.bots()?.len(), 2);
    let initial = chats.save_local_schedule(create(), helper(), "A", "x", Timing::Interval(97))?;
    let helper_id = initial.bot;
    let peer = chats.save_local_schedule(create(), helper(), "A", "y", Timing::Interval(97))?;
    assert_eq!(peer.bot, helper_id);
    let interval = chats.save_local_schedule(
        Save::Edit(&initial),
        helper(),
        "Changed",
        "z",
        Timing::Interval(97),
    )?;
    assert_eq!(interval.every_seconds, Some(97));
    assert_eq!(interval.next_ms, initial.next_ms);
    assert_eq!(interval.bot, helper_id);
    assert!(
        chats
            .save_local_schedule(
                Save::Edit(&initial),
                Target::Bot(&two),
                "B",
                "b",
                calendar()
            )
            .is_err()
    );
    assert!(chats.set_reviewed_schedule_enabled(&initial, true).is_err());
    assert!(chats.delete_reviewed_schedule(&initial).is_err());
    assert_eq!(chats.schedule_by_id(initial.id)?, interval);
    let moved = chats.save_local_schedule(
        Save::Edit(&interval),
        Target::Bot(&two),
        "B",
        "b",
        calendar(),
    )?;
    assert_eq!(moved.id, initial.id);
    assert!(!moved.enabled);
    assert_eq!(moved.bot, two.id);
    assert_eq!(moved.every_seconds, None);
    assert_eq!(moved.timezone.as_deref(), Some("Asia/Seoul"));
    chats.rename_bot(two.id, "Changed in another window")?;
    assert!(
        chats
            .save_local_schedule(Save::Edit(&moved), Target::Bot(&two), "B", "C", calendar())
            .is_err()
    );
    assert_eq!(chats.schedule_by_id(initial.id)?, moved);
    assert_eq!(chats.schedule_by_id(peer.id)?, peer);
    assert!(chats.prompts(helper_id)?.is_empty());
    Ok(())
}

#[test]
fn an_old_plan_receipt_does_not_return_a_retargeted_schedule() -> io::Result<()> {
    let (_temp, chats, one, two) = fixture()?;
    chats.save_prompt(one.id, "Weekly", "private")?;
    let request = Uuid::new_v4();
    let plan = || SchedulePlan {
        request,
        bot: one.id,
        saved: "Weekly",
        expected_prompt: "private",
        expression: "0 8 * * 1",
        timezone: "UTC",
    };
    let id = chats.plan_schedule(plan())?;
    assert_eq!(chats.plan_schedule(plan())?, id);
    let old = chats.schedule_by_id(id)?;
    chats.save_local_schedule(
        Save::Edit(&old),
        Target::Bot(&two),
        "Weekly",
        "other",
        calendar(),
    )?;
    assert!(chats.plan_schedule(plan()).is_err());
    assert_eq!(chats.schedules(None)?.len(), 1);
    Ok(())
}
