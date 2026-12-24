//! One look with the real scheduler and turn worker, and a fake agent.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider,
        bots::{
            Role,
            own_tools::{Server, Tool},
        },
        schedule::{
            Options,
            look_around::{Every, LookAround},
        },
    },
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

struct World {
    root: tempfile::TempDir,
    chats: Chats,
    bot: Uuid,
}

impl World {
    /// A bot of `provider` that looks each morning, with `script` for its agent.
    fn new(provider: Provider, name: &str, script: &str) -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let at = |part: &str| root.path().join(part);
        fs::create_dir(at("app"))?;
        fs::create_dir(at("bin"))?;
        let agent = at("bin").join(name);
        fs::write(&agent, script)?;
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
        let chats = Store::at(&at("profile"))?.chats()?;
        let bot = chats.register_bot(
            &at("app").canonicalize()?,
            provider,
            Role {
                name: "Scout".into(),
                purpose: "Watch this folder.".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        // A look only reads, so it must not have the bot's own tools.
        let tool = Tool {
            name: "botnotes".into(),
            server: Server::Url {
                url: "https://mcp.example.com".into(),
                headers: vec![],
            },
        };
        chats.save_bot_tool(bot, None, &tool)?;
        chats.set_look_around(bot, Some(Every::Morning))?;
        // The last 8 AM can be longer ago than a late run may start.
        let schedule = chats.look_around(bot)?.schedule.unwrap().id;
        let no_grace = Options {
            grace_minutes: None,
            ..Default::default()
        };
        chats.set_schedule_options(schedule, &no_grace)?;
        Ok(Self { root, chats, bot })
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root.path().join(name)).unwrap_or_default()
    }

    fn due(&self) {
        rusqlite::Connection::open(self.root.path().join("profile/sessions/chats.sqlite3"))
            .unwrap()
            // A slot runs once, so an earlier look makes room for one at the same time.
            .execute_batch(
                "UPDATE scheduled_work SET slot=slot-1; UPDATE bot_schedules SET next_ms=1000",
            )
            .unwrap();
    }

    /// One pass of the scheduler, and the look once it ended.
    fn pass(&self) -> io::Result<LookAround> {
        let root = self.root.path();
        let path = std::env::var_os("PATH").unwrap();
        let path = std::iter::once(root.join("bin")).chain(std::env::split_paths(&path));
        let out = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .args(["scheduler", "--once"])
            .env("RUCA_HOME", root.join("profile"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("TEST_ROOT", root)
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if !self.chats.look_around(self.bot)?.running() {
                // It can end just after its suggestions were looked for.
                return self.chats.look_around(self.bot);
            }
            assert!(Instant::now() < deadline, "the look did not finish");
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

#[test]
fn a_due_look_runs_codex_read_only_and_brings_back_suggestions() -> io::Result<()> {
    let world = World::new(
        Provider::Codex,
        "codex",
        r#"#!/bin/sh
cat > "$TEST_ROOT/prompt"
printf '%s ' "$@" > "$TEST_ROOT/args"
printf '%s\n' '{"type":"thread.started","thread_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a"}'
printf '%s\n' '{"type":"item.completed","item":{"id":"1","type":"agent_message","text":"I will read the notes."}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"```json\n{\"suggestions\":[{\"title\":\"Fix the test\",\"why\":\"It fails.\",\"ask\":\"Fix it.\",\"links\":[\"notes\"]}]}\n```"}}'
printf '%s\n' '{"type":"turn.completed","usage":{}}'
"#,
    )?;
    let (chats, bot) = (&world.chats, world.bot);
    chats.set_look_focus(bot, "Failing checks on main")?;
    world.due();
    let look = world.pass()?;
    let last = look.last.unwrap();
    assert_eq!(last.state, "completed", "{:?}", last.error);
    assert_eq!(look.suggestions[0].title, "Fix the test");
    assert_eq!(look.suggestions[0].links, ["notes"]);
    assert_eq!(chats.unseen_look_suggestions(bot)?, 1);
    let args = world.read("args");
    assert!(!args.contains("botnotes"), "{args}");
    for only in [
        "--sandbox read-only",
        "--ignore-user-config",
        "--disable apps --disable plugins",
    ] {
        assert!(args.contains(only), "{args}");
    }
    let prompt = world.read("prompt");
    assert!(
        prompt.contains("Watch this folder.")
            && prompt.contains("Failing checks on main")
            && prompt.contains("```json")
    );
    // Its time has passed: another pass starts nothing.
    assert_eq!(world.pass()?.last.unwrap().id, last.id);
    Ok(())
}

#[test]
fn a_look_runs_claude_with_tools_that_read_and_never_a_version_that_may_do_more() -> io::Result<()>
{
    let world = World::new(
        Provider::Claude,
        "claude",
        r#"#!/bin/sh
if [ "$1" = --version ]; then cat "$TEST_ROOT/version"; exit; fi
cat > "$TEST_ROOT/prompt"
printf '%s ' "$@" > "$TEST_ROOT/args"
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"```json\n{\"suggestions\":[{\"title\":\"Fix the test\",\"why\":\"It fails.\",\"ask\":\"Fix it.\"}]}\n```"}'
"#,
    )?;
    for old in ["2.1.346 (Claude Code)", "no version"] {
        fs::write(world.root.path().join("version"), old)?;
        world.due();
        let last = world.pass()?.last.unwrap();
        assert_eq!(last.state, "failed");
        let error = last.error.unwrap();
        assert!(error.contains("Update Claude Code"), "{error}");
        assert_eq!(world.read("args"), "", "it must not start");
    }
    fs::write(world.root.path().join("version"), "2.1.357 (Claude Code)")?;
    world.due();
    let look = world.pass()?;
    let last = look.last.unwrap();
    assert_eq!(last.state, "completed", "{:?}", last.error);
    assert_eq!(look.suggestions[0].title, "Fix the test");
    let args = world.read("args");
    assert!(!args.contains("botnotes"), "{args}");
    assert!(
        args.contains(
            "--permission-mode default --restricted --safe-mode --strict-mcp-config --tools Read,Glob,Grep --permission-prompts none "
        ),
        "{args}"
    );
    assert!(world.read("prompt").contains("You have no shell"));
    Ok(())
}
