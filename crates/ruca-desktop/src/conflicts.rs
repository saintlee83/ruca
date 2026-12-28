//! Orca's Conflict Review tab: the files a merge, rebase or cherry-pick left conflicted, each
//! conflict with its two sides, settled one at a time.

use crate::controls;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
mod navigation;
pub(crate) use navigation::editor_navigation;

use crate::{Desktop, document::Document, job::Job, tabs::Tab};
use cap_std::{fs::Dir, time::SystemTime};
use ruca_workspace::Store;
use ruca_workspace::index::conflict::{
    Resolution, Unmerged, marker_size,
    markers::{self, WIDTH, bare, bracket, marker},
    resolve, unmerged,
};
use ruca_workspace::index::paused::{Side, Sides, sides, stashed};

/// One conflict of a file: the lines it spans, and its current and incoming sides with the names
/// that Git gave them.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub start: usize,
    pub end: usize,
    pub current: String,
    pub incoming: String,
    pub names: [String; 2],
}

/// A file's text as its conflict markers split it.
pub struct Split<'a> {
    pub found: Vec<Region>,
    /// The markers of `found`, except the separators.
    markers: Vec<&'a str>,
    /// Lines outside of them that have the form of a marker.
    strays: Vec<&'a str>,
    /// A marker is missing, or more lines than one could be the same marker.
    unclear: bool,
}

/// The name after a marker, which Git gives the side.
fn name(line: &str, width: usize) -> String {
    line[width..].trim().to_owned()
}

/// Splits a text by the conflict markers in it, which are at least `width` wide.
pub fn split(text: &str, width: usize) -> Split<'_> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut split = Split {
        found: vec![],
        markers: vec![],
        strays: vec![],
        unclear: false,
    };
    let mut at = 0;
    while at < lines.len() {
        // Git uses wider markers when file contents can contain shorter
        // marker-like lines. Only a marker of this block's width is syntax.
        let block = marker(lines[at].as_bytes(), b'<');
        if block < width {
            if bracket(lines[at].as_bytes(), width.min(WIDTH)) {
                split.strays.push(lines[at]);
            }
            at += 1;
            continue;
        }
        let start = at;
        let mut markers = vec![lines[start]];
        let (mut current, mut incoming, mut side) = (String::new(), String::new(), 0);
        let mut unclear = false;
        at += 1;
        let is = |line: &str, byte| marker(line.as_bytes(), byte) == block;
        while at < lines.len() && !is(lines[at], b'>') && !is(lines[at], b'<') {
            let line = lines[at];
            at += 1;
            if is(line, b'|') && side != 1 {
                unclear |= side == 2;
                side = 2;
                markers.push(line);
            } else if is(line, b'=') && line.trim_end_matches(['\r', '\n']).len() == block {
                // A side can have such a line too, as below a heading.
                unclear |= side == 1;
                side = 1;
            } else if side == 0 {
                current.push_str(line);
            } else if side == 1 {
                incoming.push_str(line);
            }
        }
        split.unclear |= unclear;
        if at < lines.len() && side == 1 && is(lines[at], b'>') {
            markers.push(lines[at]);
            let names = [lines[start], lines[at]].map(|line| name(line, block));
            split.markers.append(&mut markers);
            split.found.push(Region {
                start,
                end: at,
                current,
                incoming,
                names,
            });
            at += 1;
        } else {
            split.unclear = true;
            // Another conflict can begin where this one was not ended.
            at += usize::from(at < lines.len() && is(lines[at], b'>'));
        }
    }
    split
}

/// What a conflict is settled with.
#[derive(Clone, Copy)]
pub enum Take {
    Current,
    Incoming,
    Both,
}

/// The text with one conflict settled.
pub fn settle(text: &str, region: &Region, take: Take) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let kept = match take {
        Take::Current => region.current.clone(),
        Take::Incoming => region.incoming.clone(),
        Take::Both => format!("{}{}", region.current, region.incoming),
    };
    let mut out: String = lines[..region.start].concat();
    out.push_str(&kept);
    out.push_str(&lines[region.end + 1..].concat());
    out
}

/// The conflicted file on the page, as it was when it was read.
#[derive(Clone, PartialEq)]
struct Shown {
    path: String,
    /// None once Git no longer has it as unmerged.
    conflict: Option<Unmerged>,
    /// Its text and the conflicts that can be settled, or why there are none to show.
    text: Result<(String, Vec<Region>), String>,
    /// Conflict markers are or may be left in it.
    marked: bool,
    /// What its sides are, as far as Git tells.
    sides: Option<Sides>,
    /// Its length and when it was written, for the bytes that are not shown.
    stamp: Option<(u64, Option<SystemTime>)>,
    /// The worktree has it, and as a regular file, which the editor can open.
    present: bool,
    regular: bool,
}

impl Shown {
    fn read(worktree: &Path, path: &str, conflict: Option<&Unmerged>) -> io::Result<Self> {
        let mut shown = Self {
            path: path.to_owned(),
            conflict: conflict.cloned(),
            text: Err(String::new()),
            marked: false,
            sides: None,
            stamp: None,
            present: false,
            regular: false,
        };
        if !ruca_workspace::comparison::file::valid_path(path) {
            shown.text = Err(
                "Ruca cannot open a file of this name. Settle it with Git in a terminal.".into(),
            );
            return Ok(shown);
        }
        if conflict.is_some_and(|conflict| conflict.submodule) {
            shown.text = Err("This conflict is about a submodule, which Ruca cannot settle. In a terminal, check out the commit to keep inside it, then run git add for it, or remove it with git rm.".into());
            return Ok(shown);
        }
        if conflict.is_some() {
            // Without them the sides still have the names in the markers.
            shown.sides = sides(worktree).unwrap_or_default();
        }
        let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
        let meta = match root.symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) => {
                use io::ErrorKind::{NotADirectory, NotFound};
                shown.text = Err(if !matches!(error.kind(), NotFound | NotADirectory) {
                    (shown.present, shown.marked) = (true, true);
                    error.to_string()
                } else if conflict.is_none() {
                    "This file was deleted.".into()
                } else if shown.choices().next().is_some() {
                    "This file is not in the workspace.".into()
                } else {
                    "This file is not in the workspace. To settle the conflict, put it back, or remove it with git rm in a terminal.".into()
                });
                return Ok(shown);
            }
        };
        shown.stamp = Some((meta.len(), meta.modified().ok()));
        shown.regular = meta.is_file();
        shown.present = shown.regular || meta.is_symlink();
        // The same rule holds for the + in Source Control. What cannot be read may have them.
        shown.marked = conflict.is_some_and(|conflict| {
            !markers::left(worktree, path, conflict).is_ok_and(|left| left.is_none())
        });
        // Use the editor's regular-file, encoding and disk identity checks.
        shown.text = match Document::open(&root, path.into()) {
            Ok(document) => {
                let mut found = vec![];
                if let Some(conflict) = conflict {
                    let split = split(&document.text, marker_size(worktree, path)?);
                    let lines = split.markers.iter().chain(&split.strays);
                    let lines = lines.map(|line| bare(line.as_bytes())).collect();
                    let own = conflict.own(worktree, &lines)?;
                    let own = |line: &&str| own.contains_key(bare(line.as_bytes()));
                    // A side's own line is no marker, and any other line like one may be.
                    let sure = !split.unclear
                        && !split.markers.iter().any(own)
                        && split.strays.iter().all(own);
                    // A stash can come back while something else is in progress.
                    let stash = |region: &Region| region.names[1] == "Stashed changes";
                    if split.found.iter().any(stash) {
                        shown.sides = stashed(worktree).ok();
                    }
                    if sure {
                        found = split.found;
                    }
                }
                Ok((document.text.into(), found))
            }
            Err(_) if meta.is_symlink() => {
                Err("This is a link, which has no text to compare.".into())
            }
            Err(_) if meta.is_dir() => Err("A folder is now where this file was.".into()),
            Err(error) => Err(error.to_string()),
        };
        Ok(shown)
    }

    /// How the conflict can be settled with the file as it stands.
    fn choices(&self) -> impl Iterator<Item = (&'static str, Resolution)> {
        let conflict = self.conflict.as_ref().filter(|conflict| {
            !conflict.submodule && ruca_workspace::comparison::file::valid_path(&self.path)
        });
        let (code, present, marked) = (conflict.map(|c| c.code), self.present, self.marked);
        [
            ("Mark resolved", Resolution::MarkResolved),
            ("Keep file", Resolution::KeepFile),
            ("Keep deleted", Resolution::KeepDeletion),
        ]
        .into_iter()
        .filter(move |(_, choice)| {
            code.is_some_and(|code| choice.allowed_for(code, present))
                && (!marked || *choice == Resolution::KeepDeletion)
        })
    }

    /// What there is to decide about a file without conflicts in its text.
    fn hint(&self) -> String {
        let of = |which: &str, incoming| match self.side(incoming) {
            Some(side) => format!("the {which} side ({})", side.name),
            None => format!("the {which} side"),
        };
        let (current, incoming) = (of("current", false), of("incoming", true));
        let conflict = self
            .conflict
            .as_ref()
            .filter(|conflict| !conflict.submodule);
        match conflict.map(|conflict| conflict.code) {
            Some("DU") => {
                return format!(
                    "Deleted by {current}, and changed by {incoming}. Decide whether to restore it."
                );
            }
            Some("UD") => {
                return format!(
                    "Deleted by {incoming}, and changed by {current}. Decide whether to keep it."
                );
            }
            Some("DD") => "Both sides deleted or renamed this file.",
            Some("AU" | "UA") => {
                "Only one side has a file of this name, often after a rename. Review whether to keep it."
            }
            Some("UU" | "AA") if self.text.is_err() && self.present && !self.marked => {
                "Git could not combine the two sides. Marking this resolved keeps the file as it is now in the workspace."
            }
            None if self.text.is_ok() => "Git no longer has this file in conflict.",
            _ if self.text.is_ok() && !self.marked => "No conflict markers are left in this file.",
            _ => "",
        }
        .to_owned()
    }

    fn side(&self, incoming: bool) -> Option<&Side> {
        let sides = self.sides.as_ref()?;
        Some([&sides.current, &sides.incoming][usize::from(incoming)])
    }

    /// `text` with what a side is, or with `git`'s own name for it.
    fn named(&self, text: &str, incoming: bool, git: &str) -> String {
        let name = self.side(incoming).map_or(git, |side| &side.name);
        if name.is_empty() {
            return text.to_owned();
        }
        let mut short: String = name.chars().take(48).collect();
        if short.len() < name.len() {
            short.push('…');
        }
        format!("{text}: {short}")
    }
}

/// What one look at the worktree found.
struct Look {
    now: BTreeMap<String, Unmerged>,
    shown: Option<Shown>,
}

impl Look {
    fn take(worktree: &Path, selected: Option<String>) -> io::Result<Self> {
        let now = unmerged(worktree)?;
        let path = selected.or_else(|| now.keys().next().cloned());
        let shown = path.map(|path| Shown::read(worktree, &path, now.get(&path)));
        Ok(Self {
            shown: shown.transpose()?,
            now,
        })
    }
}

/// What a press asks to be done with the file on the page.
enum Act {
    Settle(Region, Take),
    Resolve(Resolution),
}

impl Act {
    /// Does it if the worktree still has what was on the page.
    fn run(self, store: &Store, worktree: &Path, shown: &Shown) -> io::Result<()> {
        let changed = || {
            io::Error::other(
                "The file or its conflict changed since it was shown. Nothing was done. Look at it again.",
            )
        };
        let now = unmerged(worktree)?;
        if Shown::read(worktree, &shown.path, now.get(&shown.path))? != *shown {
            return Err(changed());
        }
        match (self, &shown.text) {
            (Self::Resolve(choice), _) => resolve(store, worktree, Path::new(&shown.path), choice),
            (Self::Settle(region, take), Ok((text, _))) => {
                let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
                let mut document = Document::open(&root, PathBuf::from(&shown.path))?;
                if document.text != *text {
                    return Err(changed());
                }
                document.text = settle(text, &region, take).into();
                document.save(&root)
            }
            (Self::Settle(..), Err(_)) => Err(changed()),
        }
    }
}

/// What the tab asks the window for.
pub enum Ask {
    Open(PathBuf),
    /// The worktree or its index changed.
    Changed,
}

/// How an act went, then the look taken after it. A read alone has no act.
type Read = (Option<io::Result<()>>, io::Result<Look>);

/// The review of one worktree: every file found conflicted since it was opened, and which
/// one is on the page.
pub struct ConflictReview {
    worktree: PathBuf,
    /// The two letters Git gave each file last, and whether it is still conflicted.
    files: BTreeMap<String, (&'static str, bool)>,
    /// None until the worktree was read once.
    read_at: Option<String>,
    shown: Option<Shown>,
    selected: Option<String>,
    /// Why the last act failed, and why the worktree could not be read.
    failed: Option<String>,
    unread: Option<String>,
    job: Option<Job<Read>>,
    /// The job changes the worktree, so nothing takes its place.
    acting: bool,
    /// The worktree changed since the job began, so it is read again after it.
    outdated: bool,
    /// The frame this was last drawn in, and the state of the worktree it was drawn for.
    drawn: Option<(u64, u64)>,
}

impl ConflictReview {
    pub fn open(worktree: &Path) -> Self {
        Self {
            worktree: worktree.to_owned(),
            files: BTreeMap::new(),
            read_at: None,
            shown: None,
            selected: None,
            failed: None,
            unread: None,
            job: None,
            acting: false,
            outdated: false,
            drawn: None,
        }
    }

    /// Lets what it is settling end when the window closes: cut short, it could leave the index
    /// locked or a file set aside.
    fn finish(&self) {
        if let Some(job) = self.job.as_ref().filter(|_| self.acting) {
            job.settle(Duration::from_secs(10));
        }
    }

    /// Reads the worktree again. A read still under way is of an older state: it is dropped.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.outdated = self.acting;
        if !self.acting {
            let (worktree, selected) = (self.worktree.clone(), self.selected.clone());
            self.job = Some(Job::on(ctx, &self.worktree, move || {
                Ok((None, Look::take(&worktree, selected)))
            }));
        }
    }

    fn act(&mut self, ctx: &egui::Context, store: &Store, act: Act) {
        let Some(shown) = self.shown.clone().filter(|_| !self.acting) else {
            return;
        };
        self.acting = true;
        self.failed = None;
        let (store, worktree, selected) =
            (store.clone(), self.worktree.clone(), self.selected.clone());
        self.job = Some(Job::start(ctx, move || {
            let done = act.run(&store, &worktree, &shown);
            Ok((Some(done), Look::take(&worktree, selected)))
        }));
    }

    /// Takes in what the job found. Tells whether it changed the worktree.
    fn poll(&mut self, ctx: &egui::Context) -> bool {
        let Some(result) = self.job.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.job = None;
        self.acting = false;
        let (done, look) = result.unwrap_or_else(|error| (None, Err(error)));
        let changed = matches!(done, Some(Ok(())));
        self.failed = match done {
            Some(done) => done.err().map(|error| error.to_string()),
            None => self.failed.take(),
        };
        match look {
            Ok(look) => {
                self.unread = None;
                for (_, live) in self.files.values_mut() {
                    *live = false;
                }
                let now = look.now.into_iter();
                (self.files).extend(now.map(|(path, conflict)| (path, (conflict.code, true))));
                if self.selected.is_none() {
                    self.selected = look.shown.as_ref().map(|shown| shown.path.clone());
                }
                self.shown = look.shown;
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                self.read_at = Some(format!("{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60));
            }
            Err(error) => self.unread = Some(format!("Could not read the conflicts. {error}")),
        }
        if self.outdated {
            self.refresh(ctx);
        }
        changed
    }

    /// Draws the tab. `state` changes when something in the worktree did, which is then read
    /// again, as it is when the tab comes back into view.
    pub fn show(&mut self, ui: &mut Ui, store: &Store, state: u64) -> Option<Ask> {
        let p = theme::palette(ui.ctx());
        let mut ask = None;
        if self.poll(ui.ctx()) {
            ask = Some(Ask::Changed);
            if let Some(shown) = &self.shown {
                let place = egui::Id::new(("conflict-review", &self.worktree, &shown.path));
                ui.data_mut(|d| d.remove::<usize>(place));
            }
        }
        let frame = ui.ctx().cumulative_frame_nr();
        let current = |(at, of): (u64, u64)| frame.saturating_sub(at) <= 1 && of == state;
        if !self.drawn.is_some_and(current) {
            // A worktree that changes all the time must not keep a slow read from ending.
            self.outdated = self.job.is_some();
            if !self.outdated {
                self.refresh(ui.ctx());
            }
        }
        self.drawn = Some((frame, state));
        let unresolved = self.files.values().filter(|(_, live)| *live).count();
        let refresh = controls::toolbar(ui, p.card, |ui| {
            if let Some(at) = &self.read_at {
                ui.label(RichText::new(format!("{unresolved} unresolved conflicts")).strong());
                ui.label(RichText::new(format!("Snapshot captured at {at} UTC.")).weak());
            }
            ui.button("Refresh").clicked()
        });
        if refresh {
            self.failed = None;
            self.refresh(ui.ctx());
        }
        for error in self.failed.iter().chain(&self.unread) {
            ui.colored_label(p.destructive, error);
        }
        if self.read_at.is_none() {
            if self.unread.is_none() {
                ui.add_space(24.0);
                ui.vertical_centered(crate::motion::spinner);
            }
            return ask;
        }
        if unresolved == 0 && self.unread.is_none() {
            controls::empty_state(ui, "All conflicts resolved");
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(
                        "This review snapshot no longer has any live unresolved conflicts.",
                    )
                    .weak(),
                );
            });
        }
        let mut chosen = None;
        egui::SidePanel::left(ui.id().with("conflict-files"))
            .default_width(220.0)
            .show_inside(ui, |ui| {
                ui.label(RichText::new("Files").strong());
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (title, live) in [("Unresolved", true), ("Resolved", false)] {
                            let mut shown = (self.files.iter())
                                .filter(|(_, (_, now))| *now == live)
                                .peekable();
                            if shown.peek().is_none() {
                                continue;
                            }
                            ui.label(RichText::new(title).size(11.0).weak());
                            for (path, (code, _)) in shown {
                                let picked = self.selected.as_ref() == Some(path);
                                let kind = crate::recipes::conflict_kind(code);
                                let label = format!("{path}  ·  {kind}");
                                if ui.selectable_label(picked, label).clicked() {
                                    chosen = Some(path.clone());
                                }
                            }
                        }
                    });
            });
        if let Some(path) = chosen {
            self.selected = Some(path);
            self.failed = None;
            self.refresh(ui.ctx());
        }
        let Some(shown) = (self.shown.as_ref()).filter(|s| self.selected.as_ref() == Some(&s.path))
        else {
            if self.job.is_some() && self.selected.is_some() {
                ui.vertical_centered(crate::motion::spinner);
            }
            return ask;
        };
        let path = &shown.path;
        let none = vec![];
        let found = shown.text.as_ref().map_or(&none, |(_, found)| found);
        let mut act = None;
        let navigation = egui::Id::new(("conflict-review", &self.worktree, path));
        let mut jump = None;
        let mut selected = None;
        ui.horizontal_wrapped(|ui| {
            (selected, jump) = navigation::buttons(ui, navigation, found.len());
            if shown.regular && ui.button("Open file").clicked() {
                ask = Some(Ask::Open(PathBuf::from(path)));
            }
            ui.add(egui::Label::new(RichText::new(path).monospace()).truncate())
                .on_hover_text(path);
        });
        if shown.conflict.is_some() && shown.marked && found.is_empty() {
            ui.colored_label(
                p.destructive,
                if shown.text.is_ok() {
                    "Ruca cannot be sure where the conflicts in this file begin and end. Open it to settle them in an editor. If a line that looks like a marker belongs to the text, mark the file as resolved in Source Control afterwards, which asks first."
                } else {
                    "This file may hold conflict markers. Settle them in a program that can edit it, then mark it as resolved in Source Control."
                },
            );
        }
        if let Some(sides) = &shown.sides {
            for (which, side) in [("Current", &sides.current), ("Incoming", &sides.incoming)] {
                let text = format!("{which} is {}, {}.", side.name, side.about);
                ui.label(RichText::new(text).size(12.0).weak());
            }
        }
        ui.horizontal_wrapped(|ui| {
            for (label, choice) in shown.choices() {
                if ui.button(label).clicked() {
                    act = Some(Act::Resolve(choice));
                }
            }
        });
        egui::ScrollArea::vertical()
            .id_salt(("conflicts", path))
            .show(ui, |ui| {
                if let Err(why) = &shown.text {
                    ui.label(RichText::new(why).weak());
                }
                if found.is_empty() && !shown.hint().is_empty() {
                    ui.label(RichText::new(shown.hint()).weak());
                }
                for (index, region) in found.iter().enumerate() {
                    let frame = egui::Frame::new()
                        .stroke(if Some(index) == selected {
                            egui::Stroke::new(1.5, p.primary)
                        } else {
                            p.hairline()
                        })
                        .corner_radius(6)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "Conflict {} of {}",
                                        index + 1,
                                        found.len()
                                    ))
                                    .strong(),
                                );
                                for (label, take) in [
                                    (shown.named("Accept Current", false, ""), Take::Current),
                                    (shown.named("Accept Incoming", true, ""), Take::Incoming),
                                    ("Accept Both".to_owned(), Take::Both),
                                ] {
                                    if ui.button(label).clicked() {
                                        act = Some(Act::Settle(region.clone(), take));
                                    }
                                }
                            });
                            let [current, incoming] = &region.names;
                            let current = shown.named("Current", false, current);
                            let incoming = shown.named("Incoming", true, incoming);
                            ui.label(RichText::new(current).size(11.0).color(p.git_added));
                            ui.label(RichText::new(region.current.trim_end()).monospace());
                            ui.label(RichText::new(incoming).size(11.0).color(p.link));
                            ui.label(RichText::new(region.incoming.trim_end()).monospace());
                        });
                    if Some(index) == jump {
                        let mut header = frame.response.rect;
                        header.set_height(28.);
                        ui.scroll_to_rect(header, Some(egui::Align::Min));
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(act) = act {
            self.act(ui.ctx(), store, act);
        }
        ask
    }
}

impl Desktop {
    /// Shows a workspace's conflicts, read afresh, but after what is being settled there.
    pub(crate) fn open_conflicts(&mut self, workspace: &Path) {
        (self.conflict_reviews).retain(|of, review| of != workspace || review.acting);
        let bench = self.benches.entry(workspace.to_owned()).or_default();
        bench.reveal(Tab::Conflicts);
    }

    pub(crate) fn finish_conflicts(&self) {
        self.conflict_reviews
            .values()
            .for_each(ConflictReview::finish);
        self.review.finish_resolving();
    }
}

#[cfg(test)]
pub(crate) mod tests;
