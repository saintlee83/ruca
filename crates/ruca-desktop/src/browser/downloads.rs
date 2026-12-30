//! Files a web page saves to the Downloads folder, and the list that says so. wry reports that a
//! download starts and ends, but neither its progress nor a way to stop it, so the list offers
//! neither.
use super::{Url, egui};
use crate::{
    controls,
    icons::{self, Icon},
    theme, toast,
};
use egui::{Align, Layout, RichText};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fs,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
};

/// What one page may do before the user has to step in, and how many ended rows its tab keeps.
const AT_ONCE: usize = 8;
const PER_PAGE: usize = 100;
const KEPT: usize = 20;
/// Bytes in a name, which leaves room for a number and for the engine's own suffix.
const NAME: usize = 200;

/// What a page's download handlers report. A page in a window of its own is in another process,
/// which writes these as lines of JSON.
#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Event {
    Started {
        id: usize,
        origin: String,
        path: PathBuf,
    },
    Ended {
        id: usize,
        saved: bool,
    },
    Refused {
        name: String,
        why: String,
    },
}

/// The name a page asked for, made one plain, visible file name on every platform.
fn clean_name(asked: &str) -> String {
    let base = asked.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut name: String = base
        .chars()
        // Direction marks can make a program's name read as a document's.
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
        })
        .map(|c| if r#"<>:"|?*"#.contains(c) { '_' } else { c })
        .collect();
    let edge = |c: char| c == '.' || c.is_whitespace();
    name = name.trim_matches(edge).to_owned();
    if name.len() > NAME {
        // A name's end is only an extension while it is short.
        let (stem, ext) = split(&name);
        let ext = if ext.len() <= 20 { ext } else { "" };
        let mut end = NAME - ext.len();
        while !stem.is_char_boundary(end) {
            end -= 1;
        }
        name = format!("{}{ext}", stem[..end].trim_end_matches(edge));
    }
    let device = name.split('.').next().unwrap_or_default().trim_end();
    let device = device.to_uppercase();
    let numbered = |port: &str| {
        device.strip_prefix(port).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    };
    if name.is_empty() {
        "download".to_owned()
    } else if matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT")
    {
        format!("_{name}")
    } else {
        name
    }
}

fn split(name: &str) -> (&str, &str) {
    name.split_at(name.rfind('.').filter(|at| *at > 0).unwrap_or(name.len()))
}

/// A path in `folder` for the clean `name` that no file has and no running download has `taken`.
fn free(folder: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> io::Result<PathBuf> {
    let (stem, ext) = split(name);
    for n in 0..1000 {
        let path = folder.join(match n {
            0 => name.to_owned(),
            _ => format!("{stem} ({n}){ext}"),
        });
        if taken(&path) {
            continue;
        }
        if cfg!(windows) {
            // WebView2 replaces a file already at the path once the download is done, where the
            // other engines refuse to. An empty file holds the name until then.
            match fs::File::create_new(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                made => return made.map(|_| path),
            }
        }
        match fs::symlink_metadata(&path) {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many files there have this name"))
}

struct Running {
    id: usize,
    url: String,
    path: PathBuf,
}

/// One page's downloads, as its handlers see them.
struct Saver<T> {
    folder: Option<PathBuf>,
    tell: T,
    started: usize,
    running: Vec<Running>,
    /// Refused while the same address was already downloading. The engine reports each of these
    /// as failed too, by the address alone.
    refused: Vec<String>,
}

impl<T: Fn(Event) -> bool> Saver<T> {
    fn place(&self, url: &str, name: &str) -> Result<PathBuf, String> {
        // The end of a download is told by its address, so one address runs once at a time.
        if self.running.iter().any(|r| r.url == url) {
            return Err("This file is already downloading.".into());
        }
        if self.running.len() >= AT_ONCE {
            return Err(
                "Too many files are downloading. Wait for one to finish, then try again.".into(),
            );
        }
        if self.started >= PER_PAGE {
            return Err(format!(
                "This page has saved {PER_PAGE} files. Close it and open it again to save more."
            ));
        }
        let folder = self
            .folder
            .as_deref()
            .ok_or("Ruca could not find your Downloads folder.")?;
        fs::create_dir_all(folder)
            .and_then(|()| {
                free(folder, name, |path| {
                    self.running.iter().any(|r| r.path == path)
                })
            })
            .map_err(|e| format!("Ruca could not save to your Downloads folder: {e}."))
    }

    fn start(&mut self, url: String, path: &mut PathBuf) -> bool {
        let name = clean_name(&name_of(path));
        let to = match self.place(&url, &name) {
            Ok(to) => to,
            Err(why) => {
                if self.running.iter().any(|r| r.url == url) {
                    self.refused.push(url);
                }
                (self.tell)(Event::Refused { name, why });
                return false;
            }
        };
        let origin = match Url::parse(&url).map(|url| url.origin()) {
            Ok(origin) if origin.is_tuple() => origin.ascii_serialization(),
            _ => "this page".to_owned(),
        };
        let id = self.started;
        let event = Event::Started {
            id,
            origin,
            path: to.clone(),
        };
        // Nothing is saved that no list can show.
        if !(self.tell)(event) {
            forget(&to);
            return false;
        }
        self.started += 1;
        path.clone_from(&to);
        self.running.push(Running { id, url, path: to });
        true
    }

    fn end(&mut self, url: &str, saved: bool) {
        if !saved && let Some(at) = self.refused.iter().position(|refused| refused == url) {
            self.refused.swap_remove(at);
            return;
        }
        if let Some(at) = self.running.iter().position(|r| r.url == url) {
            let Running { id, path, .. } = self.running.swap_remove(at);
            if !saved {
                forget(&path);
            }
            (self.tell)(Event::Ended { id, saved });
        }
    }
}

/// Takes away the empty file that held a name on Windows.
fn forget(path: &Path) {
    if cfg!(windows) && fs::metadata(path).is_ok_and(|file| file.len() == 0) {
        let _ = fs::remove_file(path);
    }
}

/// wry's two download handlers for a page, saving to `folder` and reporting to `tell`, which
/// says whether anyone still listens. A `local` page saves nothing. A clone shares the page's
/// limits and names.
#[allow(clippy::type_complexity)]
pub(super) fn handlers(
    local: bool,
    folder: Option<PathBuf>,
    tell: impl Fn(Event) -> bool + 'static,
) -> (
    impl FnMut(String, &mut PathBuf) -> bool + Clone + 'static,
    impl Fn(String, Option<PathBuf>, bool) + Clone + 'static,
) {
    let starts = Rc::new(RefCell::new(Saver {
        folder,
        tell,
        started: 0,
        running: Vec::new(),
        refused: Vec::new(),
    }));
    let ends = starts.clone();
    (
        move |url, path: &mut PathBuf| !local && starts.borrow_mut().start(url, path),
        move |url: String, _, saved| ends.borrow_mut().end(&url, saved),
    )
}

/// Reports to the app from a page in a window of its own. A download starts only once the app
/// has answered that a list shows it.
pub(super) fn ask(event: &Event, mut app: impl Write, mut answers: impl Read) -> bool {
    let sent = serde_json::to_writer(&mut app, event).is_ok() && writeln!(app).is_ok();
    sent && (!matches!(event, Event::Started { .. }) || answers.read_exact(&mut [0]).is_ok())
}

/// Passes on what such a window reports. It returns, and with that closes `answer`, when the
/// tab's list is gone, which refuses the download that asked.
pub(super) fn relay(
    window: impl BufRead,
    mut answer: impl Write,
    list: Sender<Event>,
    listed: impl Fn(&Event),
    other: impl Fn(&[u8]),
) {
    for line in window.split(b'\n').map_while(Result::ok) {
        let Ok(event) = serde_json::from_slice::<Event>(&line) else {
            other(&line);
            continue;
        };
        if list.send(event.clone()).is_err() {
            break;
        }
        listed(&event);
        if matches!(event, Event::Started { .. }) && answer.write_all(b"\n").is_err() {
            break;
        }
    }
}

/// Says that a download started where its row may be out of sight.
pub(super) fn notice(ctx: &egui::Context, event: &Event) {
    if let Event::Started { origin, path, .. } = event {
        toast::card(
            ctx,
            "browser-download",
            format!("Downloading {}", name_of(path)),
            format!("From {origin}"),
            None,
            toast::Card::default(),
            toast::STAYS,
        );
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

enum State {
    Running { from: String },
    Saved,
    Failed(String),
}

struct Row {
    /// The page it came from, and its number there.
    key: (usize, usize),
    name: String,
    path: PathBuf,
    state: State,
}

impl Row {
    fn running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }
}

/// The downloads of a browser tab, newest first. Kept in memory only, as its pages are private.
#[derive(Default)]
pub(super) struct List {
    pages: usize,
    sources: Vec<(usize, Receiver<Event>)>,
    rows: Vec<Row>,
}

impl List {
    /// Where a new page of the tab reports. The page is taken as gone once this is dropped.
    pub fn source(&mut self) -> Sender<Event> {
        let (send, receive) = mpsc::channel();
        self.pages += 1;
        self.sources.push((self.pages, receive));
        send
    }

    #[cfg(target_os = "macos")]
    pub fn running(&self) -> bool {
        self.rows.iter().any(Row::running)
    }

    /// Takes in what the pages reported, each new download first passing `started`.
    pub fn poll(&mut self, started: impl Fn(&Event)) {
        let rows = &mut self.rows;
        self.sources.retain(|(page, events)| {
            loop {
                match events.try_recv() {
                    Ok(event) => {
                        started(&event);
                        take(rows, *page, event);
                    }
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => break,
                }
            }
            for row in rows.iter_mut().filter(|r| r.key.0 == *page && r.running()) {
                row.state = State::Failed(
                    "The page closed during this download. Check your Downloads folder for the file."
                        .into(),
                );
            }
            false
        });
        let mut ended = 0;
        self.rows.retain(|row| {
            ended += usize::from(!row.running());
            row.running() || ended <= KEPT
        });
    }

    /// Orca's download list, under the address bar.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        if self.rows.is_empty() {
            return;
        }
        let p = theme::palette(ui.ctx());
        let mut dismissed = None;
        egui::ScrollArea::vertical()
            .id_salt("browser-downloads")
            .max_height(144.0)
            .show(ui, |ui| {
                for row in &self.rows {
                    let (icon, tint, ink, fill) = match row.state {
                        State::Saved => (
                            Icon::CircleCheck,
                            p.status_success,
                            p.status_success,
                            theme::mix(p.status_success, 0.1, p.background),
                        ),
                        State::Running { .. } => (
                            Icon::Download,
                            p.muted_foreground,
                            p.muted_foreground,
                            p.background,
                        ),
                        State::Failed(_) => (
                            Icon::OctagonX,
                            p.muted_foreground,
                            p.muted_foreground,
                            p.background,
                        ),
                    };
                    let status = match &row.state {
                        State::Running { from } => format!("Downloading from {from}"),
                        State::Saved => "Downloaded".to_owned(),
                        State::Failed(why) => why.clone(),
                    };
                    egui::Frame::new()
                        .fill(fill)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.push_id(row.key, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(icons::widget(icon, 14.0, tint));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if !row.running()
                                            && controls::small_icon_button(
                                                ui,
                                                Icon::Close,
                                                "Dismiss",
                                            )
                                            .clicked()
                                        {
                                            dismissed = Some(row.key);
                                        }
                                        if matches!(row.state, State::Saved) {
                                            if controls::ghost_button(ui, true, "Show")
                                                .on_hover_text(crate::sidebar::REVEAL)
                                                .clicked()
                                            {
                                                present(ui, &row.path, |path| {
                                                    crate::sidebar::reveal(ui.ctx(), path)
                                                });
                                            }
                                            if ui.button("Open").clicked() {
                                                present(ui, &row.path, |path| {
                                                    crate::open_with_default_app(ui.ctx(), path)
                                                });
                                            }
                                        }
                                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            let name = RichText::new(&row.name).size(12.0);
                                            ui.add(
                                                egui::Label::new(name.color(p.foreground))
                                                    .truncate(),
                                            );
                                            let status = RichText::new(status).size(12.0);
                                            ui.add(egui::Label::new(status.color(ink)).truncate());
                                        });
                                    });
                                });
                            });
                        });
                }
            });
        controls::hairline_below(ui, ui.min_rect());
        if let Some(key) = dismissed {
            self.rows.retain(|row| row.key != key);
        }
    }
}

fn take(rows: &mut Vec<Row>, page: usize, event: Event) {
    match event {
        Event::Started { id, origin, path } => rows.insert(
            0,
            Row {
                key: (page, id),
                name: name_of(&path),
                path,
                state: State::Running { from: origin },
            },
        ),
        Event::Ended { id, saved } => {
            if let Some(row) = rows.iter_mut().find(|row| row.key == (page, id)) {
                row.state = if saved {
                    State::Saved
                } else {
                    State::Failed(
                        "Download failed. An incomplete file may be left in your Downloads folder."
                            .into(),
                    )
                };
            }
        }
        Event::Refused { name, why } => {
            // A page that keeps asking gets one row, not the whole list.
            rows.retain(|row| !matches!(&row.state, State::Failed(old) if *old == why));
            // Pages count from one, so the refusals have zero to themselves.
            let last = rows
                .iter()
                .filter(|row| row.key.0 == 0)
                .map(|row| row.key.1);
            let id = last.max().map_or(0, |id| id + 1);
            rows.insert(
                0,
                Row {
                    key: (0, id),
                    name,
                    path: PathBuf::new(),
                    state: State::Failed(why),
                },
            );
        }
    }
}

/// Hands a saved file to the system on the user's click, if it is still where it was saved.
fn present(ui: &egui::Ui, path: &Path, act: impl Fn(&Path)) {
    let (folder, at) = (path.parent().unwrap_or(path), path.to_owned());
    match ruca_workspace::reach::within(folder, move || at.is_file()) {
        Ok(true) => act(path),
        Ok(false) => toast::info(
            ui.ctx(),
            "Could not find the downloaded file. It may have been moved or deleted.",
        ),
        Err(e) => toast::info(ui.ctx(), e.to_string()),
    }
}

#[cfg(test)]
mod tests;
