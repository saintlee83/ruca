//! Orca's Skills page: the agent skills found on this computer and in the open workspace,
//! each a folder with a SKILL.md.
mod codex_plugins;
mod installs;
mod named;
pub(crate) mod offers;
mod own;
pub(crate) use own::WORDS;
pub(crate) mod places;
mod plugin_sources;
mod transfer;

use crate::Desktop;
use crate::controls;
use crate::icons::Icon;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use places::{AGENTS, Own, Project};
use ruca_sessions::chat::Provider;
use ruca_workspace::skill_copy::Place;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How old the list may get before the folders are looked at again.
const FRESH: Duration = Duration::from_secs(10);

/// How much of a SKILL.md is read, as in Orca.
const MAX_SKILL: u64 = 256 * 1024;

/// The user's home folder. A test names its own: the user's is not its business.
pub(crate) fn home() -> Option<PathBuf> {
    (!cfg!(test))
        .then(|| std::env::var_os("HOME").map(PathBuf::from))
        .flatten()
}

/// One skill: its name and description as its SKILL.md gives them, the agents that look where it
/// is, the folder of the project it is for, unless it is the user's own, and its SKILL.md.
pub(crate) struct Skill {
    pub name: String,
    pub description: Option<String>,
    pub agents: Vec<Provider>,
    pub level: Option<PathBuf>,
    pub file: PathBuf,
    /// The same file with every link on the way followed.
    real: PathBuf,
    /// The Claude or Codex plugin, or the Gemini extension, that brings it, when it is not in a
    /// skills folder.
    plugin: Option<String>,
    /// When its SKILL.md last changed, in milliseconds since the epoch.
    updated: Option<u64>,
}

/// The name and description of a SKILL.md's front matter.
fn front(text: &str) -> (Option<String>, Option<String>) {
    let (front, _) = crate::markdown::split_front_matter(text);
    let of = |key| front.and_then(|front| field(front, key));
    (of("name"), of("description"))
}

/// What the front matter `front` says of `key`, on one line.
fn field(front: &str, key: &str) -> Option<String> {
    let mut lines = front.lines();
    let first = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?;
    // `>-` and its like only say how the lines after it are joined.
    let header = first.trim().strip_prefix(['|', '>']);
    let first = match header {
        Some(rest) if rest.chars().all(|c| "+-0123456789".contains(c)) => "",
        _ => first,
    };
    // A value goes on over the indented lines after it, and a list need not be indented.
    let more = lines
        .take_while(|l| l.trim().is_empty() || l.starts_with([' ', '\t']) || l.starts_with("- "));
    let joined = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let value = joined(
        &std::iter::once(first)
            .chain(more)
            .collect::<Vec<_>>()
            .join(" "),
    );
    let inner = |quote: char| value.strip_prefix(quote)?.strip_suffix(quote);
    let value = if let Some(inner) = inner('"') {
        joined(&serde_json::from_str::<String>(&value).unwrap_or_else(|_| inner.to_owned()))
    } else if let Some(inner) = inner('\'') {
        inner.replace("''", "'")
    } else {
        value
    };
    (!value.is_empty()).then_some(value)
}

/// The skills found, and what could not be read, with the reason.
#[derive(Default)]
pub(crate) struct Listing {
    pub skills: Vec<Skill>,
    pub unread: Vec<String>,
    /// Where each skill is in `skills`, by its `real` file.
    known: BTreeMap<PathBuf, usize>,
    /// The folders that were looked in.
    looked: Vec<PathBuf>,
    /// The folders of the project, from the workspace up, and its main checkout.
    levels: Vec<PathBuf>,
    /// Where a skill can be copied to, and who reads it there.
    targets: Vec<(Place, Vec<Provider>)>,
    /// What each of those has of Ruca's own skill.
    own: Vec<own::Seen>,
}

impl Listing {
    /// Notes a file or folder that is there but cannot be read.
    fn missed(&mut self, path: &Path, e: &io::Error) {
        let why = format!("{}: {e}", path.display());
        // Several agents read the same folder.
        if !absent(e) && !self.unread.contains(&why) {
            self.unread.push(why);
        }
    }
}

fn absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// The start of a SKILL.md, and whether it goes on; `None` when there is none.
fn start_of(file: &Path) -> io::Result<Option<(String, bool)>> {
    match file.metadata() {
        // Reading a pipe would wait for its writer.
        Ok(meta) if !meta.is_file() => return Ok(None),
        Err(e) if absent(&e) => return Ok(None),
        other => other?,
    };
    let mut data = vec![];
    std::fs::File::open(file)?
        .take(MAX_SKILL + 1)
        .read_to_end(&mut data)?;
    text_of(&data).map(Some)
}

/// The text at the start of a SKILL.md, and whether it goes on.
fn text_of(data: &[u8]) -> io::Result<(String, bool)> {
    let more = data.len() as u64 > MAX_SKILL;
    let data = &data[..data.len().min(MAX_SKILL as usize)];
    let text = match std::str::from_utf8(data) {
        Ok(text) => text,
        // Cut inside its last character.
        Err(e) if more && e.error_len().is_none() => {
            std::str::from_utf8(&data[..e.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "it is not UTF-8 text",
            ));
        }
    };
    Ok((text.to_owned(), more))
}

/// The skills that the agents find in the user's own folders and those of the project the
/// workspace belongs to, sorted by name.
fn discover(own: &Own, workspace: Option<&Path>) -> Listing {
    let project = workspace.map(|workspace| Project::of(workspace, own.home.as_deref()));
    let project = project.unwrap_or_default();
    let mut found = Listing {
        targets: own.targets(&project),
        levels: project.levels.clone(),
        ..Listing::default()
    };
    let places = AGENTS.into_iter().flat_map(|agent| {
        let places = own.places(agent, &project).into_iter();
        places.map(move |place| (agent, place))
    });
    let places = places.map(|(agent, place)| {
        let folder = place.path();
        (agent, folder, place.confined.then_some(place.base))
    });
    let named = AGENTS.into_iter().flat_map(|agent| {
        let named = named::folders(own, agent, &project).into_iter();
        named.map(move |named| (agent, named.folder, named.level))
    });
    let mut places: Vec<_> = places.chain(named).collect();
    // One of the user's own that the project links to stays the user's.
    places.sort_by_key(|(.., level)| level.is_some());
    for (agent, folder, level) in places {
        if let Some(level) = level.as_ref().filter(|level| !found.levels.contains(level)) {
            found.levels.push(level.clone());
        }
        let level = level.as_deref();
        match agent {
            Provider::Claude => collect(&folder, agent, level, None, &mut found),
            _ => collect_nested(&folder, agent, level, &mut found),
        }
        if !found.looked.contains(&folder) {
            found.looked.push(folder);
        }
    }
    sort(&mut found);
    found
}

fn sort(found: &mut Listing) {
    let skills = &mut found.skills;
    skills.sort_by(|a, b| (a.name.to_lowercase(), &a.file).cmp(&(b.name.to_lowercase(), &b.file)));
    let known = skills.iter().enumerate();
    found.known = known.map(|(at, s)| (s.real.clone(), at)).collect();
}

/// Adds the skill that `folder` is, and whether it is one. One known by another path, through a
/// link, is only noted as this agent's too, as in Orca.
fn read(
    folder: &Path,
    agent: Provider,
    level: Option<&Path>,
    plugin: Option<&str>,
    found: &mut Listing,
) -> bool {
    let file = folder.join("SKILL.md");
    let real = file.canonicalize().unwrap_or_else(|_| file.clone());
    if let Some(at) = found.known.get(&real) {
        let agents = &mut found.skills[*at].agents;
        if !agents.contains(&agent) {
            agents.push(agent);
        }
        return true;
    }
    let text = match start_of(&file) {
        Ok(Some((text, _))) => text,
        Ok(None) => return false,
        Err(e) => {
            found.missed(&file, &e);
            return false;
        }
    };
    let (name, description) = front(&text);
    let updated = file
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_millis() as u64);
    found.known.insert(real.clone(), found.skills.len());
    found.skills.push(Skill {
        name: name.unwrap_or_else(|| workspace_name(folder)),
        description,
        agents: vec![agent],
        level: level.map(Path::to_owned),
        file,
        real,
        plugin: plugin.map(str::to_owned),
        updated,
    });
    true
}

/// Adds the skills in `folder` and the folders below it, as far as `agent` looks: links are
/// followed, hidden folders are not entered.
fn collect_nested(folder: &Path, agent: Provider, level: Option<&Path>, found: &mut Listing) {
    let (deep, within) = places::reach(agent);
    let mut seen = BTreeSet::new();
    let mut waiting = VecDeque::from([(folder.to_owned(), 0)]);
    while let Some((folder, depth)) = waiting.pop_front() {
        if seen.len() == codex_plugins::MAX_SKILLS {
            break;
        }
        // A link can lead back to a folder above it.
        match folder.canonicalize().map(|real| seen.insert(real)) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                found.missed(&folder, &e);
                continue;
            }
        }
        let skill = read(&folder, agent, level, None, found);
        if depth == deep || skill && !within {
            continue;
        }
        match std::fs::read_dir(&folder) {
            Ok(entries) => waiting.extend(
                entries
                    .flatten()
                    .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .map(|path| (path, depth + 1)),
            ),
            Err(e) => found.missed(&folder, &e),
        }
    }
}

/// Adds the skills in `folder`.
fn collect(
    folder: &Path,
    agent: Provider,
    level: Option<&Path>,
    plugin: Option<&str>,
    found: &mut Listing,
) {
    match std::fs::read_dir(folder) {
        Ok(entries) => {
            for entry in entries.flatten().take(codex_plugins::MAX_SKILLS) {
                read(&entry.path(), agent, level, plugin, found);
            }
        }
        Err(e) => found.missed(folder, &e),
    }
}

/// The skills in `folder`, sorted by name.
pub(crate) fn inside(folder: &Path) -> Listing {
    let mut found = Listing::default();
    collect(folder, Provider::Unsupported, None, None, &mut found);
    sort(&mut found);
    found
}

/// The name and description of the skill at `folder` whose SKILL.md is `doc`.
pub(crate) fn described(folder: &Path, doc: &[u8]) -> io::Result<(String, Option<String>)> {
    let (name, description) = front(&text_of(doc)?.0);
    let name = name.unwrap_or_else(|| workspace_name(folder));
    Ok((name, description))
}

/// What the page lists: the skills of the folders, and those of the enabled plugins.
fn listing(own: &Own, workspace: Option<&Path>) -> Listing {
    let mut found = discover(own, workspace);
    let claude = own.of(Provider::Claude);
    let claude = claude.map_or_else(Vec::new, |at| plugin_sources::folders(&at, workspace));
    let codex = own.of(Provider::Codex);
    let codex = codex.map_or_else(Vec::new, |at| codex_plugins::folders(&at, workspace));
    let claude = claude.into_iter().map(|found| (Provider::Claude, found));
    let codex = codex.into_iter().map(|found| (Provider::Codex, found));
    let gemini = named::extensions(own, workspace).into_iter();
    let gemini = gemini.map(|found| (Provider::Gemini, found));
    for (agent, (plugin, folder)) in claude.chain(codex).chain(gemini) {
        // A Claude plugin can name a folder of skills or that of a single one. For the others each
        // folder is a skill already.
        if !read(&folder, agent, None, Some(&plugin), &mut found) && agent == Provider::Claude {
            collect(&folder, agent, None, Some(&plugin), &mut found);
        }
    }
    sort(&mut found);
    let targets = found.targets.iter();
    found.own = targets.map(|(place, _)| own::look(place)).collect();
    found
}

/// The page's state: the skills as last scanned, and for which workspace.
pub(crate) struct Skills {
    pub own: Own,
    listed: Option<(Instant, Option<PathBuf>, Listing)>,
    /// The scan that runs, and for which workspace.
    scan: Option<(Option<PathBuf>, Job<Listing>)>,
    search: String,
    agent: Option<Provider>,
    /// The skill whose details are open, by its SKILL.md.
    open: Option<PathBuf>,
    /// What those details show of it.
    body: Option<Body>,
    /// The skills selected, by their SKILL.md, while in selection mode.
    picked: Option<BTreeSet<PathBuf>>,
    installs: Option<installs::Installs>,
    ruca: own::OwnSkill,
    transfer: transfer::Transfer,
    markdown: egui_commonmark::CommonMarkCache,
}

/// The text of an open skill, read off the UI thread, and again once its file changed.
struct Body {
    file: PathBuf,
    updated: Option<u64>,
    job: Option<Job<Option<(String, bool)>>>,
    /// As `start_of` gives it, or why it could not be read.
    read: Option<Result<(String, bool), String>>,
}

impl Body {
    fn of<'a>(
        held: &'a mut Option<Self>,
        ctx: &egui::Context,
        skill: &Skill,
    ) -> Option<&'a Result<(String, bool), String>> {
        let same = |body: &Self| body.file == skill.file;
        if !held
            .as_ref()
            .is_some_and(|body| same(body) && body.updated == skill.updated)
        {
            let file = skill.file.clone();
            *held = Some(Self {
                // The text before the change stays until the new one is in.
                read: held.take().filter(same).and_then(|body| body.read),
                updated: skill.updated,
                job: Some(Job::start(ctx, {
                    let file = file.clone();
                    move || start_of(&file)
                })),
                file,
            });
        }
        let body = held.as_mut()?;
        if let Some(done) = body.job.as_ref().and_then(Job::poll) {
            body.job = None;
            body.read = Some(match done {
                Ok(Some(read)) => Ok(read),
                Ok(None) => Err("The file is no longer there.".to_owned()),
                Err(e) => Err(e.to_string()),
            });
        }
        body.read.as_ref()
    }
}

impl Default for Skills {
    fn default() -> Self {
        Self {
            own: Own::found(),
            listed: None,
            scan: None,
            search: String::new(),
            agent: None,
            open: None,
            body: None,
            picked: None,
            installs: None,
            ruca: Default::default(),
            transfer: Default::default(),
            markdown: Default::default(),
        }
    }
}

/// The names of agents as the page shows them.
fn agent_names(agents: &[Provider]) -> String {
    let names = agents.iter().map(|agent| agent_name(*agent));
    names.collect::<Vec<_>>().join(", ")
}

fn agent_name(agent: Provider) -> &'static str {
    match agent {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::Copilot => "Copilot",
        Provider::OpenCode => "OpenCode",
        Provider::Gemini => "Gemini",
        Provider::Unsupported => "Other",
    }
}

fn workspace_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || "Workspace".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// What a row's menu or the details dialog asks for.
enum Action {
    Open,
    Manage,
    Share,
    Remove,
}

/// The actions of a row, as Orca's menu has them.
fn actions(ui: &mut Ui, skill: &Skill) -> Option<Action> {
    let mut action = None;
    if controls::menu_item(ui, Icon::named("Eye"), "View details").clicked() {
        action = Some(Action::Open);
    }
    if controls::menu_item(ui, Icon::Skills, "Manage installs").clicked() {
        action = Some(Action::Manage);
    }
    if controls::menu_item(ui, Icon::Copy, "Share skill…").clicked() {
        action = Some(Action::Share);
    }
    if skill.plugin.is_none()
        && controls::menu_item(ui, Icon::named("Trash2"), "Move skill to trash…").clicked()
    {
        action = Some(Action::Remove);
    }
    if controls::menu_item(ui, Icon::Folder, "Reveal file").clicked()
        && let Some(folder) = skill.file.parent()
    {
        crate::open_with_default_app(ui.ctx(), folder);
    }
    if controls::menu_item(ui, Icon::Copy, "Copy path").clicked() {
        crate::toast::copy(ui.ctx(), skill.file.display().to_string(), "path");
    }
    action
}

impl Skills {
    /// Whether Escape closes something on the page before it leaves the page.
    pub(crate) fn owns_escape(&self) -> bool {
        self.open.is_some()
            || self.picked.is_some()
            || self.installs.is_some()
            || self.ruca.open
            || self.transfer.opened()
    }

    /// Takes a finished scan, and starts one when the list is stale.
    fn refresh(&mut self, ctx: &egui::Context, workspace: Option<&Path>, now: bool) {
        // Skills come and go on disk while nothing else wakes the window.
        ctx.request_repaint_after(FRESH);
        if let Some((place, job)) = &self.scan
            && let Some(found) = job.poll()
        {
            // One for a workspace left meanwhile is not shown.
            if place.as_deref() == workspace {
                let found = found.unwrap_or_else(|e| Listing {
                    unread: vec![format!("the skill folders: {e}")],
                    ..Default::default()
                });
                self.listed = Some((Instant::now(), place.clone(), found));
            }
            self.scan = None;
        }
        if self
            .listed
            .as_ref()
            .is_some_and(|(_, place, _)| place.as_deref() != workspace)
        {
            self.listed = None;
        }
        let stale = self
            .listed
            .as_ref()
            .is_none_or(|(at, ..)| at.elapsed() >= FRESH);
        let running = self
            .scan
            .as_ref()
            .is_some_and(|(place, _)| place.as_deref() == workspace);
        // One asked for while another runs may miss what just changed, so it replaces that one.
        if now || (stale && !running) {
            // The login shell is read after the start, and the user can choose more of its variables.
            if !cfg!(test) {
                self.own = Own::found();
            }
            let (own, place) = (self.own.clone(), workspace.map(Path::to_owned));
            let scanned = place.clone();
            let job = Job::start(ctx, move || Ok(listing(&own, scanned.as_deref())));
            self.scan = Some((place, job));
        }
    }
}

impl Desktop {
    pub(crate) fn review_shared_skill(&mut self, data: &str) {
        if self.skills.owns_escape() {
            self.error = Some("Close the current skills dialog first.".into());
        } else if let Err(error) = self.skills.transfer.read_link(data) {
            self.error = Some(error.to_string());
        } else {
            self.page = crate::Page::Skills;
        }
    }

    pub(crate) fn skills_page(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let workspace = self.workspace.clone();
        let page = &mut self.skills;
        page.refresh(ui.ctx(), workspace.as_deref(), false);
        let mut refresh = false;
        let listed = page.listed.as_ref().map(|(.., listing)| listing);
        let skills = listed.map_or(&[][..], |l| &l.skills[..]);
        let unread = listed.map_or(&[][..], |l| &l.unread[..]);
        let targets = listed.map_or(&[][..], |l| &l.targets[..]);
        let wanted = page.search.trim().to_lowercase();
        let shown: Vec<&Skill> = skills
            .iter()
            .filter(|s| page.agent.is_none_or(|a| s.agents.contains(&a)))
            .filter(|s| {
                wanted.is_empty()
                    || s.name.to_lowercase().contains(&wanted)
                    || s.description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&wanted))
            })
            .collect();
        // As in Orca, a search takes nothing out of the selection. A skill that is gone leaves it.
        if let Some(picked) = &mut page.picked {
            picked.retain(|file| skills.iter().any(|s| s.file == *file));
        }
        let mut chosen: Option<(Action, Vec<&Skill>)> = None;
        let seen = listed.map_or(&[][..], |l| &l.own[..]);
        let own_shown = own::matches(&wanted, page.agent, targets);
        controls::toolbar_rows(ui, p.card, |ui| {
            let Some(picked) = &mut page.picked else {
                ui.label(RichText::new("Skills").size(14.0).color(p.foreground));
                ui.label(
                    RichText::new(match skills.len() {
                        1 => "1 skill".to_owned(),
                        n => format!("{n} skills"),
                    })
                    .size(12.0)
                    .color(p.muted_foreground),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    refresh = controls::small_icon_button(ui, Icon::Refresh, "Refresh").clicked();
                    if ui.small_button("Select skills").clicked() {
                        page.picked = Some(BTreeSet::new());
                    }
                });
                return;
            };
            let leave = controls::small_icon_button_tip(
                ui,
                Icon::Close,
                "Exit selection",
                "Exit selection · Esc",
            );
            ui.label(RichText::new(format!("{} selected", picked.len())).size(12.5));
            if ui
                .small_button(format!("Select all {}", shown.len()))
                .clicked()
            {
                picked.extend(shown.iter().map(|s| s.file.clone()));
            }
            if ui.small_button("Clear").clicked() {
                picked.clear();
            }
            let [copy, manage] = ["Copy paths", "Manage installs"];
            let wide = [copy, manage].map(|label| controls::button_width(ui, label));
            controls::row_for(ui, wide[0] + wide[1] + ui.spacing().item_spacing.x);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let any = !picked.is_empty();
                if controls::primary_button(ui, any, manage).clicked() {
                    let batch = skills.iter().filter(|s| picked.contains(&s.file));
                    chosen = Some((Action::Manage, batch.collect()));
                }
                if controls::ghost_button(ui, any, copy).clicked() {
                    let paths: Vec<_> = picked.iter().map(|f| f.display().to_string()).collect();
                    crate::toast::copy(ui.ctx(), paths.join("\n"), "paths");
                }
            });
            let idle = page.open.is_none()
                && page.installs.is_none()
                && !page.ruca.open
                && !egui::Popup::is_any_open(ui.ctx())
                && !crate::focus::in_field(ui.ctx())
                && ui.memory(|m| m.focused().is_none());
            if leave.clicked()
                || idle && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                page.picked = None;
            }
        });
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(24, 12))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut page.search)
                            .hint_text("Search skills")
                            .desired_width(240.0),
                    );
                    crate::find::page_field(&field, &page.search);
                    // Orca's agent filter.
                    for agent in std::iter::once(None).chain(AGENTS.map(Some)) {
                        let label = agent.map_or("All", agent_name);
                        if ui.selectable_label(page.agent == agent, label).clicked() {
                            page.agent = agent;
                        }
                    }
                });
            });
        egui::ScrollArea::vertical()
            .id_salt("skills")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(24, 4))
                    .show(ui, |ui| {
                        if page.listed.is_none() {
                            controls::empty_state(ui, "Looking for skills…");
                            return;
                        }
                        for why in unread {
                            ui.colored_label(p.destructive, format!("Could not read {why}"));
                        }
                        if own_shown {
                            page.ruca.entry(ui, targets, seen);
                        }
                        // It is what the search found.
                        if shown.is_empty() && own_shown && !wanted.is_empty() {
                            return;
                        }
                        if shown.is_empty() && !skills.is_empty() {
                            controls::empty_state(
                                ui,
                                "No skill matches the current search and filters.",
                            );
                            return;
                        }
                        if shown.is_empty() {
                            controls::empty_state(ui, "No skills found");
                            // Where they were looked for.
                            ui.label(
                                RichText::new("Skill folders")
                                    .size(12.0)
                                    .color(p.muted_foreground),
                            );
                            for folder in listed.into_iter().flat_map(|l| &l.looked) {
                                ui.label(
                                    RichText::new(folder.display().to_string())
                                        .monospace()
                                        .size(11.5)
                                        .weak(),
                                );
                            }
                            return;
                        }
                        let now = crate::sidebar::now_ms();
                        let levels = listed.into_iter().flat_map(|l| &l.levels);
                        let levels = levels.map(|level| (Some(level), false));
                        let groups = std::iter::once((None, false)).chain(levels);
                        for (level, plugin) in groups.chain([(None, true)]) {
                            let group: Vec<&&Skill> = shown
                                .iter()
                                .filter(|s| s.level.as_ref() == level)
                                .filter(|s| s.plugin.is_some() == plugin)
                                .collect();
                            if group.is_empty() {
                                continue;
                            }
                            let heading = match level {
                                None if plugin => "Plugin skills".to_owned(),
                                None => "Global skills".to_owned(),
                                Some(level) if Some(level) == workspace.as_ref() => {
                                    workspace_name(level)
                                }
                                // A folder above the workspace, or its main checkout.
                                Some(level) => level.display().to_string(),
                            };
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(heading)
                                    .size(12.0)
                                    .strong()
                                    .color(p.muted_foreground),
                            );
                            for skill in group {
                                let mut marked = page
                                    .picked
                                    .as_ref()
                                    .is_some_and(|picked| picked.contains(&skill.file));
                                let mut toggled = false;
                                let row = egui::Frame::new()
                                    .inner_margin(egui::Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        // The menu button takes the end of the row.
                                        ui.set_width(ui.available_width() - 28.0);
                                        ui.horizontal(|ui| {
                                            if page.picked.is_some() {
                                                let check =
                                                    egui::Checkbox::without_text(&mut marked);
                                                let label = format!("Select {}", skill.name);
                                                let check = ui.add(check);
                                                // By keyboard: the row takes the pointer's clicks.
                                                toggled = check.changed();
                                                ui.ctx().accesskit_node_builder(check.id, |node| {
                                                    node.set_label(label)
                                                });
                                            }
                                            ui.label(
                                                RichText::new(&skill.name).size(13.5).strong(),
                                            );
                                            ui.label(
                                                RichText::new(source(skill))
                                                    .size(11.5)
                                                    .color(p.muted_foreground),
                                            );
                                            if let Some(at) = skill.updated {
                                                ui.label(
                                                    RichText::new(crate::chat::ago(at, now))
                                                        .size(11.5)
                                                        .color(p.muted_foreground),
                                                )
                                                .on_hover_text("Last changed");
                                            }
                                        });
                                        let about = skill
                                            .description
                                            .as_deref()
                                            .unwrap_or("No description found.");
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(about)
                                                    .size(12.5)
                                                    .color(p.muted_foreground),
                                            )
                                            .truncate(),
                                        );
                                    })
                                    .response;
                                // Under an ID of its own: a frame's response gives up the focus.
                                let id = ui.id().with(&skill.file);
                                let row = ui.interact(row.rect, id, egui::Sense::click());
                                if row.hovered() || row.has_focus() {
                                    ui.painter().rect_filled(row.rect, 6, p.wash(0.04));
                                }
                                let hint = if page.picked.is_some() {
                                    "Select skill"
                                } else {
                                    "Inspect skill"
                                };
                                let label = format!("{hint}: {}", skill.name);
                                row.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        &label,
                                    )
                                });
                                let row = row.on_hover_text(hint);
                                let mut menu = |ui: &mut Ui| {
                                    if let Some(action) = actions(ui, skill) {
                                        chosen = Some((action, vec![*skill]));
                                    }
                                };
                                row.context_menu(&mut menu);
                                let area = egui::Rect::from_center_size(
                                    egui::pos2(row.rect.right() + 14.0, row.rect.center().y),
                                    egui::vec2(24.0, 24.0),
                                );
                                let button = ui.put(area, |ui: &mut Ui| {
                                    controls::small_icon_button_tip(
                                        ui,
                                        Icon::Ellipsis,
                                        &format!("Actions for {}", skill.name),
                                        "More skill actions",
                                    )
                                });
                                // The next row starts below this one, not below the button.
                                ui.advance_cursor_after_rect(row.rect);
                                egui::Popup::menu(&button).show(menu);
                                if toggled || row.clicked() {
                                    if let Some(picked) = &mut page.picked {
                                        if !picked.remove(&skill.file) {
                                            picked.insert(skill.file.clone());
                                        }
                                    } else {
                                        chosen = Some((Action::Open, vec![*skill]));
                                    }
                                }
                            }
                        }
                    });
            });
        match chosen {
            Some((action @ (Action::Share | Action::Remove), chosen)) => {
                if let Some(skill) = chosen.first() {
                    page.transfer
                        .read(ui.ctx(), skill, targets, matches!(action, Action::Remove));
                }
            }
            Some((Action::Open, chosen)) => page.open = chosen.first().map(|s| s.file.clone()),
            Some((Action::Manage, chosen)) => {
                page.installs = Some(installs::Installs::new(
                    ui.ctx(),
                    &chosen,
                    targets,
                    workspace.as_deref(),
                ));
            }
            None => {}
        }
        let open = page
            .open
            .as_ref()
            .and_then(|file| skills.iter().find(|s| s.file == *file));
        if let Some(skill) = open {
            let body = Body::of(&mut page.body, ui.ctx(), skill);
            let (close, manage) = details(ui.ctx(), skill, body, &mut page.markdown);
            if manage {
                page.installs = Some(installs::Installs::new(
                    ui.ctx(),
                    &[skill],
                    targets,
                    workspace.as_deref(),
                ));
            }
            if close || manage {
                page.open = None;
            }
        } else if page.listed.is_some() {
            page.open = None;
            page.body = None;
        }
        match page.installs.as_mut().map(|dialog| dialog.show(ui.ctx())) {
            Some(installs::Outcome::Added) => refresh = true,
            Some(installs::Outcome::Close) => page.installs = None,
            Some(installs::Outcome::Open) | None => {}
        }
        refresh |= page.transfer.show(ui.ctx(), targets, &self.bin);
        let done = page.ruca.show(ui.ctx(), targets, seen, &mut page.markdown);
        if let Some((place, now)) = done {
            // At once, also if the folders take long to be read again.
            if let Some((.., listing)) = &mut page.listed {
                let mut targets = listing.targets.iter();
                if let Some(at) = targets.position(|(this, _)| *this == place) {
                    listing.own[at] = now;
                }
            }
            refresh = true;
        }
        if refresh {
            page.refresh(ui.ctx(), workspace.as_deref(), true);
        }
    }
}

/// Where a skill comes from: the agents that look there, or the plugin or extension that brings it.
fn source(skill: &Skill) -> String {
    let agents = agent_names(&skill.agents);
    match &skill.plugin {
        Some(name) if skill.agents.first() == Some(&Provider::Gemini) => {
            format!("{agents} extension · {name}")
        }
        Some(plugin) => format!("{agents} plugin · {plugin}"),
        None => agents,
    }
}

/// Orca's details: About this skill, with its SKILL.md. Whether it closes, and whether
/// Manage installs was asked for.
fn details(
    ctx: &egui::Context,
    skill: &Skill,
    read: Option<&Result<(String, bool), String>>,
    markdown: &mut egui_commonmark::CommonMarkCache,
) -> (bool, bool) {
    let p = theme::palette(ctx);
    let file = &skill.file;
    let (mut close, mut manage) = (false, false);
    let modal = egui::Modal::new(egui::Id::new("skill-details")).show(ctx, |ui| {
        controls::dialog_width(ui, 620.0);
        ui.label(
            RichText::new("About this skill")
                .size(12.0)
                .color(p.muted_foreground),
        );
        ui.label(RichText::new(&skill.name).size(17.0).strong());
        let kind = match (&skill.plugin, &skill.level) {
            (Some(_), _) => "Plugin skill",
            (None, None) => "Global skill",
            (None, Some(_)) => "Workspace skill",
        };
        let mut facts = format!("{kind} · {}", source(skill));
        if let Some(at) = skill.updated {
            let ago = crate::chat::ago(at, crate::sidebar::now_ms());
            facts.push_str(&format!(" · Changed {ago}"));
            if ago != "now" {
                facts.push_str(" ago");
            }
        }
        ui.label(RichText::new(facts).size(12.0).color(p.muted_foreground));
        // As tall as 420 points in a high window.
        let rest = (ctx.screen_rect().height() - 420.0).max(170.0);
        controls::dialog_body(ui, rest, |ui| {
            ui.label(
                RichText::new(file.display().to_string())
                    .monospace()
                    .size(11.5)
                    .weak(),
            );
            ui.add_space(6.0);
            if let Some(description) = &skill.description {
                ui.label(RichText::new(description).size(13.0));
                ui.add_space(6.0);
            }
            match read {
                None => {
                    ui.weak("Loading…");
                }
                Some(Err(why)) => {
                    ui.colored_label(p.destructive, format!("Could not read this skill. {why}"));
                }
                Some(Ok((text, more))) => {
                    let (_, body) = crate::markdown::split_front_matter(text);
                    crate::markdown::text(ui, markdown, body);
                    if *more {
                        ui.weak("Only the start is shown. Reveal the file to read the rest.");
                    }
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Copy path").clicked() {
                crate::toast::copy(ui.ctx(), file.display().to_string(), "path");
            }
            if ui.button("Reveal file").clicked()
                && let Some(folder) = file.parent()
            {
                crate::open_with_default_app(ui.ctx(), folder);
            }
            manage = ui.button("Manage installs").clicked();
            controls::row_for(ui, controls::button_width(ui, "Close"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.button("Close").clicked();
            });
        });
    });
    (close || modal.should_close(), manage)
}

#[cfg(test)]
mod page_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_are_found_in_the_agents_folders_with_their_front_matter() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        let workspace = tempfile::tempdir()?;
        let skill = |base: &Path, root: &str, folder: &str, text: &str| -> std::io::Result<()> {
            let dir = base.join(root).join(folder);
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("SKILL.md"), text)
        };
        skill(
            home.path(),
            ".claude/skills",
            "pdf",
            "---\nname: pdf\ndescription: \"Read PDFs\"\n---\n# PDF\n",
        )?;
        skill(home.path(), ".codex/skills", "plain", "# No front matter\n")?;
        skill(
            workspace.path(),
            ".agents/skills",
            "deploy",
            "---\nname: Deploy\n---\nbody\n",
        )?;
        // A folder without a SKILL.md is not a skill.
        std::fs::create_dir_all(home.path().join(".claude/skills/empty"))?;
        let found = discover(&Own::at(home.path()), Some(workspace.path()));
        let seen: Vec<_> = found
            .skills
            .iter()
            .map(|s| {
                (
                    s.name.as_str(),
                    s.description.as_deref(),
                    s.agents.clone(),
                    s.level.is_none(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("Deploy", None, AGENTS[1..].to_vec(), false),
                (
                    "pdf",
                    Some("Read PDFs"),
                    vec![Provider::Claude, Provider::OpenCode],
                    true
                ),
                ("plain", None, vec![Provider::Codex], true),
            ]
        );
        Ok(())
    }

    #[test]
    fn front_matter_is_read_as_agents_write_it() {
        let about = |text: &str| front(&format!("---\nname: pdf\n{text}\nlicense: MIT\n---\n")).1;
        for (text, wanted) in [
            (
                "description: >-\n  Read PDFs\n\n  and fill forms",
                "Read PDFs and fill forms",
            ),
            ("description: |2\n  Read\n  PDFs", "Read PDFs"),
            ("description:\n  Read PDFs", "Read PDFs"),
            ("description: Read PDFs\n  and forms", "Read PDFs and forms"),
            (
                r#"description: "Say \"read\" \u2014 now""#,
                "Say \"read\" \u{2014} now",
            ),
            ("description: 'Don''t guess'", "Don't guess"),
            ("description: Use for \"PDFs\"", "Use for \"PDFs\""),
            ("description: Use when: asked", "Use when: asked"),
        ] {
            assert_eq!(about(text).as_deref(), Some(wanted), "{text}");
        }
        assert_eq!(about("description: >-"), None);
    }

    #[test]
    fn the_home_folder_as_the_workspace_lists_its_skills_once() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        let folder = home.path().join(".claude/skills/pdf");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("SKILL.md"), "# PDF\n")?;
        let found = discover(&Own::at(home.path()), Some(home.path()));
        assert_eq!(found.skills.len(), 1);
        assert!(found.skills[0].level.is_none());
        Ok(())
    }

    #[test]
    fn folders_that_the_variables_move_take_the_place_of_the_usual_ones() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let at = |path: &str| root.path().join(path);
        for (path, name) in [
            ("home/.claude/skills", "old-claude"),
            ("home/.codex/skills", "old-codex"),
            ("home/.agents/skills", "shared"),
            ("claude/skills", "pdf"),
            ("codex/skills/.system", "own"),
            ("work/.claude/skills", "deploy"),
        ] {
            let folder = at(path).join(name);
            std::fs::create_dir_all(&folder)?;
            std::fs::write(folder.join("SKILL.md"), "# Skill\n")?;
        }
        let own = Own {
            claude: Some(at("claude")),
            codex: Some(at("codex")),
            ..Own::at(&at("home"))
        };
        let listed = |workspace: &str| {
            let found = discover(&own, Some(&at(workspace)));
            let skills = found.skills.into_iter();
            skills
                .map(|s| (s.name, s.level.is_none()))
                .collect::<Vec<_>>()
        };
        let skill = |name: &str, global| (name.to_owned(), global);
        let global = ["own", "pdf", "shared"].map(|name| skill(name, true));
        assert_eq!(listed("work")[0], skill("deploy", false));
        // OpenCode reads Claude's usual folder wherever Claude's own is.
        assert_eq!(listed("work")[1], skill("old-claude", true));
        assert_eq!(listed("work")[2..], global);
        // A workspace whose folder is the user's own has it once.
        let within = Own {
            claude: Some(at("work/.claude")),
            ..own.clone()
        };
        let found = discover(&within, Some(&at("work")));
        let deploy: Vec<_> = found.skills.iter().filter(|s| s.name == "deploy").collect();
        assert_eq!(deploy.len(), 1);
        assert!(deploy[0].level.is_none());
        // Its other skills still come before those of the folders above it.
        assert_eq!(found.levels[0], at("work"));
        Ok(())
    }

    #[test]
    fn a_skill_belongs_to_the_agents_that_look_as_deep() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        let work = home.path().join("work");
        std::fs::create_dir_all(work.join(".git"))?;
        for path in [
            ".claude/skills/team/deep",
            ".claude/skills/one",
            ".claude/skills/one/part",
            ".agents/skills/team/shared",
            ".agents/skills/flat",
        ] {
            let folder = work.join(path);
            std::fs::create_dir_all(&folder)?;
            std::fs::write(folder.join("SKILL.md"), "# Skill\n")?;
        }
        let found = discover(&Own::at(home.path()), Some(&work));
        let seen = found.skills.iter();
        let seen: Vec<_> = seen.map(|s| format!("{}: {}", s.name, source(s))).collect();
        assert_eq!(
            seen,
            [
                "deep: Copilot, OpenCode",
                "flat: Codex, Copilot, OpenCode, Gemini",
                "one: Claude, Copilot, OpenCode",
                "part: OpenCode",
                "shared: Codex, Copilot, OpenCode",
            ]
        );
        Ok(())
    }

    #[test]
    fn a_skill_in_a_folder_of_skills_is_found_where_codex_looks() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        for path in [
            ".claude/skills/team/claude-deep",
            ".codex/skills/team/web/codex-deep",
            ".codex/skills/.system/codex-own",
            ".codex/skills/.hidden/codex-hidden",
            ".codex/skills/1/2/3/4/5/6",
            ".codex/skills/1/2/3/4/5/6/7",
            ".agents/skills/team/shared-deep",
        ] {
            let folder = home.path().join(path);
            std::fs::create_dir_all(&folder)?;
            std::fs::write(folder.join("SKILL.md"), "# Skill\n")?;
        }
        let found = discover(&Own::at(home.path()), None);
        let found_by = |agent| -> Vec<_> {
            let skills = found.skills.iter();
            let its = skills.filter(|s| s.agents.contains(&agent));
            its.map(|s| s.name.as_str()).collect()
        };
        assert!(found_by(Provider::Claude).is_empty());
        let names = ["6", "codex-deep", "codex-own", "shared-deep"];
        assert_eq!(found_by(Provider::Codex), names);
        assert!(found.unread.is_empty(), "{:?}", found.unread);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_skill_reached_through_links_is_listed_once_with_all_its_agents() -> std::io::Result<()> {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir()?;
        let shared = home.path().join(".agents/skills");
        std::fs::create_dir_all(shared.join("pdf"))?;
        std::fs::write(shared.join("pdf/SKILL.md"), "# PDF\n")?;
        std::fs::create_dir_all(home.path().join(".claude/skills"))?;
        symlink(shared.join("pdf"), home.path().join(".claude/skills/pdf"))?;
        symlink(&shared, shared.join("again"))?;
        let found = discover(&Own::at(home.path()), None);
        assert_eq!(found.skills.len(), 1);
        assert_eq!(found.skills[0].agents, AGENTS);
        assert_eq!(
            source(&found.skills[0]),
            "Claude, Codex, Copilot, OpenCode, Gemini"
        );
        assert!(found.unread.is_empty(), "{:?}", found.unread);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_skill_of_the_user_s_that_a_project_links_to_stays_the_user_s() -> std::io::Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let pdf = home.path().join(".agents/skills/pdf");
        std::fs::create_dir_all(&pdf)?;
        std::fs::write(pdf.join("SKILL.md"), "# PDF\n")?;
        let linked = work.path().join(".agents/skills");
        std::fs::create_dir_all(&linked)?;
        std::os::unix::fs::symlink(&pdf, linked.join("pdf"))?;
        let found = discover(&Own::at(home.path()), Some(work.path()));
        assert_eq!(found.skills.len(), 1);
        assert!(found.skills[0].level.is_none());
        assert_eq!(found.skills[0].file, pdf.join("SKILL.md"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn one_bad_entry_neither_stops_the_scan_nor_goes_unsaid() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        let skills = home.path().join(".claude/skills");
        for name in ["good", "pipe", "loop", "folder/SKILL.md", "huge", "latin"] {
            std::fs::create_dir_all(skills.join(name))?;
        }
        let front = "---\nname: ok\n---\n";
        std::fs::write(skills.join("good/SKILL.md"), front)?;
        let made = std::process::Command::new("mkfifo")
            .arg(skills.join("pipe/SKILL.md"))
            .status()?;
        assert!(made.success());
        std::os::unix::fs::symlink("SKILL.md", skills.join("loop/SKILL.md"))?;
        std::os::unix::fs::symlink("gone", skills.join("dangling"))?;
        std::fs::write(skills.join("huge/SKILL.md"), front)?;
        std::fs::File::options()
            .write(true)
            .open(skills.join("huge/SKILL.md"))?
            .set_len(1 << 20)?;
        std::fs::write(skills.join("latin/SKILL.md"), b"---\nname: caf\xe9\n---\n")?;
        std::fs::write(skills.join("notes.txt"), "not a skill")?;
        let (tx, rx) = std::sync::mpsc::channel();
        let at = home.path().to_owned();
        std::thread::spawn(move || _ = tx.send(discover(&Own::at(&at), None)));
        let found = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the scan waits for something");
        let names: Vec<_> = found.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["ok", "ok"]);
        assert_eq!(found.unread.len(), 2);
        for named in ["loop", "latin"] {
            let said = found.unread.iter().any(|why| why.contains(named));
            assert!(said, "{:?}", found.unread);
        }
        Ok(())
    }
}
