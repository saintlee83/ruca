//! What a Claude turn is started with, through the real worker and an offline stand-in.
#![cfg(unix)]
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider,
        bots::{Role, settings::Settings},
        codex::Selection,
    },
};
use std::{fs, io, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

struct Fixture {
    _temp: tempfile::TempDir,
    cwd: PathBuf,
    chats: Chats,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let cli = cwd.join("claude");
        fs::write(
            &cli,
            r#"#!/bin/sh -f
if [ "$1" = --version ]; then read -r version < version; echo "$version (Claude Code)"; exit; fi
printf '%s\n' "$@" "level=${CLAUDE_CODE_EFFORT_LEVEL:-none}" > arguments
/bin/cat > prompt
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"dd3bb280-5219-42b7-a181-894a957114fd","result":"Received"}'
"#,
        )?;
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700))?;
        let chats = Store::at(&cwd.join("profile"))?.chats()?;
        Ok(Self {
            _temp: temp,
            cwd,
            chats,
        })
    }

    /// Runs Ruca with a Claude of this `version`. What Claude was started with at last.
    fn run(&self, version: &str, args: &[&str]) -> io::Result<Vec<String>> {
        fs::write(self.cwd.join("version"), format!("{version}\n"))?;
        let out = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .env_clear()
            .env("HOME", &self.cwd)
            .env("RUCA_HOME", self.cwd.join("profile"))
            .env("PATH", &self.cwd)
            .env("CLAUDE_CODE_EFFORT_LEVEL", "low")
            .current_dir(&self.cwd)
            .args(args)
            .output()?;
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}");
        let args = fs::read_to_string(self.cwd.join("arguments")).unwrap_or_default();
        Ok(args.lines().map(str::to_owned).collect())
    }
}

fn value(args: &[String], name: &str) -> Option<String> {
    let at = args.iter().position(|arg| arg == name)?;
    Some(args[at + 1].clone())
}

#[test]
fn an_effort_and_the_fast_mode_apply_from_the_next_turn_and_an_older_claude_still_answers()
-> io::Result<()> {
    let f = Fixture::new()?;
    let id = f.chats.create(&f.cwd, Provider::Claude)?;
    let sent = |version: &str| -> io::Result<Vec<String>> {
        let chat = id.to_string();
        let args = f.run(
            version,
            &["chat", "send", &chat, "--prompt", "Go", "--wait"],
        )?;
        assert_eq!(f.chats.history(id, None, 1)?[0].answer, "Received");
        Ok(args)
    };
    let plain = sent("2.1.358")?;
    assert_eq!(value(&plain, "--effort"), None);
    assert_eq!(value(&plain, "--settings"), None);
    assert_eq!(plain.last().unwrap(), "level=low");

    f.chats.pick_codex(
        Some(id),
        &Selection {
            model: Some("fable".into()),
            effort: Some("xhigh".into()),
            fast: true,
        },
    )?;
    let chosen = sent("2.1.358")?;
    assert_eq!(value(&chosen, "--model").as_deref(), Some("fable"));
    assert_eq!(value(&chosen, "--effort").as_deref(), Some("xhigh"));
    assert_eq!(
        value(&chosen, "--settings").as_deref(),
        Some(r#"{"fastMode":true}"#)
    );
    assert!(chosen.iter().any(|arg| arg == "--resume"));
    // Claude would take the variable over the option.
    assert_eq!(chosen.last().unwrap(), "level=none");

    let older = sent("2.1.37")?;
    assert_eq!(value(&older, "--effort"), None);
    assert_eq!(older.last().unwrap(), "level=low");

    f.chats.options(id, Some(Some("opus".into())), None)?;
    let other = sent("2.1.358")?;
    assert_eq!(value(&other, "--effort"), None);
    assert_eq!(value(&other, "--settings"), None);
    Ok(())
}

#[test]
fn a_command_behind_a_goal_or_a_role_still_begins_a_text() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.chats.create(&f.cwd, Provider::Claude)?;
    f.chats.options(chat, None, Some(Some("Ship it".into())))?;
    let chat = chat.to_string();
    // What Claude was sent, and whether as a line of JSON.
    let said = |args: &[&str]| -> io::Result<(bool, Vec<String>)> {
        let args = f.run("2.1.358", args)?;
        let input = fs::read_to_string(f.cwd.join("prompt"))?;
        if value(&args, "--input-format").as_deref() != Some("stream-json") {
            return Ok((false, vec![input]));
        }
        let line: serde_json::Value = serde_json::from_str(&input)?;
        let texts = line["message"]["content"].as_array().unwrap().iter();
        let texts = texts.map(|it| it["text"].as_str().unwrap_or("a picture").to_owned());
        Ok((true, texts.collect()))
    };
    let send = |text| said(&["chat", "send", &chat, "--prompt", text, "--wait"]);
    let front = "Conversation goal:\nShip it\n\nMessage:";
    let deploy = "/deploy:now 지금\n\nand /tell me";
    assert_eq!(send(deploy)?, (true, vec![front.into(), deploy.into()]));
    assert_eq!(send("Go")?, (false, vec![format!("{front}\nGo")]));
    assert_eq!(send("/compact")?, (false, vec!["/compact".into()]));

    let mut png = vec![];
    PngEncoder::new(&mut png)
        .write_image(&[240, 20, 40], 1, 1, ExtendedColorType::Rgb8)
        .unwrap();
    let id = chat.parse().unwrap();
    let size = png.len() as u64;
    let picture = f.chats.attachment_start(id, "photo.png", size, None)?.id;
    f.chats.attachment_append(id, picture, 0, &png)?;
    f.chats.attachment_commit(id, picture)?;
    let picture = picture.to_string();
    let with = ["--attach-image", &picture, "--wait"];
    let args = [&["chat", "send", &chat, "--prompt", "/look"], &with[..]].concat();
    let texts = vec!["a picture".into(), front.into(), "/look".into()];
    assert_eq!(said(&args)?, (true, texts));

    let role = Role {
        name: "Writer".into(),
        purpose: "Write".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = f.chats.register_bot(&f.cwd, Provider::Claude, role)?;
    let (_, texts) = said(&[
        "bot",
        "run",
        &bot.to_string(),
        "--prompt",
        "/notes",
        "--wait",
    ])?;
    assert_eq!(texts.last().unwrap(), "/notes");
    assert!(texts.len() == 2 && texts[0].starts_with("Your name is Writer."));
    Ok(())
}

#[test]
fn a_bot_s_effort_is_for_its_own_chats_and_not_for_the_worker_of_a_run() -> io::Result<()> {
    let f = Fixture::new()?;
    let role = Role {
        name: "Writer".into(),
        purpose: "Write".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let settings = Settings {
        effort: Some("max".into()),
        ..Default::default()
    };
    let bot = f
        .chats
        .register_bot_with(&f.cwd, Provider::Claude, role, &settings)?;
    f.chats.save_prompt(bot, "notes", "Read the notes")?;
    let bot = bot.to_string();
    let own = f.run("2.1.358", &["bot", "run", &bot, "--prompt", "Go", "--wait"])?;
    assert_eq!(value(&own, "--effort").as_deref(), Some("max"));
    fs::remove_file(f.cwd.join("arguments"))?;

    // The review of a run names no effort.
    let task = Uuid::new_v4().to_string();
    let add = ["task-add", "current", "--bot", &bot, "--saved", "notes"];
    for args in [
        &["create", "--objective", "Notes"][..],
        &[&add[..], &["--id", &task]].concat(),
        &["start", "current", &task, "--wait"],
    ] {
        f.run("2.1.358", &[&["run", "--cwd", "."], args].concat())?;
    }
    let args = fs::read_to_string(f.cwd.join("arguments"))?;
    assert!(args.contains("--print") && !args.contains("--effort"));
    Ok(())
}
