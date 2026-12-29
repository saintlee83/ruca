use super::{
    super::{
        store_tests,
        tests::{A, B, C, Panel, age, claude, settle, write},
    },
    *,
};
use crate::{Page, agent_list, right_sidebar::Activity, settings::Pane, tests::window};
use egui_kittest::kittest::Queryable;
use ruca_sessions::chat::Provider;
use std::fs;

struct Fixture {
    root: tempfile::TempDir,
    store: Store,
}

impl Fixture {
    /// With the search on, also outside Ruca.
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let store = Store::at(&root.path().join("profile"))?;
        store.chats()?.configure_vault_search(true)?;
        store.chats()?.search_outside(true)?;
        Ok(Self { root, store })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn sweep(&self, roots: &[Root]) -> (bool, bool) {
        self.sweep_most(roots, MOST_TEXT)
    }

    fn sweep_most(&self, roots: &[Root], most: u64) -> (bool, bool) {
        let copy = self.store.chats().unwrap().outside().unwrap();
        let before = copy.map(|copy| copy.state().unwrap());
        let swept = sweep_most(&self.store, roots, &AtomicU64::new(0), most).unwrap();
        (swept.whole, swept.state != before)
    }

    fn found(&self, query: &str) -> Vec<Row> {
        let agents = ["claude", "codex", "gemini", "copilot", "opencode"].map(String::from);
        let found = find(&self.store, query, &agents, None, true).unwrap();
        rows(&self.store, &found, query).unwrap()
    }

    /// The agents of the sessions with these words.
    fn agents(&self, query: &str) -> Vec<String> {
        let mut agents: Vec<_> = self.found(query).into_iter().map(|row| row.agent).collect();
        agents.sort();
        agents
    }
}

/// Whether the copy holds all, and is another one than before.
const NEW: (bool, bool) = (true, true);
const SAME: (bool, bool) = (true, false);

#[test]
fn only_what_the_user_and_the_agent_said_is_copied_of_each_agent() -> io::Result<()> {
    let f = Fixture::new()?;
    let cwd = f.path("work");
    let at = "2026-02-05T20:10:01.000Z";
    let asked = "the discount asked";
    let text = |kind: &str, text: &str| json!({"type":kind,"text":text});

    let log = f.path("claude").join("bucket").join(format!("{A}.jsonl"));
    write(
        &log,
        &[
            json!({"type":"user","cwd":cwd,"timestamp":at,"message":{"content":[
                text("text", "<system-reminder>\nhidden\n</system-reminder>"),
                text("text", &format!("{asked}<ide_selection>hidden</ide_selection>")),
            ]}}),
            json!({"type":"user","isMeta":true,"message":{"content":"hidden"}}),
            json!({"type":"user","isSidechain":true,"message":{"content":"hidden"}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","content":"hidden"}]},"toolUseResult":"hidden"}),
            json!({"type":"assistant","message":{"content":[
                {"type":"thinking","thinking":"hidden"},
                {"type":"tool_use","input":{"command":"hidden"}},
                text("text", "the discount answered")]}}),
            json!({"type":"user","message":{"content":
                "This session is being continued from a previous conversation: hidden"}}),
        ],
    );
    let said = |role: &str, kind: &str, said: &str| {
        json!({"type":"response_item","payload":{"type":"message","role":role,
            "content":[text(kind, said)]}})
    };
    write(
        &f.path("codex")
            .join(format!("2026/02/05/rollout-1-{A}.jsonl")),
        &[
            json!({"timestamp":at,"type":"session_meta","payload":{"id":A,"cwd":cwd,"source":"cli",
                "base_instructions":{"text":"hidden"}}}),
            said("developer", "input_text", "hidden"),
            said(
                "user",
                "input_text",
                "# AGENTS.md instructions for /work\n\nhidden",
            ),
            said(
                "user",
                "input_text",
                &format!("# Files:\nhidden\n## My request for Codex:\n{asked}"),
            ),
            json!({"type":"response_item","payload":{"type":"function_call_output","output":"hidden"}}),
            json!({"type":"response_item","payload":{"type":"reasoning","summary":[
                {"type":"summary_text","text":"hidden"}]}}),
            said("assistant", "output_text", "the discount answered"),
        ],
    );
    let files = "\n--- Content from referenced files ---\nhidden\n--- End of content ---";
    write(
        &f.path("gemini").join("p/chats/session-1.jsonl"),
        &[
            json!({"sessionId":A,"startTime":at}),
            json!({"id":"1","type":"user","content":[{"text":format!("{asked}{files}")}]}),
            json!({"id":"2","type":"gemini","content":"the discount answered",
                "thoughts":[{"description":"hidden"}],"toolCalls":[{"result":"hidden"}]}),
            json!({"id":"3","type":"user","content":"hidden"}),
            json!({"$rewindTo":"3"}),
        ],
    );
    write(
        &f.path("copilot").join(A).join("events.jsonl"),
        &[
            json!({"type":"session.start","data":{"sessionId":A,"context":{"cwd":cwd}}}),
            json!({"type":"user.message","data":{"content":asked,"transformedContent":"hidden",
                "attachments":[{"path":"hidden"}]}}),
            json!({"type":"tool.execution_complete","data":{"result":{"content":"hidden"}}}),
            json!({"type":"assistant.message","data":{"content":"the discount answered",
                "reasoningText":"hidden"}}),
            json!({"type":"assistant.message","agentId":"a","data":{"content":"hidden"}}),
        ],
    );
    let (database, sqlite) = store_tests::store(&f.path("opencode"));
    store_tests::session(&sqlite, "ses_1", "Stored", 2000);
    let hidden = json!({"type":"text","text":"hidden","synthetic":true});
    let tool = json!({"type":"tool","state":{"output":"hidden"}});
    let parts = [text("text", asked), hidden.clone()];
    store_tests::message(&sqlite, "ses_1", 1, "user", &parts);
    let parts = [
        tool,
        text("reasoning", "hidden"),
        text("text", "the discount answered"),
    ];
    store_tests::message(&sqlite, "ses_1", 2, "assistant", &parts);
    let storage = f.path("files/storage");
    write(
        &storage.join("session/p/ses_2.json"),
        &[
            json!({"id":"ses_2","directory":cwd,"title":"In files","time":{"created":1,"updated":2}}),
        ],
    );
    for (id, role, parts) in [
        ("msg_1", "user", vec![text("text", asked), hidden]),
        (
            "msg_2",
            "assistant",
            vec![text("text", "the discount answered")],
        ),
    ] {
        write(
            &storage.join(format!("message/ses_2/{id}.json")),
            &[json!({"role":role})],
        );
        for (n, part) in parts.iter().enumerate() {
            write(
                &storage.join(format!("part/{id}/prt_{n}.json")),
                std::slice::from_ref(part),
            );
        }
    }

    let roots = [
        ("claude", f.path("claude")),
        ("codex", f.path("codex")),
        ("gemini", f.path("gemini")),
        ("copilot", f.path("copilot")),
        ("opencode", storage.join("session")),
        ("opencode", database),
    ];
    assert_eq!(f.sweep(&roots), NEW);
    let all = [
        "claude", "codex", "copilot", "gemini", "opencode", "opencode",
    ];
    assert_eq!(f.agents(asked), all);
    assert_eq!(f.agents("the discount answered"), all);
    assert!(f.agents("hidden").is_empty());
    assert_eq!(f.store.chats()?.outside_messages()?, Some(12));
    let of_claude = |row: &Row| row.agent == "claude";
    let row = f.found(asked).into_iter().find(of_claude).unwrap();
    assert_eq!(row.preview, [("user".to_owned(), asked.to_owned())]);
    let row = f.found("answered").into_iter().find(of_claude).unwrap();
    assert_eq!(row.preview[0].0, "assistant");
    // It is the row of the list, which a click resumes.
    let (listed, _) = super::super::Cache::default().scan(&roots, Duration::from_secs(60));
    for row in f.found(asked) {
        let listed = listed
            .iter()
            .find(|listed| listed.chat == row.chat)
            .unwrap();
        assert_eq!(
            (&row.log, &row.session, &row.cwd, &row.place, &row.title),
            (
                &listed.log,
                &listed.session,
                &listed.cwd,
                &listed.place,
                &listed.title
            )
        );
    }
    assert_eq!(f.sweep(&roots), SAME);
    Ok(())
}

#[test]
fn the_copy_follows_the_files_and_leaves_ruca_s_own_sessions_out() -> io::Result<()> {
    let f = Fixture::new()?;
    let cwd = f.root.path().canonicalize()?;
    let roots = [("claude", f.path("claude"))];
    let log = |id, prompt: &str| claude(&roots[0].1, id, &cwd, prompt);
    let (a, b) = (log(A, "zebra one"), log(B, "zebra two"));
    let c = log(C, "zebra three");
    let ids = |f: &Fixture| {
        let mut ids: Vec<_> = f
            .found("zebra")
            .into_iter()
            .map(|row| row.session)
            .collect();
        ids.sort();
        ids
    };
    f.sweep(&roots);
    assert_eq!(ids(&f), [A, B, C]);

    // One is imported: it is not found twice, also before the next look.
    let chat = f
        .store
        .chats()?
        .import(&c, Some(Provider::Claude), None, &cwd)?;
    assert_eq!(ids(&f), [A, B]);
    assert_eq!(f.sweep(&roots), NEW);
    assert_eq!(f.store.chats()?.outside_messages()?, Some(4));
    assert_eq!(f.sweep(&roots), SAME);
    // It is Ruca's, whatever is written to the file.
    log(C, "zebra again and again");
    assert_eq!(f.sweep(&roots), SAME);
    let chats = f.store.chats()?;
    let version = chats.review_import_removal(chat)?.version;
    chats.remove_import(chat, &version)?;
    assert_eq!(f.sweep(&roots), NEW);
    assert_eq!(ids(&f), [A, B, C]);

    // One goes on, another is deleted: a search between the looks does not show it either.
    let line = json!({"type":"user","cwd":cwd,"message":{"content":"a quagga"}});
    fs::write(&a, format!("{}{line}\n", fs::read_to_string(&a)?))?;
    fs::remove_file(&b)?;
    assert_eq!(ids(&f), [A, C]);
    assert_eq!(f.sweep(&roots), NEW);
    assert_eq!(f.found("quagga").len(), 1);
    let copy = f.store.chats()?.outside()?.unwrap();
    assert!(!copy.files()?.keys().any(|path| path.contains(B)));

    // Turned off, nothing is read any more.
    f.store.chats()?.search_outside(false)?;
    assert_eq!(f.sweep(&roots), (false, false));
    assert!(f.found("zebra").is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn the_copy_of_an_imported_session_goes_when_its_file_cannot_be_read() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new()?;
    let cwd = f.root.path().canonicalize()?;
    let roots = [("claude", f.path("claude"))];
    let file = claude(&roots[0].1, A, &cwd, "zebra");
    f.sweep(&roots);
    let chats = f.store.chats()?;
    assert_eq!(chats.outside_messages()?, Some(2));
    chats.import(&file, Some(Provider::Claude), None, &cwd)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000))?;
    assert_eq!(f.sweep(&roots), NEW);
    assert_eq!(chats.outside_messages()?, Some(0));
    assert_eq!(f.sweep(&roots), SAME);
    Ok(())
}

#[test]
fn half_a_credential_is_not_copied() -> io::Result<()> {
    let f = Fixture::new()?;
    let roots = [("claude", f.path("claude"))];
    // The title is cut in the first address, and what is copied of the message in the second.
    let address = |name: &str| format!("https://user:{name}{}@example.com", "x".repeat(40));
    let start = format!("{} {}", "word ".repeat(14), address("quagga"));
    let mut said = format!("{start} {}", "word ".repeat(256 * 1024 / 5));
    said.truncate(256 * 1024 - 20);
    said += " ";
    said += &address("zebra");
    claude(&roots[0].1, A, Path::new("/work"), &said);
    f.sweep(&roots);
    let found = f.found("word");
    assert!(
        found[0].title.starts_with("word word"),
        "{}",
        found[0].title
    );
    let entries = fs::read_dir(f.path("profile").join("sessions"))?.flatten();
    let disk: Vec<u8> = entries
        .flat_map(|entry| fs::read(entry.path()).unwrap_or_default())
        .collect();
    let there = |half: &&str| disk.windows(half.len()).any(|part| part == half.as_bytes());
    let halves: Vec<_> = ["quagga", "zebra"].into_iter().filter(there).collect();
    assert!(halves.is_empty(), "{halves:?}");
    Ok(())
}

#[test]
fn damaged_packed_and_linked_files() -> io::Result<()> {
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};
    let f = Fixture::new()?;
    let codex = |said: &str| {
        let meta = json!({"type":"session_meta","payload":{"id":A,"cwd":"/work","source":"cli"}});
        let said = json!({"type":"event_msg","payload":{"type":"user_message","message":said}});
        // Tool output that is longer than any record that is read.
        let long = format!("{{\"output\":\"{}\"}}\n", "x".repeat(9 << 20));
        // Together more than is read of a log that is not packed.
        let long = long.repeat(8);
        format!("{meta}\n{long}not a record\n{said}\n")
    };
    let roots = [("codex", f.path("codex")), ("gemini", f.path("gemini"))];
    let day = roots[0].1.join("2026/02/05");
    fs::create_dir_all(&day)?;
    let packed = compress_to_vec(codex("zebra").as_bytes(), CompressionLevel::Fastest);
    let file = day.join(format!("rollout-1-{A}.jsonl.zst"));
    fs::write(&file, &packed)?;
    fs::write(day.join("rollout-2.jsonl.zst"), &packed[..packed.len() / 2])?;
    fs::write(day.join("rollout-3.jsonl.zst"), "not packed")?;
    let document = roots[1].1.join("p/chats/session-1.json");
    let message = json!({"id":"1","type":"user","content":"quagga"});
    write(&document, &[json!({"sessionId":B,"messages":[message]})]);
    #[cfg(unix)]
    {
        let away = f.path("away");
        claude(&away, C, Path::new("/work"), "elsewhere");
        fs::write(away.join("rollout-9.jsonl"), codex("elsewhere"))?;
        std::os::unix::fs::symlink(&away, day.join("link"))?;
        std::os::unix::fs::symlink(away.join("rollout-9.jsonl"), day.join("rollout-9.jsonl"))?;
    }
    assert_eq!(f.sweep(&roots), NEW);
    assert_eq!((f.found("zebra").len(), f.found("quagga").len()), (1, 1));
    assert!(f.found("elsewhere").is_empty());
    // The damaged ones are not read again.
    assert_eq!(f.sweep(&roots), SAME);
    // Half written: what was said before stays.
    fs::write(&document, "{\"sessionId\":")?;
    assert_eq!(f.sweep(&roots), NEW);
    assert_eq!(f.found("quagga").len(), 1);
    assert_eq!(f.sweep(&roots), SAME);
    // Unpacked again, as Codex does to go on, it is still one session.
    fs::write(file.with_extension(""), codex("okapi"))?;
    f.sweep(&roots);
    assert_eq!((f.found("zebra").len(), f.found("okapi").len()), (0, 1));
    Ok(())
}

#[test]
fn of_too_many_messages_in_files_the_newest_are_read_in_their_order() {
    let paths = |ids: &[&str]| ids.iter().map(PathBuf::from).collect::<Vec<_>>();
    // As a folder gives them, in no order.
    let found = paths(&["msg_3", "msg_1", "msg_4", "msg_2"]);
    let newest = |most| parse::newest(found.clone().into_iter(), most);
    assert_eq!(newest(2), paths(&["msg_3", "msg_4"]));
    assert_eq!(newest(9), paths(&["msg_1", "msg_2", "msg_3", "msg_4"]));
}

#[test]
fn the_oldest_sessions_go_when_the_copy_is_full() -> io::Result<()> {
    let f = Fixture::new()?;
    let roots = [("claude", f.path("claude"))];
    let long = "word ".repeat(1000);
    let log = |id, name: &str, old| {
        let path = claude(
            &roots[0].1,
            id,
            Path::new("/work"),
            &format!("{name} {long}"),
        );
        age(&path, old);
    };
    log(A, "oldest", 30);
    log(B, "middle", 20);
    let all = |f: &Fixture| ["oldest", "middle", "newest"].map(|name| f.found(name).len());
    f.sweep_most(&roots, 8000);
    assert_eq!(all(&f), [1, 1, 0]);
    log(C, "newest", 10);
    assert_eq!(f.sweep_most(&roots, 8000), NEW);
    // Written together, they are only counted at the next look.
    f.sweep_most(&roots, 8000);
    assert_eq!(all(&f), [0, 1, 1]);
    assert_eq!(f.sweep_most(&roots, 8000), SAME);

    // Of a session that is longer than what is copied of one, the newest is.
    let said = |text: &str| json!({"type":"user","cwd":"/work","message":{"content":text}});
    let mut lines = vec![said("beginning")];
    lines.extend(vec![said(&"word ".repeat(40_000)); 30]);
    lines.push(said("ending"));
    write(&roots[0].1.join(format!("work/{A}.jsonl")), &lines);
    f.sweep(&roots);
    assert_eq!(
        (f.found("beginning").len(), f.found("ending").len()),
        (0, 1)
    );

    // The first look ends where the copy is full.
    let f = Fixture::new()?;
    let roots = [("claude", f.path("claude"))];
    for (id, old) in [(A, 30), (B, 20)] {
        let path = claude(&roots[0].1, id, Path::new("/work"), "Prices");
        write(&path, &lines);
        age(&path, old);
    }
    f.sweep_most(&roots, 1 << 20);
    let found = f.found("ending");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].session, B);
    Ok(())
}

#[test]
fn what_another_window_does_with_the_copy_shows_in_this_one() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let cwd = h.state().workspace.clone().unwrap();
    let roots = vec![("claude", temp.path().join("claude"))];
    claude(&roots[0].1, A, &cwd, "zebra one");
    let sessions = h.state().sessions.clone();
    sessions.chats()?.configure_vault_search(true)?;
    let app = h.state_mut();
    app.agent_list.scan.roots.clone_from(&roots);
    app.activity = Activity::Agents;
    app.agent_search = "zebra".into();
    settle(&mut h);
    let found = |h: &Panel| h.state().agent_list.results.rows.len();
    assert_eq!(
        (found(&h), h.state().agent_list.index.outside()),
        (0, false)
    );

    let look = |h: &mut Panel| {
        h.state_mut().agent_list.read = None;
        h.state_mut().agent_list.index.again();
        settle(h);
    };
    sessions.chats()?.search_outside(true)?;
    look(&mut h);
    assert_eq!((found(&h), h.state().agent_list.index.outside()), (1, true));

    let percent = AtomicU64::new(0);
    let second = claude(&roots[0].1, B, &cwd, "zebra two");
    sweep(&sessions, &roots, &percent)?;
    look(&mut h);
    assert_eq!(found(&h), 2);
    fs::remove_file(second)?;
    sweep(&sessions, &roots, &percent)?;
    look(&mut h);
    assert_eq!(found(&h), 1);

    sessions.chats()?.clear_search_index()?;
    look(&mut h);
    assert_eq!(
        (found(&h), h.state().agent_list.index.outside()),
        (0, false)
    );

    // Also where Ruca's own chats have no index any more, and before the next look at the files.
    h.state_mut().agent_search.clear();
    sessions.chats()?.clear_search_index()?;
    sessions.chats()?.search_outside(true)?;
    look(&mut h);
    assert!(h.state().agent_list.index.outside());
    sessions.chats()?.clear_search_index()?;
    h.state_mut().agent_list.read = None;
    settle(&mut h);
    assert!(!h.state().agent_list.index.outside());
    Ok(())
}

fn click(h: &mut Panel, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
    // A search in the panel waits until that is on the screen again.
    let deadline = Instant::now() + Duration::from_secs(60);
    while h.state().agent_list.index.loading() {
        assert!(Instant::now() < deadline, "{label} did not end");
        std::thread::sleep(Duration::from_millis(8));
        h.run_steps(3);
    }
}

#[test]
fn the_user_turns_it_on_apart_and_finds_a_session_of_a_terminal() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    h.set_size(eframe::egui::vec2(1500., 3000.));
    let cwd = h.state().workspace.clone().unwrap();
    let other = temp.path().canonicalize()?.join("other");
    fs::create_dir(&other)?;
    let root = temp.path().join("claude");
    for (id, folder) in [(A, &cwd), (B, &other)] {
        let path = claude(&root, id, folder, &format!("About prices of {id}"));
        let line =
            json!({"type":"user","cwd":folder,"message":{"content":"The rule is a discount"}});
        fs::write(&path, format!("{}{line}\n", fs::read_to_string(&path)?))?;
    }
    let sessions = h.state().sessions.clone();
    agent_list::fixture(&sessions, &cwd, Provider::Codex, "A discount in a chat", 1)?;
    sessions.chats()?.configure_vault_search(true)?;
    let app = h.state_mut();
    app.agent_list.scan.roots = vec![("claude", root)];
    app.activity = Activity::Agents;
    app.agent_search = "discount".into();
    settle(&mut h);
    // On for Ruca's chats only: nothing is copied before the user says so.
    let copied = || sessions.chats().unwrap().outside_messages().unwrap();
    assert_eq!(h.state().agent_list.results.rows.len(), 1);
    assert_eq!(copied(), None);

    click(&mut h, "Terminal sessions too…");
    assert!(h.state().page == Page::Settings && h.state().settings_pane == Pane::Agents);
    click(&mut h, agent_list::OUTSIDE);
    assert_eq!(copied(), Some(6));
    h.get_by_label("This computer · 7 msgs indexed");

    h.state_mut().page = Page::Workbench;
    h.run_steps(3);
    settle(&mut h);
    h.get_by_label("Titles, and inside all sessions · 7 msgs");
    h.get_by_label("2 results · Most relevant");
    let title = format!("About prices of {A}");
    h.get_by_label(&title);
    let found = h.state().agent_list.results.rows.clone();
    let row = found.iter().find(|row| row.log.is_some()).unwrap();
    assert_eq!(
        row.preview,
        [("user".into(), "The rule is a discount".into())]
    );
    // Found by its title and by what was said, it is there once.
    h.state_mut().agent_search = "prices".into();
    h.run_steps(3);
    settle(&mut h);
    assert_eq!(h.query_all_by_label(&title).count(), 1);
    h.state_mut().agent_list.everywhere = true;
    h.state_mut().agent_search = "discount".into();
    h.run_steps(3);
    settle(&mut h);
    h.get_by_label("3 results · Most relevant");
    h.state_mut().installed_agents = vec![];
    h.get_by_label(&title).click();
    h.run_steps(3);
    settle(&mut h);
    // As a row of the list does without its agent.
    assert!(h.state().error.as_ref().unwrap().contains("was not found"));

    h.state_mut().page = Page::Settings;
    h.run_steps(3);
    click(&mut h, "Clear search data");
    h.get_by_label_contains("Ruca deletes its copy of sessions from outside Ruca");
    click(&mut h, "Clear");
    assert_eq!(copied(), None);
    assert!(!h.state().agent_list.index.outside());
    assert_eq!(h.state().agent_list.index.on(), Some(true));

    click(&mut h, agent_list::OUTSIDE);
    assert_eq!(copied(), Some(6));
    click(&mut h, agent_list::INSIDE);
    assert_eq!(copied(), None);
    // On again, it is only for Ruca's chats.
    click(&mut h, agent_list::INSIDE);
    assert_eq!(
        (h.state().agent_list.index.outside(), copied()),
        (false, None)
    );
    Ok(())
}
