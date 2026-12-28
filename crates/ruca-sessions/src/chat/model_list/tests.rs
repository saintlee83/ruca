use super::*;
use crate::Store;
use std::{fs, path::Path};

/// macOS can take many seconds to check a script before its first run.
const PATIENT: Duration = Duration::from_secs(90);

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(root.path())?.chats()?;
        Ok(Self { root, chats })
    }

    /// Where Ruca keeps its sessions, and an agent is asked.
    fn dir(&self) -> PathBuf {
        self.root.path().join("sessions")
    }

    /// A program with this text.
    fn program(&self, name: &str, text: &str) -> io::Result<PathBuf> {
        let program = self.dir().join(name);
        fs::write(&program, text)?;
        crate::program::executable(&program)?;
        Ok(program)
    }

    /// A stand-in for an agent, which keeps the arguments it was given.
    fn agent(&self, name: &str, script: &str) -> io::Result<Program> {
        let dir = self.dir();
        let dir = dir.display();
        let text = format!("#!/bin/sh\necho \"$*\" >> '{dir}/asked'\n{script}\n");
        let executable = self.program(name, &text)?;
        let env = vec![("OWNER_SETTING".to_owned(), "kept".to_owned())];
        Ok(Program { executable, env })
    }

    fn ask(&self, provider: Provider, agent: &Program) -> io::Result<Vec<Listed>> {
        self.chats
            .models_within(provider, Some(agent), None, None, PATIENT)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir().join(name)).unwrap_or_default()
    }
}

fn listed(rows: &[(&str, &str)]) -> Vec<Listed> {
    rows.iter()
        .map(|(id, label)| (id.to_string(), label.to_string()))
        .collect()
}

#[test]
fn claude_lists_its_picker_without_a_conversation() -> io::Result<()> {
    let f = Fixture::new()?;
    let answer = json!({"type":"control_response","response":{"subtype":"success",
        "request_id":"ruca-models","response":{"models":[
            {"value":"default","displayName":"Default (recommended)"},
            {"value":"opus","displayName":"Opus 5.5"},
            {"value":"opus[1m]","displayName":"Opus\u{1b}\u{202e} (1M context)"},
            {"value":"opus","displayName":"Again"},
            {"value":"claude-opus-5-5","displayName":"Opus 5.5"},
            {"value":"cc-update-required-1","displayName":"Update","disabled":true},
            {"value":"--dangerous","displayName":"No name"},
            {"value":"x y","displayName":"No name either"},
            {"value":"long","displayName":"l".repeat(500)},
            {"value":"plain"}]}}});
    fs::write(f.dir().join("answer"), format!("{answer}\n"))?;
    let agent = f.agent(
        "claude",
        r#"pwd -P > folder; echo "$OWNER_SETTING" > setting
read -r line; echo "$line" > request
echo 'not JSON'; echo '{"type":"control_response","response":{"request_id":"other"}}'
cat answer; cat > /dev/null"#,
    )?;
    let long = "l".repeat(LABEL_CHARS);
    assert_eq!(
        f.ask(Provider::Claude, &agent)?,
        listed(&[
            ("opus", "Opus 5.5"),
            ("opus[1m]", "Opus (1M context)"),
            ("claude-opus-5-5", "Opus 5.5 (claude-opus-5-5)"),
            ("long", &long),
            ("plain", "plain"),
        ])
    );
    let request: Value = serde_json::from_str(&f.read("request"))?;
    assert_eq!(request["type"], "control_request");
    assert_eq!(request["request"], json!({"subtype":"list_models"}));
    let asked = f.read("asked");
    assert!(asked.contains("--no-session-persistence") && asked.contains("disableAllHooks"));
    let folder = f.dir().canonicalize()?;
    assert_eq!(f.read("folder").trim(), folder.to_str().unwrap());
    assert_eq!(f.read("setting").trim(), "kept");
    Ok(())
}

#[test]
fn codex_lists_every_page_and_says_why_it_cannot() -> io::Result<()> {
    let f = Fixture::new()?;
    let agent = f.agent(
        "codex",
        r#"read -r line; echo '{"id":1,"result":{}}'
read -r line; case "$line" in *'"initialized"'*) ;; *) exit 9;; esac
if [ -f broken ]; then
  read -r line; echo '{"id":2,"error":{"code":1,"message":"no sign-in"}}'; exit 0
fi
read -r line; case "$line" in *'"model/list"'*'"cursor":null'*) ;; *) exit 9;; esac
echo '{"method":"remoteControl/status","params":{}}'
echo '{"id":2,"result":{"data":[{"id":"a","model":"gpt-next","displayName":"GPT Next","hidden":false},{"id":"b","model":"gpt-inner","displayName":"Inner","hidden":true}],"nextCursor":"more"}}'
read -r line; case "$line" in *'"cursor":"more"'*) ;; *) exit 9;; esac
echo '{"id":3,"result":{"data":[{"id":"c","model":"gpt-last","displayName":"GPT Last","hidden":false}],"nextCursor":null}}'
cat > /dev/null; echo done > ended"#,
    )?;
    assert_eq!(
        f.ask(Provider::Codex, &agent)?,
        listed(&[("gpt-next", "GPT Next"), ("gpt-last", "GPT Last")])
    );
    assert!(f.read("asked").trim().ends_with("app-server"));
    // Its input closes after the answer, so that it ends by itself.
    let deadline = Instant::now() + PATIENT;
    while f.read("ended").is_empty() {
        assert!(Instant::now() < deadline, "Codex was not let go");
        thread::sleep(Duration::from_millis(20));
    }
    fs::write(f.dir().join("broken"), "")?;
    let error = f.ask(Provider::Codex, &agent).unwrap_err();
    assert_eq!(error.to_string(), "Codex: no sign-in");
    Ok(())
}

/// It would go there and run the plugins of the project it finds.
#[test]
fn opencode_1_is_not_told_of_the_folder_ruca_was_started_in() -> io::Result<()> {
    let f = Fixture::new()?;
    // A shell would set the variable by itself.
    let mut agent = f.agent("opencode", "")?;
    let script = r#"#!/usr/bin/env python3
import os, sys
told = os.environ.get("PWD", "nothing")
print("1.19.6" if sys.argv[1] == "--version" and told == "nothing" else "local/" + told)"#;
    f.program("opencode", script)?;
    agent.env.push(("PWD".into(), "project".into()));
    let models = f.ask(Provider::OpenCode, &agent)?;
    assert_eq!(models, listed(&[("local/nothing", "local/nothing")]));
    Ok(())
}

#[test]
fn each_opencode_is_asked_its_own_way() -> io::Result<()> {
    let f = Fixture::new()?;
    let script = r#"case "$*" in
--version) [ ! -f version ] || cat version ;;
models) echo 'Loading'; echo 'openai/gpt-5.5'; echo 'router/a/b:free'; [ ! -f broken ] ;;
'api --standalone model.list') cat list ;;
*) exit 9 ;;
esac"#;
    let list = json!({"data":[{"id":"m","providerID":"b"},{"id":"","providerID":"c"}]});
    fs::write(f.dir().join("list"), format!("{list:#}"))?;
    let first = f.agent("opencode", script)?;
    let names = ["openai/gpt-5.5", "router/a/b:free"].map(|name| (name, name));
    assert_eq!(f.ask(Provider::OpenCode, &first)?, listed(&names));
    let second = f.agent("opencode2", script)?;
    let models = listed(&[("b/m", "b/m")]);
    assert_eq!(f.ask(Provider::OpenCode, &second)?, models);
    // The version a program tells counts more than its name.
    fs::write(f.dir().join("version"), "2.2.7\n")?;
    assert_eq!(f.ask(Provider::OpenCode, &first)?, models);
    fs::write(f.dir().join("version"), "1.19.6\n")?;
    assert_eq!(f.ask(Provider::OpenCode, &second)?, listed(&names));
    fs::write(f.dir().join("broken"), "")?;
    assert!(f.ask(Provider::OpenCode, &first).is_err());
    Ok(())
}

#[test]
fn an_agent_that_does_not_answer_is_stopped_with_what_it_started() -> io::Result<()> {
    let f = Fixture::new()?;
    let agent = f.agent(
        "codex",
        "[ \"$OWNER_SETTING\" = check ] && exit\nsleep 300 &\necho $$ $! > pids; wait",
    )?;
    // The system's check of a new script would use up the short limit.
    let checked = Command::new(&agent.executable)
        .env("OWNER_SETTING", "check")
        .status()?;
    assert!(checked.success());
    let limit = Duration::from_secs(5);
    let error = f
        .chats
        .models_within(Provider::Codex, Some(&agent), None, None, limit)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    let pids = f.read("pids");
    let pids: Vec<i32> = pids
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    assert_eq!(pids.len(), 2);
    let deadline = Instant::now() + Duration::from_secs(30);
    // SAFETY: signal 0 only asks whether the process is there.
    while pids.iter().any(|pid| unsafe { libc::kill(*pid, 0) } == 0) {
        assert!(Instant::now() < deadline, "{pids:?} still run");
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn a_list_without_an_end_is_refused_and_one_too_long_is_cut() -> io::Result<()> {
    let f = Fixture::new()?;
    let agent = f.agent("opencode", "exec head -c 40000000 /dev/zero")?;
    let error = f.ask(Provider::OpenCode, &agent).unwrap_err();
    assert!(error.to_string().contains("too long"), "{error}");
    let rows = (0..MODELS + 5).map(|n| (format!("a/{n}"), format!("{n}")));
    assert_eq!(offered(Provider::OpenCode, rows.collect()).len(), MODELS);
    Ok(())
}

#[test]
fn a_bound_conversation_asks_its_own_account() -> io::Result<()> {
    let f = Fixture::new()?;
    let account = f.chats.add_account(Provider::Codex, "work", None)?;
    let chat = f
        .chats
        .create_with_account(f.root.path(), Provider::Codex, Some("work"))?;
    let agent = f.agent(
        "codex",
        r#"read -r line; echo '{"id":1,"result":{}}'; read -r line; read -r line
printf '{"id":2,"result":{"data":[{"model":"%s"}],"nextCursor":null}}\n' "$(basename "$CODEX_HOME")""#,
    )?;
    let ask = || {
        f.chats
            .models_within(Provider::Codex, Some(&agent), Some(chat), None, PATIENT)
    };
    let home = account.home.file_name().unwrap().to_str().unwrap();
    assert_eq!(ask()?, listed(&[(home, home)]));
    f.chats.remove_account(Provider::Codex, "work")?;
    assert!(ask().is_err());
    Ok(())
}

/// It has a flag for it, so that there is no session to remove and no sign-in to wait for.
#[test]
fn gemini_lists_its_models_without_a_session() -> io::Result<()> {
    let f = Fixture::new()?;
    let list = json!([
        {"modelId":"auto","id":"auto","name":"Auto","description":"Lets Gemini decide"},
        {"modelId":"gemini-next-pro","id":"gemini-next-pro","name":"Gemini Next Pro"},
        {"modelId":"--yolo","name":"No name"},
        {"modelId":"gemini-plain"}]);
    fs::write(f.dir().join("list"), format!("{list:#}\n"))?;
    // A question on its input would never end, and it is told nothing there.
    let agent = f.agent(
        "gemini",
        r#"cat > told; pwd -P > folder; echo "$OWNER_SETTING $NO_BROWSER" > setting
[ ! -f old ] || { echo 'Unknown argument: list-models'; exit 1; }
[ ! -f loud ] || echo '[STARTUP] [a warning]'
cat list
[ ! -f loud ] || echo 'A newer version is there'"#,
    )?;
    assert!(lists_models(Provider::Gemini));
    let models = listed(&[
        ("auto", "Auto"),
        ("gemini-next-pro", "Gemini Next Pro"),
        ("gemini-plain", "gemini-plain"),
    ]);
    assert_eq!(f.ask(Provider::Gemini, &agent)?, models);
    assert_eq!(f.read("asked"), "--list-models --output-format json\n");
    assert_eq!(f.read("told"), "");
    assert_eq!(f.read("setting").trim(), "kept true");
    let folder = f.dir().canonicalize()?;
    assert_eq!(f.read("folder").trim(), folder.to_str().unwrap());
    fs::write(f.dir().join("loud"), "")?;
    assert_eq!(f.ask(Provider::Gemini, &agent)?, models);
    fs::write(f.dir().join("old"), "")?;
    let error = f.ask(Provider::Gemini, &agent).unwrap_err();
    assert!(error.to_string().contains("0.67.0"), "{error}");
    Ok(())
}

#[test]
fn copilot_lists_in_a_session_that_is_removed_again() -> io::Result<()> {
    let f = Fixture::new()?;
    let mut agent = f.agent("copilot", "")?;
    fs::write(
        &agent.executable,
        include_bytes!("../../../tests/fixtures/copilot.py"),
    )?;
    let home = f.dir().join("home");
    let own = home.join("session-state/own");
    fs::create_dir_all(&own)?;
    fs::write(own.join("workspace.yaml"), "cwd: /somewhere/else\n")?;
    agent.env = vec![
        ("COPILOT_HOME".into(), home.to_str().unwrap().into()),
        ("KEEPS_SESSIONS".into(), "1".into()),
        // Either would end the stand-in.
        ("COPILOT_ALLOW_ALL".into(), "1".into()),
        ("COPILOT_ASSISTED_APPROVAL".into(), "1".into()),
    ];
    let left = || fs::read_dir(home.join("session-state")).unwrap().count();
    let settled = |opened: &str| {
        let deadline = Instant::now() + PATIENT;
        while left() > 1 {
            assert!(Instant::now() < deadline, "the session is still there");
            thread::sleep(Duration::from_millis(20));
        }
        // It was there, in a folder of its own that is gone too.
        let folder = fs::read_to_string(home.join("opened")).unwrap();
        assert_eq!(folder.lines().count().to_string(), opened);
        while Path::new(folder.lines().last().unwrap()).exists() {
            assert!(Instant::now() < deadline, "the folder is still there");
            thread::sleep(Duration::from_millis(20));
        }
    };
    let models = listed(&[
        ("swift", "Swift"),
        ("deep", "Deep"),
        ("gone", "Gone"),
        ("swap", "Swap"),
    ]);
    assert_eq!(f.ask(Provider::Copilot, &agent)?, models);
    settled("1");
    let efforts = |model| {
        f.chats
            .models_within(Provider::Copilot, Some(&agent), None, Some(model), PATIENT)
    };
    assert_eq!(
        efforts("deep")?,
        listed(&[("low", "Low"), ("high", "High")])
    );
    settled("2");
    assert!(efforts("swift")?.is_empty());
    settled("3");
    // Another model's levels would be shown for this one.
    assert!(efforts("swap").is_err());
    settled("4");
    assert!(own.exists());
    Ok(())
}

#[test]
fn a_session_that_is_not_proven_to_be_the_listing_s_stays() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let id = Uuid::new_v4().to_string();
    let dir = home.path().join("session-state").join(&id);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("workspace.yaml"), "cwd: /project\n")?;
    let mut cmd = Command::new("copilot");
    cmd.env("COPILOT_HOME", home.path());
    for opened in [id.as_str(), "..", "not-an-id"] {
        let mut session = Session::new()?;
        session.prepare(&mut cmd);
        session.id = Some(opened.to_owned());
        drop(session);
        assert!(dir.join("workspace.yaml").exists(), "{opened}");
    }
    Ok(())
}

#[test]
fn claude_says_what_a_model_can_be_given() -> io::Result<()> {
    let f = Fixture::new()?;
    let all = json!(["low", "medium", "high", "xhigh", "max", "beyond"]);
    let answer = json!({"type":"control_response","response":{"subtype":"success",
        "request_id":"ruca-models","response":{"models":[
            {"value":"default","resolvedModel":"claude-opus-9","supportsEffort":true,
             "supportedEffortLevels":["low","high"]},
            {"value":"opus","resolvedModel":"claude-opus-9","supportsEffort":true,
             "supportedEffortLevels":["low","high","max"]},
            {"value":"fable","resolvedModel":"claude-fable-9","supportsEffort":true,
             "supportedEffortLevels":all,"supportsFastMode":true},
            {"value":"small","resolvedModel":"claude-small-9"}]}}});
    fs::write(f.dir().join("answer"), format!("{answer}\n"))?;
    let agent = f.agent("claude", "read -r line; cat answer; cat > /dev/null")?;
    let ask = |model| {
        let (claude, program) = (Provider::Claude, Some(&agent));
        f.chats
            .models_within(claude, program, None, Some(model), PATIENT)
    };
    let ids = |model| -> io::Result<Vec<String>> {
        Ok(ask(model)?.into_iter().map(|(id, _)| id).collect())
    };
    assert_eq!(ids(CLAUDE_DEFAULT)?, ["low", "high"]);
    assert_eq!(ids("opus[1m]")?, ["low", "high", "max"]);
    let fast = ["low", "medium", "high", "xhigh", "max", claude_code::FAST];
    assert_eq!(ids("claude-fable-9")?, fast);
    assert_eq!(ask("fable")?[3], ("xhigh".into(), "Extra high".into()));
    assert!(ids("small")?.is_empty());
    assert!(ids("unknown").is_err());
    let asked = f.read("asked");
    let asked: Vec<_> = asked.lines().collect();
    assert!(!asked[0].contains("--model"));
    assert!(asked[1].ends_with("--model opus[1m]"));
    Ok(())
}
