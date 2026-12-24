//! What is left of the processes an agent started once its turn is over.
#![cfg(any(target_os = "macos", target_os = "linux"))]
use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, Provider, Turn},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

const WORKER: &str = env!("CARGO_BIN_EXE_ruca-session");
const STARTED: [&str; 5] = ["group", "deaf", "shell", "left", "daemon"];

/// Runs `name` again as a process of its own, whose environment the worker inherits.
fn alone(name: &str, test: fn(&World) -> io::Result<()>) -> io::Result<()> {
    if env::var_os("RUCA_PROCESSES_FIXTURE").is_some() {
        return test(&World::new()?);
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let agent = dir.join("agent");
    fs::write(&agent, include_bytes!("fixtures/leaving-agent.py"))?;
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
    fs::create_dir(dir.join("bin"))?;
    for name in ["claude", "codex", "gemini", "copilot", "opencode"] {
        symlink(&agent, dir.join("bin").join(name))?;
    }
    let path = env::split_paths(&env::var_os("PATH").unwrap()).collect::<Vec<_>>();
    let output = Command::new(env::current_exe()?)
        .env("RUCA_PROCESSES_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env(
            "PATH",
            env::join_paths([dir.join("bin")].into_iter().chain(path)).unwrap(),
        )
        .current_dir(&dir)
        .args(["--exact", name, "--nocapture"])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

struct World {
    dir: PathBuf,
    chats: Chats,
    /// Not of any turn.
    bystander: Child,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.bystander.kill();
        let _ = self.bystander.wait();
    }
}

type Pids = BTreeMap<String, i32>;

fn alive(pid: i32) -> bool {
    let said = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&said.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

fn kill(pid: i32) {
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
}

fn until<T>(mut ready: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(found) = ready()? {
            return Ok(found);
        }
        assert!(Instant::now() < end, "still waiting");
        thread::sleep(Duration::from_millis(30));
    }
}

impl World {
    fn new() -> io::Result<Self> {
        let dir = env::current_dir()?;
        Ok(Self {
            chats: Store::at(&dir.join("profile"))?.chats()?,
            bystander: Command::new("sleep").arg("300").spawn()?,
            dir,
        })
    }

    /// Starts a turn and waits until its agent has started everything.
    fn start(&self, provider: Provider, asks: bool, then: &str) -> io::Result<(Uuid, Pids)> {
        fs::write(self.dir.join("then"), then)?;
        let id = self.chats.create(&self.dir, provider)?;
        let chats = Store::at(&self.dir.join("profile"))?.chats()?;
        let chats = if asks { chats.attended() } else { chats };
        chats.send(id, "go", Path::new(WORKER))?;
        Ok((id, self.pids(id, "pids")?))
    }

    fn pids(&self, id: Uuid, name: &str) -> io::Result<Pids> {
        let pids = self.dir.join(name);
        let found = until(|| {
            // First, as a turn can write it and be over in between.
            let turn = self.last(id)?;
            if let Ok(text) = fs::read_to_string(&pids) {
                return Ok(Some(serde_json::from_str(&text)?));
            }
            assert!(["queued", "running"].contains(&&*turn.state), "{turn:?}");
            Ok(None)
        })?;
        fs::remove_file(pids)?;
        Ok(found)
    }

    fn last(&self, id: Uuid) -> io::Result<Turn> {
        Ok(self.chats.history(id, None, 1)?.pop().unwrap())
    }

    fn settled(&self, id: Uuid) -> io::Result<String> {
        until(|| {
            let turn = self.last(id)?;
            Ok((!["queued", "running"].contains(&&*turn.state)).then_some(turn.state))
        })
    }

    fn all_gone(&self, pids: &Pids, what: &str) -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let left: Vec<_> = pids.iter().filter(|(_, pid)| alive(**pid)).collect();
            if left.is_empty() {
                break;
            }
            if Instant::now() > end {
                left.iter().for_each(|(_, pid)| kill(**pid));
                panic!("{what}: {left:?} are left");
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(alive(self.bystander.id() as i32), "{what}");
        Ok(())
    }
}

#[test]
fn stop_ends_all_that_any_agent_started() -> io::Result<()> {
    alone("stop_ends_all_that_any_agent_started", |world| {
        for (provider, asks) in [
            (Provider::Claude, false),
            (Provider::Claude, true),
            (Provider::Codex, false),
            (Provider::Codex, true),
            (Provider::Gemini, false),
            (Provider::Copilot, false),
            (Provider::OpenCode, false),
            (Provider::OpenCode, true),
        ] {
            let what = format!("{provider:?} {asks}");
            let (id, pids) = world.start(provider, asks, "wait")?;
            assert!(STARTED.iter().all(|name| alive(pids[*name])), "{what}");
            world.chats.cancel(id)?;
            assert_eq!(world.settled(id)?, "interrupted", "{what}");
            world.all_gone(&pids, &what)?;
        }
        Ok(())
    })
}

#[test]
fn nothing_is_left_when_the_agent_or_a_process_above_it_dies() -> io::Result<()> {
    alone(
        "nothing_is_left_when_the_agent_or_a_process_above_it_dies",
        |world| {
            let (id, pids) = world.start(Provider::Claude, false, "crash")?;
            assert_eq!(world.settled(id)?, "interrupted");
            world.all_gone(&pids, "crash")?;

            let (id, pids) = world.start(Provider::Claude, false, "wait")?;
            kill(pids["turn"]);
            assert_eq!(world.settled(id)?, "interrupted");
            world.all_gone(&pids, "turn")?;

            let (id, pids) = world.start(Provider::Claude, false, "wait")?;
            let worker = Command::new("ps")
                .args(["-o", "ppid=", "-p", &pids["turn"].to_string()])
                .output()?;
            kill(
                String::from_utf8_lossy(&worker.stdout)
                    .trim()
                    .parse()
                    .unwrap(),
            );
            world.all_gone(&pids, "worker")?;
            assert_eq!(world.settled(id)?, "interrupted");
            let offered = Store::at(&world.dir.join("profile"))?.stopped_chats(&BTreeSet::new())?;
            assert!(offered.iter().any(|row| row.chat.id == id));
            Ok(())
        },
    )
}

#[test]
fn a_turn_that_ends_by_itself_and_another_chat_keep_their_processes() -> io::Result<()> {
    alone(
        "a_turn_that_ends_by_itself_and_another_chat_keep_their_processes",
        |world| {
            let (id, pids) = world.start(Provider::Claude, false, "finish")?;
            assert_eq!(world.settled(id)?, "completed");
            let session = world.last(id)?.session;
            let store = Store::at(&world.dir.join("profile"))?;
            store
                .open(session)?
                .wait_stopped(Instant::now() + Duration::from_secs(30))?;
            for name in STARTED {
                assert!(alive(pids[name]), "{name}");
                kill(pids[name]);
            }

            // The agent of one turn sends a message to another chat.
            let other = world.chats.create(&world.dir, Provider::Claude)?;
            fs::write(
                world.dir.join("other"),
                format!("{WORKER} chat send {other} --prompt go"),
            )?;
            fs::write(world.dir.join("then"), "wait")?;
            let first = world.chats.create(&world.dir, Provider::Claude)?;
            world.chats.send(first, "go", Path::new(WORKER))?;
            until(|| Ok((world.chats.history(other, None, 1)?.len() == 1).then_some(())))?;
            let mine = world.pids(first, "first")?;
            let others = world.pids(other, "pids")?;
            world.chats.cancel(first)?;
            world.all_gone(&mine, "first")?;
            assert!(others.values().all(|pid| alive(*pid)));
            assert_eq!(world.last(other)?.state, "running");
            world.chats.cancel(other)?;
            world.all_gone(&others, "other")
        },
    )
}
