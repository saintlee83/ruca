//! Orca's jump palette (Cmd+J there): workspaces, open tabs, tasks, bots, commands, settings
//! and projects, found by any words of their names.
mod filter;
mod index;
mod matching;
#[cfg(test)]
mod tests;

pub(super) use index::Index;
pub(super) use matching::{Field, Hit, Place, Query};

use crate::controls::{self, PaletteRow};
use crate::settings::{Pane, rules};
use crate::shortcuts::{self, Chord, Command};
use crate::sidebar::TabTarget;
use crate::tabs::Tab;
use crate::{Desktop, Form, Navigation, Page};
use eframe::egui::{self, Id};
use filter::Filter;
use matching::{EXACT, NONE};
use ruca_workspace::{Project, ProjectKind};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::LazyLock;

const ID: &str = "jump-palette";
/// The rows a section has at first.
const ROWS: usize = 8;
/// How many more each See more brings. The actions have as many from the start.
const MORE: usize = 50;

/// What the palette keeps while it is open, besides its text.
#[derive(Default)]
pub(crate) struct State {
    index: Index,
    filter: Filter,
    /// The rows See more added to a section, for the text it was chosen at.
    more: (String, BTreeMap<&'static str, usize>),
    /// Nothing was found so far: Create worktree is the only row.
    only_create: bool,
}

/// What a row goes to.
enum Jump {
    Workspace(Project, PathBuf),
    /// A tab can move or close before a dirty editor has been saved.
    Tab(TabTarget),
    Bot(crate::bots::Visit),
    Task(crate::issues::jump::Target),
    Command(Command),
    /// A page of the settings, and which of its settings.
    Settings(Pane, Option<&'static str>),
    /// One setting of a project's page.
    ProjectSetting(Project, &'static str),
    Project(Project),
    /// A web address that was typed.
    Address(url::Url),
    /// A new worktree of the project, named as the text.
    Create(Project, String),
    /// Orca's See more, which adds rows to its section.
    More(&'static str),
}

type Row = (Jump, PaletteRow);

/// A page of the settings, or one setting, with the names it is found by, its own first.
struct Setting {
    pane: Pane,
    name: Option<&'static str>,
    names: Vec<(Field, Place)>,
}

static SETTINGS: LazyLock<Vec<Setting>> = LazyLock::new(|| {
    let shown = |pane: Pane| Field::of(&format!("Settings: {}", pane.title()));
    // Of two that match alike, one setting says more than its page.
    let single = Pane::all().flat_map(|pane| {
        let settings = pane.settings().iter();
        settings.map(move |name| Setting {
            pane,
            name: Some(name),
            names: vec![(Field::of(name), Place::Name), (shown(pane), Place::About)],
        })
    });
    let pages = Pane::all().map(|pane| {
        let title = pane.title();
        let spelled = [format!("{title} settings"), format!("Settings {title}")];
        let spelled = spelled.map(|name| (Field::of(&name), Place::Beside));
        let mut names = vec![
            (Field::of(title), Place::Name),
            (shown(pane), Place::Beside),
        ];
        names.extend(spelled);
        names.push((Field::of(pane.words()), Place::About));
        Setting {
            pane,
            name: None,
            names,
        }
    });
    single.chain(pages).collect()
});

/// The rows of one section, and the class and the name of its best match.
struct Section {
    best: (u8, bool),
    rows: Vec<Row>,
}

impl Section {
    /// The first `most` of what was found, with See more under them.
    fn of<T>(
        title: &'static str,
        more: &str,
        most: usize,
        found: Vec<(Hit, T)>,
        row: impl Fn(T) -> Row,
    ) -> Self {
        let best = found.iter().map(|(hit, _)| (hit.class, hit.partly)).min();
        let rest = found.len().saturating_sub(most);
        let mut rows: Vec<Row> = found
            .into_iter()
            .take(most)
            .map(|(_, thing)| row(thing))
            .collect();
        if rest > 0 {
            let mut row = PaletteRow::new(more, format!("{rest} more"));
            row.key = Some(Id::new("more"));
            rows.push((Jump::More(title), row));
        }
        for (_, row) in &mut rows {
            row.section = Some(title);
        }
        Self {
            best: best.unwrap_or((NONE, true)),
            rows,
        }
    }

    fn class(&self) -> u8 {
        self.best.0
    }
}

impl Desktop {
    /// `worktree.palette`: type words of a name, pick a workspace of any project.
    pub(crate) fn jump_palette(&mut self, ctx: &egui::Context) {
        let Some(mut query) = self.palette.take() else {
            if self.page == Page::Workbench
                && let Some(workspace) = &self.workspace
                && let Some(tab) = self.benches.get(workspace).and_then(|tabs| tabs.front())
            {
                self.recent_tabs.visit(workspace, tab);
            }
            return;
        };
        if self.settings.bots.enabled {
            self.bot_list.refresh(ctx, &self.sessions);
        }
        let State {
            mut index,
            filter,
            mut more,
            mut only_create,
        } = std::mem::take(&mut self.jump);
        index.refresh(&self.projects, |project| self.listed(project));
        // Orca's skeleton stands in while the projects' worktree lists are first read: till
        // they come, finding nothing is no answer yet.
        let loading = self.projects.iter().any(|project| {
            !self.listings.contains_key(&project.path) && self.readings.reads(&project.path)
        });
        let nothing = if filter.on.is_empty() {
            "No matches"
        } else {
            "No results match the active filter"
        };
        let filter = RefCell::new(filter);
        let mut jumps: Vec<Jump> = vec![];
        let id = Id::new(ID);
        let (chosen, closed) = controls::palette(
            ctx,
            ID,
            "Jump to...",
            nothing,
            Some(loading),
            &mut query,
            |ui, field| {
                let mut filter = filter.borrow_mut();
                filter.show(ui, field, id.with("query"), &self.projects)
            },
            |text| {
                let filter = filter.borrow();
                let rows = self.palette_rows(ctx, text, &mut index, &filter.on, &mut more);
                let (found, rows) = rows.into_iter().unzip();
                jumps = found;
                // Nobody chose Create worktree while nothing else was there. As in Orca, what is
                // found later takes the mark from it, but not the Enter of this frame.
                let create = matches!(jumps.first(), Some(Jump::Create(..)));
                if std::mem::replace(&mut only_create, create) && !create {
                    ctx.data_mut(|d| d.insert_temp(controls::palette_mark(id), Id::NULL));
                }
                rows
            },
        );
        let chosen = chosen.map(|at| (at, jumps.swap_remove(at)));
        if let Some((at, Jump::More(section))) = chosen {
            *more.1.entry(section).or_default() += MORE;
            // The first of the new rows takes the place of this one, and gets the mark.
            ctx.data_mut(|d| {
                d.insert_temp(id, at);
                d.remove::<Id>(controls::palette_mark(id));
            });
            ctx.request_repaint();
        }
        if !closed && matches!(chosen, None | Some((_, Jump::More(_)))) {
            self.palette = Some(query);
            self.jump = State {
                index,
                filter: filter.into_inner(),
                more,
                only_create,
            };
            return;
        }
        if let Some((_, jump)) = chosen {
            self.follow(ctx, jump);
        }
    }

    /// The rows for what was typed, best section first as in Orca. `only` holds the projects
    /// of the filter.
    fn palette_rows(
        &self,
        ctx: &egui::Context,
        typed: &str,
        index: &mut Index,
        only: &BTreeSet<PathBuf>,
        more: &mut (String, BTreeMap<&'static str, usize>),
    ) -> Vec<Row> {
        let Some(query) = Query::of(typed) else {
            return vec![];
        };
        if more.0 != query.whole {
            *more = (query.whole.clone(), BTreeMap::new());
        }
        let most =
            |section: &'static str, first: usize| first + more.1.get(section).copied().unwrap_or(0);
        let admits = |project: &Project| only.is_empty() || only.contains(&project.path);
        let git = |project: &&Project| project.kind == ProjectKind::Git;

        let mut found = index
            .find(&query, only, |path| self.last_activity(path))
            .to_vec();
        let index = &*index;
        let workspace = |at: usize| {
            let row = &index.rows[at];
            let project = &index.projects[row.project];
            // What made it match, if that is not in its title.
            let branch = row.branch.as_ref().filter(|branch| **branch != row.title);
            let detail = branch.map_or_else(
                || project.name.clone(),
                |branch| format!("{} · {branch}", project.name),
            );
            let tag = match self.workspace.as_ref() == Some(&row.path) {
                true => Some("Current"),
                false => row.main.then_some("primary"),
            };
            let row = PaletteRow {
                tag,
                key: Some(Id::new((&project.path, &row.path))),
                ..PaletteRow::new(&row.title, detail)
            };
            (
                Jump::Workspace(project.clone(), index.rows[at].path.clone()),
                row,
            )
        };
        let section = if query.is_empty() {
            "Recent Chats & Terminals"
        } else {
            "Open Tabs"
        };
        let tabs = Section::of(
            section,
            "See more tabs",
            most(section, if query.is_empty() { 6 } else { ROWS }),
            self.recent_tabs.matches(
                &self.benches,
                index,
                self.workspace.as_deref(),
                &query,
                only,
            ),
            |tab| {
                let row = PaletteRow {
                    tag: tab.current.then_some("Current Tab"),
                    key: Some(tab.target.id()),
                    ..PaletteRow::new(tab.title, tab.detail)
                };
                (Jump::Tab(tab.target), row)
            },
        );
        // Orca's Recent Workspaces, the last visited, stand before the others while nothing is
        // typed.
        let mut recent: Vec<usize> = vec![];
        if query.is_empty() {
            for (_, path) in self.visited.iter().rev() {
                if recent.len() < 5
                    && self.workspace.as_ref() != Some(path)
                    && let Some(at) = index.at.get(path)
                    && !recent.contains(at)
                    && admits(&index.projects[index.rows[*at].project])
                {
                    recent.push(*at);
                }
            }
            found.retain(|(_, at)| !recent.contains(at));
        }
        let title = "Workspaces";
        let cap = most(title, ROWS);
        let workspaces = Section::of(title, "See more", cap, found, workspace);
        if query.is_empty() {
            let recent = recent.into_iter().map(|at| (Hit::default(), at)).collect();
            let recent = Section::of("Recent Workspaces", "", 5, recent, workspace);
            return [tabs, recent, workspaces]
                .into_iter()
                .flat_map(|section| section.rows)
                .collect();
        }

        let bots = self.found_bots(&query, most("Bots", ROWS));
        let mut projects: Vec<(Hit, &Project)> = self
            .projects
            .iter()
            .filter(|project| admits(project))
            .filter_map(|project| {
                let name = Field::of(&project.name);
                Some((Hit::of(&query, &[(&name, Place::Name)])?.intent(), project))
            })
            .collect();
        projects.sort_by_key(|(hit, _)| *hit);
        let title = "Projects";
        let cap = most(title, ROWS);
        let projects = Section::of(title, "See more projects", cap, projects, |project| {
            let row = PaletteRow {
                key: Some(Id::new(&project.path)),
                ..PaletteRow::new(format!("Go to {}", project.name), "")
            };
            (Jump::Project(project.clone()), row)
        });
        let mut actions = self.found_actions(ctx, &query, most(ACTIONS, MORE));

        // The best class of match leads. Of equals, bots go before workspaces, those before
        // tabs, and what is no place to go to comes after.
        let place = workspaces.class().min(tabs.class());
        let entity = place.min(bots.class());
        let intent = projects.class().min(actions.class());
        // An address was meant, unless something is named so or, without `https://`, only
        // looks like one.
        let address = self
            .workspace
            .as_ref()
            .and_then(|_| crate::browser::typed_address(typed));
        let mut order = vec![];
        if let Some(url) = address {
            // The site as it is opened: letters can look alike, and a number can be an address.
            let site = &url[..url::Position::AfterPort];
            let row = PaletteRow::new(
                format!("Go to {}", typed.trim()),
                format!("Open {site} in a new browser tab"),
            );
            let places = [&workspaces, &tabs, &bots, &projects];
            let named = places.iter().any(|s| !s.best.1);
            if !named && (entity == NONE || typed.contains("://")) {
                order.push((Jump::Address(url), row));
            } else {
                let section = Some(ACTIONS);
                actions
                    .rows
                    .insert(0, (Jump::Address(url), PaletteRow { section, ..row }));
            }
        }
        let bots_lead = bots.class() <= place;
        let tabs_lead = tabs.best < workspaces.best;
        let mut entities = if tabs_lead {
            vec![tabs, workspaces]
        } else {
            vec![workspaces, tabs]
        };
        entities.insert(if bots_lead { 0 } else { 2 }, bots);
        let intents = [projects, actions];
        let sections: Vec<Section> = if intent < entity && entity > EXACT {
            intents.into_iter().chain(entities).collect()
        } else {
            entities.into_iter().chain(intents).collect()
        };
        order.extend(sections.into_iter().flat_map(|section| section.rows));

        if let Some(path) = self.workspace.as_deref()
            && self.project.as_ref().filter(git).is_some_and(admits)
        {
            for hit in self.tasks.palette_hits(path, typed) {
                let row = PaletteRow {
                    section: Some("Tasks"),
                    ..PaletteRow::new(hit.title, hit.detail)
                };
                order.push((Jump::Task(hit.target), row));
            }
        }
        // In the project the filter names, or else in the open one. One is made at a time.
        let target = match only.len() {
            1 => self.projects.iter().find(|project| admits(project)),
            _ => self.project.as_ref().filter(|project| admits(project)),
        };
        if let Some(project) = target.filter(git)
            && self.creation.is_none()
        {
            let name = typed.trim();
            let row = PaletteRow {
                section: Some("Create workspace"),
                ..PaletteRow::new(format!("Create worktree \"{name}\""), &project.name)
            };
            order.push((Jump::Create(project.clone(), name.to_owned()), row));
        }
        order
    }

    fn found_bots(&self, query: &Query, most: usize) -> Section {
        let word = Field::of("bot");
        let mut bots: Vec<_> = self
            .bot_list
            .visible(&self.settings)
            .filter_map(|item| {
                let detail = item.description();
                let [name, purpose, line] =
                    [&item.bot.role.name, &item.bot.role.purpose, &detail].map(|s| Field::of(s));
                let names = [
                    (&name, Place::Name),
                    (&purpose, Place::About),
                    (&line, Place::About),
                    (&word, Place::About),
                ];
                Some((Hit::of(query, &names)?, (item, detail)))
            })
            .collect();
        bots.sort_by_key(|(hit, _)| *hit);
        Section::of("Bots", "See more bots", most, bots, |(item, detail)| {
            let detail = match item.new_suggestions() {
                Some(new) => format!("{new} · {detail}"),
                None => detail,
            };
            let visit = crate::bots::Visit::home(item.bot.id, item.bot.cwd.clone());
            let row = PaletteRow {
                tag: item.status(),
                key: Some(Id::new(item.bot.id)),
                ..PaletteRow::new(&item.bot.role.name, detail)
            };
            (Jump::Bot(visit), row)
        })
    }

    /// Orca's Actions & Settings: the commands with their keys, the pages of the settings and
    /// each single setting.
    fn found_actions(&self, ctx: &egui::Context, query: &Query, most: usize) -> Section {
        enum Action<'a> {
            Command(Command, Vec<Chord>),
            Setting(&'static Setting),
            Own(&'a Project, &'static str),
        }
        let commands = shortcuts::listed(&self.settings.shortcuts)
            .into_iter()
            .filter_map(|(command, keys)| {
                let title = Field::of(command.title());
                let hit = Hit::of(query, &[(&title, Place::Name)])?;
                let action = Action::Command(command, keys);
                self.palette_lists(ctx, command)
                    .then_some((hit.intent(), action))
            });
        let settings = SETTINGS.iter().filter_map(|setting| {
            let names = setting.names.iter().map(|(name, place)| (name, *place));
            let names: Vec<_> = names.collect();
            // The name of its page alone would list all of them.
            let own = setting.name.is_none() || query.touches(names[0].0);
            let hit = own.then(|| Hit::of(query, &names)).flatten();
            let hit = hit.map(Hit::intent).or_else(|| {
                // The words the search of the settings knows it by. Two letters are in most.
                let known = |name| setting.pane.matches_setting(name, &query.whole);
                (query.whole.len() > 2 && setting.name.is_some_and(known)).then_some(Hit::LAST)
            })?;
            Some((hit, Action::Setting(setting)))
        });
        // Those of the open project only: every project has them.
        let own = self.project.iter().flat_map(|project| {
            let page = Field::of(&format!("Settings: {}", project.name));
            rules::rows(self, project).filter_map(move |(name, words)| {
                let shown = Field::of(name);
                let names = [(&shown, Place::Name), (&page, Place::About)];
                let hit = query.touches(&shown).then(|| Hit::of(query, &names));
                let hit = hit.flatten().map(Hit::intent).or_else(|| {
                    let known = query.whole.len() > 2 && words.contains(&*query.whole);
                    known.then_some(Hit::LAST)
                })?;
                Some((hit, Action::Own(project, name)))
            })
        });
        let mut found: Vec<(Hit, Action)> = commands.chain(settings).chain(own).collect();
        // A command that fits goes before the settings, which are many: `terminal` brings New
        // terminal tab before the ten settings that start so.
        found.sort_by_key(|(hit, action)| {
            let setting = !matches!(action, Action::Command(..));
            (hit.partly, hit.inside, setting, hit.class, *hit)
        });
        Section::of(
            ACTIONS,
            "See more actions & settings",
            most,
            found,
            |action| match action {
                Action::Command(command, keys) => {
                    let keys = keys.first().map(|keys| shortcuts::said(ctx, keys));
                    let row = PaletteRow::new(command.title(), keys.unwrap_or_default());
                    (Jump::Command(command), row)
                }
                Action::Setting(Setting { pane, name, .. }) => {
                    let page = format!("Settings: {}", pane.title());
                    let row = match name {
                        Some(name) => PaletteRow::new(*name, page),
                        None => PaletteRow::new(page, ""),
                    };
                    (Jump::Settings(*pane, *name), row)
                }
                Action::Own(project, name) => {
                    let page = format!("Settings: {}", project.name);
                    let row = PaletteRow::new(name, page);
                    (Jump::ProjectSetting(project.clone(), name), row)
                }
            },
        )
    }

    /// Goes to what a row stood for.
    fn follow(&mut self, ctx: &egui::Context, jump: Jump) {
        match jump {
            Jump::More(_) => {}
            Jump::Workspace(project, path) => {
                if self.workspace.as_ref() == Some(&path) {
                    // From Tasks or another page, back to it.
                    self.page = Page::Workbench;
                } else {
                    self.next = Some(Navigation::Open(project, path));
                }
            }
            Jump::Task(target) => self.open_palette_task(ctx, target),
            Jump::Bot(visit) => self.request_bot(visit),
            Jump::Tab(target) => self.request_open_tab(target),
            Jump::Command(command) => {
                self.run_listed(ctx, command);
                self.palette_handoff(Id::new(ID));
            }
            Jump::Settings(pane, None) => self.open_settings(ctx, Some(pane)),
            Jump::Settings(pane, Some(name)) => self.open_setting(ctx, pane, name),
            Jump::ProjectSetting(project, name) => self.open_project_setting(ctx, project, name),
            Jump::Project(project) => {
                let path = project.path.clone();
                self.next = Some(Navigation::Open(project, path));
            }
            Jump::Address(url) => {
                let Some(workspace) = self.workspace.clone() else {
                    return;
                };
                let engine = &self.settings.search_engine;
                let tabs = self.benches.entry(workspace).or_default();
                match tabs.browser_pages.create(url.as_str(), engine, ctx) {
                    Ok(id) => {
                        tabs.reveal(Tab::BrowserPage(id));
                        self.page = Page::Workbench;
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            Jump::Create(project, name) => {
                self.open_worktree_form_in(Some(project));
                if let Some(Form::Worktree { branch, .. }) = &mut self.form {
                    *branch = name;
                }
            }
        }
    }
}

const ACTIONS: &str = "Actions & Settings";
