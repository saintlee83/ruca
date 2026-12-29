//! Direct executable modes from Orca's shared/agent-launch/catalog/tui-agent-config.ts.
use serde::Serialize;
use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    sync::{PoisonError, RwLock},
};

#[derive(Clone, Copy)]
enum Prompt {
    Positional,
    Flag(&'static str),
    Hermes,
    InTerminal,
}
use Prompt::{Flag, Hermes, InTerminal, Positional};

struct Spec {
    id: &'static str,
    commands: &'static [&'static str],
    args: &'static [&'static str],
    prompt: Prompt,
}
const fn agent(
    id: &'static str,
    commands: &'static [&'static str],
    args: &'static [&'static str],
    prompt: Prompt,
) -> Spec {
    Spec {
        id,
        commands,
        args,
        prompt,
    }
}
// An empty command list means the executable has the same name as the agent.
const CATALOG: &[Spec] = &[
    agent("claude", &[], &[], Flag("--")),
    agent("codebuddy", &["codebuddy", "cbc"], &[], Positional),
    agent("openclaude", &[], &[], Positional),
    agent("codex", &[], &[], Flag("--")),
    agent("autohand", &[], &[], InTerminal),
    agent("ante", &[], &[], InTerminal),
    agent("trae", &["traecli"], &[], Flag("--")),
    agent("opencode", &[], &[], Flag("--prompt")),
    agent("opencode2", &[], &["--standalone"], Flag("--prompt")),
    agent("mimo-code", &["mimo"], &[], Flag("--prompt")),
    agent("minimax-code", &["mcode"], &[], Flag("--")),
    agent("pi", &[], &[], Positional),
    agent("omp", &[], &[], Positional),
    agent("prime-agent", &[], &[], Flag("--")),
    agent(
        "qoder",
        &["qodercli", "qoder"],
        &[],
        Flag("--prompt-interactive"),
    ),
    agent(
        "qoder-cn",
        &["qoderclicn", "qodercn"],
        &[],
        Flag("--prompt-interactive"),
    ),
    agent("gemini", &[], &[], Flag("--prompt-interactive")),
    agent("antigravity", &["agy"], &[], Flag("--prompt-interactive")),
    agent("aider", &[], &[], InTerminal),
    agent("goose", &[], &[], InTerminal),
    agent("amp", &[], &[], InTerminal),
    agent("kilo", &[], &[], InTerminal),
    agent("kiro", &["kiro-cli"], &["chat", "--tui"], InTerminal),
    agent("crush", &[], &[], InTerminal),
    agent("aug", &["auggie"], &[], InTerminal),
    agent("cline", &[], &[], InTerminal),
    agent("freebuff", &[], &[], InTerminal),
    agent("codebuff", &[], &[], InTerminal),
    // Keep the provider's workspace-trust dialog when the user launches a local terminal.
    agent("command-code", &[], &[], Positional),
    agent("continue", &["cn"], &[], InTerminal),
    agent("cursor", &["cursor-agent"], &[], Positional),
    agent("droid", &[], &[], Positional),
    agent("kimi", &["kimi", "kimi-code"], &[], InTerminal),
    agent("mistral-vibe", &["vibe", "mistral-vibe"], &[], InTerminal),
    agent("qwen-code", &["qwen"], &[], InTerminal),
    agent("rovo", &["acli"], &["rovodev", "run"], InTerminal),
    agent("hermes", &[], &["--tui"], Hermes),
    agent("openclaw", &[], &[], InTerminal),
    agent("copilot", &[], &[], Flag("-i")),
    agent("grok", &[], &[], Flag("--")),
    agent("muse", &[], &[], InTerminal),
    agent("dsh", &["dsh-tui", "dst"], &["."], InTerminal),
    agent("zcode", &[], &[], InTerminal),
    agent("devin", &[], &[], Flag("--")),
    agent("jcode", &[], &[], InTerminal),
    // Bare `reasonix` opens its TUI; `-p` and `run` are one-shots.
    agent("reasonix", &[], &[], InTerminal),
];

/// Orca's MINIMAX_CODE_SUBCOMMANDS: whole prompts mcode runs as its subcommands even after `--`.
const MCODE_SUBCOMMANDS: &[&str] = &[
    "exec",
    "acp",
    "app-server",
    "app",
    "ppt",
    "login",
    "logout",
    "update",
    "help",
    "provider",
    "plugin",
    "mcp",
    "init",
];

#[derive(Clone, Serialize)]
pub struct Agent {
    pub id: &'static str,
    pub executable: PathBuf,
    pub accepts_prompt_argument: bool,
    #[serde(skip)]
    args: Vec<OsString>,
    #[serde(skip)]
    prompt: Prompt,
}
impl Agent {
    pub fn command(&self) -> Vec<OsString> {
        let mut argv = vec![self.executable.as_os_str().into()];
        argv.extend(self.args.iter().cloned());
        argv
    }
    pub fn argv(&self, prompt: Option<&str>) -> io::Result<Vec<OsString>> {
        let mut argv = self.command();
        let Some(text) = prompt.filter(|s| !s.trim().is_empty()) else {
            return Ok(argv);
        };
        match self.prompt {
            InTerminal => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!(
                        "{} takes its prompt inside the terminal. Launch it without --prompt, then enter your message.",
                        self.id
                    ),
                ));
            }
            Hermes => {
                // The provider receives a single --query= argument after 'chat', including multiline input.
                argv.truncate(1);
                argv.extend([
                    OsString::from("chat"),
                    format!("--query={text}").into(),
                    "--tui".into(),
                ]);
            }
            // Orca's argvReservedPrompts: a trailing space keeps such a prompt a prompt.
            Flag(flag) if self.id == "minimax-code" && MCODE_SUBCOMMANDS.contains(&text) => {
                argv.extend([OsString::from(flag), format!("{text} ").into()]);
            }
            Flag(flag) => argv.extend([OsString::from(flag), text.into()]),
            Positional => {
                if text.starts_with('-') {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "This agent can interpret leading '-' as a CLI option. Enter this prompt inside its terminal.",
                    ));
                }
                argv.push(text.into());
            }
        }
        if too_long(&argv) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "This prompt is too long to start {} in a terminal. Shorten it, or use a chat.",
                    self.id
                ),
            ));
        }
        Ok(argv)
    }
}

/// Whether the system would refuse to start `argv`. Windows has room for 32,767 UTF-16 units in
/// all, where quotes and backslashes can take two, and arguments from the settings still come.
/// Linux takes less than 128 KiB in one argument, and macOS 1 MiB with the environment.
fn too_long(argv: &[OsString]) -> bool {
    if cfg!(windows) {
        let units = |arg: &OsString| {
            let arg = arg.to_string_lossy();
            3 + arg.encode_utf16().count() + arg.matches(['"', '\\']).count()
        };
        return argv.iter().map(units).sum::<usize>() > 32_000;
    }
    let most = if cfg!(target_os = "macos") { 768 } else { 128 } * 1024;
    argv.iter().any(|arg| arg.len() >= most)
}

fn discover(path: &OsStr, omp_config: Option<&Path>) -> Vec<Agent> {
    let dirs = env::split_paths(path).filter(|dir| dir.is_absolute());
    let Ok(search) = env::join_paths(dirs) else {
        return vec![];
    };
    if search.is_empty() {
        return Vec::new();
    }
    let find = |cmd: &str| {
        let bin = format!("{cmd}{}", env::consts::EXE_SUFFIX);
        which::which_in_global(bin, Some(&search)).ok()?.next()
    };
    CATALOG
        .iter()
        .filter_map(|s| {
            if s.id == "dsh" && find("dsh").is_none() {
                return None;
            }
            let exe = if s.commands.is_empty() {
                find(s.id)
            } else {
                s.commands.iter().find_map(|cmd| find(cmd))
            }?;
            let mut args: Vec<OsString> = s.args.iter().map(OsString::from).collect();
            if s.id == "omp" {
                let path = omp_config.filter(|p| p.is_absolute() && p.is_file())?;
                args.extend([OsString::from("--config"), path.into()]);
            }
            Some(Agent {
                id: s.id,
                executable: exe,
                accepts_prompt_argument: !matches!(s.prompt, InTerminal),
                args,
                prompt: s.prompt,
            })
        })
        .collect()
}

// Picker precedence is independent of executable discovery order, which callers also use.
const PICK_ORDER: &[&str] = &[
    "claude",
    "claude-agent-teams",
    "openclaude",
    "codex",
    "grok",
    "copilot",
    "opencode2",
    "opencode",
    "mimo-code",
    "minimax-code",
    "ante",
    "trae",
    "muse",
    "dsh",
    "reasonix",
    "qoder",
    "qoder-cn",
    "zcode",
    "pi",
    "omp",
    "prime-agent",
    "antigravity",
    "gemini",
    "aider",
    "goose",
    "amp",
    "kilo",
    "kiro",
    "crush",
    "aug",
    "autohand",
    "cline",
    "codebuff",
    "freebuff",
    "command-code",
    "continue",
    "cursor",
    "droid",
    "kimi",
    "mistral-vibe",
    "qwen-code",
    "rovo",
    "hermes",
    "devin",
    "openclaw",
    "codebuddy",
    "jcode",
];

pub fn is_agent_program(program: &OsStr) -> bool {
    agent_id(program).is_some()
}

/// The program `argv` runs: its first word, or the word after an `env` that sets variables
/// for it, as an agent with environment overrides is started.
pub fn program(argv: &[OsString]) -> Option<&OsStr> {
    let mut words = argv.iter().map(OsString::as_os_str);
    let first = words.next()?;
    if Path::new(first).file_name() != Some(OsStr::new("env")) {
        return Some(first);
    }
    words.find(|w| {
        !w.to_str()
            .is_some_and(|w| w.contains('=') && !w.starts_with('-'))
    })
}

/// The prompt a command made by [`Agent::argv`] carries.
pub fn prompt(argv: &[OsString]) -> Option<&str> {
    let program = program(argv)?;
    let id = agent_id(program)?;
    let spec = CATALOG.iter().find(|s| s.id == id)?;
    let mut words = argv.iter().skip_while(|word| *word != program).skip(1);
    match spec.prompt {
        InTerminal => None,
        Hermes => words.find_map(|word| word.to_str()?.strip_prefix("--query=")),
        Flag(flag) => {
            words.find(|word| *word == flag)?;
            let text = words.next()?;
            words.next().is_none().then(|| text.to_str())?
        }
        // The arguments set for an agent are split at spaces, so only a prompt or a path has one.
        Positional => words
            .last()?
            .to_str()
            .filter(|text| text.contains(char::is_whitespace) && !Path::new(text).is_absolute()),
    }
}

/// The id of the agent a program runs, such as `claude`, from its path or name.
pub fn agent_id(program: &OsStr) -> Option<&'static str> {
    let name = Path::new(program).file_name().and_then(OsStr::to_str)?;
    #[cfg(windows)]
    let name = name
        .rsplit_once('.')
        .filter(|(_, ext)| {
            ["exe", "cmd", "bat"]
                .iter()
                .any(|s| s.eq_ignore_ascii_case(ext))
        })
        .map(|(stem, _)| stem)
        .unwrap_or(name);
    CATALOG
        .iter()
        .find(|s| {
            if s.commands.is_empty() {
                s.id == name
            } else {
                s.commands.contains(&name)
            }
        })
        .map(|s| s.id)
}

/// Every agent of the catalog, installed or not.
pub fn ids() -> impl Iterator<Item = &'static str> {
    CATALOG.iter().map(|agent| agent.id)
}

pub fn supported(id: &str) -> bool {
    PICK_ORDER.contains(&id)
}

pub fn pick<'a>(
    installed: &'a [Agent],
    preferred: Option<&str>,
    disabled: &std::collections::BTreeSet<String>,
) -> Option<&'a Agent> {
    if preferred == Some("blank") {
        return None;
    }
    preferred
        .into_iter()
        .chain(PICK_ORDER.iter().copied())
        .filter(|id| !disabled.contains(*id))
        .find_map(|id| installed.iter().find(|agent| agent.id == id))
}

pub fn installed_ids() -> Vec<&'static str> {
    installed().into_iter().map(|agent| agent.id).collect()
}

/// Set when the login shell has said its PATH, which an app started from the Finder lacks.
static SEARCH_PATH: RwLock<Option<OsString>> = RwLock::new(None);

pub fn set_search_path(path: OsString) {
    *SEARCH_PATH.write().unwrap_or_else(PoisonError::into_inner) = Some(path);
}

/// Where this process looks for programs, and what it gives the agents it starts.
pub fn search_path() -> Option<OsString> {
    let set = SEARCH_PATH.read().unwrap_or_else(PoisonError::into_inner);
    set.clone().or_else(|| env::var_os("PATH"))
}

/// List actual native launchers on absolute PATH directories without executing a discovery probe.
pub fn installed() -> Vec<Agent> {
    search_path()
        .map(|path| installed_on(&path))
        .unwrap_or_default()
}

/// A program on the PATH, with the endings Windows gives its programs and scripts.
pub fn find_program(name: &OsStr) -> Option<PathBuf> {
    which::which(name).ok()
}

pub fn installed_on(path: &OsStr) -> Vec<Agent> {
    discover(
        path,
        ruca_env::var_os("RUCA_OMP_FRESH_CONFIG")
            .as_deref()
            .map(Path::new),
    )
}

/// Accept bounded, printable lines from a version probe, preferring stdout.
pub fn version_lines<'a>(stdout: &'a [u8], stderr: &'a [u8]) -> impl Iterator<Item = &'a str> {
    stdout
        .split(|&b| b == b'\n')
        .chain(stderr.split(|&b| b == b'\n'))
        .filter_map(|bytes| std::str::from_utf8(bytes).ok())
        .map(str::trim)
        .filter(|line| !line.is_empty() && line.len() <= 512 && !line.chars().any(char::is_control))
}

#[cfg(test)]
#[test]
fn a_prompt_that_the_system_would_refuse_starts_nothing() {
    let agent = Agent {
        id: "claude",
        executable: "claude".into(),
        accepts_prompt_argument: true,
        args: vec![],
        prompt: Positional,
    };
    let most = match env::consts::OS {
        "windows" => 31_900,
        "macos" => 700_000,
        _ => 131_000,
    };
    assert!(agent.argv(Some(&"a".repeat(most))).is_ok());
    let error = agent.argv(Some(&"a".repeat(most + 100_000))).unwrap_err();
    assert!(error.to_string().contains("too long to start claude"));
    // Quotes take twice the room on Windows.
    let quotes = agent.argv(Some(&"\"".repeat(16_100)));
    assert_eq!(quotes.is_err(), cfg!(windows));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, process::Command};

    #[test]
    fn resolved_aliases_fixed_arguments_and_prompt_modes_are_kept_separate() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        for cmd in [
            "cbc",
            "opencode2",
            "acli",
            "dst",
            "kiro-cli",
            "qoder",
            "hermes",
            "grok",
            "omp",
            "mcode",
            "reasonix",
            "gemini",
            "agy",
        ] {
            symlink("/usr/bin/printf", path.join(cmd)).unwrap();
        }
        assert!(
            !discover(path.as_os_str(), None)
                .iter()
                .any(|a| matches!(a.id, "dsh" | "omp"))
        );
        symlink("/usr/bin/printf", path.join("dsh")).unwrap();
        let config = path.join("fresh-session.yml");
        fs::write(&config, "autoResume: false\n").unwrap();
        let agents = discover(path.as_os_str(), Some(&config));
        assert!(CATALOG.iter().all(|spec| supported(spec.id)));
        let disabled = ["grok".to_owned()].into_iter().collect();
        assert_eq!(
            pick(&agents, Some("grok"), &disabled).map(|a| a.id),
            Some("opencode2")
        );
        assert_eq!(
            pick(&agents, Some("codebuddy"), &disabled).map(|a| a.id),
            Some("codebuddy")
        );
        assert!(pick(&agents, Some("blank"), &disabled).is_none());
        let get = |id: &str| {
            agents
                .iter()
                .find(|a| a.id == id)
                .unwrap_or_else(|| panic!("agent {id} missing"))
        };
        let prompt = "hello \"$HOME\";\nagain";
        for (id, args) in [
            ("codebuddy", vec![prompt]),
            ("grok", vec!["--", prompt]),
            ("opencode2", vec!["--standalone", "--prompt", prompt]),
            ("qoder", vec!["--prompt-interactive", prompt]),
            ("minimax-code", vec!["--", prompt]),
            ("gemini", vec!["--prompt-interactive", prompt]),
        ] {
            let argv = get(id).argv(Some(prompt)).unwrap();
            assert_eq!(&argv[1..], args.as_slice());
            assert_eq!(super::prompt(&argv), Some(prompt));
        }
        let hermes = get("hermes").argv(Some(prompt)).unwrap();
        assert_eq!(super::prompt(&hermes), Some(prompt));
        for agent in &agents {
            assert_eq!(super::prompt(&agent.command()), None, "{}", agent.id);
        }
        let words = |line: &str| line.split(' ').map(OsString::from).collect::<Vec<_>>();
        for line in ["codex resume last", "cbc --model opus", "zsh -c -- x"] {
            assert_eq!(super::prompt(&words(line)), None, "{line}");
        }
        let with_env = words("/usr/bin/env A=1 codex --yolo -- fix");
        assert_eq!(super::prompt(&with_env), Some("fix"));
        // A prompt that names an mcode subcommand stays a prompt.
        assert_eq!(
            &get("minimax-code").argv(Some("logout")).unwrap()[1..],
            ["--", "logout "]
        );
        assert_eq!(get("minimax-code").executable, path.join("mcode"));
        assert_eq!(agent_id(OsStr::new("mcode")), Some("minimax-code"));
        assert!(get("reasonix").command()[1..].is_empty());
        assert!(!get("reasonix").accepts_prompt_argument);
        assert!(get("reasonix").argv(Some(prompt)).is_err());
        // Orca's pick order: of each pair, the first is picked.
        let none = Default::default();
        for pair in [
            ["opencode2", "minimax-code"],
            ["minimax-code", "dsh"],
            ["dsh", "reasonix"],
            ["reasonix", "qoder"],
            ["antigravity", "gemini"],
        ] {
            let both: Vec<Agent> = agents
                .iter()
                .filter(|a| pair.contains(&a.id))
                .cloned()
                .collect();
            assert_eq!(pick(&both, None, &none).map(|a| a.id), Some(pair[0]));
        }
        assert_eq!(&get("kiro").command()[1..], ["chat", "--tui"]);
        assert_eq!(&get("rovo").command()[1..], ["rovodev", "run"]);
        assert_eq!(&get("dsh").command()[1..], ["."]);
        assert_eq!(
            &get("omp").command()[1..],
            [OsString::from("--config"), config.into_os_string()]
        );
        assert_eq!(
            &get("hermes").argv(Some(prompt)).unwrap()[1..],
            [
                OsString::from("chat"),
                format!("--query={prompt}").into(),
                "--tui".into()
            ]
        );
        assert_eq!(get("codebuddy").executable, path.join("cbc"));
        assert!(get("codebuddy").argv(Some("--unexpected")).is_err());
        assert!(
            get("kiro")
                .argv(Some("do not silently discard this"))
                .is_err()
        );
        let argv = get("codebuddy").argv(Some(prompt)).unwrap();
        let actual = Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
        assert!(actual.status.success());
        assert_eq!(actual.stdout, prompt.as_bytes());
    }
}
