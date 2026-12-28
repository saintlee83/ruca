//! What a message is for Gemini's protocol, and when it cannot go over it.
use super::super::{images::Message, rewind};
use crate::agent_report;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

/// Over its protocol Gemini knows a few commands of its own, among them one that installs an
/// extension without asking, and none that the user or an extension made.
pub(in crate::chat) fn is_command(prompt: &Message) -> bool {
    // Gemini passes over a byte order mark too.
    let blank = |c: char| c.is_whitespace() || c == '\u{feff}';
    matches!(prompt, Message::Stdin(text) if text.trim_start_matches(blank).starts_with(['/', '$']))
}

/// The parts of a message. Gemini reads the files a message names with `@` itself, but here only
/// those that come as links: words stay words. With one it would drop the pictures of the message,
/// so those go along without.
pub(super) fn blocks(prompt: Message, folder: &Path) -> Vec<Value> {
    match prompt {
        Message::Stdin(text) => links(&text, folder),
        Message::Gemini(blocks) => blocks,
    }
}

fn words(text: &str) -> Value {
    json!({"type":"text","text":text})
}

fn links(text: &str, folder: &Path) -> Vec<Value> {
    let mut blocks = vec![];
    let (mut from, mut at) = (0, 0);
    while let Some(sign) = text[at..].find('@').map(|found| at + found) {
        at = sign + 1;
        let (name, length) = name(&text[at..]);
        // It puts a blank before each, which would part a word such as an address.
        let apart = sign == 0 || text[..sign].ends_with(' ');
        if length == 0 || text[..sign].ends_with('\\') || !inside(&name, folder, apart) {
            continue;
        }
        if from < sign {
            blocks.push(words(&text[from..sign]));
        }
        // Gemini takes what follows the scheme as it stands.
        blocks.push(json!({"type":"resource_link","uri":format!("file://{name}"),"name":name}));
        at += length;
        from = at;
    }
    if from < text.len() || blocks.is_empty() {
        blocks.push(words(&text[from..]));
    }
    blocks
}

/// The name at the start of `text` and the bytes it takes there, parted as Gemini does it
/// (`AT_COMMAND_PATH_REGEX_SOURCE`). It only leaves the quotes on, which Ruca puts around a name
/// with spaces.
fn name(text: &str) -> (String, usize) {
    if let Some(quoted) = text.strip_prefix('"') {
        return match quoted.find(['"', '\n', '\r']) {
            Some(end) if end > 0 && quoted[end..].starts_with('"') => {
                (quoted[..end].to_owned(), end + 2)
            }
            _ => (String::new(), 0),
        };
    }
    let blank = |c: Option<char>| c.is_none_or(|c| " \t\n\r".contains(c));
    let mut name = String::new();
    let mut rest = text.chars();
    let mut length = 0;
    while let Some(c) = rest.next() {
        let next = rest.clone().next();
        match c {
            '\\' if !next.is_none_or(|c| "\n\r".contains(c)) => {
                if cfg!(windows) {
                    name.push(c);
                }
                name.extend(rest.next());
            }
            '.' if blank(next) => break,
            _ if " \t\n\r,;!?()[]{}\"'`\\".contains(c) => break,
            _ => name.push(c),
        }
        length = text.len() - rest.as_str().len();
    }
    (name, length)
}

/// Whether Gemini may look for the file: it searches the folder for a name that is not there, but
/// would ask before it reads one elsewhere.
fn inside(name: &str, folder: &Path, search: bool) -> bool {
    match folder.join(name).canonicalize() {
        Ok(path) => path.starts_with(folder),
        Err(_) if !search => false,
        Err(_) => {
            let odd = name.contains("..") || name.contains('*') || name.len() > 255;
            // On Windows a name that begins with a slash is no absolute path, but leads elsewhere.
            !odd && !Path::new(name).has_root()
        }
    }
}

fn set(cmd: &Command, name: &str) -> Option<OsString> {
    let set = match cmd.get_envs().find(|(known, _)| *known == name) {
        Some((_, value)) => value.map(OsStr::to_owned),
        None => env::var_os(name),
    };
    set.filter(|value| !value.is_empty())
}

fn home(cmd: &Command, folder: &Path) -> Option<PathBuf> {
    rewind::folder(cmd, folder, "GEMINI_CLI_HOME", "")
}

/// The settings files Gemini reads.
fn settings(cmd: &Command, folder: &Path) -> Vec<PathBuf> {
    let system = if cfg!(target_os = "macos") {
        "/Library/Application Support/GeminiCli"
    } else if cfg!(windows) {
        r"C:\ProgramData\gemini-cli"
    } else {
        "/etc/gemini-cli"
    };
    let or = |name, usual| set(cmd, name).map_or(usual, PathBuf::from);
    let system = Path::new(system).join("settings.json");
    let system = or("GEMINI_CLI_SYSTEM_SETTINGS_PATH", system);
    let beside = system.with_file_name("system-defaults.json");
    let mut files = vec![
        or("GEMINI_CLI_SYSTEM_DEFAULTS_PATH", beside),
        system,
        folder.join(".gemini/settings.json"),
    ];
    files.extend(home(cmd, folder).map(|home| home.join(".gemini/settings.json")));
    files
}

/// Whether Gemini would start again in a sandbox. For that it first reads its input to the end,
/// which over the protocol never comes.
/// shortcut: what turns the sandbox on in another way is found by the time limit only; ask Gemini
/// once it can say so.
pub(super) fn sandboxed(cmd: &Command, folder: &Path) -> bool {
    if set(cmd, "SANDBOX").is_some() {
        return false;
    }
    if let Some(value) = set(cmd, "GEMINI_SANDBOX") {
        return !off(&value.to_string_lossy());
    }
    let named = |line: &str| {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let value = line.strip_prefix("GEMINI_SANDBOX").map(str::trim_start);
        let value = value.and_then(|rest| rest.strip_prefix(['=', ':'])?.split('#').next());
        value.is_some_and(|value| !off(value))
    };
    let places = folder.ancestors().map(Path::to_owned);
    settings(cmd, folder)
        .iter()
        .any(|file| read(file).is_some_and(|text| turned_on(&text)))
        || places
            .chain(home(cmd, folder))
            .flat_map(|at| [at.join(".gemini/.env"), at.join(".env")])
            .any(|file| read(&file).is_some_and(|text| text.lines().any(named)))
}

/// Whether what `GEMINI_SANDBOX` is set to leaves the sandbox off.
fn off(value: &str) -> bool {
    let value = value.trim().trim_matches(['"', '\'']).to_lowercase();
    ["", "0", "false"].contains(&&*value)
}

/// Whether hooks may watch over Gemini's tools. Over the protocol it runs the tools without them,
/// also those a hook forbids (seen in 0.68.0 and 0.74.1).
pub(super) fn hooked(cmd: &Command, folder: &Path) -> bool {
    let mut files = settings(cmd, folder);
    let extensions = home(cmd, folder).map(|home| home.join(".gemini/extensions"));
    for extension in extensions.iter().flat_map(fs::read_dir).flatten().flatten() {
        let extension = extension.path();
        // One that is linked is used where it lies.
        let about = read(&extension.join(".gemini-extension-install.json")).unwrap_or_default();
        let about: Value = serde_json::from_str(&about).unwrap_or_default();
        let linked = about["source"].as_str().filter(|_| about["type"] == "link");
        files.extend(linked.map(|source| Path::new(source.trim()).join("hooks/hooks.json")));
        files.push(extension.join("hooks/hooks.json"));
    }
    // What cannot be read could hold one.
    files
        .iter()
        .any(|file| read(file).is_none_or(|text| holds_hooks(&text)))
}

fn holds_hooks(settings: &str) -> bool {
    const EVENTS: [&str; 2] = ["BeforeTool", "AfterTool"];
    let Ok(settings) = serde_json::from_str::<Value>(settings) else {
        // Gemini takes comments in it.
        return EVENTS.iter().any(|event| settings.contains(event));
    };
    let only_tell = |list: &Value, each: &dyn Fn(&Value) -> bool| match list.as_array() {
        Some(list) => list.iter().all(each),
        None => list.is_null(),
    };
    !EVENTS.iter().all(|event| {
        only_tell(&settings["hooks"][event], &|group| {
            only_tell(&group["hooks"], &|hook| {
                hook["command"].as_str().is_some_and(is_status)
            })
        })
    })
}

/// Whether a hook only tells what a terminal's agent does: the ones Ruca and Orca set up
/// themselves, in the settings of nearly every user of theirs.
fn is_status(command: &str) -> bool {
    // Since May 2026 `if [ .. ] && [ .. ]; then /bin/sh '<script>'; else <nothing much>; fi`,
    // at first without the `else`.
    let orca = command
        .strip_prefix("if [ ")
        .and_then(|rest| rest.strip_suffix("; fi"))
        .and_then(|rest| rest.split_once("; then /bin/sh '"))
        .and_then(|(when, run)| Some((when, run.split_once('\'')?)));
    agent_report::is_command(command)
        || orca.is_some_and(|(when, (script, rest))| {
            when.split(" && ").all(|one| one.ends_with(" ]"))
                && !when.contains([';', '`', '|', '('])
                && script.ends_with("/agent-hooks/gemini-hook.sh")
                && (rest.is_empty() || rest.starts_with("; else "))
        })
        || is_windows_status(command)
}

/// On Windows Orca names its script alone, or runs it from PowerShell if the path has a blank.
fn is_windows_status(command: &str) -> bool {
    const SCRIPT: &str = "/agent-hooks/gemini-hook.cmd";
    let path = command.replace('\\', "/");
    if let Some(folder) = path.strip_suffix(SCRIPT) {
        return folder
            .chars()
            .all(|c| c.is_alphanumeric() || "_.:/~-".contains(c));
    }
    let Some((shell, script)) = path.split_once(" -EncodedCommand ") else {
        return false;
    };
    let bytes = STANDARD.decode(script).unwrap_or_default();
    let units = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    let script = String::from_utf16_lossy(&units.collect::<Vec<_>>()).replace('\\', "/");
    shell.contains("powershell.exe")
        && !shell.contains(['&', '|', ';'])
        && script.matches("& ").count() == 1
        && script.contains(&format!("{SCRIPT}'; exit $LASTEXITCODE }}"))
}

/// Empty for a file that is not there, none for what cannot be read. A pipe would never end.
fn read(file: &Path) -> Option<String> {
    match fs::metadata(file) {
        Ok(about) if about.is_file() && about.len() <= 1 << 20 => fs::read(file)
            .ok()
            .map(|text| String::from_utf8_lossy(&text).into_owned()),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Some(String::new())
        }
        _ => None,
    }
}

/// Whether settings turn the sandbox on. They can hold comments, so they are only searched.
fn turned_on(settings: &str) -> bool {
    fn on(rest: &str) -> bool {
        let Some(value) = rest.trim_start().strip_prefix(':').map(str::trim_start) else {
            return false;
        };
        if let Some(fields) = value.strip_prefix('{') {
            // An object says it in a field of its own.
            let fields = fields.split('}').next().unwrap_or_default();
            let enabled = fields.split_once("\"enabled\"");
            return enabled.is_some_and(|(_, rest)| on(rest));
        }
        !["false", "null", "\"\""]
            .iter()
            .any(|off| value.starts_with(off))
    }
    settings.split("\"sandbox\"").skip(1).any(on)
}

#[cfg(test)]
mod tests;
