//! Where each agent looks for skills: the one list of these folders, for the Skills page, Manage
//! installs and the `/` list of a chat. The rules are those of Claude Code 2.1.358, Codex 0.180,
//! Copilot 1.0.129, OpenCode 1.19.6 and Gemini CLI 0.74.1, tried out.
//! Folders that an agent's own settings add are in `named`.
use super::codex_plugins::{MAX_DEPTH, main_checkout};
use ruca_sessions::chat::{Provider, shell_env};
use ruca_workspace::{canonical_path, simplified_path, skill_copy::Place};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The agents that read skills, in the order they are named.
pub(super) const AGENTS: [Provider; 5] = [
    Provider::Claude,
    Provider::Codex,
    Provider::Copilot,
    Provider::OpenCode,
    Provider::Gemini,
];

/// The folder that all of them but Claude read.
const SHARED: &str = ".agents/skills";

/// How many folders below a skills folder `agent` finds a skill, and whether it also takes one that
/// is inside another. Copilot and OpenCode look deeper, but no deeper than this here.
pub(super) fn reach(agent: Provider) -> (usize, bool) {
    match agent {
        Provider::Claude | Provider::Gemini => (1, true),
        Provider::Copilot => (MAX_DEPTH, false),
        _ => (MAX_DEPTH, true),
    }
}

/// The user's own folders that skills are looked for under.
#[derive(Clone, Default)]
pub(crate) struct Own {
    pub home: Option<PathBuf>,
    /// Where the variables of the agents put what is otherwise in the home folder. A relative one
    /// is another folder in each place an agent runs in, so nothing is looked for or copied there,
    /// nor in the home folder, where the agent does not look.
    pub(super) claude: Option<PathBuf>,
    pub(super) codex: Option<PathBuf>,
    pub(super) copilot: Option<PathBuf>,
    /// `XDG_CONFIG_HOME`, for OpenCode, and the folder it reads besides.
    pub(super) config: Option<PathBuf>,
    pub(super) open_code: Option<PathBuf>,
    /// What Gemini takes for the home folder.
    pub(super) gemini: Option<PathBuf>,
    /// `COPILOT_SKILLS_DIRS`: more folders, with commas between them.
    pub(super) copilot_skills: Option<String>,
    /// `OPENCODE_CONFIG`, one more file of settings, and `OPENCODE_CONFIG_CONTENT`, their text.
    pub(super) open_code_file: Option<PathBuf>,
    pub(super) open_code_given: Option<String>,
}

/// The value that an agent of a chat finds in `name`: one lent from the login shell goes before
/// that of this process.
pub(super) fn variable(name: &str) -> Option<OsString> {
    shell_env::lent(name).or_else(|| std::env::var_os(name))
}

impl Own {
    /// To be asked on the window's thread, where a test has its own home folder.
    pub fn found() -> Self {
        let moved = |name| {
            (!cfg!(test))
                .then(|| variable(name).map(PathBuf::from))
                .flatten()
                .filter(|folder| !folder.as_os_str().is_empty())
        };
        let text = |name| moved(name)?.into_os_string().into_string().ok();
        Self {
            home: crate::terminal::home_folder(None, ""),
            claude: moved("CLAUDE_CONFIG_DIR"),
            codex: moved("CODEX_HOME"),
            copilot: moved("COPILOT_HOME"),
            config: moved("XDG_CONFIG_HOME"),
            open_code: moved("OPENCODE_CONFIG_DIR"),
            gemini: moved("GEMINI_CLI_HOME"),
            copilot_skills: text("COPILOT_SKILLS_DIRS"),
            open_code_file: moved("OPENCODE_CONFIG"),
            open_code_given: text("OPENCODE_CONFIG_CONTENT"),
        }
    }

    #[cfg(test)]
    pub fn at(home: &Path) -> Self {
        Self {
            home: Some(home.to_owned()),
            ..Self::default()
        }
    }

    /// The same for a chat whose account has a folder of its own.
    pub fn with(mut self, agent: Provider, folder: PathBuf) -> Self {
        match agent {
            Provider::Claude => self.claude = Some(folder),
            Provider::Codex => self.codex = Some(folder),
            _ => {}
        }
        self
    }

    fn folder(&self, moved: &Option<PathBuf>, usual: &str) -> Option<PathBuf> {
        let usual = || Some(self.home.as_ref()?.join(usual));
        moved
            .clone()
            .or_else(usual)
            .filter(|folder| folder.is_absolute())
    }

    /// The folder `agent` keeps what is its own in.
    pub(super) fn of(&self, agent: Provider) -> Option<PathBuf> {
        match agent {
            Provider::Claude => self.folder(&self.claude, ".claude"),
            Provider::Codex => self.folder(&self.codex, ".codex"),
            Provider::Copilot => self.folder(&self.copilot, ".copilot"),
            Provider::OpenCode => Some(self.folder(&self.config, ".config")?.join("opencode")),
            Provider::Gemini => Some(self.folder(&self.gemini, "")?.join(".gemini")),
            Provider::Unsupported => None,
        }
    }

    /// The skills folders of `agent`. Of two skills with one name it takes that of the first, but
    /// OpenCode either, as it comes, and Codex both.
    pub(super) fn places(&self, agent: Provider, project: &Project) -> Vec<Place> {
        // Those of the user come after those of the project, but with Claude.
        let (mut places, mut user) = (vec![], vec![]);
        let own = self.of(agent);
        let mut add = |base: &Option<PathBuf>, folders: &[&'static str]| {
            user.extend(base.iter().flat_map(|base| {
                folders.iter().map(move |folder| Place {
                    base: base.clone(),
                    folder,
                    confined: false,
                })
            }));
        };
        match agent {
            Provider::Claude => places = self.claude_places(project, "skills", ".claude/skills"),
            Provider::Codex => {
                // The ones Codex brings itself are in a hidden folder.
                add(&own, &["skills", "skills/.system"]);
                add(&self.home, &[SHARED]);
                let folders = [SHARED, ".codex/skills"];
                let levels = project.levels(false).iter();
                places
                    .extend(levels.flat_map(|level| folders.map(|folder| confined(level, folder))));
            }
            Provider::Copilot => {
                add(&own, &["skills"]);
                // It is not read when a variable names another folder for Copilot.
                if own == self.folder(&None, ".copilot") {
                    add(&self.home, &[SHARED]);
                }
                for folder in [".github/skills", SHARED, ".claude/skills"] {
                    let levels = project.levels(true).iter();
                    places.extend(levels.map(|level| confined(level, folder)));
                    // The home folder is one more level then, only not for Claude's skills.
                    let home = self.home.as_ref().filter(|_| project.home);
                    let home = home.filter(|_| folder != ".claude/skills");
                    places.extend(home.map(|home| Place {
                        confined: false,
                        ..confined(home, folder)
                    }));
                }
            }
            Provider::OpenCode => {
                let hidden = [".opencode/skills", ".opencode/skill"];
                add(&own, &["skills", "skill"]);
                add(
                    &self.folder(&self.open_code, ".opencode"),
                    &["skills", "skill"],
                );
                add(&self.home, &hidden);
                add(&self.home, &[".claude/skills", SHARED]);
                let folders = [hidden[0], hidden[1], ".claude/skills", SHARED];
                let levels = project.levels(true).iter();
                places
                    .extend(levels.flat_map(|level| folders.map(|folder| confined(level, folder))));
            }
            Provider::Gemini => {
                let folders = [SHARED, ".gemini/skills"];
                add(&self.folder(&self.gemini, ""), &folders);
                // It looks in no folder above the one it runs in.
                let level = project.levels.first().into_iter();
                places
                    .extend(level.flat_map(|level| folders.map(|folder| confined(level, folder))));
            }
            Provider::Unsupported => {}
        }
        places.extend(user);
        // A folder that is the user's own and the project's counts as the user's.
        let own = places.iter().filter(|place| !place.confined);
        let own: Vec<_> = own.map(Place::path).collect();
        let mut known = BTreeSet::new();
        places.retain(|place| {
            let path = place.path();
            !(place.confined && own.contains(&path)) && known.insert(path)
        });
        places
    }

    /// Where Claude keeps its skills or its commands: in the folder `own` of the user's, and below
    /// `folder` in the project.
    pub(super) fn claude_places(
        &self,
        project: &Project,
        own: &'static str,
        folder: &'static str,
    ) -> Vec<Place> {
        let user = self.of(Provider::Claude).map(|base| Place {
            base,
            folder: own,
            confined: false,
        });
        // A linked worktree without the folder has that of the main checkout, which a bare
        // repository does not have.
        let top = project.top().filter(|top| !top.join(folder).exists());
        let main = top
            .and_then(|top| main_checkout(top))
            .filter(|main| main.join(".git").is_dir());
        let main = main.map(|main| confined(simplified_path(&main), folder));
        let levels = project.levels(true).iter();
        user.into_iter()
            .chain(levels.map(|level| confined(level, folder)))
            .chain(main)
            .collect()
    }

    /// The folders that a skill can be copied into, each with the agents that read it there. One
    /// that reads the shared folder is not offered its own beside it: Gemini complains at each start
    /// of a skill that is in both, and OpenCode takes either of the two.
    pub(super) fn targets(&self, project: &Project) -> Vec<(Place, Vec<Provider>)> {
        let all = AGENTS.map(|agent| (agent, self.places(agent, project)));
        let mut targets: Vec<(Place, Vec<Provider>)> = vec![];
        for (agent, places) in &all {
            for confined in [false, true] {
                let here = places.iter().filter(|place| {
                    // Nothing is written above the workspace.
                    let above = Some(&place.base) != project.levels.first();
                    place.confined == confined && !(confined && above)
                });
                let own = matches!(agent, Provider::Claude | Provider::Codex)
                    || !here.clone().any(|place| place.folder == SHARED);
                let own =
                    |folder| own && ["skills", ".claude/skills", ".codex/skills"].contains(&folder);
                for place in here.filter(|place| place.folder == SHARED || own(place.folder)) {
                    let path = place.path();
                    if targets.iter().any(|(known, _)| known.path() == path) {
                        continue;
                    }
                    let reads = |places: &[Place]| places.iter().any(|this| this.path() == path);
                    let readers = all.iter().filter(|(_, places)| reads(places));
                    let readers = readers.map(|(agent, _)| *agent).collect();
                    targets.push((place.clone(), readers));
                }
            }
        }
        targets.sort_by_key(|(place, _)| (place.confined, place.folder == SHARED));
        targets
    }
}

/// A folder of the project at `level`, which a copy must not leave.
fn confined(level: &Path, folder: &'static str) -> Place {
    Place {
        base: level.to_owned(),
        folder,
        confined: true,
    }
}

/// The folders whose files belong to the project of a workspace, the nearest first: up to the top
/// of its repository, but not the home folder or one above it.
#[derive(Default)]
pub(super) struct Project {
    pub levels: Vec<PathBuf>,
    /// They are in a repository, which can also begin at the home folder or above it.
    pub repository: bool,
    /// The next folder above them is the home folder, or the workspace is that.
    pub home: bool,
}

impl Project {
    /// Looks at the disk: not for the window's thread.
    pub fn of(workspace: &Path, home: Option<&Path>) -> Self {
        let mut project = Self::default();
        let home = home.and_then(|home| canonical_path(home).ok());
        let Ok(real) = canonical_path(workspace) else {
            project.levels.push(workspace.to_owned());
            return project;
        };
        for folder in real.ancestors() {
            // What is there is the user's own.
            if Some(folder) == home.as_deref() {
                project.home = true;
                project.repository = folder.ancestors().any(|above| above.join(".git").exists());
                break;
            }
            project.levels.push(folder.to_owned());
            if folder.join(".git").exists() {
                project.repository = true;
                break;
            }
        }
        // By the path it was opened with, as everywhere else in the window.
        if let Some(first) = project.levels.first_mut() {
            *first = workspace.to_owned();
        }
        project
    }

    /// The top of the repository, if it is one of the levels.
    pub fn top(&self) -> Option<&PathBuf> {
        let within = self.repository && !self.home;
        self.levels.last().filter(|_| within)
    }

    /// The folders an agent looks in. `above`: also above a workspace that is in no repository.
    fn levels(&self, above: bool) -> &[PathBuf] {
        match self.repository || above {
            true => &self.levels,
            false => &self.levels[..self.levels.len().min(1)],
        }
    }
}

#[cfg(test)]
mod tests;
