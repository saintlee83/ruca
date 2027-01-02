//! The same flow as in the two windows. Only the host is a separate
//! process. Neither harness starts a native window or loads a website.
use super::{Window, fill, press, remote_window};
use crate::{
    egui,
    single_instance::{Claim, claim},
};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    io,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(60);

#[test]
#[ignore = "requires the matching ruca-host binary from cargo build --workspace"]
fn a_reviewed_clone_reaches_only_the_selected_local_destination() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let folder = tmp.path().canonicalize()?;
    let profile = folder.join("profile");
    let source = folder.join("source");
    let parent = folder.join("projects");
    for dir in [&profile, &source, &parent] {
        std::fs::create_dir(dir)?;
    }
    std::fs::write(source.join("notes"), "one local copy")?;
    for args in [
        &["init", "-q", "--template=", "-b", "main"][..],
        &["add", "notes"],
        &["commit", "-qm", "initial"],
    ] {
        let result = Command::new("git")
            .current_dir(&source)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", folder.join("empty"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=example@example.invalid",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .output()?;
        assert!(result.status.success(), "{result:?}");
    }
    let target = parent.join("approved");
    let link = folder.join("pairing");
    let _host = host_with(&folder, &profile, &source, &link, |cmd| {
        cmd.arg("--allow-clone-repo")
            .arg(&source)
            .arg(&parent)
            .arg("approved");
    })?;
    let mut h = remote_window();
    h.state_mut().destination(link, None);
    h.run_steps(4);
    let request = |h: &mut Window, label: &str| {
        press(h, label);
        let end = Instant::now() + WAIT;
        while h.state().pending.is_some() {
            assert!(Instant::now() < end, "No reply for {label}");
            std::thread::sleep(Duration::from_millis(10));
            h.run_steps(1);
        }
        h.run_steps(4);
    };
    request(&mut h, "Status");
    press(&mut h, "Clone project…");
    fill(&mut h, "Repository source", source.to_str().unwrap());
    fill(&mut h, "Destination parent", parent.to_str().unwrap());
    fill(&mut h, "New folder name", "approved");
    request(&mut h, "Review clone");
    h.get_by_label("approved");
    assert!(!target.exists());
    request(&mut h, "Clone on this host");
    h.get_by_label("Project registered on host");
    assert_eq!(
        std::fs::read_to_string(target.join("notes"))?,
        "one local copy"
    );
    assert_eq!(
        ruca_workspace::Store::new(profile).get(&target)?.path,
        target
    );
    Ok(())
}

struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn host(
    folder: &Path,
    profile: &Path,
    workspace: &Path,
    link: &Path,
    grant: &str,
) -> io::Result<Host> {
    host_with(folder, profile, workspace, link, |cmd| {
        cmd.arg(grant).arg(workspace);
    })
}

pub(in crate::remote) fn pane_host(
    folder: &Path,
    profile: &Path,
    workspace: &Path,
    link: &Path,
    terminal: ruca_sessions::Uuid,
) -> io::Result<impl Drop + use<>> {
    host_with(folder, profile, workspace, link, |cmd| {
        cmd.arg("--share-terminals")
            .arg(workspace)
            .arg("--allow-terminal-recovery")
            .arg(workspace)
            .arg(terminal.to_string());
    })
}

fn host_with(
    folder: &Path,
    profile: &Path,
    workspace: &Path,
    link: &Path,
    configure: impl FnOnce(&mut Command),
) -> io::Result<Host> {
    // Run the host from this build only. A missing binary is a test
    // failure, even if an installation is available on the system.
    let exe = std::env::current_exe()?;
    let binary = exe
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join("ruca-host");
    assert!(binary.symlink_metadata()?.is_file());
    assert!(profile.starts_with(folder) && workspace.starts_with(folder));
    let mut command = Command::new(binary);
    configure(&mut command);
    let mut server = Host(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear()
            .current_dir(folder)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", folder)
            .env("RUCA_HOME", profile)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["--listen", "127.0.0.1:0", "--identity-file"])
            .arg(folder.join("host.db"))
            .arg("--pairing-file")
            .arg(link)
            .spawn()?,
    );
    let deadline = Instant::now() + WAIT;
    while !link.is_file() {
        assert!(
            Instant::now() < deadline && server.0.try_wait()?.is_none(),
            "local host did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(server)
}

fn click<T>(h: &mut Harness<'_, T>, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.run_steps(3);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
    }
}

fn until<T>(
    client: &mut Window,
    owner: &mut Harness<'_, T>,
    step: &str,
    done: impl Fn(&Window, &Harness<'_, T>) -> bool,
) {
    let deadline = Instant::now() + WAIT;
    while !done(client, owner) {
        assert!(Instant::now() < deadline, "timed out waiting for {step}");
        std::thread::sleep(Duration::from_millis(10));
        owner.run_steps(1);
        client.run_steps(1);
    }
}

#[test]
#[ignore = "requires the matching ruca-host binary from cargo build --workspace"]
fn worker_chat_opens_only_the_approved_original_turn() -> io::Result<()> {
    use ruca_sessions::{
        Uuid,
        chat::{Provider, bots::Role, runs::Plan},
    };
    use rusqlite::{Connection, params};
    let tmp = tempfile::tempdir()?;
    let folder = tmp.path().canonicalize()?;
    let profile = folder.join("profile");
    let root = folder.join("workspace");
    std::fs::create_dir(&root)?;
    ruca_workspace::Store::new(profile.clone())
        .add_as(&root, ruca_workspace::ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let bot = chats.register_bot(
        &root,
        Provider::Claude,
        Role {
            name: "Local worker".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    chats.save_prompt(bot, "check", "Original request")?;
    let (run, task, session) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let runs = chats.runs(&root)?;
    runs.create(run, "Review sample")?;
    runs.add_task(
        run,
        Plan {
            id: task,
            bot,
            saved: "check".into(),
            parent: None,
            requires: vec![],
        },
    )?;
    // Seed a completed worker without starting a provider or a terminal.
    let chat = chats.create(&root, Provider::Claude)?.to_string();
    let db = Connection::open(profile.join("sessions/chats.sqlite3")).map_err(io::Error::other)?;
    let seed = || -> rusqlite::Result<()> {
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,'check',1)",
            params![chat, bot.to_string()],
        )?;
        tx.execute("INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Original request','queued',1)",
            params![chat,session.to_string()])?;
        let turn = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,1)",
            params![task.to_string(), chat, turn],
        )?;
        tx.execute("UPDATE turns SET answer='Original answer',state='completed',finished=CAST(unixepoch('subsec')*1000 AS INTEGER) WHERE number=?",[turn])?;
        tx.commit()
    };
    seed().map_err(io::Error::other)?;
    let link = folder.join("pairing");
    let _host = host_with(&folder, &profile, &root, &link, |cmd| {
        cmd.arg("--share-runs")
            .arg(&root)
            .arg("--share-run-transcript")
            .arg(format!("{run}:{task}"));
    })?;
    let mut client = remote_window();
    client.state_mut().destination(link, None);
    client.run_steps(4);
    let read = |client: &mut Window, label: &str| {
        press(client, label);
        let end = Instant::now() + WAIT;
        while client.state().pending.is_some() {
            assert!(Instant::now() < end, "Waiting for {label}");
            std::thread::sleep(Duration::from_millis(15));
            client.run_steps(1);
        }
        client.run_steps(4);
    };
    for label in ["Worktrees", "Workers…", "View workers", "Open chat"] {
        read(&mut client, label);
    }
    client.get_by_label(&chat);
    assert!(client.query_by_label("Original request").is_none());
    assert!(client.query_by_label("Original answer").is_none());
    read(&mut client, "Original message");
    client.get_by_label("Original request");
    read(&mut client, "View result");
    client.get_by_label("Original answer");
    assert_eq!(
        runs.worker_dock(run, None, 8)?["rows"][0]["acknowledged"],
        false
    );
    assert!(sessions.list()?.is_empty());
    runs.worker_release(run, task)?;
    read(&mut client, "Refresh");
    client.get_by_label_contains("no longer has an open chat");
    assert!(client.query_by_label("Original answer").is_none());
    Ok(())
}

#[test]
#[ignore = "requires the matching ruca-host binary from cargo build --workspace"]
fn shared_artifact_preview_is_inert_and_rechecks_publication() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().canonicalize()?;
    let mut owner = crate::tests::window(&folder)?;
    let store = owner.state().store.clone();
    let profile = store.profile_dir();
    let path = owner.state().workspace.clone().unwrap();
    let published = ruca_artifacts::Artifacts::at(profile, &path)?;
    let row = published.publish("fixture", &ruca_artifacts::Document {
        filename: "report.html",
        title: Some("Workspace report"),
        mime: "text/html",
        content: "<script>ignored()</script><a href='https://example.invalid'>Published text</a>",
    })?;
    let link = folder.join("artifacts.link");
    let _server = host(&folder, profile, &path, &link, "--share-artifacts")?;
    let mut client = remote_window();
    client.state_mut().destination(link, None);
    client.run_steps(4);
    let mut read = |client: &mut Window, label: &str| {
        press(client, label);
        until(client, &mut owner, label, |client, _| {
            client.state().pending.is_none()
        });
        client.run_steps(4);
    };
    read(&mut client, "Worktrees");
    read(&mut client, "Artifacts…");
    client.get_by_label("Workspace report");
    read(&mut client, "Preview");
    client.get_by_label("Published text");
    for absent in ["ignored()", "example.invalid", "local-only"] {
        assert!(client.query_by_label_contains(absent).is_none());
    }
    read(&mut client, "Back to artifacts");
    published.unpublish(&row.slug, row.revision)?;
    read(&mut client, "Preview");
    assert!(matches!(&client.state().reply, Some(Err(_))));
    assert!(client.query_by_label("Published text").is_none());
    read(&mut client, "Refresh list");
    client.get_by_label("No shared artifacts on this page.");
    Ok(())
}

#[test]
#[ignore = "requires the matching ruca-host binary from cargo build --workspace"]
fn browser_decisions_between_windows() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().canonicalize()?;
    let mut owner = crate::tests::window(&folder)?;
    let store = owner.state().store.clone();
    let profile = store.profile_dir();
    let Claim::Owner(mut instance) = claim(profile, None, WAIT, false)? else {
        panic!("the isolated profile must be free")
    };
    instance.listen(&owner.ctx);
    owner.state_mut().instance = Some(*instance);
    let path = owner.state().workspace.clone().unwrap();
    let tabs = owner.state().benches[&path].list.len();
    let link = folder.join("access.link");
    let _server = host(&folder, profile, &path, &link, "--allow-browser-review")?;

    let mut client = remote_window();
    client.state_mut().destination(link, None);
    client.run_steps(5);
    press(&mut client, "Status");
    until(&mut client, &mut owner, "status", |client, _| {
        client.state().pending.is_none()
    });
    client.run_steps(4);
    client.get_by_label("Runtime status");

    let review = "Review a browser request";
    let url = "https://example.invalid/demo";
    for choice in ["Decline", "Stop waiting", "Open blank tab"] {
        let approve = choice == "Open blank tab";
        if approve {
            press(&mut client, "Worktrees");
            until(&mut client, &mut owner, "worktrees", |client, _| {
                client.state().pending.is_none()
            });
            client.run_steps(4);
            client.get_by_label(path.to_str().unwrap());
            press(&mut client, "Request tab here…");
            assert!(client.state().pending.is_none());
            owner.run_steps(4);
            assert!(owner.query_by_label(review).is_none());
            assert_eq!(owner.state().benches[&path].list.len(), tabs);
            press(&mut client, "Request a blank tab");
        } else {
            press(&mut client, "Request tab…");
            fill(&mut client, "Workspace on the host", path.to_str().unwrap());
            fill(&mut client, "HTTPS address", url);
        }
        press(&mut client, "Review request");
        assert!(client.state().pending.is_none());
        click(&mut client, "Send request");
        until(&mut client, &mut owner, "local review", |client, owner| {
            if let Some(Err(reason)) = client.state().reply.as_ref() {
                panic!("could not submit the request: {reason}");
            }
            client
                .query_by_label("Waiting for local approval on the host…")
                .is_some()
                && owner.query_by_label(review).is_some()
        });
        owner.run_steps(4);
        assert_eq!(owner.state().benches[&path].list.len(), tabs);
        if !approve {
            owner.get_by_label(url);
        }
        if choice == "Stop waiting" {
            press(&mut client, choice);
        } else {
            click(&mut owner, choice);
        }
        until(&mut client, &mut owner, choice, |client, owner| {
            client.state().pending.is_none() && owner.query_by_label(review).is_none()
        });
        client.run_steps(4);
        client.get_by_label_contains(match choice {
            "Decline" => "The host declined the request.",
            "Stop waiting" => "Stopped waiting.",
            _ => "The host opened a tab.",
        });
        assert_eq!(
            owner.state().benches[&path].list.len(),
            tabs + usize::from(approve)
        );
    }
    Ok(())
}

use crate::codex_question;

#[test]
#[ignore = "requires the matching ruca-host binary from cargo build --workspace"]
fn approved_chat_waits_for_a_new_turn_and_opens_only_its_selected_part() -> io::Result<()> {
    use ruca_sessions::{
        Uuid,
        chat::{Provider, titles::Change},
    };
    use rusqlite::{Connection, params};
    let tmp = tempfile::tempdir()?;
    let folder = tmp.path().canonicalize()?;
    let profile = folder.join("profile");
    let root = folder.join("workspace");
    std::fs::create_dir(&root)?;
    ruca_workspace::Store::new(profile.clone())
        .add_as(&root, ruca_workspace::ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let id = chats.create(&root, Provider::Codex)?;
    let hidden = chats.create(&root, Provider::Claude)?;
    chats.change_title(id, 0, Change::Rename("Shared brief".into()))?;
    chats.change_title(hidden, 0, Change::Rename("Unshared brief".into()))?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3")).map_err(io::Error::other)?;
    let link = folder.join("pairing");
    let _host = host_with(&folder, &profile, &root, &link, |cmd| {
        cmd.arg("--share-agent-chat")
            .arg(id.to_string())
            .arg("--share-chat-mcp-status")
            .arg(id.to_string())
            .arg("--allow-skip-async-questions")
            .arg(id.to_string());
    })?;
    let mut client = remote_window();
    client.state_mut().destination(link, None);
    client.run_steps(4);
    let wait = |client: &mut Window| {
        let end = Instant::now() + WAIT;
        while client.state().pending.is_some() {
            assert!(Instant::now() < end, "No desktop reply");
            std::thread::sleep(Duration::from_millis(10));
            client.run_steps(1);
        }
        client.run_steps(4);
    };
    for button in ["Status", "Chats"] {
        press(&mut client, button);
        wait(&mut client);
    }
    client.get_by_label("Shared brief");
    assert!(client.query_by_label("Unshared brief").is_none());
    press(&mut client, "View turns");
    wait(&mut client);
    press(&mut client, "Watch next completion");
    let until = Instant::now() + WAIT;
    while client
        .query_by_label_contains("Waiting for the next completion")
        .is_none()
    {
        assert!(
            Instant::now() < until && client.state().pending.is_some(),
            "Watch never became ready"
        );
        std::thread::sleep(Duration::from_millis(10));
        client.run_steps(1);
    }
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,error,state,created,finished)
      VALUES(?,?,'Private question','The approved reply','Private diagnostic','completed',10,12)",
        params![id.to_string(), Uuid::new_v4().to_string()],
    )
    .map_err(io::Error::other)?;
    wait(&mut client);
    client.get_by_label_contains("finished · Completed");
    assert!(client.query_by_label("The approved reply").is_none());
    press(&mut client, "Read answer");
    wait(&mut client);
    client.get_by_label("The approved reply");
    for absent in ["Private question", "Private diagnostic", "Send"] {
        assert!(client.query_by_label_contains(absent).is_none());
    }
    press(&mut client, "Back to turns");
    wait(&mut client);
    press(&mut client, "MCP report…");
    wait(&mut client);
    client.get_by_label_contains("did not report server status");
    assert!(client.query_by_label("The approved reply").is_none());
    let turn = u64::try_from(db.last_insert_rowid()).unwrap();
    codex_question::seed(&chats, &db, id, turn, "Add the chart?", &["Yes", "No"])?;
    for button in ["Back to turns", "Async questions…"] {
        press(&mut client, button);
        wait(&mut client);
    }
    client.get_by_label("Add the chart?");
    press(&mut client, "Skip this card…");
    let current = codex_question::seed(&chats, &db, id, turn, "Add the summary?", &[])?;
    press(&mut client, "Confirm skip");
    wait(&mut client);
    assert_eq!(chats.async_questions(id)?, Some(current));
    press(&mut client, "Refresh");
    wait(&mut client);
    client.get_by_label("Add the summary?");
    assert!(client.query_by_label("Confirm skip").is_none());
    press(&mut client, "Skip this card…");
    press(&mut client, "Confirm skip");
    wait(&mut client);
    client.get_by_label_contains("No answer was sent");
    assert_eq!(chats.async_questions(id)?, None);
    assert_eq!(
        db.query_row("SELECT count(*) FROM turns", [], |row| row.get::<_, u64>(0))
            .map_err(io::Error::other)?,
        1
    );
    assert!(sessions.list()?.is_empty());
    Ok(())
}
