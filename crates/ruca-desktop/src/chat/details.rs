//! Orca's details row under a chat's composer: the machine, the folder and the branch picker.
use crate::{
    controls,
    icons::{self, Icon},
    job::Job,
    review::{self, Branch, SwitchTo},
    theme, toast,
};
use eframe::egui::{self, Color32, RichText, Ui};
use std::{
    cell::RefCell,
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

/// The workspace as its card names it, Main checkout or Worktree (none for a plain folder,
/// whose icon says so), and the branch or the commit checked out.
pub(crate) struct Details {
    pub name: String,
    pub kind: Option<&'static str>,
    pub branch: Option<String>,
    pub head: Option<String>,
    /// An agent works in this workspace, in any of its tabs.
    pub working: bool,
    pub shared: Rc<RefCell<Shared>>,
}

/// What a finished switch did: the branch, and what to say.
type Switched = (String, String);

/// What the rows of all chats share: a switch goes on when its chat is closed.
#[derive(Default)]
pub(crate) struct Shared {
    machine: Option<String>,
    naming: Option<Job<String>>,
    /// The checkout whose branches are listed.
    path: PathBuf,
    reading: Option<Job<Listing>>,
    listing: Option<Result<Listing, String>>,
    query: String,
    switching: Option<(PathBuf, Job<Switched>)>,
}

struct Listing {
    /// Without a remote's branch that has its local one listed.
    branches: Vec<Branch>,
    /// Why Git may not switch now, and whether uncommitted changes are the only reason.
    blocker: Option<(String, bool)>,
}

/// The name the user gave this computer, else its host name.
fn machine_name() -> io::Result<String> {
    #[cfg(target_os = "macos")]
    {
        let named = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output();
        if let Ok(out) = named
            && let name = String::from_utf8_lossy(&out.stdout).trim().to_owned()
            && !name.is_empty()
        {
            return Ok(name);
        }
    }
    host_name()
}

pub(crate) fn host_name() -> io::Result<String> {
    #[cfg(unix)]
    {
        let mut name = [0u8; 256];
        // SAFETY: the buffer is writable for one byte more than the length given.
        if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let end = name.iter().position(|b| *b == 0).unwrap_or(0);
        Ok(String::from_utf8_lossy(&name[..end]).into_owned())
    }
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").map_err(io::Error::other)
    }
}

impl Shared {
    fn machine(&mut self, ctx: &egui::Context) -> Option<&str> {
        if self.machine.is_none() {
            let job = self
                .naming
                .get_or_insert_with(|| Job::start(ctx, machine_name));
            // A computer without a name leaves its place in the row empty.
            self.machine = job.poll().map(Result::unwrap_or_default);
        }
        self.machine.as_deref().filter(|name| !name.is_empty())
    }

    fn read(&mut self, ctx: &egui::Context, path: &Path) {
        self.path = path.to_owned();
        self.listing = None;
        self.query.clear();
        let path = path.to_owned();
        self.reading = Some(Job::start(ctx, move || {
            let mut branches = review::branches(&path)?;
            let local: HashSet<_> = (branches.iter().filter(|b| !b.remote))
                .map(|b| b.name.clone())
                .collect();
            branches.retain(|b| !(b.remote && local.contains(b.local_name())));
            Ok(Listing {
                branches,
                blocker: review::switch_blocker(&path, false)?,
            })
        }));
    }

    fn switch(&mut self, ctx: &egui::Context, target: SwitchTo) {
        let path = self.path.clone();
        let online = review::at_work(ctx, &path);
        let job = Job::start(ctx, move || {
            // The files may have changed since the menu opened.
            if let Some((why, dirty)) = review::switch_blocker(&path, true)?
                && !(dirty && matches!(target, SwitchTo::New(_)))
            {
                return Err(io::Error::other(why));
            }
            let said = target.switch(&path, Some(&online))?;
            Ok((target.name().to_owned(), said))
        });
        self.switching = Some((self.path.clone(), job));
    }

    /// The switch that ended since last asked, with its checkout.
    pub(crate) fn finished(&mut self) -> Option<(PathBuf, io::Result<Switched>)> {
        let result = self.switching.as_ref()?.1.poll()?;
        let (path, _) = self.switching.take()?;
        Some((path, result))
    }

    /// Orca's branch picker: the current branch, the others by name, and a new one.
    fn menu(&mut self, ui: &mut Ui, path: &Path, current: &str, wait: Option<&str>) {
        ui.set_width(300.0);
        if self.path != path {
            self.read(ui.ctx(), path);
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.listing = Some(result.map_err(|e| e.to_string()));
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Search branches")
                .desired_width(f32::INFINITY),
        );
        let p = theme::palette(ui.ctx());
        let listing = match &self.listing {
            Some(Ok(listing)) => listing,
            Some(Err(error)) => {
                ui.colored_label(p.destructive, error);
                return;
            }
            None => {
                crate::motion::spinner(ui);
                return;
            }
        };
        let wait = self
            .switching
            .is_some()
            .then_some("Wait for the branch switch to finish.")
            .or(wait);
        let blocker = listing.blocker.as_ref();
        if let Some(why) = wait.or(blocker.map(|(why, _)| why.as_str())) {
            ui.label(RichText::new(why).size(12.0).color(p.muted_foreground));
        }
        let free = wait.is_none() && blocker.is_none();
        let name = self.query.trim();
        let wanted = name.to_lowercase();
        let branches = &listing.branches;
        let mut chosen = None;
        ui.horizontal(|ui| {
            ui.add(icons::widget(Icon::Check, 12.0, p.muted_foreground));
            ui.add(egui::Label::new(current).truncate());
            if controls::small_icon_button(ui, Icon::Copy, "Copy branch name").clicked() {
                toast::copy(ui.ctx(), current, "branch name");
            }
        });
        let rows: Vec<_> = branches
            .iter()
            .filter(|b| {
                b.name != current && !b.elsewhere && b.name.to_lowercase().contains(&wanted)
            })
            .collect();
        let area = egui::ScrollArea::vertical()
            .max_height(280.0)
            .min_scrolled_height(280.0);
        controls::button_rows(ui, area, &rows, |ui, branch| {
            let row = egui::Button::new(&branch.name).truncate();
            let row = if branch.remote {
                row.shortcut_text("remote")
            } else {
                row
            };
            let row = ui.add_enabled(free, row);
            if row.clicked() {
                chosen = Some(branch.target(branches));
            }
            row
        });
        let taken = branches.iter().any(|b| b.local_name() == name);
        if !name.is_empty() && !name.contains(char::is_whitespace) && !taken {
            // A new branch starts here, so uncommitted changes stay as they are.
            let free = wait.is_none() && blocker.is_none_or(|(_, dirty)| *dirty);
            let label = format!("Create branch {name} from {current}");
            if ui
                .add_enabled(free, egui::Button::new(label).truncate())
                .clicked()
            {
                chosen = Some(SwitchTo::New(name.to_owned()));
            }
        }
        if let Some(target) = chosen {
            self.switch(ui.ctx(), target);
            ui.close();
        }
    }
}

fn part(ui: &mut Ui, icon: Icon, text: RichText, ink: Color32, label: String) -> egui::Response {
    let button = egui::Button::image_and_text(icons::widget(icon, 12.0, ink), text.color(ink));
    let button = ui.add(button.frame(false).truncate());
    button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    button
}

fn copied(button: egui::Response, tip: &str, value: &str) {
    let button = button.on_hover_text(tip);
    if button.clicked() {
        button.ctx.copy_text(value.to_owned());
        toast::info(&button.ctx, "Copied");
    }
}

impl Details {
    /// The folder and a commit are named for what they copy when clicked, with more on hover.
    /// `turn` is whether this chat's own agent works.
    pub(super) fn show(&self, ui: &mut Ui, cwd: &Path, turn: bool) {
        let ink = ui.visuals().weak_text_color();
        let mut shared = self.shared.borrow_mut();
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            let width = ui.available_width();
            let identified = self.branch.is_some() || self.head.is_some();
            // A narrow row keeps the branch, then the folder, as Orca's does.
            if width >= if identified { 512.0 } else { 384.0 }
                && let Some(machine) = shared.machine(ui.ctx())
            {
                ui.add(icons::widget(Icon::Server, 12.0, ink));
                let text = controls::truncated(ui, machine, theme::sans(11.0), ink, 160.0);
                ui.label(text).on_hover_text(machine);
            }
            if !identified || width >= 384.0 {
                let kind = self.kind.map(|k| format!(" · {k}")).unwrap_or_default();
                let text = RichText::new(format!("{}{kind}", self.name)).size(11.0);
                let label = format!("Copy {}", self.name);
                let button = ui
                    .scope(|ui| {
                        ui.set_max_width(224.0);
                        part(ui, Icon::Folder, text, ink, label)
                    })
                    .inner;
                copied(button, &cwd.display().to_string(), &self.name);
            }
            if let Some(branch) = &self.branch {
                let text = RichText::new(branch).monospace().size(11.0);
                let label = format!("Switch branch: {branch}");
                let button = part(ui, Icon::GitBranch, text, ink, label).on_hover_text(branch);
                if button.clicked() {
                    shared.read(ui.ctx(), cwd);
                }
                let wait = if turn {
                    Some("Wait for this chat's turn to finish.")
                } else {
                    self.working.then_some("Wait for the agent to finish.")
                };
                // The menu holds a text field, so a click inside must not close it.
                egui::Popup::menu(&button)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| shared.menu(ui, cwd, branch, wait));
            } else if let Some(head) = &self.head {
                let short = head.get(..7).unwrap_or(head);
                let shown = format!("Commit {short} (not a branch)");
                let text = RichText::new(&shown).monospace().size(11.0);
                let button = part(ui, Icon::GitCommit, text, ink, format!("Copy {shown}"));
                let tip =
                    format!("Detached HEAD at {short}. You are viewing a commit, not a branch.");
                copied(button, &tip, head);
            }
        });
    }
}

#[cfg(test)]
mod tests;
