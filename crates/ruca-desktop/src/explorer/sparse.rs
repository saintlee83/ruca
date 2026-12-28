//! A sparse checkout has one real workspace and several possible roots for
//! the file tree. Keep every row and editor relative to the real workspace.
use super::{Explorer, copy};
use crate::{
    Desktop, controls,
    egui::{self, Ui},
    icons::Icon,
    job::Job,
    theme,
};
use cap_std::fs::Dir;
use ruca_workspace::reach;
use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[cfg(test)]
pub(crate) mod tests;

const ROOT: &str = "Repository root";
const MAX_ROOTS: usize = 512;
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Default)]
struct Choices {
    directories: Vec<PathBuf>,
    note: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct Scope {
    checked: bool,
    pending: Option<Job<Option<Choices>>>,
    choices: Option<Choices>,
    pub(super) root: PathBuf,
    /// The root chosen last, which the tree changes to once it is read.
    pub(super) next: Option<PathBuf>,
    back: Option<PathBuf>,
    reset_selection: bool,
}

impl Scope {
    pub(super) fn invalidate(&mut self) {
        self.checked = false;
    }

    /// Follow an explicitly revealed search result or tab outside the chosen
    /// subtree. The previous choice remains a single click away.
    pub(super) fn reveal(&mut self, path: &Path) {
        self.next.take_if(|next| !path.starts_with(next));
        if !self.root.as_os_str().is_empty() && !path.starts_with(&self.root) {
            self.back = Some(std::mem::take(&mut self.root));
            self.reset_selection = true;
        }
    }

    pub(super) fn missing_root(&mut self) {
        self.root.clear();
        self.back = None;
        self.reset_selection = true;
    }

    pub(super) fn switch(&mut self, root: PathBuf) {
        self.reset_selection |= self.root != root;
        self.root = root;
        self.next = None;
        self.back = None;
    }

    /// The root shown and the one it changes to.
    pub(super) fn chosen(&self) -> Vec<PathBuf> {
        let next = self.next.iter();
        next.chain([&self.root]).cloned().collect()
    }
}

/// Git for reading at `path`: the repository there cannot name a program for it to start as its
/// file monitor.
pub(crate) fn command(path: &Path) -> Command {
    let mut command = ruca_workspace::git_program(path);
    command
        .arg("-C")
        .arg(path)
        .args(["-c", "core.quotePath=false", "-c", "core.fsmonitor=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_SHALLOW_FILE",
    ] {
        command.env_remove(key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

/// [`command`] for what compares the files of the workspace: nor can the repository name one as
/// a filter.
pub(crate) fn comparing(path: &Path) -> io::Result<Command> {
    let mut command = command(path);
    command.args(ruca_workspace::comparison::filters::off(path, true)?.options);
    Ok(command)
}

/// Git exposes presets for future worktrees separately from the actual sparse
/// list of this checkout. Only read the latter. The installed Git can lack -z
/// for sparse-checkout list, so omit quoted paths instead of guessing escapes.
pub(crate) fn git(path: &Path, args: &[&str]) -> io::Result<(bool, Vec<u8>)> {
    read(command(path).args(args))
}

pub(crate) fn read(command: &mut Command) -> io::Result<(bool, Vec<u8>)> {
    let mut child = command.spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped stdout")
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes);
    let status = child.wait()?;
    read?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(
            "The sparse folder list is too large to display.",
        ));
    }
    Ok((status.success(), bytes))
}

fn safe_folder(line: &[u8]) -> Option<&Path> {
    let entry = std::str::from_utf8(line).ok()?;
    if entry.len() > 4096
        || entry.contains([':', '\\', '"'])
        || entry.chars().any(char::is_control)
        || entry.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || ruca_workspace::spelling::is_git(part.as_ref())
        })
    {
        return None;
    }
    Some(Path::new(entry))
}

fn discover(workspace: &Path, root: &Dir) -> io::Result<Option<Choices>> {
    copy::same_root(root, workspace)?;
    let (ok, data) = git(
        workspace,
        &[
            "config",
            "--bool",
            "--get-regexp",
            r"^core\.sparsecheckout(cone)?$",
        ],
    )?;
    let (mut sparse, mut cone) = (false, false);
    if ok {
        for line in String::from_utf8_lossy(&data).lines() {
            match line.split_once(' ') {
                Some(("core.sparsecheckout", value)) => sparse = value == "true",
                Some(("core.sparsecheckoutcone", value)) => cone = value == "true",
                _ => {}
            }
        }
    }
    if !sparse {
        return Ok(None);
    }
    let mut choices = Choices::default();
    if !cone {
        choices.note =
            Some("This checkout uses file patterns. The folder picker requires cone mode.");
        return Ok(Some(choices));
    }
    let (ok, list) = git(workspace, &["sparse-checkout", "list"])?;
    if !ok {
        return Err(io::Error::other(
            "Could not read the sparse checkout folders.",
        ));
    }
    let mut dirs = BTreeSet::new();
    for (index, line) in list
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .enumerate()
    {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if index >= MAX_ROOTS {
            choices.note = Some("Only the first 512 sparse folders were checked.");
            break;
        }
        if let Some(path) = safe_folder(line)
            && copy::folder(root, path).is_ok()
        {
            dirs.insert(path.to_owned());
        } else {
            choices.note = Some("Some folders are missing, linked, or cannot be displayed safely.");
        }
    }
    choices.directories = dirs.into_iter().collect();
    Ok(Some(choices))
}

impl Explorer {
    pub(crate) fn display_root(&self) -> &Path {
        &self.scope.root
    }

    fn set_root(&mut self, path: &Path) -> io::Result<()> {
        if !path.as_os_str().is_empty() {
            if !self
                .scope
                .choices
                .as_ref()
                .is_some_and(|list| list.directories.iter().any(|dir| dir == path))
            {
                return Err(io::Error::other(
                    "Choose a folder listed for this sparse checkout.",
                ));
            }
            reach::answers(&self.path)?;
            // Check again after the menu click. A path can become a symlink
            // or disappear between discovery and the user's choice.
            copy::same_root(&self.root, &self.path)?;
            copy::folder(&self.root, path)?;
            self.failed.remove(path);
            self.due.insert(path.to_owned());
            if !self.folders.contains_key(path) {
                // The tree stays on what it shows until there is something to change to.
                self.scope.next = Some(path.to_owned());
                return Ok(());
            }
        }
        self.scope.switch(path.to_owned());
        Ok(())
    }

    fn choice_id(&self) -> egui::Id {
        egui::Id::new(("explorer-sparse-directory", &self.path))
    }

    fn poll_scope(&mut self, ctx: &egui::Context, idle: bool) -> io::Result<()> {
        if !idle {
            return Ok(());
        }
        if let Some(result) = self.scope.pending.as_ref().and_then(Job::poll) {
            self.scope.pending = None;
            if (result.as_ref()).is_err_and(|e| e.kind() == io::ErrorKind::TimedOut) {
                // Its disk does not answer: the root stays, and is asked for again.
                self.scope.checked = false;
            }
            if self.scope.checked {
                let was_sparse = self.scope.choices.is_some();
                self.scope.choices = match result {
                    Ok(choices) => choices,
                    Err(error) => {
                        self.scope.choices = None;
                        self.set_root(Path::new(""))?;
                        return Err(error);
                    }
                };
                let id = self.choice_id();
                let Some(choices) = &self.scope.choices else {
                    if was_sparse {
                        ctx.data_mut(|d| d.remove::<PathBuf>(id));
                        self.set_root(Path::new(""))?;
                    }
                    return Ok(());
                };
                let valid = |path: &Path| choices.directories.iter().any(|dir| dir == path);
                self.scope.back = self.scope.back.take().filter(|previous| valid(previous));
                let saved = ctx.data(|d| d.get_temp::<PathBuf>(id));
                let target = if was_sparse {
                    self.scope.next.as_ref().unwrap_or(&self.scope.root).clone()
                } else if let Some(saved) = saved {
                    saved
                } else if choices.directories.len() == 1 && choices.note.is_none() {
                    choices.directories[0].clone()
                } else {
                    PathBuf::new()
                };
                if !target.as_os_str().is_empty() && !valid(&target) {
                    ctx.data_mut(|d| d.remove::<PathBuf>(id));
                    self.set_root(Path::new(""))?;
                } else if self.scope.next.as_ref().unwrap_or(&self.scope.root) != &target {
                    self.set_root(&target)?;
                }
            }
        }
        if !self.scope.checked && self.scope.pending.is_none() {
            let path = self.path.clone();
            let root = self.root.try_clone()?;
            self.scope.checked = true;
            self.scope.pending = Some(Job::on(ctx, &self.path, move || discover(&path, &root)));
        }
        Ok(())
    }

    fn show_scope(&mut self, ui: &mut Ui, idle: bool) -> io::Result<()> {
        self.poll_scope(ui.ctx(), idle)?;
        let Some(choices) = &self.scope.choices else {
            return Ok(());
        };
        let root = self.display_root();
        let mut choice = None;
        let palette = theme::palette(ui.ctx());
        controls::bar(ui, 30., 8., palette.sidebar, |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            if choices.directories.is_empty() {
                ui.label(egui::RichText::new("Sparse checkout").size(12.).weak());
            } else {
                ui.add_enabled_ui(idle, |ui| {
                    if let Some(back) = &self.scope.back {
                        let label = format!("Back to {}", back.display());
                        if controls::small_icon_button(ui, Icon::ArrowLeft, &label).clicked() {
                            choice = Some(back.clone());
                        }
                    } else if !root.as_os_str().is_empty()
                        && controls::small_icon_button(ui, Icon::FolderTree, ROOT).clicked()
                    {
                        choice = Some(PathBuf::new());
                    }
                    let label = if root.as_os_str().is_empty() {
                        ROOT.to_owned()
                    } else {
                        root.display().to_string()
                    };
                    let picker = egui::ComboBox::from_id_salt("explorer-sparse-root")
                        .width((ui.available_width() - 30.).max(64.))
                        .height(300.)
                        .truncate()
                        .selected_text(egui::RichText::new(&label).size(12.))
                        .show_ui(ui, |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            for path in std::iter::once(Path::new(""))
                                .chain(choices.directories.iter().map(PathBuf::as_path))
                            {
                                let title = if path.as_os_str().is_empty() {
                                    ROOT.to_owned()
                                } else {
                                    path.display().to_string()
                                };
                                if ui
                                    .selectable_label(path == root, title)
                                    .on_hover_text(self.path.join(path).display().to_string())
                                    .clicked()
                                {
                                    choice = Some(path.to_owned());
                                }
                            }
                        })
                        .response;
                    ui.ctx().accesskit_node_builder(picker.id, |node| {
                        node.set_label("Explorer root");
                        node.set_value(label.clone());
                    });
                    picker.on_hover_text(label);
                });
            }
            let about =
                controls::small_icon_button(ui, Icon::named("Info"), "About sparse checkout scope");
            egui::Popup::menu(&about).show(|ui| {
                ui.set_width(272.);
                ui.strong("Sparse checkout");
                ui.label("The picker changes the view. Git keeps the same files checked out.");
                ui.weak(
                    "Repository root includes parent files. Search covers the workspace on disk.",
                );
                if let Some(note) = choices.note {
                    ui.colored_label(palette.status_warning, note);
                }
            });
        });
        if let Some(path) = choice {
            self.set_root(&path)?;
            ui.ctx().data_mut(|d| d.insert_temp(self.choice_id(), path));
        }
        Ok(())
    }
}

impl Explorer {
    /// Reveals a path that is then selected, also where another folder than the workspace's was
    /// shown as the root: that change clears no selection.
    pub(crate) fn reveal_selected(&mut self, path: &Path) {
        self.reveal(path);
        self.scope.reset_selection = false;
    }
}

impl Desktop {
    pub(crate) fn sparse_explorer_toolbar(&mut self, ui: &mut Ui) {
        if !self.is_git() {
            return;
        }
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let idle =
            self.renaming_entry.is_none() && self.prompt.is_none() && !self.file_copy.pasting();
        if let Err(error) = explorer.show_scope(ui, idle) {
            self.error = Some(error.to_string());
        }
        if std::mem::take(&mut explorer.scope.reset_selection) {
            self.tree_selection.clear();
            self.tree_anchor = None;
            self.tree_keys = false;
        }
    }
}
