//! Finds the bots other apps keep in the home folder and reads one bot's notes. Only Markdown and
//! text files directly in the bot's folder and its memory folder are opened, never through a link.
//! Their text is untrusted: it is bounded, stripped of hidden characters and checked for secrets.
use crate::{chat::hidden, terminal::home_folder};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use regex::Regex;
use ruca_sessions::chat::memory;
use std::{
    collections::HashSet,
    fs, io,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const BOTS: usize = 24;
const ENTRIES: usize = 2000;
const FILES: usize = 64;
const FILE_BYTES: u64 = 512 * 1024;
const ALL_BYTES: u64 = 4 * 1024 * 1024;
/// The secrets after which the rest of a note is not looked at.
const SECRETS: usize = 1000;
/// The longest fact Ruca stores, in UTF-16 units.
const FACT: usize = 1000;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a fixed pattern")
}

// The names Orca never opens: keys, logins, databases, settings and chat history.
static PRIVATE_FILE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)^(\.env.*|auth\.json|(openclaw|clawdbot|moltbot)\.json|config\.ya?ml|auth-profiles.*|.*\.(pem|key|p12|keychain|keychain-db|sqlite|db|db-wal|db-shm)|.*(secret|token|credential).*)$",
    )
});
/// An export folder can hold more, so notes named after a login or a chat are left out too.
static PRIVATE_NOTE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)(passw|passphrase|cookie|login|transcript|conversation|histor(y|ies))|(^|[^a-z])(auth|session|otp|api[^a-z]?key|chat|message)s?([^a-z]|$)",
    )
});
static PRIVATE_FOLDER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)^(credentials|devices|identity|vault|mcp-tokens|logs|sandboxes|codex-home|\.git|node_modules|histor(y|ies)|(session|cookie|login|password|transcript|conversation|chat|message)s?([^a-z]*(histor(y|ies)|logs?|exports?))?)$",
    )
});
const SECRET_WORD: &str = r"(?i)\b(passwords?|passwd|passcodes?|pins?|api ?keys?|secrets?|tokens?|private ?keys?|cookies?|credentials?|authorization)\b";
/// A secret's name and, later on the same line, a value; or its name in a table, whose values can
/// be in the rows below.
static SECRET_LINE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"{SECRET_WORD}.*?(:|=|\bis\b)\s*\S|\bbearer\s+\S|{SECRET_WORD}.*\||\|.*{SECRET_WORD}"
    ))
});
/// A secret's name with its value right after it, once lines and headings are joined.
static SECRET_PAIR: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!(r"{SECRET_WORD}\W{{0,3}}(:|=|\bis\b)\s*\S")));
/// A line that only names a secret: "Mail password", "API key for the shop".
static SECRET_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"^\W*(\w+\W+)?{SECRET_WORD}(\W+(for|of|to|on|in|at|from)\b.*)?\W*$"
    ))
});
static SECRET_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(SECRET_WORD));
static TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"</?[A-Za-z][^<>]*>"));
static SECRET_SHAPE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\b(sk-[\w-]{8,}|xox[abprse]-[\w-]{8,}|xapp-[\w-]{8,}|gh[opsu]_\w{8,}|github_pat_\w{8,}|AKIA[0-9A-Z]{12,}|AIza[\w-]{20,}|tvly-[\w-]{8,}|eyJ[\w-]{10,}\.[\w-]{10,}\.[\w-]{5,})",
    )
});
static WORD_BREAK: LazyLock<Regex> = LazyLock::new(|| pattern("([a-z0-9])([A-Z])"));
/// An address's sign-in part and query often carry its key.
static URL_QUERY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"(?i)\b([a-z][a-z0-9+.-]*://)(?:[^\s/@"'`<>]+@)?([^\s?#"'`<>]*)\?[^\s#"'`<>]*"#)
});
static NAME_LINE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?im)^[ \t*-]*name\**[ \t]*:[ \t]*\**[ \t]*([^\s*].*?)[ \t*]*\r?$"));
static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:([-*+])|\d{1,3}[.)])\s+(.*)$"));
static HEADING: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(#{1,6})\s+(.*)$"));

/// A bot another app keeps on this computer.
pub(super) struct Found {
    pub app: &'static str,
    pub name: String,
    pub folder: PathBuf,
}

/// Where the apps keep their bots, an app's current folder before its earlier ones.
/// `home_folder` finds none in a test.
pub(super) fn roots() -> Vec<(&'static str, PathBuf)> {
    [
        ("OpenClaw", Some("OPENCLAW_STATE_DIR"), ".openclaw"),
        ("OpenClaw", None, ".clawdbot"),
        ("OpenClaw", None, ".moltbot"),
        ("Hermes", Some("HERMES_HOME"), ".hermes"),
        ("OpenBot", None, "OpenBot/Agents"),
    ]
    .into_iter()
    .filter_map(|(app, variable, folder)| Some((app, home_folder(variable, folder)?)))
    .collect()
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

fn folders(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .take(ENTRIES)
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// "research-desk" becomes "Research desk".
fn name_from(id: &str) -> String {
    let words = clean(&id.replace(['-', '_'], " "));
    let mut letters = words.trim().chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

pub(super) fn find(roots: &[(&'static str, PathBuf)]) -> Vec<Found> {
    let mut found = vec![];
    let mut seen = HashSet::new();
    for (app, root) in roots {
        if !root.is_dir() || !seen.insert(*app) {
            continue;
        }
        let bots: Vec<(String, PathBuf)> = match *app {
            "OpenClaw" => openclaw(root),
            "Hermes" => hermes(root),
            _ => folders(root)
                .into_iter()
                .map(|agent| {
                    let id = agent
                        .strip_prefix("agent-")
                        .or_else(|| agent.strip_prefix("bot-"))
                        .unwrap_or(&agent);
                    let random = id.parse::<ruca_sessions::Uuid>().is_ok();
                    let name = if random {
                        "OpenBot agent".into()
                    } else {
                        name_from(id)
                    };
                    (name, root.join(&agent))
                })
                .collect(),
        };
        found.extend(
            bots.into_iter()
                .take(BOTS)
                .map(|(name, folder)| Found { app, name, folder }),
        );
    }
    found
}

fn openclaw(root: &Path) -> Vec<(String, PathBuf)> {
    let mut agents = folders(&root.join("agents"));
    if agents.is_empty() {
        agents.push("main".into());
    }
    agents
        .into_iter()
        .take(BOTS)
        .filter_map(|agent| {
            let main = (agent == "main").then(|| root.join("workspace"));
            let folder = [
                main,
                Some(root.join(format!("workspace-{agent}"))),
                Some(root.join("workspace").join(&agent)),
            ]
            .into_iter()
            .flatten()
            .find(|place| is_folder(place))?;
            let name = Dir::open_ambient_dir(&folder, ambient_authority())
                .and_then(|dir| text(&dir, "IDENTITY.md", FILE_BYTES))
                .ok()
                .and_then(|text| given_name(&text));
            Some((name.unwrap_or_else(|| name_from(&agent)), folder))
        })
        .collect()
}

fn hermes(root: &Path) -> Vec<(String, PathBuf)> {
    // HERMES_HOME can name a profile, two levels below the app's folder.
    let root = match root.parent() {
        Some(parent) if parent.file_name().is_some_and(|name| name == "profiles") => {
            parent.parent().unwrap_or(root)
        }
        _ => root,
    };
    let profile = |folder: &Path| {
        ["SOUL.md", "config.yaml"]
            .iter()
            .any(|file| folder.join(file).is_file())
    };
    let profiles = root.join("profiles");
    [("Hermes".to_owned(), root.to_owned())]
        .into_iter()
        .chain(
            folders(&profiles)
                .into_iter()
                .map(|name| (name_from(&name), profiles.join(name))),
        )
        .filter(|(_, folder)| profile(folder))
        .collect()
}

pub(super) struct Note {
    pub file: String,
    pub take: bool,
    facts: Vec<String>,
    /// Lines past what a conversation can be given, not kept.
    over: usize,
}

/// What a bot's folder holds for a Ruca bot, and what stays there.
pub(super) struct Files {
    pub name: String,
    pub purpose: String,
    /// The note the purpose is from.
    pub purpose_from: Option<usize>,
    pub notes: Vec<Note>,
    pub left: Vec<String>,
}

impl Files {
    /// The facts of the ticked files, each with the file it is from, and how many do not fit in
    /// what a conversation is given.
    pub fn facts(&self) -> (Vec<(usize, String)>, usize) {
        let mut seen = HashSet::new();
        let mut kept = vec![];
        let (mut bytes, mut over) = (0, 0);
        for (at, note) in self.notes.iter().enumerate().filter(|(_, note)| note.take) {
            over += note.over;
            for fact in &note.facts {
                if !seen.insert(fact) {
                    continue;
                }
                bytes += fact.len() + 3;
                if bytes > memory::MAX_CONTEXT_BYTES || kept.len() == memory::MAX_CONTEXT_FACTS {
                    over += 1;
                } else {
                    kept.push((at, fact.clone()));
                }
            }
        }
        (kept, over)
    }
}

/// Text without characters that hide, reorder or control what is shown.
fn clean(text: &str) -> String {
    hidden::strip(&text.replace('\t', " "), None, None)
        .0
        .replace(|c: char| c.is_control(), "")
}

/// The first whole words of `text`, up to `limit` UTF-16 units.
fn start(text: &str, limit: usize) -> String {
    let mut start = String::new();
    for word in text.split_whitespace() {
        let longer = format!("{start} {word}").trim_start().to_owned();
        if units(&longer) > limit {
            break;
        }
        start = longer;
    }
    start
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A heading or a lead, or what makes each line under it too long to be a fact. Without its
/// start or its end such a line could mean the opposite.
fn bounded(text: &str) -> String {
    text.chars().take(FACT + 1).collect()
}

fn words(text: &str) -> String {
    WORD_BREAK
        .replace_all(&TAG.replace_all(text, ""), "$1 $2")
        .replace(['_', '-', '.'], " ")
}

/// Whether a text only names a secret, whose value then stands below it. A paragraph asks this
/// again for each of its lines, so a long one is not read each time.
fn label(text: &str) -> bool {
    text.len() <= 200 && SECRET_LABEL.is_match(&words(text))
}

fn secret(text: &str, rule: &Regex) -> bool {
    memory::credential_like(text) || rule.is_match(&words(text)) || SECRET_SHAPE.is_match(text)
}

fn given_name(identity: &str) -> Option<String> {
    let line = NAME_LINE.captures(identity)?;
    // Checked as it will be shown: a hidden character can split a key.
    if secret(clean(&line[0]).trim(), &SECRET_LINE) {
        return None;
    }
    let name = clean(&line[1]);
    let name = name.trim();
    (!name.is_empty() && !name.starts_with('(') && name.encode_utf16().count() <= 64)
        .then(|| name.to_owned())
}

#[derive(Default)]
struct Parsed {
    facts: Vec<String>,
    over: usize,
    /// The first paragraph with what it is under, for what the bot is for.
    opening: Option<String>,
    secrets: usize,
}

impl Parsed {
    /// Adds the paragraphs and items of one section. Its headings are read once for all of them.
    fn section(&mut self, heads: &Heads, blocks: Vec<Block>) {
        let under = heads.text();
        let hidden = heads.0.iter().any(|(.., hidden)| *hidden);
        // "I never:" belongs to each item of the list after it.
        let mut leads = [String::new(), String::new()];
        let mut after_lead = false;
        let under_units = units(&under);
        // 1 right after a secret's name, 2 in the list of its values.
        let mut told = 0;
        for block in blocks {
            let kind = block.kind;
            let value = told == 1 || told == 2 && kind > 0;
            told = if label(&block.body) {
                1
            } else if value && kind > 0 {
                2
            } else {
                0
            };
            let before = match kind {
                // The list has ended, unless the paragraph itself follows the colon.
                0 if !after_lead => String::new(),
                0 | 1 => leads[0].clone(),
                _ => leads.join(" "),
            };
            match kind {
                0 => leads = Default::default(),
                1 => leads[1].clear(),
                _ => {}
            }
            after_lead = kind < 2 && block.body.ends_with(':');
            let body = format!("{before} {}", block.body).trim().to_owned();
            if block.body.ends_with(':') {
                // A bullet with nothing after its colon is a field nobody filled in.
                if kind < 2 {
                    leads[kind] = bounded(if kind == 0 { &body } else { &block.body });
                }
                continue;
            }
            if block.secret || hidden || value {
                self.secrets += 1;
                continue;
            }
            // A part of a longer one could lose the "never" at its start.
            if self.facts.len() == memory::MAX_CONTEXT_FACTS
                || self.secrets >= SECRETS
                || under_units + units(&body) > FACT
            {
                self.over += 1;
                continue;
            }
            let whole = format!("{under}{body}");
            let whole = whole.split_whitespace().collect::<Vec<_>>().join(" ");
            if secret(&whole, &SECRET_PAIR) {
                self.secrets += 1;
                continue;
            }
            if kind == 0 && self.opening.is_none() {
                self.opening = Some(whole.clone());
            }
            self.facts.push(whole);
        }
    }
}

struct Block {
    /// 0 for a paragraph, 1 for a numbered item, 2 for a bullet.
    kind: usize,
    body: String,
    secret: bool,
}

/// The headings a line is under: level, text and whether it looks like it holds a secret.
#[derive(Default)]
struct Heads(Vec<(usize, String, bool)>);

impl Heads {
    fn enter(&mut self, level: usize, text: &str, hidden: bool) {
        self.0.retain(|(above, ..)| *above < level);
        // However it is worded, a heading that names a secret takes its lines along.
        let hidden = hidden || secret(text, &SECRET_LINE) || SECRET_NAME.is_match(&words(text));
        let text = bounded(text.trim_end_matches([':', '#', ' ']));
        self.0.push((level, text, hidden));
    }

    /// What its lines are under. Without it, a line below "Never" would mean its opposite.
    fn text(&self) -> String {
        // A file's own title ("SOUL.md - Who You Are") says nothing about its lines.
        let heads = self.0.iter().filter(|(_, head, _)| !file_title(head));
        heads.map(|(_, head, _)| format!("{head}: ")).collect()
    }
}

/// A note as single-line facts: one for each paragraph and list item, with what it is under.
fn parse(text: &str) -> Parsed {
    let mut parsed = Parsed::default();
    // The current section's, which share its headings.
    let mut blocks: Vec<Block> = vec![];
    let mut heads = Heads::default();
    // Settings between two rules at the start, whose end is no underline.
    let mut front = text.lines().next().is_some_and(|line| line.trim() == "---");
    let (mut open, mut fenced, mut key) = (false, false, false);
    for (at, raw) in text.lines().enumerate() {
        let line = clean(raw).replace("**", "");
        let line = URL_QUERY.replace_all(&line, "${1}${2}?…");
        let trimmed = line.trim();
        if trimmed.contains("-----BEGIN ") {
            key = true;
            parsed.secrets += 1;
        }
        if key {
            key = !trimmed.contains("-----END ");
            continue;
        }
        if trimmed.starts_with("~~~")
            || trimmed
                .strip_prefix("```")
                .is_some_and(|rest| !rest.contains("```"))
        {
            fenced = !fenced;
            continue;
        }
        if !fenced && let Some(heading) = HEADING.captures(trimmed) {
            parsed.section(&heads, std::mem::take(&mut blocks));
            heads.enter(heading[1].len(), &heading[2], false);
            open = false;
            continue;
        }
        // A paragraph right above a line of = or - is a heading too.
        let level = match trimmed.trim_matches(|c| trimmed.starts_with(c) && "=-".contains(c)) {
            "" if trimmed.starts_with('=') => 1,
            "" if trimmed.starts_with('-') => 2,
            _ => 0,
        };
        if level > 0
            && open
            && !fenced
            && !front
            && let Some(block) = blocks.pop_if(|block| block.kind == 0)
        {
            parsed.section(&heads, std::mem::take(&mut blocks));
            heads.enter(level, &block.body, block.secret);
            open = false;
            continue;
        }
        front &= at == 0 || trimmed != "---";
        // Rules, and the sign Hermes puts between memories.
        if trimmed.is_empty() || trimmed == "§" || trimmed.chars().all(|c| "-*_=".contains(c)) {
            open &= fenced;
            continue;
        }
        let item = LIST_ITEM.captures(trimmed).filter(|_| !fenced);
        let hidden = secret(trimmed, &SECRET_LINE);
        match blocks.last_mut() {
            Some(block) if fenced || line.starts_with(' ') || (open && item.is_none()) => {
                block.secret |= hidden || label(&block.body);
                block.body.push(' ');
                block.body.push_str(trimmed);
            }
            _ => {
                let (kind, body) = item.map_or((0, trimmed.to_owned()), |item| {
                    let kind = if item.get(1).is_some() { 2 } else { 1 };
                    (kind, item[2].to_owned())
                });
                blocks.push(Block {
                    kind,
                    body,
                    secret: hidden,
                });
            }
        }
        open = true;
    }
    parsed.section(&heads, blocks);
    parsed
}

fn text(dir: &Dir, name: &str, limit: u64) -> io::Result<String> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let unusable = || io::Error::from(io::ErrorKind::InvalidData);
    if !dir.symlink_metadata(name)?.is_file() {
        return Err(unusable());
    }
    let file = dir.open_with(name, &options)?;
    if !file.metadata()?.is_file() {
        return Err(unusable());
    }
    let mut bytes = vec![];
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(unusable());
    }
    let text = String::from_utf8(bytes).map_err(|_| unusable())?;
    Ok(text.trim_start_matches('\u{feff}').to_owned())
}

fn rank(name: &str) -> Option<usize> {
    ["soul", "identity", "user", "memory", "agents", "claude"]
        .iter()
        .position(|known| {
            name.to_ascii_lowercase()
                .strip_suffix(".md")
                .is_some_and(|stem| stem == *known)
        })
}

/// Whether a heading only names the file it is in: "SOUL.md", or "SOUL.md - Who You Are".
fn file_title(heading: &str) -> bool {
    let (file, rest) = heading.split_once(' ').unwrap_or((heading, ""));
    rank(file).is_some() && (rest.is_empty() || rest.starts_with(['-', '\u{2013}', '\u{2014}']))
}

/// The order notes are taken in: 4 is the memory folder's, before how it worked in its app.
fn order(name: &str) -> usize {
    rank(name).map_or(7, |rank| if rank < 4 { rank } else { rank + 1 })
}

#[derive(Default)]
struct Left {
    memory: Vec<String>,
    private: Vec<String>,
    links: Vec<String>,
    unusable: Vec<String>,
    other: Vec<String>,
}

/// The notes in `dir` worth reading, as (order, name). `known` keeps to the files the apps define.
fn notes(dir: &Dir, known: bool, left: &mut Left) -> io::Result<Vec<(usize, String)>> {
    let mut found = vec![];
    for (at, entry) in dir.entries()?.enumerate() {
        if at == ENTRIES {
            left.other.push(format!("anything past {ENTRIES} entries"));
            break;
        }
        let entry = entry?;
        let kind = entry.file_type()?;
        let shown = clean(&entry.file_name().to_string_lossy());
        let name = entry.file_name().into_string().unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        // As shown: a hidden character in the name must not keep it from being recognized.
        let private = if kind.is_dir() {
            PRIVATE_FOLDER.is_match(&shown)
        } else {
            PRIVATE_NOTE.is_match(&shown)
        };
        if private || PRIVATE_FILE.is_match(&shown) {
            left.private.push(shown);
        } else if kind.is_symlink() {
            left.links.push(shown);
        } else if kind.is_dir() && ["memory", "memories"].contains(&lower.as_str()) {
            left.memory.push(name);
        } else if kind.is_file()
            && !name.starts_with('.')
            && (lower.ends_with(".md") || lower.ends_with(".txt"))
            // What OpenClaw runs on a timer and at first start.
            && !["heartbeat.md", "bootstrap.md"].contains(&lower.as_str())
            && (!known || rank(&name).is_some())
        {
            found.push((order(&name), name));
        } else {
            left.other.push(shown);
        }
    }
    Ok(found)
}

fn named(names: &mut [String]) -> String {
    names.sort();
    let shown = names.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(6) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Reads a bot's folder: one `find` returned, with its name, or one the user chose.
pub(super) fn read(folder: &Path, found: Option<&str>) -> io::Result<Files> {
    let id = clean(&folder.file_name().unwrap_or_default().to_string_lossy());
    if PRIVATE_FOLDER.is_match(&id) || PRIVATE_FILE.is_match(&id) {
        return Err(io::Error::other(
            "This folder may hold logins or chat history, so it is not read. Choose the bot's own folder.",
        ));
    }
    let dir = Dir::open_ambient_dir(folder, ambient_authority())?;
    let mut left = Left::default();
    let mut files: Vec<(usize, String)> = notes(&dir, found.is_some(), &mut left)?;
    for memory in std::mem::take(&mut left.memory) {
        match dir
            .open_dir_nofollow(&memory)
            .and_then(|inner| notes(&inner, false, &mut left))
        {
            Ok(inner) => files.extend(
                inner
                    .into_iter()
                    .map(|(order, name)| (order.min(4), format!("{memory}/{name}"))),
            ),
            Err(_) => left.unusable.push(clean(&memory)),
        }
    }
    left.other.append(&mut left.memory);
    files.sort_by(|(a, one), (b, two)| {
        // Daily notes are named by date: the newest first.
        a.cmp(b)
            .then_with(|| if *a == 4 { two.cmp(one) } else { one.cmp(two) })
    });
    let mut read = Files {
        name: String::new(),
        purpose: String::new(),
        purpose_from: None,
        notes: vec![],
        left: vec![],
    };
    let mut secrets = 0;
    let mut room = ALL_BYTES;
    if files.len() > FILES {
        left.other
            .push(format!("{} more notes", files.len() - FILES));
    }
    for (order, file) in files.into_iter().take(FILES) {
        let Ok(text) = text(&dir, &file, FILE_BYTES.min(room)) else {
            left.unusable.push(clean(&file));
            continue;
        };
        room -= text.len() as u64;
        // What browsers and curl write at the top of a cookie file, whatever its name.
        if text
            .lines()
            .take(5)
            .any(|line| line.contains("HTTP Cookie File"))
        {
            left.private.push(clean(&file));
            continue;
        }
        let mut parsed = parse(&text);
        secrets += parsed.secrets;
        if file.eq_ignore_ascii_case("IDENTITY.md") {
            read.name = given_name(&text).unwrap_or_default();
            // The new bot is told the name chosen for it.
            parsed.facts.retain(|fact| !fact.starts_with("Name:"));
        } else if read.purpose_from.is_none()
            && matches!(order, 0 | 5..)
            && !parsed.facts.is_empty()
            && let Some(opening) = &parsed.opening
        {
            // Every chat is told the purpose, and a part of it could lose its "only after".
            if units(opening) <= 200 {
                read.purpose.clone_from(opening);
            }
            read.purpose_from = Some(read.notes.len());
        }
        if !parsed.facts.is_empty() {
            read.notes.push(Note {
                file: clean(&file),
                take: true,
                facts: parsed.facts,
                over: parsed.over,
            });
        } else if parsed.over > 0 {
            left.unusable.push(clean(&file));
        }
    }
    if read.notes.is_empty() {
        return Err(io::Error::other(
            "No notes were found in this folder. Choose the folder that holds the bot's own files, such as SOUL.md or MEMORY.md.",
        ));
    }
    if read.name.is_empty() {
        let id = id
            .strip_suffix("export")
            .map_or(&*id, |id| id.trim_end_matches(['-', '_', ' ']));
        let name = found.map_or_else(|| name_from(id), str::to_owned);
        read.name = start(&name, 64);
    }
    if secrets > 0 {
        read.left.push(format!(
            "Passages that look like they hold a password or key: {secrets}"
        ));
    }
    for (why, names) in [
        (
            "May hold logins or chat history, not read",
            &mut left.private,
        ),
        ("Links, not followed", &mut left.links),
        (
            "Too large, not plain text or unreadable",
            &mut left.unusable,
        ),
        ("Not taken over", &mut left.other),
    ] {
        if !names.is_empty() {
            read.left.push(format!("{why}: {}", named(names)));
        }
    }
    Ok(read)
}

#[cfg(test)]
mod tests;
