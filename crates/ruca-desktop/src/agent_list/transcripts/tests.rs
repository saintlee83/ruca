use super::{super::*, Cache, PASS, Root, resume};
use crate::{Desktop, right_sidebar::Activity, tests::window};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use std::{fs, time::SystemTime};

pub(in crate::agent_list) const A: &str = "11111111-1111-4111-8111-111111111111";
pub(in crate::agent_list) const B: &str = "22222222-2222-4222-8222-222222222222";
pub(in crate::agent_list) const C: &str = "33333333-3333-4333-8333-333333333333";

pub(in crate::agent_list) fn write(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

pub(super) fn age(path: &Path, seconds: u64) {
    let at = SystemTime::now() - Duration::from_secs(seconds);
    fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(at))
        .unwrap();
}

pub(in crate::agent_list) fn claude(root: &Path, id: &str, cwd: &Path, prompt: &str) -> PathBuf {
    let bucket: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let path = root.join(bucket).join(format!("{id}.jsonl"));
    write(
        &path,
        &[
            json!({"type":"user","sessionId":id,"cwd":cwd,"timestamp":"2026-02-05T20:10:01.000Z",
                "message":{"role":"user","content":prompt}}),
            json!({"type":"assistant","sessionId":id,"cwd":cwd,"timestamp":"2026-02-05T20:10:02.000Z",
                "message":{"role":"assistant","model":"claude-x","content":[
                    {"type":"thinking","thinking":"no"},{"type":"text","text":"Done"}]}}),
        ],
    );
    path
}

fn scan(roots: &[Root]) -> Vec<Row> {
    let (rows, more) = Cache::default().scan(roots, PASS);
    assert!(!more);
    rows
}

#[test]
fn each_agent_s_files_give_their_conversations() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let cwd = dir.join("work");
    let roots = ["claude", "codex", "gemini", "copilot", "opencode"].map(|agent| {
        let at = if agent == "opencode" {
            "opencode/storage/session"
        } else {
            agent
        };
        (agent, dir.join(at))
    });
    let log = claude(&roots[0].1, A, &cwd, "<command-name>/clear</command-name>");
    let mut text = fs::read_to_string(&log).unwrap();
    text += &json!({"type":"user","cwd":dir,"message":{"content":"Fix the build"}}).to_string();
    text += "\n{\"type\":\"user\",\"message\":{\"con";
    fs::write(&log, text).unwrap();
    // Subagents and files that are not transcripts.
    write(
        &log.with_file_name("agent-1.jsonl"),
        &[json!({"type":"user","message":{"content":"x"}})],
    );
    write(
        &log.with_file_name(format!("{B}.jsonl")),
        &[json!({"type":"file-history-snapshot"})],
    );

    let day = roots[1].1.join("2026/02/05");
    let codex = |id: &str, source: Value| {
        vec![
            json!({"timestamp":"2026-02-05T20:10:01.000Z","type":"session_meta",
                "payload":{"id":id,"cwd":cwd,"source":source}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":"<environment_context>x</environment_context>"}]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":"Add a test"}]}}),
            json!({"type":"event_msg","payload":{"type":"user_message",
                "message":"# Files:\nx\n## My request for Codex:\nAdd a test"}}),
            json!({"timestamp":"2026-02-05T20:10:09.000Z","type":"event_msg",
                "payload":{"type":"agent_message","message":"Added"}}),
        ]
    };
    write(
        &day.join(format!("rollout-1-{A}.jsonl")),
        &codex(A, json!("cli")),
    );
    write(
        &day.join(format!("rollout-2-{B}.jsonl")),
        &codex(B, json!("cli")),
    );
    let child = json!({"subagent":{"thread_spawn":{"parent_thread_id":A}}});
    write(&day.join(format!("rollout-3-{C}.jsonl")), &codex(C, child));
    write(
        &dir.join("session_index.jsonl"),
        &[
            json!({"id":B,"thread_name":"Old"}),
            json!({"id":B,"thread_name":"Named"}),
        ],
    );

    let context = format!(
        "<session_context>\n**Workspace Directories:**\n  - {}\n</session_context>",
        cwd.display()
    );
    let turn =
        |id: &str, kind: &str, text: &str| json!({"id":id,"type":kind,"content":[{"text":text}]});
    write(
        &roots[2].1.join("p/chats/session-1.jsonl"),
        &[
            json!({"sessionId":A,"startTime":"2026-02-05T20:10:01.000Z"}),
            turn("1", "user", &context),
            turn("2", "user", "Explain it"),
            turn("3", "gemini", "Sure"),
            turn("3", "gemini", "Sure"),
        ],
    );
    write(
        &roots[2].1.join("p/chats/session-2.json"),
        &[json!({"sessionId":B,"messages":[turn("1", "user", "In a document")]})],
    );
    write(&roots[2].1.join("p/logs.json"), &[json!([])]);
    write(
        &roots[3].1.join(A).join("events.jsonl"),
        &[
            json!({"type":"session.start","data":{"sessionId":A,"context":{"cwd":cwd}}}),
            json!({"type":"user.message","data":{"content":"Ship it"}}),
            json!({"type":"user.message","agentId":"a","data":{"content":"a subagent's"}}),
            json!({"type":"assistant.message","data":{"content":"Shipped"}}),
        ],
    );
    write(
        &roots[4].1.join("p/ses_1.json"),
        &[
            json!({"id":"ses_1","title":"Tidy up","directory":cwd,"time":{"created":1000,"updated":2000}}),
        ],
    );
    write(
        &dir.join("opencode/storage/message/ses_1/msg_1.json"),
        &[json!({})],
    );
    write(
        &roots[4].1.join("p/ses_2.json"),
        &[json!({"id":"ses_2","parentID":"ses_1","title":"Child"})],
    );

    let mut found: Vec<_> = scan(&roots)
        .into_iter()
        .map(|row| {
            let named = row.cwd == cwd;
            assert!(named || row.cwd.as_os_str().is_empty(), "{:?}", row.cwd);
            (row.agent, row.session, row.title, row.messages, named)
        })
        .collect();
    found.sort();
    let row = |agent: &str, id: &str, title: &str, messages, named| {
        (
            agent.to_owned(),
            id.to_owned(),
            title.to_owned(),
            messages,
            named,
        )
    };
    assert_eq!(
        found,
        [
            row("claude", A, "Fix the build", 2, true),
            row("codex", A, "Add a test", 2, true),
            row("codex", B, "Named", 2, true),
            row("copilot", A, "Ship it", 2, true),
            row("gemini", A, "Explain it", 2, true),
            row("gemini", B, "In a document", 1, false),
            row("opencode", "ses_1", "Tidy up", 1, true),
        ]
    );
}

#[test]
fn a_gemini_log_shows_the_messages_its_changes_leave() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("gemini");
    let log = root.join("p/chats/session-1.jsonl");
    let turn =
        |id: &str, kind: &str, text: &str| json!({"id":id,"type":kind,"content":[{"text":text}]});
    let shown = || {
        let rows = scan(&[("gemini", root.clone())]);
        assert_eq!(rows.len(), 1);
        let said: Vec<String> = rows[0]
            .preview
            .iter()
            .map(|(_, text)| text.clone())
            .collect();
        (rows[0].title.clone(), rows[0].messages, said)
    };
    let mut lines = vec![
        json!({"sessionId":A,"startTime":"2026-02-05T20:10:01.000Z"}),
        turn("later", "user", "Later"),
        turn("u", "user", "Draft"),
        turn("a", "gemini", "old"),
        turn("gone", "gemini", "removed"),
        turn("u", "user", "Question"),
        json!({"$patch":{"updates":[{"id":"a","content":[{"text":"answer"}]}],
            "removeIds":["gone"],"orderIds":["u","a","later"]}}),
        turn("back", "user", "rewound"),
        turn("after", "gemini", "rewound too"),
        json!({"$rewindTo":"back"}),
    ];
    write(&log, &lines);
    let (title, messages, said) = shown();
    assert_eq!((title.as_str(), messages), ("Question", 3));
    assert_eq!(said, ["Question", "answer", "Later"]);

    // Rewound to a message of the part that is not read: the start stays, the end goes.
    let filler = "middle ".repeat(100);
    lines.extend((0..1000).map(|n| turn(&format!("m{n}"), "gemini", &filler)));
    lines.push(json!({"$rewindTo":"m500"}));
    lines.push(turn("last", "user", "Last"));
    write(&log, &lines);
    let (title, messages, said) = shown();
    // An end holds fewer than 200 of the long lines.
    assert!(messages < 200, "{messages}");
    assert_eq!(title, "Question");
    assert_eq!(said.last().unwrap(), "Last");
}

#[test]
fn a_codex_conversation_shows_the_plan_of_its_plan_mode() {
    let temp = tempfile::tempdir().unwrap();
    let item =
        |item: Value| json!({"type":"event_msg","payload":{"type":"item_completed","item":item}});
    write(
        &temp.path().join(format!("2026/12/27/rollout-1-{A}.jsonl")),
        &[
            json!({"type":"session_meta","payload":{"id":A,"cwd":temp.path()}}),
            item(json!({"type":"UserMessage","content":[{"type":"text","text":"Plan it"}]})),
            item(json!({"type":"Plan","id":"plan","text":"First the tests"})),
        ],
    );
    let rows = scan(&[("codex", temp.path().to_owned())]);
    let said: Vec<_> = rows[0].preview.iter().map(|(_, text)| &**text).collect();
    assert_eq!(said, ["Plan it", "First the tests"]);
}

#[test]
fn the_file_written_last_stands_for_a_conversation_in_two() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("claude");
    let logs = ["one", "two"].map(|name| claude(&root, A, &temp.path().join(name), name));
    // Either way round, whatever order the paths' own IDs give.
    for (newest, oldest) in [(0, 1), (1, 0)] {
        age(&logs[newest], 10);
        age(&logs[oldest], 100);
        let rows = scan(&[("claude", root.clone())]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, ["one", "two"][newest]);
    }
}

#[test]
fn only_the_ends_of_a_big_file_are_read() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("work");
    let root = temp.path().join("claude");
    let log = claude(&root, A, &cwd, "First prompt");
    let mut text = fs::read_to_string(&log).unwrap();
    let filler = json!({"type":"user","message":{"content":"middle ".repeat(40)}}).to_string();
    for _ in 0..4000 {
        text += &filler;
        text.push('\n');
    }
    // A line longer than an end, and what Claude writes last.
    text += &json!({"type":"custom-title","customTitle":"In the middle"}).to_string();
    text += &format!("\n{}\n", "x".repeat(300_000));
    text += &json!({"type":"assistant","timestamp":"2026-02-06T00:00:00.000Z",
        "message":{"content":"The end"}})
    .to_string();
    text.push('\n');
    fs::write(&log, text).unwrap();
    let rows = scan(&[("claude", root)]);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert!(row.partial && row.messages < 1000, "{}", row.messages);
    assert_eq!((row.title.as_str(), &row.cwd), ("First prompt", &cwd));
    assert_eq!(Some(row.updated_ms), iso_ms("2026-02-06T00:00:00.000Z"));
    assert_eq!(row.preview.last().unwrap().1, "The end");
}

#[test]
fn a_refresh_reads_only_what_changed_and_goes_on_where_a_pass_stopped() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("claude");
    let one = claude(&root, A, temp.path(), "one");
    let two = claude(&root, B, temp.path(), "two");
    age(&one, 100);
    age(&two, 50);
    let roots = [("claude", root.clone())];
    let mut cache = Cache::default();
    let titles = |rows: &[Row]| {
        let mut titles: Vec<_> = rows.iter().map(|row| row.title.clone()).collect();
        titles.sort();
        titles
    };
    // The newest file comes first, then one more on each pass.
    let (rows, more) = cache.scan(&roots, Duration::ZERO);
    assert_eq!((titles(&rows), more), (vec!["two".to_owned()], true));
    let (rows, more) = cache.scan(&roots, Duration::ZERO);
    assert_eq!((titles(&rows).len(), more), (2, false));

    // The same size and time: not read again.
    let at = fs::metadata(&one).unwrap().modified().unwrap();
    let text = fs::read_to_string(&one).unwrap().replace("one", "new");
    fs::write(&one, text).unwrap();
    let file = fs::File::options().write(true).open(&one).unwrap();
    file.set_modified(at).unwrap();
    assert_eq!(titles(&cache.scan(&roots, PASS).0), ["one", "two"]);
    file.set_modified(SystemTime::now()).unwrap();
    assert_eq!(titles(&cache.scan(&roots, PASS).0), ["new", "two"]);
    fs::remove_file(&two).unwrap();
    assert_eq!(titles(&cache.scan(&roots, PASS).0), ["new"]);
    assert_eq!(cache.files.len(), 1);
    fs::remove_dir_all(&root).unwrap();
    assert!(cache.scan(&roots, PASS).0.is_empty());
}

#[test]
fn files_older_than_the_newest_are_read_once_a_title_is_looked_for() {
    let temp = tempfile::tempdir().unwrap();
    let mut h = window(temp.path()).unwrap();
    let cwd = h.state().workspace.clone().unwrap();
    let root = temp.path().join("claude");
    for (id, title, seconds) in [(A, "newest", 1), (B, "middle", 50), (C, "old price", 100)] {
        age(&claude(&root, id, &cwd, title), seconds);
    }
    let app = h.state_mut();
    app.agent_list.scan.roots = vec![("claude", root)];
    app.agent_list.scan.cache.lock().unwrap().limit = 2;
    app.activity = Activity::Agents;
    settle(&mut h);
    h.get_by_label("2 of 2 sessions");
    assert!(h.query_by_label("old price").is_none());
    let line = "Of the sessions from outside Ruca, only the newest 2,000 files are read (Claude). \
        Type a title to find an older one.";
    h.get_by_label(line);
    h.state_mut().agent_search = "PRICE".into();
    settle(&mut h);
    h.get_by_label("old price");
    h.get_by_label("1 of 1 sessions");
    h.state_mut().agent_search.clear();
    settle(&mut h);
    h.get_by_label("3 of 3 sessions");
    assert!(h.query_by_label(line).is_none());
}

#[cfg(unix)]
#[test]
fn links_below_the_root_and_unreadable_ids_are_left_out() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    let elsewhere = temp.path().join("elsewhere");
    claude(&real, A, temp.path(), "listed");
    let outside = claude(&elsewhere, B, temp.path(), "outside");
    symlink(outside.parent().unwrap(), real.join("linked")).unwrap();
    symlink(&outside, real.join("linked.jsonl")).unwrap();
    symlink(&real, real.join("loop")).unwrap();
    // People do keep the root itself elsewhere.
    let root = temp.path().join("root");
    symlink(&real, &root).unwrap();
    let codex = temp.path().join("codex");
    write(
        &codex.join("rollout-1.jsonl"),
        &[
            json!({"type":"session_meta","payload":{"id":"--yolo","cwd":"/"}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"hi"}}),
        ],
    );
    let rows = scan(&[("claude", root), ("codex", codex)]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "listed");
}

#[test]
fn the_resume_command_is_each_agent_s_own() {
    let mut row = row(Uuid::nil(), &json!({"agent":"claude","sessionId":A}));
    assert_eq!(
        resume::command(&row).unwrap(),
        format!("claude --resume {A}")
    );
    row.agent = "codex".into();
    assert_eq!(resume::command(&row).unwrap(), format!("codex resume {A}"));
    row.agent = "copilot".into();
    assert_eq!(
        resume::command(&row).unwrap(),
        format!("copilot --resume={A}")
    );
    row.agent = "opencode".into();
    #[cfg(unix)]
    {
        row.cwd = "/tmp/it's $HOME".into();
        assert_eq!(
            resume::command(&row).unwrap(),
            format!("cd '/tmp/it'\"'\"'s $HOME' && opencode --session {A}")
        );
    }
}

pub(in crate::agent_list) type Panel = Harness<'static, Desktop>;

pub(in crate::agent_list) fn settle(h: &mut Panel) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(3);
        let list = &h.state().agent_list;
        if list.index.status.is_some() && !list.loading() {
            return;
        }
        assert!(Instant::now() < deadline, "Agents did not finish reading");
        std::thread::sleep(Duration::from_millis(8));
    }
}

#[test]
fn the_tab_lists_them_beside_the_store_s_once_in_the_chosen_scope() {
    let temp = tempfile::tempdir().unwrap();
    let mut h = window(temp.path()).unwrap();
    h.set_size(eframe::egui::vec2(1500., 1800.));
    let cwd = h.state().workspace.clone().unwrap();
    let other = temp.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    fs::create_dir(cwd.join("sub")).unwrap();
    let root = temp.path().join("claude");
    let stored = claude(&root, A, &cwd, "In the store too");
    claude(&root, B, &cwd.join("sub"), "From a terminal");
    claude(&root, C, &other, "Another folder");
    let store = h.state().sessions.clone();
    let chats = store.chats().unwrap();
    chats
        .import(&stored, Some(Provider::Claude), None, &cwd)
        .unwrap();
    let app = h.state_mut();
    app.agent_list.scan.roots = vec![("claude", root.clone())];
    app.activity = Activity::Agents;
    settle(&mut h);
    assert_eq!(h.query_all_by_label("In the store too").count(), 1);
    h.get_by_label("From a terminal");
    h.get_by_label("2 of 2 sessions");
    assert!(h.query_by_label("Another folder").is_none());

    // The files' content stays out of the profile.
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    let mut folders = vec![h.state().store.profile_dir().to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            } else if let Ok(bytes) = fs::read(entry.path()) {
                let needle = b"From a terminal";
                assert!(!bytes.windows(needle.len()).any(|part| part == needle));
            }
        }
    }

    // A search of the index keeps them, by title.
    chats.configure_vault_search(true).unwrap();
    h.state_mut().agent_list.again();
    h.state_mut().agent_search = "o".into();
    settle(&mut h);
    h.state_mut().agent_search = "the".into();
    settle(&mut h);
    assert!(!h.state().agent_list.results.rows.is_empty());
    assert!(h.query_by_label("From a terminal").is_none());
    claude(&root, B, &cwd.join("sub"), "From the terminal");
    h.get_by_label("Refresh").click();
    h.run_steps(2);
    settle(&mut h);
    h.get_by_label("In the store too");
    h.get_by_label("From the terminal");

    // More of them than a page are paged too.
    for n in 0..PAGE as u128 {
        let id = Uuid::from_u128(n + 1).to_string();
        claude(&root, &id, &cwd, &format!("the row {n}"));
    }
    h.get_by_label("Refresh").click();
    h.run_steps(2);
    settle(&mut h);
    h.get_by_label("26 results · Most relevant");
    h.get_by_label("Load more matches").click();
    h.run_steps(3);
    h.get_by_label("27 results · Most relevant");
    assert!(h.query_by_label("Load more matches").is_none());
    for n in 0..PAGE as u128 {
        let id = Uuid::from_u128(n + 1).to_string();
        fs::remove_file(claude(&root, &id, &cwd, "")).unwrap();
    }
    h.get_by_label("Refresh").click();
    h.run_steps(2);
    settle(&mut h);
    h.state_mut().agent_search.clear();

    h.state_mut().agent_list.everywhere = true;
    settle(&mut h);
    h.get_by_label("Another folder");
    h.get_by_label("3 of 3 sessions");
    h.state_mut()
        .settings
        .agent_history
        .disabled
        .insert("claude".into());
    settle(&mut h);
    assert!(h.query_by_label("Another folder").is_none());
}

#[cfg(unix)]
#[test]
fn a_folder_reached_through_a_link_is_the_workspace_it_leads_to() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let mut h = window(temp.path()).unwrap();
    let cwd = h.state().workspace.clone().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let other = base.join("other");
    fs::create_dir(&other).unwrap();
    fs::create_dir(cwd.join("sub")).unwrap();
    symlink(&cwd, base.join("alias")).unwrap();
    symlink(&other, base.join("elsewhere")).unwrap();
    let root = base.join("claude");
    let linked = base.join("alias/sub");
    claude(&root, A, &linked, "Linked");
    claude(&root, B, &base.join("elsewhere"), "Outside");
    claude(&root, C, &base.join("gone"), "Gone");
    let app = h.state_mut();
    app.agent_list.scan.roots = vec![("claude", root)];
    app.activity = Activity::Agents;
    settle(&mut h);
    h.get_by_label("Linked");
    h.get_by_label("1 of 1 sessions");
    h.state_mut().agent_list.everywhere = true;
    settle(&mut h);
    let row = |title: &str| {
        let rows = &h.state().agent_list.rows;
        rows.iter().find(|row| row.title == title).unwrap().clone()
    };
    let (near, far, gone) = (row("Linked"), row("Outside"), row("Gone"));
    assert_eq!(gone.place, base.join("gone"));
    let groups = View::default().groups(h.state(), &[&near]);
    assert_eq!(groups[0].label, "project");

    // It resumes under the recorded path, in the workspace known by the real one.
    assert_eq!(near.cwd, linked);
    let bin = base.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("claude"), "").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(bin.join("claude"), fs::Permissions::from_mode(0o755)).unwrap();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    assert!(app.sessions.start(&cwd, &[], &cwd).is_err());
    let ended = app.sessions.list().unwrap().remove(0).id;
    ctx.data_mut(|d| d.insert_temp(eframe::egui::Id::new("next-test-shell"), ended));
    app.request_transcript(&ctx, &cwd, &near);
    assert!(app.next.is_none());
    assert_eq!(app.session_starts.len(), 1);
    assert_eq!(app.session_starts[0].workspace, cwd);
    app.request_transcript(&ctx, &cwd, &far);
    assert!(
        matches!(&app.next, Some(crate::Navigation::AgentSession(owner, resume::Visit::Resume(row, _)))
            if *owner == other && row.cwd == far.cwd)
    );
    app.next = None;
}

#[cfg(unix)]
#[test]
fn a_click_resumes_it_once_in_the_workspace_that_holds_its_folder() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let mut h = window(temp.path()).unwrap();
    let cwd = h.state().workspace.clone().unwrap();
    let other = temp.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    fs::create_dir(cwd.join("sub")).unwrap();
    let root = temp.path().join("claude");
    claude(&root, A, &cwd.join("sub"), "Nearby");
    claude(&root, B, &other, "Elsewhere");
    claude(&root, C, &temp.path().join("gone"), "Gone");
    // Found, but never run: the launch takes the ended session below instead.
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("claude"), "").unwrap();
    fs::set_permissions(bin.join("claude"), fs::Permissions::from_mode(0o755)).unwrap();
    let app = h.state_mut();
    app.installed_agents = vec![];
    app.agent_list.scan.roots = vec![("claude", root)];
    app.agent_list.everywhere = true;
    app.activity = Activity::Agents;
    assert!(app.sessions.start(&cwd, &[], &cwd).is_err());
    let ended = app.sessions.list().unwrap().remove(0).id;
    settle(&mut h);

    h.get_by_label("Nearby").click();
    settle(&mut h);
    assert!(h.state().error.as_ref().unwrap().contains("was not found"));
    h.state_mut().installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    h.get_by_label("Gone").click();
    settle(&mut h);
    assert!(
        h.state()
            .error
            .as_ref()
            .unwrap()
            .contains("folder is unavailable")
    );
    assert!(h.state().session_starts.is_empty());

    let row = |h: &Panel, title: &str| {
        let rows = &h.state().agent_list.rows;
        rows.iter().find(|row| row.title == title).unwrap().clone()
    };
    let (near, far) = (row(&h, "Nearby"), row(&h, "Elsewhere"));
    let ctx = h.ctx.clone();
    // Another conversation of the workspace, asked for between two requests for the first.
    let mut beside = near.clone();
    beside.session = C.into();
    let app = h.state_mut();
    app.next = None;
    let explorer = app.explorer.as_mut().unwrap();
    explorer.open_in_slot("notes".into(), None, false).unwrap();
    explorer.documents[0].text = "not saved yet".into();
    for row in [&near, &beside, &near, &beside] {
        // Any launch takes the ended session, so that none starts a process.
        ctx.data_mut(|d| d.insert_temp(eframe::egui::Id::new("next-test-shell"), ended));
        app.request_transcript(&ctx, &cwd, row);
    }
    let explorer = app.explorer.as_ref().unwrap();
    assert_eq!(explorer.documents[0].text, "not saved yet");
    // A second click while it starts goes to its tab too.
    app.request_open(&ctx, &cwd, &near);
    assert!(!app.agent_list.open.asked());
    assert_eq!(app.session_starts.len(), 2);
    assert_eq!(app.session_starts[0].workspace, cwd);
    let argv = app.session_starts[0].resumes.clone().unwrap();
    assert!(Path::new(&argv[0]).ends_with("bin/claude"));
    assert_eq!(argv[1..], ["--resume", A]);

    app.request_transcript(&ctx, &cwd, &far);
    assert!(
        matches!(&app.next, Some(crate::Navigation::AgentSession(owner, resume::Visit::Resume(row, _)))
            if *owner == other && row.cwd == other)
    );
    app.next = None;

    // A terminal that has the conversation is focused, until it is sent to another one.
    app.session_starts.clear();
    let session = app.sessions.open(ended).unwrap();
    let mut terminal = crate::terminal::Terminal::attach(session).unwrap();
    terminal.started_with(&argv);
    let pane = terminal.id();
    use crate::tabs::{Tab, Tabs};
    let tabs = vec![
        Tab::Terminal(crate::split::Split::Leaf(terminal)),
        Tab::Browser,
    ];
    app.benches.insert(cwd.clone(), Tabs::new(tabs, 1));
    ctx.data_mut(|d| d.insert_temp(eframe::egui::Id::new("next-test-shell"), ended));
    app.request_open(&ctx, &cwd, &near);
    assert!(app.session_starts.is_empty());
    let tabs = app.benches.get_mut(&cwd).unwrap();
    assert!(tabs.front().unwrap().has_session(pane));
    let mut leaves = tabs.terminals_mut().flat_map(|split| split.leaves_mut());
    leaves.next().unwrap().note_input(b"/resume other\r");
    drop(leaves);
    app.request_transcript(&ctx, &cwd, &near);
    assert_eq!(app.session_starts.len(), 1);
}

#[cfg(unix)]
pub(in crate::agent_list) fn press(
    h: &mut Panel,
    at: eframe::egui::Pos2,
    button: eframe::egui::PointerButton,
) {
    use eframe::egui::{Event, Modifiers};
    h.input_mut().events.push(Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// Opens a row's menu.
#[cfg(unix)]
pub(in crate::agent_list) fn right_click(h: &mut Panel, title: &str) {
    let at = h.get_by_label(title).rect().center();
    press(h, at, eframe::egui::PointerButton::Secondary);
}

#[cfg(unix)]
#[test]
fn a_session_goes_on_in_one_chat_that_says_what_it_shows() {
    use crate::tabs::Tab;
    use eframe::egui::{Key, PointerButton};
    use egui_kittest::kittest::NodeT;
    use std::os::unix::fs::PermissionsExt;
    const MENU: &str = "Resume in New Chat";
    let temp = tempfile::tempdir().unwrap();
    let mut h = window(temp.path()).unwrap();
    h.set_size(eframe::egui::vec2(1500., 1100.));
    let cwd = h.state().workspace.clone().unwrap();
    let other = temp.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    let base = temp.path().join("claude");
    let root = base.join("projects");
    let log = claude(&root, A, &cwd, "Fix the build");
    let name = json!({"type":"custom-title","customTitle":"The build","sessionId":A});
    let mut text = fs::read_to_string(&log).unwrap().replace(
        "\"type\":\"user\"",
        &format!("\"type\":\"user\",\"uuid\":\"{B}\""),
    );
    text = text.replace(
        "\"type\":\"assistant\"",
        &format!("\"type\":\"assistant\",\"parentUuid\":\"{B}\",\"uuid\":\"{C}\""),
    );
    fs::write(&log, format!("{text}{name}\n")).unwrap();
    claude(&root, B, &other, "Not one that Claude can go on with");
    let gemini = temp.path().join("gemini");
    write(
        &gemini.join("p/chats/session-1.jsonl"),
        &[
            json!({"sessionId":A}),
            json!({"id":"2","type":"user","content":[{"text":"Explain it"}]}),
        ],
    );
    let kept = fs::read(&log).unwrap();
    // Found, but never run: making a chat starts no agent.
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("claude"), "").unwrap();
    fs::set_permissions(bin.join("claude"), fs::Permissions::from_mode(0o755)).unwrap();
    let app = h.state_mut();
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    app.agent_list.scan.roots = vec![("claude", root), ("gemini", gemini)];
    app.agent_list.everywhere = true;
    app.activity = Activity::Agents;
    settle(&mut h);

    right_click(&mut h, "Explain it");
    assert!(h.get_by_label(MENU).accesskit_node().is_disabled());
    h.key_press(Key::Escape);
    h.run_steps(3);
    // The one asked for twice, once from the menu.
    let chats = h.state().sessions.chats().unwrap();
    right_click(&mut h, "The build");
    let at = h.get_by_label(MENU).rect().center();
    press(&mut h, at, PointerButton::Primary);
    settle(&mut h);
    let opened = |h: &Panel| match h.state().benches[&cwd].front() {
        Some(Tab::Conversation(id, title)) => (*id, title.clone()),
        _ => panic!("no chat in front: {:?}", h.state().error),
    };
    let (id, title) = opened(&h);
    assert_eq!(title, "The build");
    let count = h.state().benches[&cwd].list.len();
    let row = |h: &Panel, title: &str| {
        let rows = &h.state().agent_list.rows;
        let mut rows = rows.iter().filter(|row| row.log.is_some());
        rows.find(|row| row.title == title).unwrap().clone()
    };
    let (near, far) = (
        row(&h, "The build"),
        row(&h, "Not one that Claude can go on with"),
    );
    assert_eq!(near.first_prompt.as_deref(), Some("Fix the build"));
    let ctx = h.ctx.clone();
    h.state_mut().request_transcript_chat(&ctx, &cwd, &near);
    h.state_mut().request_transcript_chat(&ctx, &cwd, &near);
    settle(&mut h);
    assert_eq!(opened(&h).0, id);
    assert_eq!(h.state().benches[&cwd].list.len(), count);
    assert_eq!(chats.list().unwrap().len(), 1);
    assert_eq!(fs::read(&log).unwrap(), kept);

    // What it shows, and what the first message will do.
    h.run_steps(6);
    h.get_by_label("From a session of Claude");
    let mode = "Permission: Full access. Never asks before edits or commands.";
    let waits = |h: &Panel| h.query_by_label_contains(mode).is_some();
    assert!(waits(&h));
    // Claude starts a copy with its usual effort.
    h.get_by_label_contains("another here, but not its effort");
    assert_eq!(
        chats.options(id, None, None).unwrap().permission.as_deref(),
        Some("full-access")
    );
    assert!(h.query_by_label_contains("earlier messages").is_none());
    let db = h.state().store.profile_dir().join("sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(db).unwrap();
    let until = |h: &mut Panel, done: &dyn Fn(&Panel) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(h) {
            assert!(Instant::now() < deadline, "the chat was not read again");
            std::thread::sleep(Duration::from_millis(20));
            h.run_steps(2);
        }
    };
    // Back to its second own message, after which the next one goes to a copy of the chat.
    let own = "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'Mine','Yes','completed',1)";
    db.execute(own, [id.to_string(), B.to_owned()]).unwrap();
    until(&mut h, &|h| !waits(h));
    h.get_by_label("From a session of Claude");
    db.execute("DELETE FROM turns WHERE prompt='Mine'", [])
        .unwrap();
    until(&mut h, &waits);
    db.execute_batch(
        "UPDATE chats SET thread='x'; UPDATE chat_cli_sessions SET earlier=1,summarized=1",
    )
    .unwrap();
    until(&mut h, &|h| !waits(h));
    h.get_by_label_contains("earlier messages that are not shown");
    h.get_by_label_contains("only from the summary");

    // One that cannot go on makes none, and says so.
    h.state_mut().request_transcript_chat(&ctx, &cwd, &far);
    settle(&mut h);
    let error = h.state().error.clone().unwrap();
    assert!(
        error.contains("Nothing was said in this session yet."),
        "{error}"
    );
    assert_eq!(chats.list().unwrap().len(), 1);

    // The user goes elsewhere while the next one is made.
    db.execute_batch("UPDATE chat_forks SET source='another'")
        .unwrap();
    h.state_mut().request_transcript_chat(&ctx, &cwd, &near);
    h.state_mut().page = crate::Page::Tasks;
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.state().agent_list.making.is_some() {
        assert!(Instant::now() < deadline, "no chat was made");
        std::thread::sleep(Duration::from_millis(8));
        h.run_steps(1);
    }
    assert_eq!(chats.list().unwrap().len(), 2);
    assert_eq!(h.state().benches[&cwd].list.len(), count);
    let said = crate::toast::said(&h.ctx);
    let ready = "The chat “The build” is ready. Open it in Agents.";
    assert!(said.iter().any(|said| said == ready), "{said:?}");
}

#[cfg(unix)]
#[test]
fn a_session_of_another_folder_opens_it_first() {
    let temp = tempfile::tempdir().unwrap();
    let mut h = window(temp.path()).unwrap();
    let cwd = h.state().workspace.clone().unwrap();
    let other = temp.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    let root = temp.path().join("claude/projects");
    let log = claude(&root, A, &other, "Elsewhere");
    let text = fs::read_to_string(&log).unwrap();
    let text = text.replace(
        "\"type\":\"user\"",
        &format!("\"type\":\"user\",\"uuid\":\"{B}\""),
    );
    fs::write(&log, text).unwrap();
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("claude"), "").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(bin.join("claude"), fs::Permissions::from_mode(0o755)).unwrap();
    let app = h.state_mut();
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    app.agent_list.scan.roots = vec![("claude", root)];
    app.agent_list.everywhere = true;
    app.activity = Activity::Agents;
    settle(&mut h);
    let row = h.state().agent_list.rows[0].clone();
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.open_in_slot("notes".into(), None, false).unwrap();
    explorer.documents[0].text = "not saved yet".into();
    let ctx = h.ctx.clone();
    h.state_mut().request_transcript_chat(&ctx, &cwd, &row);
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.state().next.is_none() {
        assert!(Instant::now() < deadline, "{:?}", h.state().error);
        std::thread::sleep(Duration::from_millis(8));
        h.state_mut().poll_transcript_chat(&ctx);
    }
    // Ordinary navigation, which asks about the edits first.
    assert!(
        matches!(&h.state().next, Some(crate::Navigation::ResumeConversation(folder, ..))
            if *folder == other)
    );
    let text = &h.state().explorer.as_ref().unwrap().documents[0].text;
    assert_eq!(text, "not saved yet");
}

#[test]
fn a_command_tells_which_session_it_goes_on_with() {
    let id = A;
    for (agent, words, named, takes_up) in [
        ("codex", vec!["codex", "resume", id], Some(id), true),
        ("codex", vec!["codex", "-c", "a=b"], None, false),
        ("codex", vec!["codex", "resume", "--last"], None, true),
        ("codex", vec!["codex", "fork", id], None, true),
        ("gemini", vec!["gemini", "--resume", id], Some(id), true),
        ("gemini", vec!["gemini", "--resume", "latest"], None, true),
        ("gemini", vec!["gemini", "--resume", "3"], None, true),
        ("claude", vec!["claude", "-c"], None, true),
        (
            "claude",
            vec!["claude", "--resume", id, "--fork-session"],
            None,
            true,
        ),
        ("claude", vec!["claude", "Fix the build"], None, false),
        (
            "opencode",
            vec!["opencode", "--session", "ses_1"],
            Some("ses_1"),
            true,
        ),
        (
            "opencode",
            vec!["opencode", "--session=ses_1"],
            Some("ses_1"),
            true,
        ),
        ("opencode", vec!["opencode"], None, false),
    ] {
        let argv: Vec<_> = words.iter().map(Into::into).collect();
        assert_eq!(resume::named(agent, &argv).as_deref(), named, "{words:?}");
        assert_eq!(resume::takes_up(agent, &argv), takes_up, "{words:?}");
    }
}
