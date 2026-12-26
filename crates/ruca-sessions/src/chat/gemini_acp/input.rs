//! What a message is for Gemini's protocol, and when it cannot go over it.
use super::super::{images::Message, rewind};
use crate::agent_report;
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
pub(super) fn is_command(prompt: &Message) -> bool {
    matches!(prompt, Message::Stdin(text) if text.trim_start().starts_with(['/', '$']))
}

/// The parts of a message. Gemini reads the files a message names with `@` itself, but here only
/// those that come as links: words stay words.
pub(super) fn blocks(prompt: Message, folder: &Path) -> Vec<Value> {
    let blocks = match prompt {
        Message::Stdin(text) => vec![words(&text)],
        Message::Gemini(blocks) => blocks,
    };
    let parts = |block: Value| match block["text"].as_str() {
        Some(text) => links(text, folder),
        None => vec![block],
    };
    blocks.into_iter().flat_map(parts).collect()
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
        if length == 0 || text[..sign].ends_with('\\') || !inside(&name, folder) {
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
fn inside(name: &str, folder: &Path) -> bool {
    match folder.join(name).canonicalize() {
        Ok(path) => path.starts_with(folder),
        Err(_) => {
            let odd = name.contains("..") || name.contains('*') || name.len() > 255;
            !odd && Path::new(name).is_relative()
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
    let or = |name, usual| set(cmd, name).map_or(Path::new(system).join(usual), PathBuf::from);
    let mut files = vec![
        or("GEMINI_CLI_SYSTEM_SETTINGS_PATH", "settings.json"),
        or("GEMINI_CLI_SYSTEM_DEFAULTS_PATH", "system-defaults.json"),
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
        return !["0", "false"].iter().any(|off| value == *off);
    }
    let places = folder.ancestors().map(Path::to_owned);
    settings(cmd, folder)
        .iter()
        .any(|file| read(file).is_some_and(|text| turned_on(&text)))
        || places
            .chain(home(cmd, folder))
            .flat_map(|at| [at.join(".gemini/.env"), at.join(".env")])
            .any(|file| read(&file).is_some_and(|text| text.contains("GEMINI_SANDBOX")))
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
    // `if [ .. ] && [ .. ]; then /bin/sh '<script>'; else <nothing much>; fi`, in all of Orca's
    // versions.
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
                && rest.starts_with("; else ")
        })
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

/// Whether settings turn the sandbox on. They can hold comments, so they are only searched. What
/// else is called that costs no more than the way without the protocol.
fn turned_on(settings: &str) -> bool {
    settings.split("\"sandbox\"").skip(1).any(|rest| {
        let value = rest.trim_start().strip_prefix(':').map(str::trim_start);
        value.is_some_and(|value| {
            !["false", "null", "\"\""]
                .iter()
                .any(|off| value.starts_with(off))
        })
    })
}

#[cfg(test)]
mod tests;
