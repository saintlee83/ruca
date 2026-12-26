//! The subagents of a Claude session, each in a file of its own beside the session's. They are
//! counted with the list, and read when the user looks at them.
use super::{super::Row, parse, text};
use crate::{
    controls::{self, RowFill},
    job::Job,
    terminal::{clean_title, open_regular},
    theme,
};
use eframe::egui::{self, Context, RichText, Ui, pos2};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

// shortcut: more than a session's newest 500 are not listed; page them when one has that many.
const MOST: usize = 500;
/// One that nothing says is done still runs if its file was written this recently, as in Orca.
const RECENT: Duration = Duration::from_secs(5 * 60);
/// While one of them runs and is shown, they are read again this often.
const EVERY: Duration = Duration::from_secs(30);
// shortcut: how a subagent ended is looked for in the end of its session's file only; one that
// ended before that shows no state. Read all of it when someone misses that.
const TAIL: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Working,
    Done,
    Failed,
    Stopped,
}

struct Subagent {
    path: PathBuf,
    title: String,
    /// Its agent type, such as `Explore`.
    kind: Option<String>,
    messages: u64,
    partial: bool,
    state: Option<State>,
    modified: SystemTime,
}

/// The subagents of a session as last read, and whether every file could be read.
struct Found {
    all: Vec<Subagent>,
    whole: bool,
}

/// What the list holds of the subagents of one session.
pub(crate) struct Family {
    job: Option<Job<Found>>,
    read: Option<Found>,
    at: Instant,
    /// What the list knew then: when the session's file was written, and their number.
    known: (u64, usize),
}

/// What a line asks for.
pub(crate) enum Ask {
    Read,
    Log(String, PathBuf),
}

/// The files of a session's subagents. No link is followed, as in the rest of the history.
fn files(log: &Path) -> io::Result<Vec<PathBuf>> {
    let session = log.with_extension("");
    let folder = session.join("subagents");
    for folder in [&session, &folder] {
        if !folder.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
    }
    let files = fs::read_dir(folder)?.flatten().filter(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with("agent-")
            && name.ends_with(".jsonl")
            && entry.file_type().is_ok_and(|kind| kind.is_file())
    });
    Ok(files.map(|entry| entry.path()).collect())
}

pub(super) fn count(log: &Path) -> usize {
    files(log).map_or(0, |files| files.len())
}

fn read(log: &Path, now: SystemTime) -> io::Result<Found> {
    let mut files: Vec<(SystemTime, PathBuf)> = files(log)?
        .into_iter()
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    files.truncate(MOST);
    // Without it only the time of a file tells whether its agent runs.
    let ends = ends(log).unwrap_or_default();
    let mut whole = true;
    let mut all = vec![];
    for (modified, path) in files {
        let Ok((first, messages, partial)) = parse::subagent(&path) else {
            whole = false;
            continue;
        };
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let id = name.strip_prefix("agent-").unwrap_or(&name).to_owned();
        let meta = meta(&path).unwrap_or_default();
        let field = |key: &str| text(&meta[key]).and_then(clean_title);
        let recent = now.duration_since(modified).unwrap_or_default() <= RECENT;
        all.push(Subagent {
            title: field("description").or(first).unwrap_or_else(|| id.clone()),
            kind: field("agentType"),
            messages,
            partial,
            state: ends.get(&id).copied().or(recent.then_some(State::Working)),
            modified,
            path,
        });
    }
    all.sort_by_key(|agent| std::cmp::Reverse(agent.modified));
    Ok(Found { all, whole })
}

/// What Claude was told to do, and which kind of agent it is.
fn meta(path: &Path) -> io::Result<Value> {
    let (file, _) = open_regular(&path.with_extension("meta.json"))?;
    let mut bytes = vec![];
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// How the session's subagents ended, as its own file says; the last word counts.
fn ends(log: &Path) -> io::Result<HashMap<String, State>> {
    let (mut file, meta) = open_regular(log)?;
    file.seek(SeekFrom::Start(meta.len().saturating_sub(TAIL)))?;
    let mut bytes = vec![];
    file.take(TAIL).read_to_end(&mut bytes)?;
    let body = String::from_utf8_lossy(&bytes);
    let mut ends = HashMap::new();
    for line in body.lines() {
        // Most lines hold long output of other tools.
        let notified = line.contains(NOTIFICATION);
        let result = line.contains("\"toolUseResult\"") && line.contains("\"agentId\"");
        if !(notified || result) {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let told = notified.then(|| notification(&record)).flatten();
        let result = &record["toolUseResult"];
        let word = told.or_else(|| {
            Some((
                text(&result["agentId"])?.to_owned(),
                text(&result["status"])?.to_owned(),
            ))
        });
        let Some((id, word)) = word else { continue };
        let state = match word.as_str() {
            "completed" => State::Done,
            "failed" => State::Failed,
            "killed" | "stopped" => State::Stopped,
            // Sent to work again, or to the background.
            _ => {
                ends.remove(&id);
                continue;
            }
        };
        ends.insert(id, state);
    }
    Ok(ends)
}

const NOTIFICATION: &str = "<task-notification>";

/// The subagent and its state in the message that tells Claude of the end of one in the
/// background. Such words in the middle of another text say nothing.
fn notification(record: &Value) -> Option<(String, String)> {
    let content = &record["message"]["content"];
    let said = text(&record["content"])
        .or_else(|| text(content))
        .or_else(|| text(&content[0]["text"]))?;
    // What it did follows, and can hold such words too.
    let said = said.strip_prefix(NOTIFICATION)?;
    let said = said.split("<summary>").next()?;
    let tag = |name: &str| {
        let (_, rest) = said.split_once(&format!("<{name}>"))?;
        let (word, _) = rest.split_once('<')?;
        Some(word.trim().to_owned())
    };
    Some((tag("task-id")?, tag("status")?))
}

impl Family {
    /// Starts to read them, and keeps showing what was read before.
    pub(crate) fn load(ctx: &Context, row: &Row, old: Option<Self>) -> Option<Self> {
        let log = row.log.clone()?;
        Some(Self {
            job: Some(Job::start(ctx, move || read(&log, SystemTime::now()))),
            read: old.and_then(|old| old.read),
            at: Instant::now(),
            known: (row.modified_ms, row.subagents),
        })
    }

    pub(crate) fn poll(&mut self) {
        if let Some(read) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            self.read = Some(read.unwrap_or(Found {
                all: vec![],
                whole: false,
            }));
        }
    }

    fn is_old(&self, row: &Row) -> bool {
        let mut all = self.read.iter().flat_map(|read| &read.all);
        self.job.is_none()
            && (self.known != (row.modified_ms, row.subagents)
                || (self.at.elapsed() >= EVERY
                    && all.any(|agent| agent.state == Some(State::Working))))
    }
}

/// Orca's Subagents section, under the row of their session.
pub(crate) fn section(ui: &mut Ui, row: &Row, family: Option<&Family>) -> Option<Ask> {
    if row.subagents == 0 {
        return None;
    }
    let p = theme::palette(ui.ctx());
    let plural = if row.subagents == 1 { "" } else { "s" };
    let heading = format!("{} subagent{plural}", row.subagents);
    let mut ask = None;
    egui::CollapsingHeader::new(RichText::new(heading).size(11.5).color(p.muted_foreground))
        .id_salt("subagents")
        .show(ui, |ui| {
            if family.is_none_or(|family| family.is_old(row)) {
                ask = Some(Ask::Read);
            }
            let Some(read) = family.and_then(|family| family.read.as_ref()) else {
                ui.weak("Loading subagents…");
                return;
            };
            if !read.whole {
                ui.horizontal(|ui| {
                    ui.weak("Could not load all subagents.");
                    if ui.small_button("Retry").clicked() {
                        ask = Some(Ask::Read);
                    }
                });
            } else if read.all.is_empty() {
                ui.weak("No subagents found.");
            }
            for agent in &read.all {
                if ui.push_id(&agent.path, |ui| line(ui, agent)).inner {
                    ask = Some(Ask::Log(agent.title.clone(), agent.path.clone()));
                }
            }
        });
    ask
}

/// One subagent; says whether it was clicked, which opens its log.
fn line(ui: &mut Ui, agent: &Subagent) -> bool {
    let p = theme::palette(ui.ctx());
    let fill = RowFill {
        hover: p.hover(p.sidebar),
        current: p.sidebar_accent,
    };
    let (rect, response) = controls::row(ui, 24.0, false, true, fill, &agent.title);
    let (word, ink) = match agent.state {
        Some(State::Working) => (Some("Working"), p.link),
        Some(State::Done) => (Some("Done"), p.status_success),
        Some(State::Failed) => (Some("Failed"), p.destructive),
        Some(State::Stopped) => (Some("Stopped"), p.status_warning),
        None => (None, p.muted_foreground),
    };
    let more = if agent.partial { "+" } else { "" };
    let messages = format!("{}{more} msgs", agent.messages);
    let details = [agent.kind.as_deref(), word, Some(&messages)];
    let details: Vec<&str> = details.into_iter().flatten().collect();
    let details = details.join(" · ");
    let ctx = ui.ctx();
    ctx.accesskit_node_builder(response.id, |node| node.set_description(details.clone()));
    let middle = rect.center().y;
    if word.is_some() {
        let dot = pos2(rect.left() + 8.0, middle);
        ui.painter().circle_filled(dot, 3.0, ink);
    }
    let count = ui.painter().text(
        pos2(rect.right() - 6.0, middle),
        egui::Align2::RIGHT_CENTER,
        &messages,
        theme::mono(10.5),
        p.muted_foreground,
    );
    controls::text(
        ui,
        pos2(rect.left() + 18.0, middle),
        (count.left() - rect.left() - 24.0).max(1.0),
        &agent.title,
        theme::sans(12.0),
        p.foreground,
    );
    let response = response.on_hover_ui(|ui| {
        ui.set_max_width(320.0);
        ui.label(RichText::new(&agent.title).strong());
        ui.label(RichText::new(&details).size(12.0).weak());
        ui.label(RichText::new("Click to open its log.").size(12.0));
    });
    response.clicked()
}

#[cfg(test)]
mod tests;
