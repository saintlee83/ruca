use image::{
    ExtendedColorType, ImageEncoder,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use ruca_sessions::{
    Store, Uuid,
    chat::{Provider, queued::EditAction},
};
use std::path::Path;
use tempfile::tempdir;

#[cfg(unix)]
#[path = "fixtures/program.rs"]
mod program;

fn pictures() -> (Vec<u8>, Vec<u8>) {
    let mut png = vec![];
    PngEncoder::new(&mut png)
        .write_image(&[240, 20, 40], 1, 1, ExtendedColorType::Rgb8)
        .unwrap();
    let mut jpeg = vec![];
    JpegEncoder::new(&mut jpeg)
        .encode(&[80, 25, 10], 1, 1, ExtendedColorType::Rgb8)
        .unwrap();
    (png, jpeg)
}
#[test]
fn older_chat_schema_accepts_images_and_invalid_selections_never_create_a_turn() {
    let root = tempdir().unwrap();
    let profile = root.path().join("profile");
    let store = Store::at(&profile).unwrap();
    let chat = store
        .chats()
        .unwrap()
        .create(root.path(), Provider::Claude)
        .unwrap();
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.execute_batch("ALTER TABLE turns DROP COLUMN image_ids; PRAGMA user_version=1")
        .unwrap();
    drop(db);
    let chats = store.chats().unwrap();
    let png = pictures().0;
    let make = |id, bytes: &[u8], commit: bool| {
        let item = chats
            .attachment_start(id, "user-file.png", bytes.len() as u64, None)
            .unwrap();
        chats.attachment_append(id, item.id, 0, bytes).unwrap();
        if commit {
            chats.attachment_commit(id, item.id).unwrap();
        }
        item.id
    };
    let selected = make(chat, &png, true);
    let gemini = chats.create(root.path(), Provider::Gemini).unwrap();
    let other = make(gemini, &png, true);
    let pending = make(chat, &png, false);
    let malformed = make(chat, b"\x89PNG\r\n\x1a\ncorrupt", true);
    let mut oversized = Vec::new();
    PngEncoder::new(&mut oversized)
        .write_image(&vec![0; 8193], 8193, 1, ExtendedColorType::L8)
        .unwrap();
    let oversized = make(chat, &oversized, true);
    let tampered = make(chat, &png, true);
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE chat_attachment_chunks SET data=zeroblob(length(data)) WHERE id=?",
        [tampered.to_string()],
    )
    .unwrap();
    drop(db);
    let fake = make(chat, b"plain text", true);
    for (target, ids, message) in [
        (chat, vec![other], "Unknown attachment in this chat"),
        (chat, vec![pending], "Choose completed images"),
        (chat, vec![malformed], "Invalid image"),
        (chat, vec![oversized], "Invalid image"),
        (chat, vec![tampered], "integrity check"),
        (
            chat,
            (0..11).map(|_| Uuid::new_v4()).collect(),
            "10 different image attachments",
        ),
        (chat, vec![fake], "Choose a PNG or JPEG"),
        (
            chat,
            vec![selected, selected],
            "10 different image attachments",
        ),
    ] {
        let error = chats
            .send_with_images(target, "describe", Path::new("unavailable-worker"), &ids)
            .unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
        assert!(chats.history(target, None, 20).unwrap().is_empty());
    }
    chats.remove_attachment(chat, selected, false).unwrap();
}
#[test]
fn queued_images_survive_migration_edits_and_failed_admission_until_removed() {
    let root = tempdir().unwrap();
    let profile = root.path().join("profile");
    let store = Store::at(&profile).unwrap();
    let original = store.chats().unwrap();
    let id = original.create(root.path(), Provider::Claude).unwrap();
    let old = original
        .queue_add(id, "saved before images".into())
        .unwrap();
    drop(original);
    let db_path = profile.join("sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute_batch("ALTER TABLE chat_prompts DROP COLUMN image_ids; PRAGMA user_version=7")
        .unwrap();
    drop(db);
    let chats = store.chats().unwrap();
    let restored = chats.queue_list(id).unwrap();
    assert_eq!(restored[0].id, old.id);
    assert_eq!(restored[0].prompt, old.prompt);
    assert!(restored[0].image_attachments.is_empty());
    assert!(
        serde_json::to_value(&restored[0])
            .unwrap()
            .get("image_attachments")
            .is_none()
    );
    let png = pictures().0;
    let item = chats
        .attachment_start(id, "test.png", png.len() as u64, None)
        .unwrap();
    chats.attachment_append(id, item.id, 0, &png).unwrap();
    assert!(
        chats
            .queue_add_with_images(id, "incomplete".into(), &[item.id])
            .is_err()
    );
    chats.attachment_commit(id, item.id).unwrap();
    let other = chats.create(root.path(), Provider::Claude).unwrap();
    assert!(
        chats
            .queue_add_with_images(other, "foreign".into(), &[item.id])
            .is_err()
    );
    assert!(
        chats
            .queue_add_with_images(id, "duplicate".into(), &[item.id, item.id])
            .is_err()
    );
    let row = chats
        .queue_add_with_images(id, "first".into(), &[item.id])
        .unwrap();
    chats
        .queue_edit(id, row.id, 1, Some("revision two".into()))
        .unwrap();
    assert!(chats.queue_edit(id, row.id, 1, None).is_err());
    assert!(chats.remove_attachment(id, item.id, false).is_err());
    drop(chats);

    // Damage a temporary fixture's image to exercise a send refusal before any provider is started.
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute(
        "UPDATE chat_attachment_chunks SET data=zeroblob(length(data)) WHERE id=?",
        [item.id.to_string()],
    )
    .unwrap();
    drop(db);
    let chats = store.chats().unwrap();
    let err = chats
        .queue_send(id, row.id, 2, Path::new("no-worker"))
        .unwrap_err();
    assert!(err.to_string().contains("integrity"), "{err}");
    let rows = chats.queue_list(id).unwrap();
    assert_eq!(rows.len(), 2);
    let retained = rows.iter().find(|r| r.id == row.id).unwrap();
    assert_eq!(retained.prompt, "revision two");
    assert_eq!(retained.image_attachments, [item.id]);
    assert!(chats.history(id, None, 1).unwrap().is_empty());
    chats.queue_edit(id, row.id, 2, None).unwrap();
    chats.remove_attachment(id, item.id, false).unwrap();
    assert!(chats.attachments(id).unwrap().is_empty());
}

#[test]
fn the_pictures_of_a_queued_message_change_with_its_edit() {
    let root = tempdir().unwrap();
    let chats = Store::at(&root.path().join("profile"))
        .unwrap()
        .chats()
        .unwrap();
    let chat = chats.create(root.path(), Provider::Claude).unwrap();
    let other = chats.create(root.path(), Provider::Claude).unwrap();
    let png = pictures().0;
    let picture = |chat, name: &str| {
        let item = chats
            .attachment_start(chat, name, png.len() as u64, None)
            .unwrap();
        chats.attachment_append(chat, item.id, 0, &png).unwrap();
        chats.attachment_commit(chat, item.id).unwrap();
        item.id
    };
    let (first, second) = (picture(chat, "first.png"), picture(chat, "second.png"));
    let foreign = picture(other, "foreign.png");
    let row = chats
        .queue_add_with_images(chat, "Look".into(), &[first])
        .unwrap();
    let edit = |revision, editor, images: Option<&[Uuid]>| {
        chats.queue_hold(chat, row.id, revision, editor, EditAction::Acquire)?;
        let text = Some("Look again".into());
        chats.queue_edit_held_with(chat, row.id, revision, editor, text, images)
    };
    let editor = Uuid::new_v4();
    for refused in [&[foreign][..], &[first, first], &[Uuid::new_v4()]] {
        assert!(edit(1, editor, Some(refused)).is_err());
    }
    assert_eq!(chats.queue_list(chat).unwrap()[0].prompt, "Look");

    edit(1, editor, Some(&[second])).unwrap();
    let rows = chats.queue_list(chat).unwrap();
    assert_eq!(rows[0].image_attachments, [second]);
    // The one that went is in no message, so it is gone.
    let left = chats.attachments(chat).unwrap();
    assert_eq!(left.iter().map(|a| a.id).collect::<Vec<_>>(), [second]);

    // Words alone leave the pictures.
    edit(2, editor, None).unwrap();
    let rows = chats.queue_list(chat).unwrap();
    assert_eq!(rows[0].image_attachments, [second]);
    edit(3, editor, Some(&[])).unwrap();
    assert!(chats.attachments(chat).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn explicit_initial_and_resumed_image_turns_reach_four_offline_cli_adapters() {
    use serde_json::{Value, json};
    use std::{
        fs,
        process::Command,
        time::{Duration, Instant},
    };
    let root = tempdir().unwrap();
    let home = root.path().join("profile");
    let bin = root.path().join("bin");
    let repo = root.path().join("workspace");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&repo).unwrap();
    for tool in ["claude", "codex", "opencode2", "gemini"] {
        let file = bin.join(tool);
        fs::write(&file, include_bytes!("fixtures/image-provider.py")).unwrap();
        program::executable(file).unwrap();
    }
    let path =
        std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
    let call = |args: &[&str], ok: bool| {
        let result = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(&repo)
            .env("PATH", &path)
            .env("RUCA_HOME", &home)
            .env("HOME", root.path())
            .arg("chat")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.success(), ok, "{args:?}: {result:?}");
        String::from_utf8(if ok { result.stdout } else { result.stderr })
            .unwrap()
            .trim()
            .to_owned()
    };
    let (png, jpeg) = pictures();
    fs::write(root.path().join("misnamed.file"), &png).unwrap();
    fs::write(root.path().join("other.dat"), &jpeg).unwrap();
    let digest = |b: &[u8]| hex::encode(ring::digest::digest(&ring::digest::SHA256, b));
    let records = repo.join("image-records.jsonl");
    for (provider, tool) in [
        ("codex", "codex"),
        ("claude", "claude"),
        ("opencode", "opencode2"),
        ("gemini", "gemini"),
    ] {
        let chat = call(
            &[
                "new",
                "--provider",
                provider,
                "--cwd",
                repo.to_str().unwrap(),
            ],
            true,
        );
        let upload = |file: &str| -> String {
            serde_json::from_str::<Value>(&call(
                &[
                    "attachment",
                    "upload",
                    &chat,
                    root.path().join(file).to_str().unwrap(),
                ],
                true,
            ))
            .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let first = upload("misnamed.file");
        let second = upload("other.dat");
        let send = |prompt: &str, ids: &[&str], wait: bool| {
            let mut args = vec!["send", &chat, "--prompt", prompt];
            for id in ids {
                args.extend(["--attach-image", id]);
            }
            if wait {
                args.push("--wait");
            }
            call(&args, true)
        };
        let turn: Value =
            serde_json::from_str(&send("describe", &[&first, &second], true)).unwrap();
        assert_eq!(turn["state"], "completed");
        assert_eq!(turn["image_attachments"], json!([first, second]));
        assert_eq!(turn["answer"], "fixture reply");
        if provider == "gemini" {
            let step = &turn["steps"][0];
            assert_eq!(turn["steps"].as_array().unwrap().len(), 1, "{turn}");
            assert_eq!(
                (&step["action"], &step["target"]),
                (&json!("Read"), &json!("note.txt"))
            );
            assert_eq!(step["output"], "Read 3 lines");
            assert!(step["started_ms"].as_u64() <= step["ended_ms"].as_u64());
            let chats = Store::at(&home).unwrap().chats().unwrap();
            let usage = chats.context_usage(chat.parse().unwrap()).unwrap().unwrap();
            assert_eq!((usage.used, usage.window), (1200, 1_048_576));
        }
        // Automatic rollback after a late adapter failure must not affect
        // a committed turn. Explicit user removal is exercised below.
        {
            let chats = Store::at(&home).unwrap().chats().unwrap();
            let chat = Uuid::parse_str(&chat).unwrap();
            let image = Uuid::parse_str(&first).unwrap();
            chats.discard_unused_attachment(chat, image).unwrap();
            assert_eq!(
                chats.attachment_preview(chat, image, u64::MAX).unwrap().2,
                png
            );
        }
        let record: Value = serde_json::from_str(
            fs::read_to_string(&records)
                .unwrap()
                .lines()
                .last()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(record["provider"], tool);
        assert_eq!(record["resumed"], false);
        assert_eq!(record["prompt"], "describe");
        assert_eq!(record["sha"], json!([digest(&png), digest(&jpeg)]));
        assert_eq!(record["mime"], json!(["image/png", "image/jpeg"]));
        for value in record["paths"].as_array().unwrap() {
            let path = Path::new(value.as_str().unwrap());
            assert!(
                path.starts_with(home.canonicalize().unwrap().join("sessions")),
                "unexpected path {path:?}"
            );
            assert!(
                !path.exists(),
                "provider copy survived completion: {path:?}"
            );
        }
        // As many as a message takes.
        let more: Vec<_> = (1..10).map(|_| upload("misnamed.file")).collect();
        let ten: Vec<_> = [&second].into_iter().chain(&more).map(|id| &**id).collect();
        let turn: Value = serde_json::from_str(&send("again", &ten, true)).unwrap();
        assert_eq!(turn["state"], "completed");
        let record: Value = serde_json::from_str(
            fs::read_to_string(&records)
                .unwrap()
                .lines()
                .last()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(record["resumed"], true);
        assert_eq!(turn["answer"], "fixture reply");
        let mut shown = vec![digest(&png); 10];
        shown[0] = digest(&jpeg);
        assert_eq!(record["sha"], json!(shown));
        // A queue entry keeps its selected order across an edit and
        // a process restart. Only the current revision may be admitted.
        let queued: Value = serde_json::from_str(&call(
            &[
                "queue",
                "add",
                &chat,
                "--prompt",
                "queued",
                "--attach-image",
                &second,
                "--attach-image",
                &first,
            ],
            true,
        ))
        .unwrap();
        assert_eq!(queued["image_attachments"], json!([second, first]));
        let item = queued["id"].as_str().unwrap();
        call(
            &[
                "queue",
                "edit",
                &chat,
                item,
                "--revision",
                "1",
                "--prompt",
                "after edit",
            ],
            true,
        );
        call(&["queue", "send", &chat, item, "--revision", "1"], false);
        assert!(call(&["attachment", "remove", &chat, &first], false).contains("queued prompt"));
        let args = ["queue", "send", &chat, item, "--revision", "2"];
        let receipt = call(&args, true);
        assert_eq!(call(&args, true), receipt);
        let chats = Store::at(&home).unwrap().chats().unwrap();
        let id = Uuid::parse_str(&chat).unwrap();
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let turns = chats.history(id, None, 10).unwrap();
            assert_eq!(turns.len(), 3);
            if turns[2].state == "completed" {
                break;
            }
            assert!(
                Instant::now() < until,
                "queued image turn failed: {:?}",
                turns[2]
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(chats.queue_list(id).unwrap().is_empty());
        let record: Value = serde_json::from_str(
            fs::read_to_string(&records)
                .unwrap()
                .lines()
                .last()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(record["prompt"], "after edit");
        assert_eq!(record["sha"], json!([digest(&jpeg), digest(&png)]));
        assert_eq!(record["mime"], json!(["image/jpeg", "image/png"]));
        drop(chats);
        if provider == "gemini" {
            for (marker, expected) in [
                ("gemini-no-images", "does not support ACP image input"),
                ("gemini-no-load", "cannot load the saved"),
                ("gemini-wrong-session", "different session ID"),
            ] {
                fs::write(repo.join(marker), "").unwrap();
                call(
                    &[
                        "send",
                        &chat,
                        "--prompt",
                        "fixture failure",
                        "--attach-image",
                        &first,
                        "--wait",
                    ],
                    false,
                );
                fs::remove_file(repo.join(marker)).unwrap();
                let history: Value =
                    serde_json::from_str(&call(&["history", &chat], true)).unwrap();
                let last = history.as_array().unwrap().last().unwrap();
                assert_eq!(last["state"], "failed");
                assert!(last["error"].as_str().unwrap().contains(expected), "{last}");
            }
        }
        if provider == "codex" {
            send("hold", &[&first], false);
            let until = Instant::now() + Duration::from_secs(15);
            while !fs::read_to_string(&records)
                .unwrap()
                .lines()
                .last()
                .unwrap()
                .contains("\"hold\"")
            {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(call(&["attachment", "remove", &chat, &first], false).contains("active turn"));
            let held: Value = serde_json::from_str(
                fs::read_to_string(&records)
                    .unwrap()
                    .lines()
                    .last()
                    .unwrap(),
            )
            .unwrap();
            let path = Path::new(held["paths"][0].as_str().unwrap());
            assert!(path.is_file());
            call(&["cancel", &chat], true);
            let chats = Store::at(&home).unwrap().chats().unwrap();
            loop {
                let state = chats
                    .history(Uuid::parse_str(&chat).unwrap(), None, 1)
                    .unwrap()[0]
                    .state
                    .clone();
                if state != "running" && state != "queued" && !path.exists() {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "Cancellation did not reap the private provider copy: {state}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        call(&["attachment", "remove", &chat, &first], true);
        let history: Value = serde_json::from_str(&call(&["history", &chat], true)).unwrap();
        assert_eq!(history[0]["image_attachments"][0], first);
    }
}
