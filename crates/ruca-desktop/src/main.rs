#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod activity;
#[cfg(unix)]
mod agent_hooks;
mod agent_list;
mod agent_marks;
mod app_menu;
mod artifacts;
mod automations;
mod blame;
mod board;
mod bots;
mod browser;
mod catalog_recovery;
mod chat;
mod chat_recovery;
mod checks_panel;
mod cli_requests;
#[cfg(test)]
#[path = "../../ruca-sessions/tests/fixtures/codex_question.rs"]
mod codex_question;
mod conflicts;
mod controls;
mod creation;
mod diff;
#[cfg(target_os = "macos")]
mod dock_badge;
mod document;
mod editor_text;
mod explorer;
mod file_icons;
mod find;
mod focus;
mod fold_words;
mod fonts;
mod format;
mod github_refresh;
mod history;
mod icons;
mod image_decode;
#[cfg(test)]
mod input_method_tests;
mod issues;
mod job;
mod launch;
#[cfg(target_os = "macos")]
mod lifecycle;
mod links;
mod local_base;
mod login_path;
mod lucide;
#[cfg(target_os = "macos")]
mod mac_menu;
mod markdown;
#[cfg(test)]
mod narrow_tests;
use ruca_workspace::file_metadata;
mod motion;
mod navigation;
mod new_markdown;
mod notify;
mod onboarding;
mod open_files;
mod picker;
mod plugins;
mod ports;
#[cfg(all(test, unix))]
#[path = "../../ruca-sessions/tests/fixtures/program.rs"]
mod program;
mod provision;
mod pulls;
mod quit_all;
mod rail;
mod reach;
mod recipes;
mod reconnect;
mod refused_folder;
mod regions;
mod remote;
mod review;
mod right_sidebar;
mod search;
mod settings;
mod shortcuts;
mod side_room;
mod sidebar;
mod single_instance;
mod skills;
mod split;
mod start_failure;
mod startup;
mod state;
mod status_bar;
mod storage_notice;
mod tabs;
mod terminal;
mod terminal_import;
mod terminal_owners;
mod terminal_session;
mod terminal_themes;
mod text_menu;
mod theme;
mod toast;
mod tray;
mod unsaved_files;
mod unsent;
mod updated_on_disk;
mod updates;
mod watch;
mod window_bounds;
mod workbench;

use eframe::egui;
use explorer::Explorer;
use job::Job;
use navigation::Navigation;
use ruca_terminal::agents::{Agent, installed};
use ruca_workspace::agent_preferences::Preferences;
use ruca_workspace::workspace_meta::Metadata;
use ruca_workspace::{Project, ProjectKind, Store, Workspace};
use side_room::Side;
use start_failure::StartFailure;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use tabs::Tab;
use terminal::Terminal;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

fn main() -> eframe::Result {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--workspace-browser")) {
        if let Err(e) = browser::run() {
            eprintln!("ruca browser: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if ruca_sessions::run_worker_if_requested() {
        return Ok(());
    }
    // Command-line probes must not restore a window, a terminal, or a
    // profile. Worker and browser entry points are handled above.
    let mut background = false;
    if let Some(arg) = std::env::args_os().nth(1) {
        const USAGE: &str =
            "Usage: ruca-desktop [--help | --version | --background | FOLDER | FILE | LINK]";
        match arg.to_str() {
            Some("--version" | "-V") => {
                println!("ruca-desktop {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!("Open the Ruca desktop application.\n\n{USAGE}");
                return Ok(());
            }
            // `ruca open`: start without taking the focus.
            Some("--background") => background = true,
            Some(option) if option.starts_with("--") => {
                eprintln!("Unsupported desktop option. {USAGE}");
                std::process::exit(2);
            }
            // Preserve native launch arguments such as macOS -psn_*.
            _ => (),
        }
    }
    let open = std::env::args_os()
        .nth(1)
        .filter(|arg| !arg.is_empty() && !arg.as_encoded_bytes().starts_with(b"-"))
        .map(|arg| open_files::Open::argument(&arg));
    // Windows launches the protocol handler outside the sending process's environment.
    #[cfg(windows)]
    if !notify::windows::select_profile(open.as_ref()) {
        return Ok(());
    }
    // Before an upgrade can put another one in its place.
    let program = ruca_workspace::program::remember().ok();
    // An error is reported in the window.
    let mut store = Store::open_default();
    let mut instance = None;
    if let Ok(found) = &store {
        let limit = ruca_sessions::desktop::ANSWER_LIMIT;
        match single_instance::claim(found.profile_dir(), open.as_ref(), limit, background) {
            Ok(single_instance::Claim::Owner(owner)) => instance = Some(*owner),
            Ok(single_instance::Claim::HandedOver) => return Ok(()),
            Ok(single_instance::Claim::Unguarded(e)) => {
                eprintln!("ruca-desktop: one window per profile is not ensured: {e}");
            }
            Err(e) => store = Err(e),
        }
    }
    // What terminals that still run from before find, too.
    #[cfg(unix)]
    if let Ok(found) = &store
        && let Err(e) = ruca_workspace::program::path()
            .and_then(|own| ruca_sessions::own_programs::claim(found.profile_dir(), &own))
    {
        eprintln!("ruca-desktop: `ruca` is not ready for terminals and agents: {e}");
    }
    let run = || run_desktop(store, instance, open, background, program);
    #[cfg(target_os = "macos")]
    let result = {
        open_files::mac::install();
        lifecycle::run(run)
    };
    #[cfg(not(target_os = "macos"))]
    let result = run();
    if matches!(result, Err(eframe::Error::AppCreation(_))) {
        // The window has said why.
        std::process::exit(1);
    }
    result
}

fn run_desktop(
    store: io::Result<Store>,
    instance: Option<single_instance::Instance>,
    open: Option<open_files::Open>,
    background: bool,
    program: Option<&'static ruca_workspace::program::Installed>,
) -> eframe::Result {
    #[cfg(target_os = "macos")]
    let icon_png = include_bytes!("../assets/ruca-macos.png");
    #[cfg(not(target_os = "macos"))]
    let icon_png = include_bytes!("../assets/ruca.png");
    let icon =
        eframe::icon_data::from_png_bytes(icon_png).expect("embedded ruca icon must be a PNG");
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(window_bounds::APP_ID)
            .with_icon(icon)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0])
            // The top bars run under a see-through title bar, beside the window buttons.
            .with_fullsize_content_view(cfg!(target_os = "macos"))
            .with_titlebar_shown(!cfg!(target_os = "macos"))
            .with_title_shown(!cfg!(target_os = "macos")),
        ..Default::default()
    };
    // The window comes back as it was left, so the profile it opens is read before it is made.
    if let Ok(store) = &store {
        let window = state::Saved::load(store.profile_dir()).0.window;
        window_bounds::install(&mut options, window);
    }
    if background {
        options.viewport = options.viewport.with_active(false);
        #[cfg(target_os = "macos")]
        {
            use egui_winit::winit::platform::macos::EventLoopBuilderExtMacOS;
            options.event_loop_builder = Some(Box::new(|builder| {
                builder.with_activate_ignoring_other_apps(false);
            }));
        }
    }
    // Said on the terminal at once: there may be no display for the window.
    let mut closed = store.as_ref().err().map(StartFailure::new);
    let mut failed = None;
    eframe::run_native(
        "ruca",
        options,
        Box::new(|cc| {
            // The prior owner has finished flushing. Move state before a new
            // window can restore an editor or start the draft workers.
            ruca_workspace::reach::be_quick(reach::LIMIT);
            let mut reconnected = None;
            let store = store.and_then(|store| {
                reconnected = reconnect::before_window(&store, instance.is_some())?;
                Ok(store)
            });
            let mut desktop = match store.and_then(Desktop::new) {
                Ok(desktop) => desktop,
                Err(e) => {
                    configure_style(&cc.egui_ctx);
                    let failure = closed.take().unwrap_or_else(|| StartFailure::new(&e));
                    failed = Some(e);
                    // Lets go of the profile too: once it is repaired, another start opens it.
                    return Ok(Box::new(failure));
                }
            };
            #[cfg(target_os = "macos")]
            {
                desktop.window_close = lifecycle::WindowClose::native();
                desktop.mac_menu = mac_menu::Bar::install(&cc.egui_ctx);
            }
            // Full screen would switch to the window's own space.
            desktop.fullscreen_pending &= !background;
            desktop.prepare_window(&cc.egui_ctx);
            if let Some(message) = reconnected {
                toast::info(&cc.egui_ctx, message);
            }
            // Work on Ruca replaces a debug build all the time.
            let watched = program.filter(|_| !cfg!(debug_assertions));
            desktop.updated_on_disk = updated_on_disk::Watch::of(watched);
            ruca_sessions::chat::shell_env::choose(&desktop.settings.chat_shell_variables);
            // A PowerShell profile can run programs. On Windows it is read only on request.
            if !cfg!(windows) {
                let ctx = cc.egui_ctx.clone();
                ruca_sessions::chat::shell_env::read(move || ctx.request_repaint());
            }
            // Only here: the host, the command line and workers have no use of the user's login.
            ruca_workspace::accounts::gh_sign_in::use_in_window(
                ruca_sessions::chat::shell_env::variable,
            );
            notify::routes::load(&cc.egui_ctx, &desktop.saved.notification_links);
            #[cfg(windows)]
            notify::windows::install_profile(&cc.egui_ctx, desktop.store.profile_dir());
            desktop.instance = instance;
            if let Some(instance) = &mut desktop.instance {
                #[cfg(windows)]
                instance.publish_window(cc);
                instance.listen(&cc.egui_ctx);
            }
            #[cfg(unix)]
            {
                let on = desktop.wants_agent_hooks();
                desktop.agent_hooks.start(on, desktop.store.profile_dir());
            }
            #[cfg(target_os = "macos")]
            notify::introduce(&cc.egui_ctx, &mut desktop.settings);
            if let Some(open) = open {
                desktop.open_launched(&cc.egui_ctx, open);
            }
            Ok(Box::new(desktop))
        }),
    )?;
    failed.map_or(Ok(()), |e| Err(eframe::Error::AppCreation(e.into())))
}

fn system_cjk_font() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let paths: [PathBuf; 1] = ["/System/Library/Fonts/AppleSDGothicNeo.ttc".into()];
    #[cfg(target_os = "windows")]
    let paths =
        [
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("Fonts/malgun.ttf"),
        ];
    #[cfg(target_os = "linux")]
    let paths: [PathBuf; 5] = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc".into(),
        "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc".into(),
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc".into(),
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc".into(),
        "/usr/share/fonts/truetype/nanum/NanumGothic.ttf".into(),
    ];
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let paths: [PathBuf; 0] = [];
    paths.into_iter().find(|p| p.is_file())
}

/// Keep the bundled terminal faces separate from the editor and UI defaults.
fn app_fonts(
    terminal: Option<egui::FontData>,
    editor: Option<egui::FontData>,
) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Geist".into(),
        egui::FontData::from_static(include_bytes!("../assets/Geist.ttf")).into(),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "Geist".into());
    let cjk = system_cjk_font().and_then(|path| std::fs::read(path).ok());
    if let Some(font) = cjk.map(egui::FontData::from_owned).filter(fonts::opens) {
        fonts.font_data.insert("System CJK".into(), font.into());
        for family in fonts.families.values_mut() {
            family.push("System CJK".into());
        }
    }
    terminal::register_fonts(&mut fonts, terminal);
    if let Some(font) = editor {
        fonts.font_data.insert("Editor".into(), font.into());
        let mut chain = vec!["Editor".to_owned()];
        chain.extend(fonts.families[&egui::FontFamily::Monospace].iter().cloned());
        fonts
            .families
            .insert(egui::FontFamily::Name(theme::EDITOR_FAMILY.into()), chain);
    }
    fonts
}

/// Opens `path` in the system's default app for it.
pub(crate) fn open_with_default_app(ctx: &egui::Context, path: &Path) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut command = std::process::Command::new(program);
    command.arg(path).stdout(std::process::Stdio::null());
    // Explorer reports a failure even when it opened the file.
    sidebar::launch(ctx, command, path, cfg!(windows));
}

fn configure_style(ctx: &egui::Context) {
    configure_shared_style(ctx);
    ctx.set_fonts(app_fonts(None, None));
}

fn configure_shared_style(ctx: &egui::Context) {
    terminal::install_image_paste(ctx);
    text_menu::install(ctx);
    egui_extras::install_image_loaders(ctx);
    image_decode::install(ctx);
    theme::apply(ctx, None, None);
    // The zoom keys are the app's: a terminal in focus takes them for its font.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

/// What fills the window beside the sidebars, as Orca's active view: the workbench with its
/// tabs, or one of the pages the sidebar leads to. Settings covers the sidebars too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Page {
    #[default]
    Workbench,
    Settings,
    Tasks,
    Automations,
    /// Orca's Skills page.
    Skills,
    /// Orca's Artifacts page.
    Artifacts,
}

// One form shows at a time, so the larger variant's size costs nothing worth a box.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
enum Form {
    Project {
        /// Orca's steps: how the project is added.
        step: AddStep,
        /// The folder to add, or the parent folder a clone or a new project goes in.
        path: String,
        /// The repository to clone.
        url: String,
        /// The new project's folder name.
        name: String,
    },
    Worktree {
        /// The project the worktree is made in, Orca's Project.
        project: Project,
        /// Orca's Workspace name, shown in the sidebar; the branch is made from it unless one
        /// is given under Advanced.
        name: String,
        branch: String,
        path: String,
        /// The agent the first terminal runs; `None` is a shell.
        agent: Option<&'static str>,
        /// The ref the branch starts from; empty is the project's default.
        base: String,
        /// What the agent is asked first; empty starts it idle.
        prompt: String,
        /// The project's setup script as it was shown, and what to do with it.
        setup: Option<SetupChoice>,
        /// The worktree the new one is a child of, in Orca's lineage.
        parent: Option<PathBuf>,
        /// The project's sparse checkout preset the worktree checks out; none is all of it.
        sparse: Option<String>,
        /// Orca's Note, kept on the new workspace.
        note: String,
        /// The agent starts in Full access. Off when the prompt came from a GitHub issue,
        /// which its author wrote: it is then a choice made for this launch.
        full_access: bool,
        /// The prompt came from a GitHub issue.
        from_issue: bool,
        source: creation::Source,
        /// Orca's Existing branch: the worktree checks out a branch the repository has.
        existing_branch: bool,
        /// Orca's More options under Advanced is open, and whether it held a value last frame:
        /// a value that arrives opens it, so none is created unseen.
        more: (bool, bool),
    },
}

fn read_username() -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["config", "--get", "user.name"])
        .output()
        .ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// The branch a new worktree goes on: the one typed, a name that is only the prefix counting
/// as none; else the prefix and the workspace name in a branch's spelling; else the prefix and
/// an automatic `workspace-` name from `stamp`.
fn branch_for(name: &str, typed: &str, prefix: &str, stamp: u64) -> String {
    let typed = typed.trim();
    if !typed.is_empty() && typed != prefix.trim() {
        return typed.to_owned();
    }
    let mut slug = String::new();
    // Orca keeps the letters and digits of every language, an accent or a vowel sign with its
    // letter, composed as Git stores them.
    for c in name.trim().chars().flat_map(char::to_lowercase).nfc() {
        let kept = if is_combining_mark(c) {
            !is_invisible_mark(c)
                && slug.ends_with(|c: char| c.is_alphanumeric() || is_combining_mark(c))
        } else {
            c.is_alphanumeric() || matches!(c, '/' | '.' | '_')
        };
        if kept {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    // What Git refuses in a branch's name goes: an empty part, dots at an edge or in a row, and
    // `.lock` at the end.
    let slug = slug
        .split('/')
        .map(|part| {
            let mut part = part.trim_matches(['.', '-']).to_owned();
            while part.contains("..") {
                part = part.replace("..", ".");
            }
            match part.strip_suffix(".lock") {
                Some(rest) => format!("{rest}-lock"),
                None => part,
            }
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if slug.is_empty() {
        format!("{prefix}workspace-{:x}", stamp & 0xffff)
    } else {
        format!("{prefix}{slug}")
    }
}

/// Selects how the character before it looks, and shows nothing itself, as in an emoji.
fn is_invisible_mark(c: char) -> bool {
    matches!(c, '\u{34f}' | '\u{180b}'..='\u{180f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

/// Orca's New sparse preset and Edit sparse preset, under the dialog's Sparse checkout: a
/// name and directories, one a line, with Browse for folders of the repository. Gives the
/// preset to save, once it reads well.
fn preset_editor(
    ui: &mut egui::Ui,
    editing: &mut Option<(Option<String>, String, String)>,
    presets: &BTreeMap<String, Vec<String>>,
    project: &Project,
) -> Option<(Option<String>, String, Vec<String>)> {
    let (original, name, dirs) = editing.as_mut()?;
    let id = ui
        .id()
        .with(("preset-editor-open", &project.path, &*original));
    let pass = ui.ctx().cumulative_pass_nr();
    let opened = ui.data_mut(|d| {
        let last = d.get_temp::<u64>(id);
        d.insert_temp(id, pass);
        last.is_none_or(|previous| previous + 1 < pass)
    });
    let mut saved = None;
    let mut done = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        let title = if original.is_some() {
            "Edit sparse preset"
        } else {
            "New sparse preset"
        };
        ui.label(egui::RichText::new(title).strong());
        // Undo stays with the fields of this preset.
        ui.add(
            egui::TextEdit::singleline(name)
                .id(id.with("name"))
                .hint_text("Preset"),
        );
        ui.label(egui::RichText::new("Directories").size(12.0).weak());
        ui.add(
            egui::TextEdit::multiline(dirs)
                .id(id.with("directories"))
                .font(egui::TextStyle::Monospace)
                .hint_text("src\ndocs")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        let list: Vec<String> = dirs
            .lines()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
            .collect();
        let taken = presets.contains_key(name.trim()) && original.as_deref() != Some(name.trim());
        let problem = if list.is_empty() {
            Some("Add at least one directory.".to_owned())
        } else if taken {
            Some(format!("A preset named “{}” already exists.", name.trim()))
        } else {
            None
        };
        if let Some(problem) = &problem {
            ui.label(
                egui::RichText::new(problem)
                    .size(12.0)
                    .color(ui.visuals().error_fg_color),
            );
        }
        ui.horizontal(|ui| {
            if let Some(folder) = picker::folder(
                &ui.button("Browse…"),
                ("sparse-preset", &project.path, &*original),
                Some(&project.path),
            ) && let Ok(inside) = folder.strip_prefix(&project.path)
            {
                if !dirs.is_empty() && !dirs.ends_with('\n') {
                    dirs.push('\n');
                }
                dirs.push_str(&inside.to_string_lossy());
            }
            let ready = problem.is_none() && !name.trim().is_empty();
            let save = controls::primary_button(ui, ready, "Save preset");
            if opened {
                save.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
            }
            if save.clicked() {
                saved = Some((original.clone(), name.trim().to_owned(), list.clone()));
                done = true;
            }
            if controls::ghost_button(ui, true, "Cancel").clicked() {
                done = true;
            }
        });
    });
    if done {
        *editing = None;
    }
    saved
}

/// Orca's compact property row under the Create workspace dialog's Advanced: the key in a
/// column of its own, the control beside it and labelled by it, and a rule under both.
fn property_row<R>(
    ui: &mut egui::Ui,
    key: &str,
    control: impl FnOnce(&mut egui::Ui, egui::Id) -> R,
) -> R {
    let p = theme::palette(ui.ctx());
    let row = ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 38.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(38.0);
            ui.spacing_mut().item_spacing.x = 10.0;
            // A picker's value starts where a field's text does, as Orca's line up.
            ui.spacing_mut().button_padding.x = 4.0;
            // Orca's values show no edge or fill until hovered or focused.
            let v = ui.visuals_mut();
            v.text_edit_bg_color = Some(egui::Color32::TRANSPARENT);
            v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
            v.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
            v.widgets.hovered.bg_stroke = egui::Stroke::NONE;
            v.widgets.hovered.weak_bg_fill = p.wash(0.04);
            let key = ui.allocate_ui_with_layout(
                egui::vec2(96.0, 28.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(96.0);
                    let text = egui::RichText::new(key)
                        .size(12.0)
                        .color(p.muted_foreground);
                    ui.add(egui::Label::new(text).selectable(false).truncate())
                },
            );
            control(ui, key.inner.id)
        },
    );
    let rule = row.response.rect.bottom();
    ui.painter()
        .hline(ui.max_rect().x_range(), rule, p.hairline());
    row.inner
}

/// The project's setup script as the dialog shows it: where it comes from, whether it runs
/// first, and Orca's Always trust, which keeps that choice for the script's next worktrees.
#[derive(Clone)]
pub(crate) struct SetupChoice {
    script: String,
    source: &'static str,
    run: bool,
    trust: bool,
    wait: bool,
    /// The dialog opened Advanced for it once.
    seen: bool,
}

/// The key the failed creation's Reopen draft is read back under.
const REOPEN_DRAFT: &str = "reopen-workspace-draft";
/// The key of Orca's Session restore failed toast's Restart now.
const RESTORE_FAILED: &str = "session-restore-failed";

/// Why a new project's name will not do, as Orca checks it: empty, a path rather than a
/// folder name, or a folder already in the parent, which `taken` says of the parent and the folder.
fn project_name_problem(
    name: &str,
    parent: &str,
    taken: impl FnOnce(&Path, PathBuf) -> bool,
) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if name.contains(['/', '\\']) || name == "." || name == ".." {
        return Some("Use a folder name, not a path.".to_owned());
    }
    let folder = provision::expand_home(parent);
    (!parent.trim().is_empty() && taken(&folder, folder.join(name)))
        .then(|| format!("A folder named {name} is already there."))
}

/// Orca's ways to add a project: the start, cloning, creating, and the question of opening a
/// folder that is not a Git repository.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddStep {
    Start,
    Clone,
    Create,
    Folder,
}

/// A worktree the dialog asked for, with the terminal it opens on.
struct NewWorktree {
    opening: creation::Opening,
    project: Project,
    source: creation::Source,
    branch: String,
    /// Where it goes, if that was typed.
    path: Option<PathBuf>,
    /// The ref it starts from; none is the project's base.
    base: Option<String>,
    /// The first terminal's command, and the title it is given.
    argv: Vec<std::ffi::OsString>,
    title: Option<String>,
    /// The worktree it is a child of, and the sparse checkout preset it uses.
    parent: Option<PathBuf>,
    sparse: Option<String>,
    /// The note it is made with, and the name it goes by in the sidebar.
    note: String,
    name: String,
    /// Ruca made the branch's name up, and may replace it after the first prompt.
    made_up: bool,
    /// It checks out a branch the repository already has, instead of a new one.
    existing: bool,
}

/// Where a new worktree goes under Orca's workspace directory: in a folder named after the
/// project when asked, then one named after the branch, with its slashes as dashes. None
/// without a directory set, which leaves the place to the store, and for a relative one in a bare
/// repository, whose own folder is no place for worktrees.
fn workspace_destination(
    settings: &state::Settings,
    project: &Project,
    branch: &str,
) -> Option<PathBuf> {
    let root = provision::expand_home(&settings.workspace_directory);
    let bare = || {
        let of = project.clone();
        ruca_workspace::reach::within(&project.path, move || of.is_bare()).unwrap_or(false)
    };
    if root.as_os_str().is_empty() || !root.has_root() && bare() {
        return None;
    }
    // Orca's relative workspace directory is a folder inside each project.
    let mut place = project.path.join(&root);
    if settings.folder_per_project && root.has_root() {
        place.push(&project.name);
    }
    let name: String = branch
        .chars()
        .map(|c| if c == '/' || c == '\\' { '-' } else { c })
        .collect();
    place.push(name.trim_matches('-'));
    Some(place)
}

/// A command that runs the project's setup script and then becomes `argv`, or the user's
/// shell when there is none. The script runs as it was shown; a script that exits ends the
/// session, where what it printed stays to be read. Before an agent that is there begins, the
/// window is told so by a sequence that no terminal shows.
fn after_setup(script: &str, argv: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let then = if argv.is_empty() {
        "exec \"${SHELL:-/bin/sh}\""
    } else {
        "command -v \"$1\" >/dev/null && printf '\\033]7501;setup=over\\007'\nexec \"$@\""
    };
    let script = format!("{script}\n{then}");
    let mut command: Vec<std::ffi::OsString> =
        ["/bin/sh", "-c", &script, "sh"].map(Into::into).into();
    command.extend(argv);
    command
}

/// The agent's own command when [`after_setup`] runs a setup script before it.
fn without_setup(argv: &[std::ffi::OsString]) -> &[std::ffi::OsString] {
    match argv {
        [sh, c, _, name, agent @ ..] if sh == "/bin/sh" && c == "-c" && name == "sh" => agent,
        _ => argv,
    }
}

/// Address and search syntax use slashes even when the filesystem uses backslashes.
fn slash_path(path: &Path) -> std::borrow::Cow<'_, str> {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    if path.contains('\\') {
        return std::borrow::Cow::Owned(path.replace('\\', "/"));
    }
    path
}

/// The directory a clone of `url` is named after: its last segment without `.git`.
fn clone_name(url: &str) -> Option<&str> {
    let name = url
        .trim()
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\', ':'])
        .next()?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    (!name.is_empty() && name != "." && name != "..").then_some(name)
}

/// The installed agents the menus offer: without the hidden ones, the default first.
fn offered(installed: &[Agent], preferences: &Preferences) -> Vec<Agent> {
    let shown = |agent: &&Agent| !preferences.disabled_tui_agents.contains(agent.id);
    let mut list: Vec<Agent> = installed.iter().filter(shown).cloned().collect();
    list.sort_by_key(|agent| preferences.default_tui_agent.as_deref() != Some(agent.id));
    list
}

/// The agent's command with the arguments the user set for it, and then its prompt.
// shortcut: the arguments are split at spaces, give them quoting when one needs a space.
/// What starts each agent in Orca's Full access, Orca's default for agents: it never asks
/// before edits or commands. Settings may give an agent other arguments, or none.
pub(crate) fn full_access_arguments(agent: &str) -> &'static str {
    match agent {
        "claude" | "codebuddy" | "openclaude" | "qoder" | "qoder-cn" | "antigravity" => {
            "--dangerously-skip-permissions"
        }
        "codex" => "--dangerously-bypass-approvals-and-sandbox",
        "aider" => "--yes-always",
        "amp" => "--dangerously-allow-all",
        "kiro" => "--trust-all-tools",
        "cline" => "--auto-approve true",
        "continue" => "--allow *",
        "kimi" => "--auto",
        "zcode" => "--mode yolo",
        "mistral-vibe" => "--agent auto-approve",
        "qwen-code" => "--approval-mode yolo",
        "grok" => "--permission-mode bypassPermissions",
        "devin" => "--permission-mode bypass --respect-workspace-trust false",
        "droid" => "--auto high",
        "autohand" => "--unrestricted",
        "gemini" | "crush" | "command-code" | "cursor" | "muse" | "rovo" | "hermes" | "copilot"
        | "ante" | "trae" => "--yolo",
        _ => "",
    }
}

fn agent_argv(
    agent: &Agent,
    settings: &state::Settings,
    prompt: Option<&str>,
) -> io::Result<Vec<std::ffi::OsString>> {
    agent_argv_with(agent, settings, prompt, true)
}

/// The agent's command, in Full access or, with `full_access` off, without its bypass of
/// approvals: none of Orca's default, and the configured arguments without it.
fn agent_argv_with(
    agent: &Agent,
    settings: &state::Settings,
    prompt: Option<&str>,
    full_access: bool,
) -> io::Result<Vec<std::ffi::OsString>> {
    let mut argv = agent.argv(prompt)?;
    // After the agent's own arguments, before what carries the prompt.
    let at = agent.command().len();
    // An agent the settings say nothing of starts in Full access, as in Orca.
    let bypass = full_access_arguments(agent.id);
    let extra = match (settings.agent_arguments.get(agent.id), full_access) {
        (Some(args), true) => args.clone(),
        (None, true) => bypass.to_owned(),
        (Some(args), false) if !bypass.is_empty() => args.replace(bypass, " "),
        (Some(args), false) => args.clone(),
        (None, false) => String::new(),
    };
    argv.splice(at..at, extra.split_whitespace().map(Into::into));
    // Orca's binary path: the agent's program where PATH does not find it.
    if let Some(path) = settings
        .agent_paths
        .get(agent.id)
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        && let Some(first) = argv.first_mut()
    {
        *first = path.into();
    }
    // Orca's environment overrides, set by `env` so that a session needs nothing more.
    let env: Vec<_> = settings
        .agent_env
        .get(agent.id)
        .into_iter()
        .flatten()
        .filter(|(name, _)| env_name(name))
        .map(|(name, value)| std::ffi::OsString::from(format!("{name}={value}")))
        .collect();
    if !env.is_empty() {
        let mut with = vec![std::ffi::OsString::from("/usr/bin/env")];
        with.extend(env);
        with.append(&mut argv);
        argv = with;
    }
    Ok(argv)
}

/// Whether `name` can name an environment variable: a letter or `_`, then letters, digits
/// and `_`.
fn env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

struct Creation {
    /// Workspaces open here whose folder was gone when this began.
    gone: Vec<PathBuf>,
    opening: creation::Opening,
    project: Project,
    branch: String,
    progress: creation::Progress,
    /// What the first terminal of the new worktree runs; empty is a shell.
    argv: Vec<std::ffi::OsString>,
    /// What that terminal is called when its command does not say: a setup script runs
    /// under a shell's name.
    title: Option<String>,
    result: job::Job<creation::Made>,
}

/// Unplaced running sessions reopen in launch order within their own workspace.
fn running_sessions(mut sessions: Vec<ruca_sessions::Info>) -> Vec<ruca_sessions::Uuid> {
    sessions.retain(|s| s.state == ruca_sessions::State::Running);
    sessions.sort_by_key(|s| s.created_ms);
    sessions.iter().map(|s| s.id).collect()
}

/// A session being started on a worker thread.
struct Launch {
    workspace: PathBuf,
    /// A new tab is reserved immediately. A split follows its original pane.
    target: workbench::LaunchTarget,
    /// The new pane takes the place of the one it is started beside, whose session ended.
    replaces: bool,
    /// Repeated Continue in CLI requests join a pending launch.
    source: Option<ruca_sessions::TerminalChat>,
    /// The command that resumes a session from an agent's own file: a repeated request
    /// joins the pending launch.
    resumes: Option<Vec<std::ffi::OsString>>,
    /// The name the pane goes by instead of its program's.
    title: Option<String>,
    /// Only a claimed, fresh tab may receive the saved command.
    quick: Option<state::QuickCommand>,
    /// A failed or cancelled launch must leave its review notes unsent.
    review_notes: Option<review::Delivery>,
    /// The same for the chosen comments of a pull request that its prompt quotes.
    taken: Option<pulls::Taken>,
    result: job::Job<Terminal>,
}

struct Desktop {
    store: Store,
    /// Sessions and chats of the same profile as `store`.
    sessions: ruca_sessions::Store,
    appearance: Option<ruca_workspace::Appearance>,
    projects: Vec<Project>,
    /// Orca's project groups, in the sidebar's order.
    groups: Vec<ruca_workspace::groups::Group>,
    project: Option<Project>,
    workspaces: Vec<Workspace>,
    metadata: BTreeMap<PathBuf, Metadata>,
    archived: Vec<Workspace>,
    workspace: Option<PathBuf>,
    explorer: Option<Explorer>,
    /// The tab strip of each workspace opened in this window.
    benches: HashMap<PathBuf, tabs::Tabs>,
    /// The strips of `benches` that are still read.
    fillings: HashMap<PathBuf, workbench::Filling>,
    legacy_pane_owners: BTreeMap<ruca_sessions::Uuid, String>,
    sidebar_open: bool,
    right_sidebar_open: bool,
    /// How the sidebars give way in a narrow window.
    side_room: side_room::SideRoom,
    /// The front tab the strip last showed, to scroll to it when it changes.
    revealed: Option<(PathBuf, usize)>,
    /// The window state as last read from or written to the profile.
    saved: state::Saved,
    /// Orca's Session restore failed: the saved state could not be read, so nothing is written
    /// over it until a restart; the notice is shown once.
    save_locked: bool,
    restore_notice: bool,
    window_writes: state::WindowWrites,
    /// This process's hold on the profile; absent in tests.
    instance: Option<single_instance::Instance>,
    saved_at: std::time::Instant,
    settings: state::Settings,
    /// Native full screen waits until the first window has appeared.
    fullscreen_pending: bool,
    #[cfg(target_os = "macos")]
    window_close: lifecycle::WindowClose,
    #[cfg(target_os = "macos")]
    window_view: Option<objc2::rc::Retained<objc2_app_kit::NSView>>,
    #[cfg(target_os = "macos")]
    mac_menu: Option<mac_menu::Bar>,
    app_menu: app_menu::AppMenu,
    quit_all: quit_all::QuitAll,
    tray: tray::Tray,
    activity: right_sidebar::Activity,
    review: review::Review,
    /// The user said that Ruca may end without the text that was not sent.
    unsent_let_go: bool,
    /// What the Source Control agent of this window has at work.
    agent_runs: std::sync::Arc<review::Runs>,
    /// The task lists for the workspace last shown in Tasks.
    tasks: issues::Tasks,
    project_tasks: issues::scope::Scope,
    /// The editor's find bar while it is open.
    find: Option<find::Find>,
    quick_open: Option<search::QuickOpen>,
    /// Only a recovered source with no file is tied to one open document ID.
    symbol_history: Vec<(terminal::Source, Option<u64>)>,
    search: search::Search,
    ports: ports::Ports,
    checks: checks_panel::Checks,
    folder_tools: right_sidebar::folder::Panel,
    /// The file the explorer last opened its folders for.
    shown_file: Option<PathBuf>,
    /// A file and the line the editor shows once that file is in front.
    reveal_line: Option<(PathBuf, usize)>,
    /// When the editor's text last changed, until those edits are saved by themselves.
    edited_at: Option<std::time::Instant>,
    disk_change: workbench::DiskChange,
    /// The saved file the editor last drew and the line its cursor was on.
    caret: Option<(PathBuf, u32)>,
    blame: blame::Blame,
    usage: status_bar::Usage,
    storage_notice: storage_notice::Monitor,
    cleanup: sidebar::cleanup::Cleanup,
    /// The activity totals the settings page shows, and when they were read.
    stats: Option<(std::time::Instant, ruca_workspace::activity_stats::Summary)>,
    reading_stats: Option<Job<ruca_workspace::activity_stats::Summary>>,
    /// Terminal themes of another program that are being imported.
    importing_themes: Option<Job<Vec<terminal_themes::CustomTheme>>>,
    terminal_import: terminal_import::Pending,
    /// The command whose new keys the settings page is waiting for.
    rebinding: Option<(shortcuts::Command, Option<usize>)>,
    keybindings: shortcuts::Keybindings,
    /// Orca's shortcut search and status filter on the shortcuts page.
    shortcut_search: String,
    shortcut_filter: &'static str,
    /// Orca's double-tap of a modifier, followed from frame to frame.
    taps: shortcuts::Taps,
    /// Orca's Mission Control check: the keys macOS keeps for itself, read since the
    /// shortcuts page opened, and the read under way.
    mission_control: Option<Vec<(egui::Modifiers, egui::Key)>>,
    mission_control_read: shortcuts::Probe,
    /// The settings page's diagnostics: when they were read, for which workspace.
    diagnostics: Option<(std::time::Instant, Option<PathBuf>, Vec<settings::Check>)>,
    diagnosing: Option<(Option<PathBuf>, job::Job<Vec<settings::Check>>)>,
    /// The workspaces in the order they were opened, and the one that is open among them.
    visited: Vec<(Project, PathBuf)>,
    visited_at: usize,
    /// When every terminal was last looked at, and whether any was still running then.
    polled_at: std::time::Instant,
    sessions_live: bool,
    /// Reads what the terminals print beside the frames. Tests read it themselves, but for those
    /// of this.
    reader: Option<std::sync::Arc<terminal_session::Reader>>,
    /// What goes on where the window has no tab.
    unopened: activity::Unopened,
    sleeping: sidebar::sleeping::Presence,
    /// Whether the window follows changes made on disk; flow tests change files themselves
    /// and turn it on only to check this.
    follows_disk: bool,
    /// The workspace a watch was last asked for, the watch if it started, and when its
    /// changes were last taken in.
    watched: Option<PathBuf>,
    watch: Option<watch::Watch>,
    watched_at: std::time::Instant,
    /// The Markdown files shown rendered instead of as source.
    previews: std::collections::HashSet<PathBuf>,
    /// Only visible image tabs keep a decoder and GPU texture.
    pictures: HashMap<PathBuf, image_decode::Playback>,
    markdown: egui_commonmark::CommonMarkCache,
    browser: browser::Browser,
    updates: updates::Updates,
    updated_on_disk: updated_on_disk::Watch,
    remote: remote::Remote,
    next: Option<Navigation>,
    file_launched: Option<job::Job<open_files::Ready>>,
    floating: open_files::Floating,
    installer: settings::install::Installer,
    bot_request: Option<bots::request::Review>,
    chat_panes: HashMap<PathBuf, chat::Chat>,
    chat_naming: chat::naming::Naming,
    workspace_naming: creation::naming::Naming,
    chat_text: chat::drafts::Window,
    unsaved_files: unsaved_files::Keeper,
    history: terminal_session::History,
    session_starts: Vec<Launch>,
    /// The agents the menus offer, and every agent found installed.
    agents: Vec<Agent>,
    installed_agents: Vec<Agent>,
    agent_preferences: Preferences,
    #[cfg(unix)]
    agent_hooks: agent_hooks::Hooks,
    form: Option<Form>,
    /// The one that was open when Ruca was asked to end, until that is answered.
    form_aside: Option<Form>,
    native_picker: Option<picker::Pending>,
    /// The one-time note about the workspace cards is open.
    cards_intro: bool,
    /// The Markdown document being exported as a PDF.
    pdf_export: Option<markdown::pdf::Export>,
    project_picker: Option<egui::Id>,
    folder_look: Option<provision::looking::FolderLook>,
    name_look: provision::looking::NameLook,
    prompt: Option<sidebar::Prompt>,
    markdown_dialog: Option<new_markdown::Dialog>,
    /// The worktrees of every project, by project path, as last read in the background.
    listings: HashMap<PathBuf, sidebar::Listing>,
    readings: sidebar::Readings,
    reach: reach::Reach,
    /// A sidebar placement awaiting its atomic catalog write.
    ordering: Option<job::Job<sidebar::Placement>>,
    listings_stale: bool,
    /// The open project's active and archived worktrees being read again, and whose they are.
    rows_job: Option<(Project, job::Job<sidebar::Rows>)>,
    rows_stale: bool,
    /// What the worktree chosen for deletion holds, looked up before the dialog asks.
    removal: Option<(Project, job::Job<sidebar::Look>)>,
    adding: provision::adding::Adding,
    /// The branch search of the new worktree form that runs, and the project and text it is for.
    base_search: Option<(PathBuf, String, job::Job<Vec<String>>)>,
    /// What that form fetched last to create from.
    base_fetch: Option<std::sync::Arc<creation::base_fetch::Fetch>>,
    /// The catalog change being written and those that wait for it, in order.
    saving: Option<(sidebar::AfterSave, job::Job<()>)>,
    saves: std::collections::VecDeque<(sidebar::AfterSave, sidebar::Save)>,
    /// Projects folded in the sidebar.
    collapsed: std::collections::BTreeSet<PathBuf>,
    filter: String,
    /// The workspaces the sidebar listed last frame, in order.
    card_order: Vec<(Project, PathBuf)>,
    /// Those of them with child workspaces in the list, folded or not.
    card_parents: std::collections::BTreeSet<PathBuf>,
    /// The card whose title is being renamed in place, and the name typed so far.
    renaming: Option<(PathBuf, bool, String)>,
    /// Orca's in-card notices: a worktree whose deletion failed, and why.
    card_notices: BTreeMap<PathBuf, String>,
    /// The sort a drag switched from to Manual, which the toast's Back restores.
    manual_switch: Option<state::workspaces::Sort>,
    held_order: sidebar::held_order::HeldOrder<sidebar::held_order::Workspaces>,
    /// The jump palette's text while it is open.
    palette: Option<String>,
    jump: sidebar::palette::State,
    recent_tabs: sidebar::RecentTabs,
    /// Orca's Switch Tab while Ctrl is held: the row marked in its order.
    switcher: Option<workbench::TabSwitcher>,
    /// The keyboard's way from one part of the window to the next.
    regions: regions::Regions,
    /// Orca's workspace board drawer, what its search holds, and the cards selected on it.
    board_open: bool,
    board_search: String,
    board_selected: std::collections::BTreeSet<PathBuf>,
    /// The status a worktree asked for from a board lane's New workspace gets once made.
    create_status: Option<String>,
    /// Stable targets while a close waits for a pin, busy terminal or dirty editor.
    closing: Option<workbench::ClosingTabs>,
    return_input: Option<workbench::ReturnInput>,
    tab_ime_owner: Option<egui::Id>,
    queued_tab_switch: Option<workbench::QueuedSwitch>,
    gone_files: workbench::GoneFiles,
    /// Orca's link actions, open at the place a link was clicked; and a link waiting for the
    /// answer to where links open.
    link_actions: Option<(terminal::Link, egui::Pos2)>,
    link_asking: Option<terminal::Link>,
    /// The settings sub-page open under its section, such as General's Workspace folder.
    settings_sub: Option<&'static str>,
    /// The theme choices the style was last made from: each mode's, and its terminal's.
    themes_applied: Option<[String; 4]>,
    /// Orca's Conflict Review tab of each workspace.
    conflict_reviews: HashMap<PathBuf, conflicts::ConflictReview>,
    /// The chats open in tabs of their own, by conversation.
    conversations: HashMap<ruca_sessions::Uuid, chat::Chat>,
    /// The editor's selection as it was before a right press, which egui collapses.
    kept_selection: Option<egui::text::CCursorRange>,
    /// Orca's Git Graph tab of each workspace.
    graphs: HashMap<PathBuf, history::Graph>,
    /// The project whose settings page is open, as it is being edited.
    settings_project: Option<sidebar::ProjectPage>,
    /// The pages that were left with something that could not be saved, for when they reopen.
    unsaved_projects: Vec<sidebar::ProjectPage>,
    saving_projects: Vec<settings::project::Saving>,
    running_fork_syncs: settings::fork_sync::Running,
    /// The single setting a settings search result landed on, by name, and when it was lit.
    settings_target: Option<(String, Option<f64>)>,
    /// Orca's tree selection: the rows picked, the last one picked or moved to, a row to
    /// scroll to, and whether the tree takes its keys.
    tree_selection: Vec<PathBuf>,
    tree_anchor: Option<PathBuf>,
    tree_scroll: Option<PathBuf>,
    /// The row that was asked for from elsewhere, until the tree lists it or cannot.
    tree_sought: Option<PathBuf>,
    tree_keys: bool,
    /// The row where a range picked with Shift began, and the one it led to. It goes on only
    /// while that is still the last one picked or moved to.
    tree_range: Option<(PathBuf, PathBuf)>,
    /// How far down that one was.
    tree_row: usize,
    file_copy: right_sidebar::file_copy::FileCopy,
    note_index: workbench::note_links::NoteIndex,
    note_moves: workbench::note_moves::NoteMoves,
    note_pictures: workbench::note_pictures::NotePictures,
    /// What was renamed, moved or deleted in the explorer of the open workspace.
    tree_history: right_sidebar::steps::History,
    bin: right_sidebar::put_back::Bin,
    putting_back: Option<right_sidebar::put_back::Pending>,
    trashing: Option<right_sidebar::put_back::Trashing>,
    /// A file the editor refused, and why: Orca's Retry, Open with default app and Open
    /// anyway ask what next.
    open_failed: Option<navigation::FailedOpen>,
    /// Orca's Markdown: the table of contents shown, the section to scroll the preview to,
    /// the files previewed to the side, and the pictures given to egui.
    md_toc: bool,
    md_scroll_to: Option<usize>,
    side_previews: std::collections::HashSet<PathBuf>,
    md_images: HashMap<String, image_decode::Link>,
    /// Orca's review note being written on a Markdown selection.
    /// The editor header's name being edited in place.
    header_rename: Option<String>,
    /// The Explorer row whose name is being edited in place, and what is typed.
    renaming_entry: Option<(PathBuf, String)>,
    /// Orca's agent launch picker while it is open.
    agent_launch: Option<launch::AgentLaunch>,
    /// The logs of failed checks on their way into a prompt.
    reading_logs: Option<pulls::actions::Reading>,
    agent_fork: Option<workbench::AgentFork>,
    /// Git's user.name, once read: Orca's Git username prefix.
    git_username: Option<Option<String>>,
    reading_username: Option<Job<Option<String>>>,
    /// The group Delete group waits to be confirmed for, by id and name.
    deleting_group: Option<(String, sidebar::GroupNames)>,
    /// Orca's nested repository import while its dialog is open.
    nested: Option<sidebar::NestedImport>,
    /// Orca's sparse preset editor in the create dialog: the preset changed, if any, then its
    /// name and directories as typed.
    preset_edit: Option<(Option<String>, String, String)>,
    /// Orca's Create more, and the dialog's last draft, reopened when its worktree fails.
    create_more: bool,
    last_draft: Option<Form>,
    /// The settings' fonts, as they were last asked for.
    workspace_fonts: fonts::Workspace,
    scrollback_applied: usize,
    /// Orca's zoom overlay: what it says, and since when.
    zoom_note: Option<(String, std::time::Instant)>,
    /// What the empty workbench's landing searches for.
    landing_query: String,
    /// What the + menu's search holds, and the files it matches against.
    plus_query: String,
    plus_target: Option<(PathBuf, bool)>,
    plus_files: Option<search::FileList>,
    /// The sidebar scrolls the open workspace's card into view on its next frame.
    scroll_to_current: bool,
    /// The page the window shows beside the sidebars.
    page: Page,
    /// The session history shows over the window.
    history_open: Option<(PathBuf, bool)>,
    /// The section the settings page shows.
    settings_pane: settings::Pane,
    settings_visit: settings::Visit,
    integrations: settings::Integrations,
    /// The text the settings sections are narrowed to.
    settings_search: String,
    /// macOS's caffeinate while it holds system sleep off, and whether the screen's too.
    awake: Option<(std::process::Child, bool)>,
    /// Whether Git and the GitHub CLI run, asked once, and whether their warnings were dismissed.
    tools_run: Option<[Option<workbench::tools::Trouble>; 2]>,
    trying_tools: Option<job::Job<[Option<workbench::tools::Trouble>; 2]>>,
    git_warning_dismissed: bool,
    gh_warning_dismissed: bool,
    /// Orca's Jump to top, asked this frame, and when Reveal current last found the card.
    jump_to_top: bool,
    revealed_at: Option<std::time::Instant>,
    /// The card the keyboard is on while the workspace list has it, by its place.
    list_cursor: Option<(Project, PathBuf)>,
    list_keys: sidebar::ListKeys,
    /// The cards selected with a modifier, to be deleted together.
    picked: sidebar::picked::Picked,
    /// Orca's Add or Edit Quick Command dialog: the command's place when it is edited, and
    /// the command as typed so far.
    quick_edit: Option<(Option<usize>, state::QuickCommand)>,
    /// Parts of the window that panicked, with what they said, until Retry.
    broken_parts: std::collections::HashMap<&'static str, String>,
    /// The query in the Agents panel. Results belong to the active list request.
    agent_search: String,
    /// Orca's Clear search data, waiting for its confirmation.
    clearing_search: bool,
    /// The Automations page's state.
    automations: automations::Automations,
    /// Due automations being started, and when that was last asked.
    dispatching: Option<job::Job<automations::Pass>>,
    dispatched_at: Option<std::time::Instant>,
    /// Orca's Bots in the sidebar as last read, the New bot dialog, and the bot being
    /// renamed with the name typed so far.
    bot_list: bots::Catalog,
    composer_row: std::rc::Rc<std::cell::RefCell<chat::details::Shared>>,
    new_bot: Option<bots::NewBot>,
    renaming_bot: Option<(ruca_sessions::Uuid, String)>,
    /// Orca's Skills page.
    skills: skills::Skills,
    /// Orca's Plugins settings page.
    plugins: plugins::Plugins,
    /// Orca's Artifacts page.
    artifacts: artifacts::ArtifactsPage,
    /// Orca's onboarding, while it is open.
    onboarding: Option<onboarding::Onboarding>,
    /// When chats were last looked at for turns that finished, and the time of the last one.
    chat_watch: (Option<std::time::Instant>, u64),
    chat_completions: ruca_sessions::chat::CompletionReader,
    stopped: chat::stopped::Stopped,
    queues: chat::Queues,
    /// Orca's Activity in the sidebar's place for the projects, how it groups the threads,
    /// and whether it shows only the unread ones.
    activity_view: bool,
    inbox: activity::Inbox,
    /// What the Dock icon's badge says.
    #[cfg(target_os = "macos")]
    dock_badge: String,
    /// Orca's Agents list of the open workspace.
    agent_list: agent_list::AgentList,
    creation: Option<Creation>,
    formatting: Vec<format::Formatting>,
    creation_error: Option<String>,
    /// Workspaces that are still being made as the user asked for another, each with its draft.
    creations_aside: Vec<(Creation, Option<Form>)>,
    creation_lookup: creation::Lookup,
    waiting_setups: Vec<creation::Waiting>,
    /// Orca's card for the local base branch a creation could not update.
    local_base: local_base::LocalBase,
    /// A worktree being deleted, with its children when they go too.
    deletion: Option<sidebar::Deletion>,
    /// The saved output of its terminals, on its way out.
    record_deletions: Vec<(PathBuf, Job<()>)>,
    /// The branch it kept, offered in a toast.
    kept_branch: Option<sidebar::KeptBranch>,
    /// A repository being cloned or created.
    provision: Option<provision::Provision>,
    clone_folder: Option<provision::CloneFolder>,
    catalog_recovery: catalog_recovery::Recovery,
    chat_recovery: chat_recovery::Recovery,
    error: Option<String>,
}

/// What to notify of: the text, its place's name, its workspace and its thread.
type Quiet = (
    String,
    std::ffi::OsString,
    PathBuf,
    activity::ThreadKey,
    bool,
);

impl Desktop {
    fn new(store: Store) -> io::Result<Self> {
        let opened_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let (saved, save_locked, window_writes) = state::WindowWrites::load(store.profile_dir());
        let browser_url = saved.browser_url.clone();
        // The review notes written before the window closed come back with it.
        let notes = saved
            .review_notes
            .iter()
            .map(|(path, notes)| (PathBuf::from(path), notes.clone()))
            .collect();
        let comparisons = saved
            .review_comparisons
            .iter()
            .map(|(path, choice)| (PathBuf::from(path), choice.clone()))
            .collect();
        let collapsed = saved.collapsed.iter().map(PathBuf::from).collect();
        let inbox = activity::Inbox::after(&saved.chats_read);
        let agent_preferences = store.agent_preferences().unwrap_or_default();
        let installed_agents = installed();
        let sessions = ruca_sessions::Store::at(store.profile_dir())?;
        let mut settings = saved.settings.clone();
        let keybindings =
            shortcuts::Keybindings::open(store.profile_dir(), &mut settings.shortcuts);
        let unsaved_files = unsaved_files::Keeper::new(store.profile_dir());
        let unopened = activity::Unopened::new(saved.waited_told.clone());
        let mut app = Self {
            sessions,
            store,
            appearance: None,
            projects: vec![],
            groups: vec![],
            project: None,
            workspaces: vec![],
            metadata: Default::default(),
            archived: vec![],
            workspace: None,
            explorer: None,
            benches: HashMap::new(),
            fillings: HashMap::new(),
            legacy_pane_owners: saved.legacy_pane_owners.clone(),
            sidebar_open: !saved.sidebar_hidden,
            right_sidebar_open: !saved.right_sidebar_hidden,
            side_room: Default::default(),
            revealed: None,
            activity: if saved.source_control {
                right_sidebar::Activity::SourceControl
            } else {
                right_sidebar::Activity::Explorer
            },
            settings,
            keybindings,
            unsent_let_go: false,
            tasks: issues::Tasks::new(saved.task_view, saved.task_source),
            project_tasks: Default::default(),
            // Orca's onboarding opens by itself once, on the first launch.
            onboarding: (!cfg!(test) && !save_locked)
                .then(|| onboarding::Onboarding::first(&saved.settings))
                .flatten(),
            fullscreen_pending: saved.window.fullscreen,
            #[cfg(target_os = "macos")]
            window_close: lifecycle::WindowClose::default(),
            #[cfg(target_os = "macos")]
            window_view: None,
            #[cfg(target_os = "macos")]
            mac_menu: None,
            app_menu: app_menu::AppMenu::new(!cfg!(target_os = "macos")),
            quit_all: Default::default(),
            tray: Default::default(),
            saved,
            save_locked,
            restore_notice: save_locked,
            window_writes,
            instance: None,
            saved_at: std::time::Instant::now(),
            review: {
                let mut review = review::Review::default();
                review.notes = notes;
                review.comparisons = comparisons;
                review
            },
            agent_runs: Default::default(),
            find: None,
            quick_open: None,
            symbol_history: vec![],
            search: search::Search::default(),
            ports: ports::Ports::default(),
            checks: checks_panel::Checks::default(),
            folder_tools: Default::default(),
            shown_file: None,
            reveal_line: None,
            edited_at: None,
            disk_change: Default::default(),
            caret: None,
            blame: Default::default(),
            usage: Default::default(),
            storage_notice: Default::default(),
            cleanup: Default::default(),
            stats: None,
            reading_stats: None,
            importing_themes: None,
            terminal_import: Default::default(),
            rebinding: None,
            shortcut_search: String::new(),
            shortcut_filter: "all",
            taps: Default::default(),
            mission_control: None,
            mission_control_read: Default::default(),
            diagnostics: None,
            diagnosing: None,
            visited: vec![],
            visited_at: 0,
            polled_at: std::time::Instant::now(),
            sessions_live: false,
            reader: (!cfg!(test)).then(Default::default),
            unopened,
            sleeping: Default::default(),
            follows_disk: !cfg!(test),
            watched: None,
            watch: None,
            watched_at: std::time::Instant::now(),
            previews: Default::default(),
            pictures: HashMap::new(),
            markdown: Default::default(),
            remote: remote::Remote::default(),
            browser: {
                // The address of the last launch comes back with the tab.
                let mut browser = browser::Browser::default();
                if let Some(url) = &browser_url {
                    browser.restore(url);
                }
                browser
            },
            updates: Default::default(),
            updated_on_disk: Default::default(),
            next: None,
            file_launched: None,
            floating: Default::default(),
            installer: Default::default(),
            bot_request: None,
            chat_panes: HashMap::new(),
            chat_naming: Default::default(),
            workspace_naming: Default::default(),
            chat_text: Default::default(),
            unsaved_files,
            history: terminal_session::History::default(),
            session_starts: Vec::new(),
            agents: offered(&installed_agents, &agent_preferences),
            installed_agents,
            agent_preferences,
            #[cfg(unix)]
            agent_hooks: Default::default(),
            form: None,
            form_aside: None,
            native_picker: None,
            cards_intro: false,
            pdf_export: None,
            project_picker: None,
            folder_look: None,
            name_look: Default::default(),
            prompt: None,
            markdown_dialog: None,
            listings: HashMap::new(),
            readings: Default::default(),
            reach: Default::default(),
            ordering: None,
            listings_stale: true,
            rows_job: None,
            rows_stale: false,
            removal: None,
            adding: Default::default(),
            base_search: None,
            base_fetch: None,
            saving: None,
            saves: Default::default(),
            collapsed,
            filter: String::new(),
            card_order: vec![],
            card_parents: Default::default(),
            renaming: None,
            card_notices: BTreeMap::new(),
            manual_switch: None,
            held_order: Default::default(),
            jump: Default::default(),
            recent_tabs: Default::default(),
            switcher: None,
            regions: Default::default(),
            board_open: false,
            board_search: String::new(),
            board_selected: Default::default(),
            create_status: None,
            closing: None,
            return_input: None,
            tab_ime_owner: None,
            queued_tab_switch: None,
            gone_files: Default::default(),
            link_actions: None,
            link_asking: None,
            settings_target: None,
            settings_project: None,
            unsaved_projects: vec![],
            saving_projects: vec![],
            running_fork_syncs: Default::default(),
            graphs: HashMap::new(),
            kept_selection: None,
            conversations: HashMap::new(),
            conflict_reviews: HashMap::new(),
            themes_applied: None,
            settings_sub: None,
            git_username: None,
            reading_username: None,
            agent_launch: None,
            reading_logs: None,
            agent_fork: None,
            renaming_entry: None,
            header_rename: None,
            md_toc: false,
            md_scroll_to: None,
            side_previews: Default::default(),
            md_images: Default::default(),
            open_failed: None,
            tree_selection: vec![],
            tree_anchor: None,
            tree_scroll: None,
            tree_sought: None,
            tree_range: None,
            tree_row: 0,
            tree_keys: false,
            file_copy: Default::default(),
            note_index: Default::default(),
            note_moves: Default::default(),
            note_pictures: Default::default(),
            tree_history: Default::default(),
            bin: right_sidebar::put_back::system(),
            putting_back: None,
            trashing: None,
            deleting_group: None,
            nested: None,
            preset_edit: None,
            create_more: false,
            last_draft: None,
            workspace_fonts: Default::default(),
            scrollback_applied: 0,
            zoom_note: None,
            landing_query: String::new(),
            plus_query: String::new(),
            plus_target: None,
            plus_files: None,
            palette: None,
            scroll_to_current: false,
            page: Page::Workbench,
            history_open: None,
            settings_pane: Default::default(),
            settings_visit: Default::default(),
            integrations: Default::default(),
            settings_search: String::new(),
            awake: None,
            broken_parts: Default::default(),
            tools_run: None,
            trying_tools: None,
            gh_warning_dismissed: false,
            jump_to_top: false,
            revealed_at: None,
            list_cursor: None,
            list_keys: Default::default(),
            picked: Default::default(),
            quick_edit: None,
            git_warning_dismissed: false,
            agent_list: Default::default(),
            activity_view: false,
            chat_watch: (None, opened_ms),
            chat_completions: Default::default(),
            queues: chat::Queues::new(opened_ms),
            stopped: Default::default(),
            bot_list: Default::default(),
            composer_row: Default::default(),
            skills: Default::default(),
            plugins: Default::default(),
            artifacts: Default::default(),
            new_bot: None,
            renaming_bot: None,
            inbox,
            #[cfg(target_os = "macos")]
            dock_badge: String::new(),
            agent_search: String::new(),
            clearing_search: false,
            automations: Default::default(),
            dispatching: None,
            dispatched_at: None,
            creation: None,
            formatting: Vec::new(),
            creation_error: None,
            creations_aside: Vec::new(),
            creation_lookup: Default::default(),
            waiting_setups: Vec::new(),
            local_base: Default::default(),
            deletion: None,
            record_deletions: vec![],
            kept_branch: None,
            provision: None,
            clone_folder: None,
            catalog_recovery: Default::default(),
            chat_recovery: Default::default(),
            error: None,
        };
        app.bot_list
            .restore_panels(app.saved.bot_panels_closed.clone());
        app.open_selected();
        app.tasks.queries.clone_from(&app.saved.task_queries);
        app.tasks.table_columns.clone_from(&app.saved.task_columns);
        app.project_tasks.restore(
            &app.projects,
            &app.saved.task_projects,
            app.tasks.view,
            &mut app.tasks.queries,
        );
        // Orca's active view comes back; the pages about a workspace need one to show.
        app.page = match app.saved.page {
            Page::Tasks | Page::Automations | Page::Artifacts if app.workspace.is_none() => {
                Page::Workbench
            }
            page => page,
        };
        Ok(app)
    }

    /// Reads the project list again, and has the worktrees of all of them read. Whether it could.
    fn read_projects(&mut self) -> bool {
        self.projects = match self.store.list() {
            Ok(projects) => projects,
            Err(e) => {
                self.error = Some(e.to_string());
                return false;
            }
        };
        self.settings.end_trust(&self.projects);
        let there = |path: &Path| self.projects.iter().any(|p| p.path == path);
        self.unsaved_projects
            .retain(|page| there(&page.project.path));
        self.groups = self.store.groups().unwrap_or_default();
        self.listings_stale = true;
        true
    }

    fn refresh(&mut self, preferred: Option<&Path>) {
        if !self.read_projects() {
            return;
        }
        let open = self.project.as_ref().map(|p| p.path.as_path());
        let preferred = preferred.or(open);
        let project = (self.projects.iter())
            .find(|p| Some(p.path.as_path()) == preferred)
            // Rather one that can be opened.
            .or_else(|| {
                let mut projects = self.projects.iter();
                projects.find(|p| self.readings.silent(&p.path).is_none())
            })
            .cloned();
        let same = project.as_ref().map(|p| p.path.as_path()) == open;
        // Nothing is listed yet when the window opens.
        let listed = |path: &PathBuf| {
            open.is_none() || same && self.workspaces.iter().any(|w| w.path == *path)
        };
        let workspace = self.workspace.clone().filter(listed);
        let stays = workspace.is_some()
            && self.explorer.is_some()
            && project
                .as_ref()
                .is_some_and(|p| p.kind == ProjectKind::Git && same);
        if let Some(project) = project.clone().filter(|_| stays) {
            // The workspace stays as it is while the list is read again.
            self.error = None;
            self.rows_stale = true;
            self.project = Some(project.clone());
            self.reload_metadata(&project);
            return;
        }
        self.select_project(project, workspace);
    }

    /// A worktree whose files are going would vanish under the user.
    fn vanishes(&mut self, workspace: &Path) -> bool {
        let deleted = self.deletes(workspace);
        if deleted {
            self.error = Some("This workspace is being deleted.".into());
        }
        deleted
    }

    /// Opens a project with the worktrees last read of it, which are then read again.
    fn select_project(&mut self, project: Option<Project>, preferred: Option<PathBuf>) {
        if preferred.as_ref().is_some_and(|path| self.vanishes(path)) {
            return;
        }
        let previous = self.workspace.take();
        let mut folder_tools = std::mem::take(&mut self.folder_tools);
        let rows = (
            std::mem::take(&mut self.workspaces),
            std::mem::take(&mut self.archived),
        );
        let metadata = std::mem::take(&mut self.metadata);
        if let Some(left) = std::mem::replace(&mut self.project, project) {
            let listing = self.listings.entry(left.path).or_default();
            (listing.workspaces, listing.archived) = rows;
            listing.metadata = metadata;
        }
        let shown = self.leave_files();
        self.error = None;
        let Some(project) = &self.project else { return };
        let known = self.listings.get(&project.path).filter(|row| {
            project.kind == ProjectKind::Git
                && match &preferred {
                    Some(path) => row.workspaces.iter().any(|w| w.path == *path),
                    None => !row.workspaces.is_empty(),
                }
        });
        let known = known.map(|row| (row.workspaces.clone(), row.archived.clone()));
        let ahead = self.reach.rows(&project.path);
        self.rows_job = None;
        self.rows_stale = known.is_some() || ahead.as_ref().is_some_and(|(_, old)| *old);
        let known = known.or(ahead.map(|(rows, _)| rows));
        // shortcut: what opens a worktree without `Desktop::reached` has one that no list has
        // yet looked up here, on the UI thread, for a few seconds at most; send it that way if
        // that is ever felt.
        match known.map_or_else(|| self.store.partition_workspaces(project), Ok) {
            Ok(rows) => (self.workspaces, self.archived) = rows,
            Err(e) => {
                self.error = Some(refused_folder::explain(&project.path, e).to_string());
                return;
            }
        }
        match self.store.project_metadata(project) {
            Ok(entries) => self.metadata = entries,
            Err(error) => self.error = Some(error.to_string()),
        }
        let target = self
            .workspaces
            .iter()
            .find(|w| Some(&w.path) == preferred.as_ref())
            .or_else(|| self.workspaces.iter().find(|w| w.is_main))
            .or_else(|| self.workspaces.first())
            .map(|w| w.path.clone());
        if let Some(path) = target {
            if project.kind == ProjectKind::Folder {
                if previous.as_ref() != Some(&path) {
                    folder_tools = Default::default();
                }
                if !folder_tools.revisit(&self.store, &path) {
                    // A directory replaced at the same path needs a new watch.
                    self.watched = None;
                    self.watch = None;
                }
                self.review.invalidate();
                self.folder_tools = folder_tools;
            }
            if !self.vanishes(&path) {
                self.open_workspace(path, shown);
            }
        }
    }

    fn select_workspace(&mut self, path: PathBuf) {
        if !self.vanishes(&path) {
            let shown = self.leave_files();
            self.open_workspace(path, shown);
        }
    }

    /// Opens a workspace after the one that `shown` is the tree of.
    fn open_workspace(&mut self, path: PathBuf, shown: Option<Explorer>) {
        self.keep_opened(&path);
        // Keep the per-tab choice and place, but end the previous editor's
        // Git read. Each workspace visit must resolve the current HEAD afresh.
        for tabs in self.benches.values_mut() {
            for mode in tabs.changes.values_mut() {
                mode.rest();
            }
        }
        let project = self
            .project
            .as_ref()
            .map_or(path.as_path(), |project| &project.path);
        if self.search.select(project, &path) {
            self.plus_files = None;
            self.renaming_entry = None;
            self.header_rename = None;
            self.tree_scroll = None;
            self.tree_sought = None;
            self.tree_selection.clear();
            self.tree_anchor = None;
            self.tree_keys = false;
            // As in Orca, what was done in the last workspace is not undone in this one.
            self.tree_history.end();
        }
        // The file palette lists the workspace it was opened in.
        self.quick_open = None;
        self.symbol_history.clear();
        let answers = ruca_workspace::reach::answers(&path);
        self.explorer = match answers.and_then(|()| Explorer::open(&path)) {
            Ok(mut explorer) => {
                if let Some(shown) = shown {
                    explorer.go_on(shown);
                }
                self.unsaved_files.bring_back(&mut explorer);
                self.error = None;
                Some(explorer)
            }
            Err(e) => {
                let e = refused_folder::explain(&path, e);
                self.error = Some(format!("{} — {e}", path.display()));
                None
            }
        };
        // Opening a workspace is seeing its result: the unread mark goes.
        let seen = self
            .metadata
            .get_mut(&path)
            .is_some_and(|m| std::mem::take(&mut m.unread));
        let opened = self.explorer.is_some();
        if (seen || opened)
            && let Some(project) = self.project.clone()
            && let Some(workspace) = self.workspaces.iter().find(|w| w.path == path).cloned()
        {
            self.save_visit(project, workspace, seen, opened);
        }
        if opened {
            if let Err(e) = self.restore_sessions(&path) {
                self.error = Some(e.to_string());
            }
            if let Some(tabs) = self.benches.get_mut(&path) {
                tabs.last_activity_at = Some(sidebar::now_ms());
            }
            // A visit that is not a step back or forward drops what lay ahead.
            if let Some(project) = &self.project {
                let visit = (project.clone(), path.clone());
                // Compared by path: the project may have been renamed since.
                if self.visited.get(self.visited_at).map(|(_, p)| p) != Some(&visit.1) {
                    self.visited.truncate(self.visited_at + 1);
                    self.visited.push(visit);
                    // Orca keeps the last fifty.
                    let over = self.visited.len().saturating_sub(50);
                    self.visited.drain(..over);
                    self.visited_at = self.visited.len() - 1;
                }
            }
        }
        self.workspace = Some(path);
    }

    /// Builds the workspace's tab strip the first time it is opened: the strip of the last run
    /// without what is gone since, followed by sessions started elsewhere.
    fn restore_sessions(&mut self, workspace: &Path) -> io::Result<()> {
        self.respell_tabs(workspace);
        let owners = self.terminal_owners();
        let (mut strip, first) = match self.benches.remove(workspace) {
            Some(strip) => (strip, None),
            None => {
                let first = self.saved.workspace_tabs(workspace).is_none();
                (self.saved_strip(workspace, None)?, Some(first))
            }
        };
        // The explorer and its watcher are new on every visit. A working
        // file may have changed while this workspace was not observed.
        for tab in &mut strip.list {
            match tab {
                Tab::Diff(view) if first.is_none() => view.reload(),
                Tab::File(path) => {
                    if let Some(explorer) = &mut self.explorer {
                        explorer.expect(path.clone());
                    }
                }
                _ => {}
            }
        }
        let unread =
            strip.list.iter().any(Tab::terminal_opens) && !self.fillings.contains_key(workspace);
        if first.is_some() || unread {
            self.fill_strip(workspace, &mut strip, owners, first == Some(true));
        }
        self.benches.insert(workspace.to_owned(), strip);
        self.respell_tabs(workspace);
        if self.reader.is_none() {
            if let Some(explorer) = &mut self.explorer {
                explorer.open_all_expected();
            }
            return self.fill_now(workspace);
        }
        Ok(())
    }

    /// The strip a workspace was left with. For a visit its terminals are only places, which
    /// [`Self::fill_strip`] fills. Around the `known` sessions nothing may get lost for a reason
    /// the user does not see: a pane whose state is not certain is an error.
    fn saved_strip(
        &mut self,
        workspace: &Path,
        known: Option<Vec<ruca_sessions::Info>>,
    ) -> io::Result<tabs::Tabs> {
        use state::SavedTab;
        let visit = known.is_none();
        let known = known.unwrap_or_default();
        let here = ruca_workspace::reach::real(workspace)?;
        let mut ended: std::collections::HashSet<_> = known
            .iter()
            .filter(|s| s.state != ruca_sessions::State::Running)
            .map(|s| s.id)
            .collect();
        let mut running = running_sessions(known);
        let saved = self.saved.workspace_tabs(workspace).cloned();
        let saved = saved.unwrap_or_default();
        let mut list = Vec::new();
        let mut unread = None;
        let mut front = 0;
        let mut front_restored = false;
        let mut side = None;
        // The pinned tabs that came back, which stay at the strip's start.
        let mut pinned = 0;
        let colors = saved.colors.clone();
        let mut titles = saved.titles;
        let mut surviving_keys = Vec::new();
        let mut browser_pages = browser::Pages::default();
        let mut drafts = std::collections::HashSet::new();
        let mut unknown = Vec::new();
        let (saved_group, saved_group_down, saved_group_before) =
            (saved.group.clone(), saved.group_down, saved.group_before);
        for (index, tab) in saved.tabs.into_iter().enumerate() {
            if index == saved.front {
                front = list.len();
            }
            let before = list.len();
            match tab {
                SavedTab::Terminal(shape) => {
                    let key = shape.leaves()[0].to_string();
                    let mut showing_chat = false;
                    let split = shape.filter_map(&mut |id| {
                        let chat = saved.terminal_chats.contains(&id);
                        if visit {
                            return Some(Terminal::opening(id, workspace, chat));
                        }
                        let restored = match running.iter().position(|r| *r == id) {
                            Some(at) => {
                                running.remove(at);
                                true
                            }
                            None if ended.remove(&id) => false,
                            None => return None,
                        };
                        let rows = self.settings.scrollback_rows;
                        let place = (chat && !showing_chat).then_some(here.as_path());
                        match terminal::opening::reopen(&self.sessions, id, rows, restored, place) {
                            Ok(terminal) => {
                                showing_chat |= terminal.chat_visible();
                                Some(terminal)
                            }
                            Err(e) => {
                                unread = Some(e);
                                None
                            }
                        }
                    });
                    if let Some(split) = split {
                        // A retired first session can change a surviving split's tab key.
                        let tab = Tab::Terminal(split);
                        let survivor = tab.key();
                        if key != survivor {
                            surviving_keys.push((key, survivor));
                        }
                        list.push(tab);
                    }
                }
                SavedTab::File(path) if workbench::is_picture(Path::new(&path)) => {
                    list.push(Tab::Image(path.into()));
                }
                SavedTab::File(path) => list.push(Tab::File(path.into())),
                SavedTab::Image(path) => list.push(Tab::Image(path.into())),
                // Pages, the old session page and the board, now a drawer, are not tabs any more.
                SavedTab::NewSession
                | SavedTab::Issues
                | SavedTab::Automations
                | SavedTab::Settings
                | SavedTab::Board => {}
                // Even a duplicate entry in a saved strip needs a separate composer.
                SavedTab::Draft(id) if drafts.insert(id) => list.push(Tab::Draft(id)),
                SavedTab::Draft(_) => list.push(Tab::new_chat()),
                SavedTab::Chat => list.push(Tab::Chat),
                SavedTab::Conversation(id, title) => list.push(Tab::Conversation(id, title)),
                SavedTab::Room(group, room, title) => list.push(Tab::Room(group, room, title)),
                SavedTab::Browser => list.push(Tab::Browser),
                SavedTab::BrowserPage(id, url) => {
                    let id = browser_pages.restore(id, url.as_deref());
                    list.push(Tab::BrowserPage(id));
                }
                SavedTab::Changes => list.push(Tab::Changes),
                SavedTab::Diff(target) => {
                    if target.valid() {
                        let view = review::file::View::new(target, false);
                        if !list
                            .iter()
                            .any(|tab| matches!(tab, Tab::Diff(open) if open.key() == view.key()))
                        {
                            list.push(Tab::Diff(view));
                        }
                    }
                }
                SavedTab::CommitDiff(id) => {
                    if ruca_workspace::comparison::history::valid_id(&id)
                        && !list
                            .iter()
                            .any(|tab| matches!(tab, Tab::CommitDiff(view) if view.id == id))
                    {
                        list.push(Tab::CommitDiff(history::CommitDiff::new(id)));
                    }
                }
                SavedTab::Graph => list.push(Tab::Graph),
                SavedTab::Conflicts => list.push(Tab::Conflicts),
                SavedTab::Unknown(_) => unknown.push((index, index < saved.pinned, tab)),
            }
            front_restored |= index == saved.front && list.len() > before;
            // Only a tab that came back can be the one beside the front.
            if Some(index) == saved.side && list.len() > before {
                side = Some(before);
            }
            if index < saved.pinned {
                pinned = list.len();
            }
        }
        for id in running {
            let rows = self.settings.scrollback_rows;
            let attached = self.sessions.open(id).and_then(|session| {
                // A pane that was just closed does not come back while its program ends.
                (!session.stop_requested()?)
                    .then(|| Terminal::attach_with_scrollback(session, rows))
                    .transpose()
            });
            match attached {
                Ok(pane) => list.extend(pane.map(|t| Tab::Terminal(split::Split::Leaf(t)))),
                Err(e) => unread = Some(e),
            }
        }
        if let Some(e) = unread {
            return Err(e);
        }
        // A pane comes back under the name it was given.
        for tab in &mut list {
            if let Tab::Terminal(split) = tab {
                let multiple = matches!(split, split::Split::Branch { .. });
                for terminal in split.leaves_mut() {
                    terminal.name = self.saved.pane_names.get(&terminal.id()).cloned();
                    if !visit {
                        terminal.follow_agent(
                            self.settings.agent_status_hooks,
                            self.settings.follow_codex_threads,
                        );
                        terminal.examine()?;
                    }
                    // Attachment requests focus by default. Only the active pane
                    // of the front tab should request it after all groups settle.
                    terminal.defer_focus();
                    if multiple && let Some(&expanded) = saved.active_panes.get(&terminal.id()) {
                        terminal.last_active = true;
                        terminal.expanded = expanded;
                    }
                }
            }
        }
        let front = front.min(list.len().saturating_sub(1));
        let mut strip = tabs::Tabs::new(list, front);
        strip.last_activity_at = saved.last_activity_at;
        // A tab that did not come back leaves the side empty; `beside` checks the rest.
        strip.side = side;
        if front_restored && !saved.side_ratio.is_auto() {
            strip.remember_beside_ratio(saved.side_ratio);
        }
        strip.pinned = pinned;
        strip.colors = colors;
        if !saved_group.is_empty() {
            strip.group = Some(tabs::Group {
                members: saved_group,
                shown: saved.group_shown,
                down: saved_group_down,
                before: saved_group_before,
                ratio: saved.group_ratio,
            });
        }
        // Restore the same key handoff used by closing a live pane.
        // Settling first would discard the last member of a saved group.
        for (old, new) in surviving_keys {
            if let Some(title) = titles.remove(&old) {
                strip.titles.insert(old.clone(), title);
            }
            strip.remap_key(&old, &new);
        }
        for tab in &strip.list {
            if let Tab::File(path) = tab
                && path
                    .to_str()
                    .is_some_and(|p| saved.hidden_front_matter.contains(p))
            {
                strip.hidden_front_matter.insert(path.clone());
            }
            if tab.accepts_title()
                && let Some(title) = titles.remove(&tab.key())
            {
                strip.titles.insert(tab.key(), title);
            }
        }
        if !unknown.is_empty() {
            // One of these names may be theirs.
            strip.titles.extend(titles);
        }
        strip.unknown = unknown;
        strip.newer = saved.newer;
        let asleep = saved.asleep && strip.terminals().next().is_none();
        strip.asleep = asleep;
        strip.browser_pages = browser_pages;
        strip.settle_groups();
        strip.focus_terminal();
        Ok(strip)
    }

    /// The prefix new branches start with, by Orca's choice: the Git username in a branch's
    /// spelling, the one typed, or none.
    pub(crate) fn branch_prefix(&mut self) -> String {
        match self.settings.branch_prefix_mode.as_str() {
            "none" => String::new(),
            "git-username" => self
                .git_username()
                .map(|name| format!("{}/", branch_for(&name, "", "", 0)))
                .unwrap_or_default(),
            _ => self.settings.branch_prefix.clone(),
        }
    }

    /// `git config user.name`, read once; none when Git has no name set. A form that needs it
    /// before [`Self::poll_username`] has it reads it itself, or its branch had no prefix.
    pub(crate) fn git_username(&mut self) -> Option<String> {
        self.git_username.get_or_insert_with(read_username).clone()
    }

    /// Reads the name off the UI thread. Whether it is known.
    pub(crate) fn poll_username(&mut self, ctx: &egui::Context) -> bool {
        if self.git_username.is_none() {
            let job = self
                .reading_username
                .get_or_insert_with(|| Job::start(ctx, || Ok(read_username())));
            if let Some(name) = job.poll() {
                self.git_username = Some(name.ok().flatten());
            }
        }
        self.git_username.is_some()
    }

    /// The palette terminals draw with: the dark or light theme the settings choose for the
    /// app's look, or the app's own colors with Ghostty's, then the overrides over it.
    /// Orca's choices for a file the editor refused.
    fn open_failed_dialog(&mut self, ctx: &egui::Context) {
        let Some(navigation::FailedOpen {
            workspace,
            path,
            second,
            previews,
            why,
        }) = self.open_failed.clone()
        else {
            return;
        };
        if self.workspace.as_ref() != Some(&workspace) {
            self.open_failed = None;
            return;
        }
        let mut chosen = None;
        let modal = egui::Modal::new("open-failed".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 420.0);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                ui.label(egui::RichText::new(name).size(16.0).strong());
                ui.label(&why);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for choice in ["Open anyway", "Open with default app", "Retry", "Cancel"] {
                        if ui.button(choice).clicked() {
                            chosen = Some(choice);
                        }
                    }
                });
            });
        if modal.should_close() {
            chosen.get_or_insert("Cancel");
        }
        let Some(chosen) = chosen else { return };
        self.open_failed = None;
        match chosen {
            "Open anyway" | "Retry" => {
                let anyway = chosen == "Open anyway";
                let path = self.open_document_in_group(path, second, previews, anyway);
                if !previews {
                    self.focus_opened_file(ctx, &workspace, &path);
                }
                ctx.request_repaint();
            }
            "Open with default app" => open_with_default_app(ctx, &workspace.join(&path)),
            _ => {}
        }
    }

    /// The app theme of one mode as the settings pick it: a theme pack's, one with the colors
    /// of that mode's terminal theme, or none for the built-in one.
    pub(crate) fn app_theme(&self, dark: bool) -> Option<ruca_workspace::Theme> {
        let slot = if dark {
            &self.settings.dark_theme
        } else {
            &self.settings.light_theme
        };
        match slot.as_str() {
            "" => None,
            "terminal" => {
                let name = if dark {
                    &self.settings.terminal_dark_theme
                } else {
                    &self.settings.terminal_light_theme
                };
                let terminal = terminal_themes::find(name, &self.settings.custom_terminal_themes)?;
                let rgb = |c: u32| {
                    let [_, r, g, b] = c.to_be_bytes();
                    [r, g, b]
                };
                Some(ruca_workspace::Theme {
                    title: "Match terminal".to_owned(),
                    dark,
                    colors: [
                        ("--background".to_owned(), rgb(terminal.background)),
                        ("--foreground".to_owned(), rgb(terminal.foreground)),
                    ]
                    .into(),
                })
            }
            key => {
                let (pack, id) = key.split_once('/')?;
                let packs = &self.appearance.as_ref()?.packs;
                packs
                    .get(pack)
                    .filter(|p| p.enabled)?
                    .themes
                    .get(id)
                    .cloned()
            }
        }
    }

    pub(crate) fn terminal_palette(&self, ctx: &egui::Context) -> terminal_themes::Palette {
        let dark = ctx.style().visuals.dark_mode;
        let name = if dark {
            &self.settings.terminal_dark_theme
        } else {
            &self.settings.terminal_light_theme
        };
        let rgb = |c: egui::Color32| u32::from_be_bytes([0, c.r(), c.g(), c.b()]);
        let p = theme::palette(ctx);
        let app = terminal_themes::Palette {
            background: rgb(p.background),
            foreground: rgb(p.foreground),
            cursor: rgb(p.foreground),
            selection: rgb(ctx.style().visuals.selection.bg_fill),
            ansi: terminal_themes::BUILT_IN[0].ansi,
        };
        let chosen = terminal_themes::find(name, &self.settings.custom_terminal_themes);
        terminal_themes::overridden(chosen.unwrap_or(app), &self.settings.terminal_overrides)
    }

    /// The window state worth keeping: sidebars and the tab strip of every workspace opened.
    fn snapshot(&self, ctx: &egui::Context) -> state::Saved {
        use state::{SavedTab, SavedTabs};
        // Workspaces not opened in this run keep the strip they had.
        let mut workspaces = self.saved.workspaces.clone();
        for (path, tabs) in &self.benches {
            let Some(key) = path.to_str() else { continue };
            // If we used an alternate spelling, keep writing that strip.
            // An independent saved strip under the other name must survive.
            #[cfg(windows)]
            let key = self
                .saved
                .workspace_key(path)
                .filter(|name| !self.benches.contains_key(Path::new(name)))
                .unwrap_or(key);
            // Preserve a pending first visit across restarts until its terminal arrives.
            if tabs.list.iter().all(|tab| matches!(tab, Tab::Starting(_)))
                && !workspaces.contains_key(key)
                && self.opening_terminal(path)
            {
                continue;
            }
            let mut saved = SavedTabs {
                last_activity_at: tabs.last_activity_at,
                asleep: tabs.asleep,
                colors: tabs.colors.clone(),
                titles: tabs.titles.clone(),
                group: tabs
                    .group
                    .as_ref()
                    .map(|g| g.members.clone())
                    .unwrap_or_default(),
                group_shown: tabs.group.as_ref().and_then(|g| g.shown.clone()),
                group_down: tabs.group.as_ref().is_some_and(|g| g.down),
                group_before: tabs.group.as_ref().is_some_and(|g| g.before),
                group_ratio: tabs.group.as_ref().map(|g| g.ratio).unwrap_or_default(),
                newer: tabs.newer.clone(),
                ..Default::default()
            };
            let mut front_saved = false;
            for (index, tab) in tabs.list.iter().enumerate() {
                let slot = saved.tabs.len();
                if index == tabs.front {
                    saved.front = saved.tabs.len();
                }
                if index == tabs.pinned {
                    saved.pinned = saved.tabs.len();
                }
                saved.tabs.extend(match tab {
                    Tab::Terminal(split) => {
                        if matches!(split, split::Split::Branch { .. }) {
                            let active = split.focused();
                            saved.active_panes.insert(active.id(), active.expanded);
                        }
                        for pane in split.leaves() {
                            if pane.keeps_chat() {
                                saved.terminal_chats.push(pane.id());
                            }
                        }
                        Some(SavedTab::Terminal(split.map(&Terminal::id)))
                    }
                    Tab::Starting(_) | Tab::NewSession => None,
                    Tab::Draft(id) => Some(SavedTab::Draft(*id)),
                    Tab::Chat => Some(SavedTab::Chat),
                    Tab::Conversation(id, title) => {
                        Some(SavedTab::Conversation(*id, title.clone()))
                    }
                    Tab::Room(group, room, title) => {
                        Some(SavedTab::Room(*group, *room, title.clone()))
                    }
                    Tab::Browser => Some(SavedTab::Browser),
                    Tab::BrowserPage(id) => Some(SavedTab::BrowserPage(
                        *id,
                        tabs.browser_pages.saved_address(*id).map(str::to_owned),
                    )),
                    Tab::Changes => Some(SavedTab::Changes),
                    Tab::Diff(view) => Some(SavedTab::Diff(view.target.clone())),
                    Tab::CommitDiff(view) => Some(SavedTab::CommitDiff(view.id.clone())),
                    Tab::Graph => Some(SavedTab::Graph),
                    Tab::Conflicts => Some(SavedTab::Conflicts),
                    Tab::File(path) => path.to_str().map(|p| {
                        if tabs.hidden_front_matter.contains(path) {
                            saved.hidden_front_matter.insert(p.to_owned());
                        }
                        SavedTab::File(p.to_owned())
                    }),
                    Tab::Image(path) => path.to_str().map(|p| SavedTab::Image(p.to_owned())),
                });
                // Placeholder tabs have no saved slot. Neither their side nor
                // their width may transfer to the following tab.
                if saved.tabs.len() > slot {
                    front_saved |= index == tabs.front;
                    if tabs.beside() == Some(index) {
                        saved.side = Some(slot);
                    }
                }
            }
            if front_saved
                && saved.side.is_some()
                && let Some(layout) = tabs.beside_layout(path)
            {
                saved.side_ratio = layout.ratio;
            }
            if tabs.pinned >= tabs.list.len() {
                saved.pinned = saved.tabs.len();
            }
            for (at, pinned, tab) in &tabs.unknown {
                saved.keep_unknown(*at, *pinned, tab.clone());
            }
            workspaces.insert(key.to_owned(), saved);
        }
        let mut review_notes: std::collections::BTreeMap<String, Vec<diff::Note>> = self
            .review
            .notes
            .iter()
            .filter(|(_, notes)| !notes.is_empty())
            .filter_map(|(path, notes)| Some((path.to_str()?.to_owned(), notes.clone())))
            .collect();
        // One still being written is nowhere else: after a quit it is back among the others.
        let files = self.benches.iter().flat_map(|(path, tabs)| {
            tabs.list.iter().filter_map(move |tab| match tab {
                Tab::Diff(view) => Some((&**path, view.unfinished()?)),
                _ => None,
            })
        });
        for (path, note) in self.review.unfinished().chain(files) {
            if let Some(path) = path.to_str() {
                review_notes.entry(path.to_owned()).or_default().push(note);
            }
        }
        // Panes of workspaces not opened in this run keep the names they had, and chats what was
        // read in them. A pane in no strip is gone, unless a tab this version cannot read has it.
        let mut placed = std::collections::HashSet::<&ruca_sessions::Uuid>::new();
        let mut unsure = false;
        let mut home_chat = false;
        for tab in workspaces.values().flat_map(|strip| &strip.tabs) {
            match tab {
                SavedTab::Terminal(split) => placed.extend(split.leaves()),
                SavedTab::Conversation(id, _) => drop(placed.insert(id)),
                // It does not say which chat it holds.
                SavedTab::Chat => home_chat = true,
                SavedTab::Unknown(_) => unsure = true,
                _ => {}
            }
        }
        let mut chats_read = self.inbox.chats_read();
        chats_read.retain(|id, _| unsure || home_chat || placed.contains(id));
        let mut pane_names = self.saved.pane_names.clone();
        pane_names.retain(|id, _| unsure || placed.contains(id));
        let strips = self.benches.values().flat_map(|tabs| tabs.terminals());
        for terminal in strips.flat_map(|split| split.leaves()) {
            match &terminal.name {
                Some(name) => drop(pane_names.insert(terminal.id(), name.clone())),
                None => drop(pane_names.remove(&terminal.id())),
            }
        }
        let zoom = ctx.zoom_factor();
        let wayland = egui_winit::clipboard::uses_wayland(ctx);
        let mut task_queries = self.tasks.saved_queries();
        let task_projects = self.project_tasks.save(&mut task_queries);
        state::Saved {
            sidebar_hidden: !self.sidebar_open && !self.side_room.tucked(Side::Left),
            right_sidebar_hidden: !self.workspace_right_sidebar(),
            bot_panels_closed: self.bot_list.panels_closed().clone(),
            browser_url: self.browser.saved_address().map(str::to_owned),
            source_control: self.workspace_activity() == right_sidebar::Activity::SourceControl,
            sidebar_width: self.side_room.width(Side::Left, self.saved.sidebar_width),
            right_sidebar_width: self
                .side_room
                .width(Side::Right, self.saved.right_sidebar_width),
            zoom: Some(zoom),
            window: ctx.input(|i| {
                self.saved
                    .window
                    .seen(i.viewport(), zoom, wayland.then(|| i.screen_rect().size()))
            }),
            page: self.reach.page(self.page),
            task_view: self.tasks.view,
            task_queries,
            task_projects,
            task_columns: self.tasks.table_columns.clone(),
            task_source: self.tasks.source,
            collapsed: self
                .collapsed
                .iter()
                .filter_map(|path| path.to_str().map(str::to_owned))
                .collect(),
            settings: browser::zoom::saved(ctx, &self.settings),
            workspaces,
            legacy_pane_owners: self.legacy_pane_owners.clone(),
            pane_names,
            chats_read,
            waited_told: self.unopened.told.clone(),
            notification_links: notify::routes::saved(ctx, &self.saved.notification_links),
            review_comparisons: self
                .review
                .comparisons
                .iter()
                .filter(|(_, choice)| **choice != review::Selection::default())
                .filter_map(|(path, choice)| Some((path.to_str()?.to_owned(), choice.clone())))
                .collect(),
            review_notes,
            newer: self.saved.newer.clone(),
        }
    }

    /// Reads the theme selection once, and again after a pack is installed.
    fn load_appearance(&mut self) {
        if self.appearance.is_some() {
            return;
        }
        // Applied again with the packs just read.
        self.themes_applied = None;
        match self.store.appearance() {
            Ok(mut data) => {
                // A theme chosen as the one theme, by the CLI or before Orca's two, becomes
                // the theme of its mode.
                if let (Some(key), Some(chosen)) = (data.selected.clone(), data.selected_theme()) {
                    let dark = chosen.dark;
                    let slot = if dark {
                        &mut self.settings.dark_theme
                    } else {
                        &mut self.settings.light_theme
                    };
                    *slot = key;
                    // The one theme also set the mode; System keeps looking the same.
                    if self.settings.appearance == "system" {
                        self.settings.appearance = if dark { "dark" } else { "light" }.to_owned();
                    }
                    if let Ok(cleared) = self.store.select_theme(None) {
                        data = cleared;
                    }
                }
                self.appearance = Some(data);
            }
            Err(e) => {
                self.error = Some(e.to_string());
                self.appearance = Some(Default::default());
            }
        }
    }

    /// A session of the workspace still runs that a terminal tab of this window shows, or will
    /// once the workspace is opened.
    fn has_sessions(&self, workspace: &Path) -> bool {
        let tabs = self.benches.get(workspace).into_iter();
        tabs.flat_map(|tabs| tabs.terminals())
            .flat_map(|split| split.leaves())
            .any(|terminal| !terminal.ended)
            || (self.unopened_in(workspace))
                .any(|row| matches!(row.key, activity::ThreadKey::Terminal(_)))
    }

    /// Workspace activity includes every live terminal and native chat, with a tab or without,
    /// including the rows currently folded away on a card.
    fn session_marks(&self, workspace: &Path) -> (bool, bool) {
        let (working, unread) = self.native_session_marks(workspace);
        let terminals = || {
            let tabs = self.benches.get(workspace).into_iter();
            tabs.flat_map(|tabs| tabs.terminals())
                .flat_map(|split| split.leaves())
        };
        // A chat that asks works, too.
        let works = |row: &activity::Row| match row.key {
            activity::ThreadKey::Chat(_) => true,
            activity::ThreadKey::Terminal(_) => row.status == "Working",
        };
        (
            working
                || terminals().any(|terminal| terminal.working)
                || self.unopened_in(workspace).any(works),
            unread
                || terminals().any(|terminal| self.inbox.unread(terminal))
                || (self.unopened_in(workspace)).any(|row| self.unopened_words(row).2),
        )
    }

    /// Looks for the agents' programs again.
    fn find_agents(&mut self) {
        self.installed_agents = installed();
        self.agents = offered(&self.installed_agents, &self.agent_preferences);
        let chats = self.chat_panes.values_mut();
        let chats = chats.chain(self.conversations.values_mut());
        let new = self.benches.values_mut();
        for chat in chats.chain(new.flat_map(|tabs| tabs.chat_drafts.values_mut())) {
            chat.providers = None;
        }
    }

    /// Looks at every terminal about once a second, shown or not, so that tabs and cards can
    /// say which are at work and which finished out of sight.
    fn poll_sessions(&mut self, ctx: &egui::Context) {
        let (terminals_came, chats_came) = self.follow_terminals(ctx);
        let second = std::time::Duration::from_secs(1);
        let wait = second.saturating_sub(self.polled_at.elapsed());
        if !wait.is_zero() && !terminals_came && !chats_came {
            return;
        }
        let since_output = self.polled_at;
        self.polled_at = std::time::Instant::now();
        let mut live = false;
        // The panes that went quiet since the last look, and the workspace each is in.
        let mut quiet = Vec::new();
        // The folders in which a command or a turn ended, which may have changed something in Git.
        let mut ended = Vec::new();
        let now_ms = sidebar::now_ms();
        let now = std::time::Instant::now();
        for (path, tabs) in &mut self.benches {
            // A workspace whose notifications are muted still marks its tabs and card.
            let muted = path
                .to_str()
                .is_some_and(|key| self.settings.muted_workspaces.iter().any(|m| m == key));
            for tab in &mut tabs.list {
                let Tab::Terminal(split) = tab else { continue };
                for terminal in split.leaves_mut() {
                    if terminal.is_opening() {
                        continue;
                    }
                    let place = path.file_name().unwrap_or(path.as_os_str());
                    terminal.follow_agent(
                        self.settings.agent_status_hooks,
                        self.settings.follow_codex_threads,
                    );
                    terminal.still_seen(ctx);
                    let before = (terminal.working, terminal.ended);
                    let finished = terminal.poll();
                    if finished || before.0 && !terminal.working || !before.1 && terminal.ended {
                        ended.push(path.clone());
                    }
                    terminal.follow_title(ctx);
                    terminal.follow_view(ctx);
                    if let Some(output) = terminal.last_output()
                        && output > since_output
                    {
                        let at = now_ms.saturating_sub(
                            now.saturating_duration_since(output).as_millis() as u64,
                        );
                        tabs.last_activity_at = tabs.last_activity_at.max(Some(at));
                    }
                    let rang = terminal.rang();
                    terminal.rung |= rang;
                    if rang {
                        terminal.changed_ms = Some(now_ms);
                    }
                    let asked = terminal.asked();
                    if asked {
                        self.unopened.told.insert(terminal.id(), now_ms);
                    }
                    terminal.attention |= rang || finished || asked;
                    // The one that says most first: the others about this pane are then left out.
                    let s = &self.settings;
                    for (news, said, urgent) in [
                        (asked && s.notify_needs_input, "needs your input.", true),
                        (finished && s.notify_complete, "is waiting for you.", false),
                        (rang && s.notify_bell, "rang the bell.", false),
                    ] {
                        if news && !muted {
                            quiet.push((
                                format!("{} {said}", terminal.label()),
                                place.to_owned(),
                                path.clone(),
                                activity::ThreadKey::Terminal(terminal.id()),
                                urgent,
                            ));
                        }
                    }
                    live |= !terminal.ended;
                }
            }
        }
        if chats_came {
            // Nothing else may bring another frame for a queue that can go on now.
            self.queues.looked = None;
        }
        // Orca's notice for chats too: a turn that completed or failed since the last look.
        let every = std::time::Duration::from_secs(3);
        if chats_came || self.chat_watch.0.is_none_or(|at| at.elapsed() >= every) {
            let since = self.chat_watch.1;
            let latest = self
                .chat_completions
                .poll(&self.sessions, since, |info, state| {
                    let said = match state {
                        "completed" => "finished.",
                        "failed" => "failed.",
                        "asking" => "is waiting for you.",
                        _ => return,
                    };
                    // On Windows a chat has its folder in another form than a workspace.
                    let cwd = ruca_workspace::simplified_path(&info.cwd);
                    ended.push(cwd.to_owned());
                    let muted = cwd
                        .to_str()
                        .is_some_and(|k| self.settings.muted_workspaces.iter().any(|m| m == k));
                    let wanted = match state {
                        "asking" => self.settings.notify_needs_input,
                        _ => self.settings.notify_complete,
                    };
                    if muted
                        || !wanted
                        || !self.settings.bots.notifies(&self.sessions, info.id, state)
                    {
                        return;
                    }
                    let title = info.title.as_deref().map_or_else(
                        || "Chat".to_owned(),
                        |t| t.split_whitespace().collect::<Vec<_>>().join(" "),
                    );
                    let place = cwd.file_name().unwrap_or(cwd.as_os_str()).to_owned();
                    let thread = activity::ThreadKey::Chat(info.id);
                    let urgent = state != "completed";
                    let news = format!("{title} {said}");
                    quiet.push((news, place, cwd.to_owned(), thread, urgent));
                })
                .unwrap_or(since);
            self.chat_watch = (Some(std::time::Instant::now()), latest);
        }
        self.sessions_live = live;
        for folder in ended {
            self.ended_in(&folder);
        }
        self.rest_terminals(ctx);
        self.announce(ctx, &quiet);
    }

    /// Notifies of each, as the settings allow.
    fn announce(&mut self, ctx: &egui::Context, quiet: &[Quiet]) {
        let focused = status_bar::foreground(ctx);
        // A program that finished while the window was in the background asks for a look.
        if !quiet.is_empty() && !focused {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
        let wanted = quiet.iter().filter(|_| self.settings.notifications);
        for (pane, place, path, thread, urgent) in wanted {
            // Orca's Suppress while focused: the workspace in front is already seen.
            let seen = focused && self.workspace.as_ref() == Some(path);
            if (seen && self.settings.notify_suppress_focused)
                || (!self.settings.notify_hidden && self.in_hidden_project(path))
                || !self.inbox.tells(*thread, *urgent)
            {
                continue;
            }
            let place = place.to_string_lossy();
            let s = &self.settings;
            notify::send(
                ctx,
                &format!("Ruca · {place}"),
                pane,
                &s.notify_sound,
                s.notify_volume,
                Some((path.clone(), *thread)),
            );
        }
    }

    /// Whether the workspace is one of a project hidden from the sidebar.
    fn in_hidden_project(&self, workspace: &Path) -> bool {
        self.settings.hidden_projects.iter().any(|hidden| {
            let hidden = Path::new(hidden);
            workspace.starts_with(hidden)
                || self
                    .listings
                    .get(hidden)
                    .is_some_and(|l| l.workspaces.iter().any(|w| w.path == workspace))
        })
    }

    /// The tab in front in the open workspace.
    fn front_tab(&self) -> Option<&Tab> {
        self.benches.get(self.workspace.as_ref()?)?.front()
    }

    fn is_git(&self) -> bool {
        self.project
            .as_ref()
            .is_some_and(|p| p.kind == ProjectKind::Git)
    }

    fn dialog(&mut self, ctx: &egui::Context) {
        self.poll_username(ctx);
        self.take_imported_themes(ctx, std::time::Duration::ZERO);
        // Worked out before the form is borrowed.
        let prefix = match self.form {
            Some(Form::Worktree { .. }) => self.branch_prefix(),
            _ => String::new(),
        };
        let mut add = self.looked_at(std::time::Duration::ZERO);
        let mut look = None;
        if let Some(id) = self.project_picker
            && let Some(mut folders) = picker::take(ctx, id)
        {
            self.project_picker = None;
            if folders.len() > 1 {
                self.form = None;
                self.add_projects(ctx, folders);
                return;
            }
            if let (Some(folder), Some(Form::Project { step, path, .. })) =
                (folders.pop(), &mut self.form)
            {
                *path = folder.display().to_string();
                if *step == AddStep::Start {
                    add = self.look_at(ctx, folder);
                }
            }
        }
        let looking = self.folder_look.is_some();
        let Some(form) = &mut self.form else { return };
        let mut browse = false;
        let mut provision = None;
        // Orca keeps the dialog while it clones. Closing it or going back cancels the clone.
        let busy = matches!(form, Form::Project { .. })
            && self.provision.as_ref().is_some_and(|p| !p.cancelled());
        let mut back = false;
        let mut configure_agents = false;
        let mut switch_project: Option<Project> = None;
        let mut add_project_form = false;
        let mut create = None;
        let field_label = |ui: &mut egui::Ui, text: &str| {
            ui.add(egui::Label::new(egui::RichText::new(text).size(13.0)).selectable(false))
        };
        let modal = egui::Modal::new("project_dialog".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                if self.project_picker.is_some() {
                    ui.disable();
                }
                // Orca's dialog width, less the frame's margins.
                ui.set_width((ctx.screen_rect().width()-72.).clamp(280.,472.));
                ui.spacing_mut().item_spacing.y = 8.0;
                // Keep the actions reachable on a short screen or with
                // large text, setup, review information and Advanced open.
                let room = (ctx.screen_rect().height() - 124.0).max(140.0);
                let body = egui::ScrollArea::vertical()
                    .id_salt(("new-workspace-fields", matches!(form, Form::Worktree { .. })))
                    // Grow beyond the modal's previous collapsed height.
                    .min_scrolled_height(room)
                    .max_height(room)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match form {
                    Form::Project {
                        step,
                        path,
                        url,
                        name,
                    } => {
                        if busy {
                            ui.disable();
                        }
                        let title = match step {
                            AddStep::Start => "Add a project",
                            AddStep::Clone => "Clone from URL",
                            AddStep::Create => "Create a new project",
                            AddStep::Folder => "Open as Folder",
                        };
                        ui.label(egui::RichText::new(title).size(16.0).strong());
                        ui.add_space(4.0);
                        // A parent folder, chosen or typed, for a clone or a new project.
                        let mut parent = |ui: &mut egui::Ui, path: &mut String| {
                            let label = field_label(ui, "Parent folder");
                            ui.horizontal(|ui| {
                                let field = egui::TextEdit::singleline(path)
                                    .hint_text("/path/to/destination")
                                    .desired_width(ui.available_width() - 90.0);
                                let field = controls::name_edit("parent", field);
                                let field = ui.add(field).labelled_by(label.id);
                                browse = ui.button("Choose folder").clicked();
                                field
                            })
                            .inner
                        };
                        match step {
                            AddStep::Start => {
                                // Orca's three ways, then a folder typed for Other ways to add.
                                browse = ui.button("Browse folder…").clicked();
                                if ui.button("Clone from URL…").clicked() {
                                    *step = AddStep::Clone;
                                }
                                if ui.button("Create new project…").clicked() {
                                    *step = AddStep::Create;
                                }
                                ui.add_space(6.0);
                                let label = field_label(ui, "Other ways to add");
                                let field = egui::TextEdit::singleline(path)
                                    .hint_text("A folder on this computer")
                                    .desired_width(f32::INFINITY);
                                let field = controls::name_edit("folder", field);
                                let field = ui.add(field).labelled_by(label.id);
                                (!path.trim().is_empty(), field.lost_focus())
                            }
                            AddStep::Clone => {
                                let label = field_label(ui, "Git URL");
                                let source = ui
                                    .add(
                                        egui::TextEdit::singleline(url)
                                            .hint_text("https://… or git@host:owner/name.git")
                                            .desired_width(f32::INFINITY),
                                    )
                                    .labelled_by(label.id);
                                if ui.memory(|m| m.focused().is_none()) {
                                    source.request_focus();
                                }
                                let field = parent(ui, path);
                                let folder = self.clone_folder.as_mut();
                                let folder = folder.filter(|f| f.is_for(url, path));
                                let (named, left) = folder.map_or((true, false), |folder| {
                                    let label = field_label(ui, "Folder name");
                                    folder.show(ui, label.id)
                                });
                                (
                                    clone_name(url).is_some() && named,
                                    source.lost_focus() || field.lost_focus() || left,
                                )
                            }
                            AddStep::Create => {
                                let label = field_label(ui, "Name");
                                let named = egui::TextEdit::singleline(name)
                                    .hint_text("my-project")
                                    .desired_width(f32::INFINITY);
                                let named = controls::name_edit("name", named);
                                let named = ui.add(named).labelled_by(label.id);
                                if ui.memory(|m| m.focused().is_none()) {
                                    named.request_focus();
                                }
                                let field = parent(ui, path);
                                // Orca's name checks: a folder name, not one already there.
                                let look = &mut self.name_look;
                                let taken = |parent: &Path, folder| look.taken(ctx, parent, folder);
                                let problem =
                                    project_name_problem(name, path, taken).filter(|_| !busy);
                                if let Some(problem) = &problem {
                                    ui.colored_label(ui.visuals().error_fg_color, problem);
                                }
                                (
                                    problem.is_none() && !name.trim().is_empty(),
                                    named.lost_focus() || field.lost_focus(),
                                )
                            }
                            AddStep::Folder => {
                                let folder = Path::new(path.as_str());
                                let shown = folder.file_name().unwrap_or(folder.as_os_str());
                                ui.label(format!(
                                    "{} is not a Git repository. Open it as a folder to browse its files and run terminals in it.",
                                    shown.to_string_lossy()
                                ));
                                ui.monospace(path.as_str());
                                (true, false)
                            }
                        }
                    }
                    Form::Worktree {
                        project: form_project,
                        name,
                        branch,
                        path,
                        agent,
                        base,
                        prompt,
                        setup,
                        parent,
                        sparse,
                        note,
                        full_access,
                        from_issue,
                        source,
                        existing_branch,
                        more,
                    } => {
                        if let Some((service, task)) = self.creation_lookup.show(ui, form_project) {
                            // The name an earlier Jira choice gave goes with that choice.
                            if *from_issue && name == branch {
                                name.clear();
                            }
                            (*branch, *prompt) = source.use_task(ctx, task, setup);
                            if service == issues::Source::Jira {
                                creation::jira_name(name, branch, self.settings.jira_uppercase_key);
                            }
                            *from_issue = true;
                            *full_access = false;
                            *existing_branch = false;
                        }
                        ui.add_space(8.0);
                        // Orca's Project: recent ones first, every Git project, or a new one.
                        let label = field_label(ui, "Project");
                        let mut recent: Vec<&Project> = vec![];
                        for (visited, _) in self.visited.iter().rev() {
                            if !recent.contains(&visited) && recent.len() < 3 {
                                recent.push(visited);
                            }
                        }
                        let git = |p: &&Project| p.kind == ruca_workspace::ProjectKind::Git;
                        let combo = egui::ComboBox::from_id_salt("new-worktree-project")
                            .width(ui.available_width())
                            .selected_text(form_project.name.clone())
                            .show_ui(ui, |ui| {
                                let sections = [
                                    (
                                        "Recent",
                                        recent.iter().copied().filter(git).collect::<Vec<_>>(),
                                    ),
                                    ("Projects", self.projects.iter().filter(git).collect()),
                                ];
                                for (heading, projects) in sections {
                                    if projects.is_empty() {
                                        continue;
                                    }
                                    ui.label(egui::RichText::new(heading).size(11.0).weak());
                                    for p in projects {
                                        let here = p.path == form_project.path;
                                        if ui.selectable_label(here, &p.name).clicked() && !here {
                                            switch_project = Some(p.clone());
                                        }
                                    }
                                }
                                ui.separator();
                                if ui.button("Add project").clicked() {
                                    add_project_form = true;
                                }
                            })
                            .response;
                        controls::label_combo(&combo, label.id);
                        ui.add_space(8.0);
                        // Orca's Workspace name, optional: the branch is made from it.
                        let label = field_label(ui, "Workspace name");
                        let field = ui
                            .horizontal(|ui| {
                                let field = egui::TextEdit::singleline(name)
                                    .hint_text("Automatic name")
                                    .desired_width(ui.available_width() - 28.0);
                                let salt = ("workspace-name", &form_project.path);
                                let field = controls::name_edit(salt, field);
                                let field = ui.add(field).labelled_by(label.id);
                                controls::emoji_picker(ui, name);
                                field
                            })
                            .inner;
                        if let Some(converted) = controls::shortcodes(name) {
                            *name = converted;
                        }
                        if !self.creation_lookup.active && ui.memory(|m| m.focused().is_none()) {
                            field.request_focus();
                        }
                        ui.add_space(8.0);
                        source.controls(ui, existing_branch, setup);
                        let label = field_label(ui, "Create From");
                        let project = Some(form_project.clone());
                        let default = project
                            .as_ref()
                            .and_then(|p| self.store.repo_settings(&p.path).ok())
                            .and_then(|s| s.base_ref);
                        let start = ui.add_enabled_ui(!source.review_head && !*existing_branch, |ui| ui
                            .horizontal(|ui| {
                                let usual = "the project's base branch";
                                let start = egui::TextEdit::singleline(base)
                                    .hint_text(default.as_deref().unwrap_or(usual))
                                    .desired_width(ui.available_width() - 110.0);
                                let salt = ("new-worktree-base", &form_project.path);
                                let start = controls::name_edit(salt, start);
                                let start = ui.add(start).labelled_by(label.id);
                                // Orca's Set as default: the branch typed becomes the base.
                                let typed = base.trim();
                                let settable =
                                    !typed.is_empty() && default.as_deref() != Some(typed);
                                let setting = (self.saving.iter().map(|(after, _)| after))
                                    .chain(self.saves.iter().map(|(after, _)| after))
                                    .any(|after| matches!(after, sidebar::AfterSave::Base(_)));
                                let caption = if setting { "Setting…" } else { "Set as default" };
                                let set =
                                    ui.add_enabled(settable && !setting, egui::Button::new(caption));
                                if set.clicked()
                                    && let Some(project) = &project
                                {
                                    let path = project.path.clone();
                                    let set = sidebar::saves::base(path.clone(), typed.to_owned());
                                    self.saves.push_back((sidebar::AfterSave::Base(path), set));
                                    ui.ctx().request_repaint();
                                }
                                start
                            })
                            .inner).inner;
                        if !source.review_head && !*existing_branch {
                            ui.checkbox(&mut source.refresh, "Fetch remote base before creating")
                                .on_hover_text("Fetch a remote branch before checkout. If the fetch fails, Ruca reports any cached commit it uses. A local branch stays local.");
                        }
                        // Orca's branch search: the branches that match what is typed, to pick.
                        // The matches show while the text is not yet one of them.
                        let query = base.trim().to_owned();
                        if !source.review_head && !*existing_branch && !query.is_empty()
                            && let Some(project) = &project
                        {
                            // Two repositories can match the same search text
                            // with completely different base branches.
                            let id = egui::Id::new(("create-from-refs", &project.path));
                            if let Some((path, asked, job)) = &self.base_search
                                && let Some(found) = job.poll()
                            {
                                if *path == project.path {
                                    let found = (asked.clone(), found.unwrap_or_default());
                                    ui.data_mut(|d| d.insert_temp(id, found));
                                }
                                self.base_search = None;
                            }
                            let (asked, mut refs): (String, Vec<String>) =
                                ui.data(|d| d.get_temp(id)).unwrap_or_default();
                            if asked != query {
                                // Until its own answer is there: what the last one had of it.
                                let typed = query.to_lowercase();
                                refs.retain(|name| name.to_lowercase().contains(&typed));
                                // One at a time: what is typed meanwhile is asked next.
                                if self.base_search.is_none() {
                                    let store = self.store.clone();
                                    let (path, text) = (project.path.clone(), query.clone());
                                    let job = job::Job::start(ui.ctx(), move || {
                                        // Local branches, remote ones and tags, by their short names.
                                        let refs = store.search_repo_refs(&path, &text, 6, false)?;
                                        let short = settings::worktree_base::short;
                                        Ok(refs.iter().map(|r| short(r).to_owned()).collect())
                                    });
                                    self.base_search =
                                        Some((project.path.clone(), query.clone(), job));
                                }
                            }
                            let picked = refs.contains(&query);
                            for name in refs.into_iter().filter(|_| !picked) {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(&name).font(theme::mono(12.0)),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                                {
                                    *base = name;
                                }
                            }
                        }
                        // Once the base is no longer being typed.
                        if !source.review_head && !*existing_branch && !start.has_focus() {
                            let chosen = Some(base.trim()).filter(|base| !base.is_empty());
                            source.fetch_early(
                                &self.store,
                                &form_project.path,
                                chosen.or(default.as_deref()),
                                self.settings.refresh_local_base,
                                &mut self.base_fetch,
                            );
                        }
                        ui.add_space(8.0);
                        let label = field_label(ui, "Agent [Optional]");
                        // Orca's picker: each agent by its mark, the default starred, and the
                        // way to their settings.
                        let default = self.agent_preferences.default_tui_agent.clone();
                        let agent_name = |id: Option<&str>| {
                            let starred = id.is_some() && id == default.as_deref();
                            let name = id.unwrap_or("Blank Terminal");
                            if starred {
                                format!("{name}  ★")
                            } else {
                                name.to_owned()
                            }
                        };
                        ui.horizontal(|ui| {
                            let combo = egui::ComboBox::from_id_salt("first-terminal")
                                .width(ui.available_width() - 30.0)
                                .selected_text(agent_name(*agent))
                                .show_ui(ui, |ui| {
                                    let ink = ui.visuals().widgets.inactive.fg_stroke.color;
                                    let shell = icons::widget(icons::Icon::Terminal, 14.0, ink);
                                    let blank =
                                        egui::Button::image_and_text(shell, "Blank Terminal")
                                            .selected(agent.is_none())
                                            .frame(false);
                                    if ui.add(blank).clicked() {
                                        *agent = None;
                                    }
                                    for installed in &self.agents {
                                        let mark = icons::agent_widget(installed.id, 14.0, ink)
                                            .unwrap_or_else(|| {
                                                icons::widget(icons::Icon::Terminal, 14.0, ink)
                                            });
                                        let row = egui::Button::image_and_text(
                                            mark,
                                            agent_name(Some(installed.id)),
                                        )
                                        .selected(*agent == Some(installed.id))
                                        .frame(false);
                                        if ui.add(row).clicked() {
                                            *agent = Some(installed.id);
                                        }
                                    }
                                })
                                .response;
                            controls::label_combo(&combo, label.id);
                            if controls::small_icon_button(
                                ui,
                                icons::Icon::Settings,
                                "Configure agents",
                            )
                            .clicked()
                            {
                                configure_agents = true;
                            }
                        });
                        if let Some(id) = agent.filter(|id| chat::provider_of(id).is_some()) {
                            let mut native = source.chat.unwrap_or_else(||creation::chat_by_default(&self.settings,id));
                            if ui.checkbox(&mut native, "Open in Chat").on_hover_text("Review the first message in Chat or queue it during checkout.").changed() {
                                source.chat=Some(native);
                            }
                        }
                        // Only an agent that takes its prompt as an argument can be given one.
                        let prompted = self
                            .agents
                            .iter()
                            .any(|a| Some(a.id) == *agent && a.accepts_prompt_argument);
                        let mut prompt_field = None;
                        if prompted || source.chat_provider(*agent,&self.settings).is_some() {
                            ui.add_space(4.0);
                            source.logs.offer(ui, prompt, &mut source.began);
                            let field = ui.add(
                                egui::TextEdit::multiline(prompt)
                                    .id_salt(("new-worktree-prompt", &form_project.path))
                                    .hint_text("What should the agent do first?")
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY),
                            )
                            .on_hover_text("First prompt");
                            prompt_field = Some(field);
                        }
                        // Full access, a choice for this launch: off for an issue's prompt.
                        if agent.is_some() {
                            ui.checkbox(full_access, "Full access")
                                .on_hover_text("Never asks before edits or commands");
                            if *from_issue {
                                ui.label(
                                    egui::RichText::new(
                                        "This prompt includes task content written by others. Review it before starting the agent or enabling Full access.",
                                    )
                                    .size(12.0)
                                    .weak(),
                                );
                            }
                        }
                        ui.add_space(8.0);
                        let (mut destination, mut note_field) = (None, None);
                        // Orca opens Advanced for a setup choice that is still to be made.
                        let unasked = |choice: &mut SetupChoice| {
                            !std::mem::replace(&mut choice.seen, true) && !choice.trust
                        };
                        let ask = setup.as_mut().is_some_and(unasked);
                        let ask = source.issue_choice().is_some_and(unasked) || ask;
                        let header = egui::CollapsingHeader::new("Advanced").open(ask.then_some(true));
                        controls::section(ui, header, "new-worktree-advanced", |ui| {
                                // Orca's Branch for this worktree: a new one, or one there is.
                                ui.label(egui::RichText::new("Branch for this worktree").size(12.5));
                                let choices = [(false, "New branch"), (true, "Existing branch")];
                                if !source.review_head && let Some(existing) = controls::segmented(ui, *existing_branch, &choices) {
                                    *existing_branch = existing;
                                }
                                if *existing_branch {
                                    ui.label(
                                        egui::RichText::new("A local branch the repository has, checked out as it is. New commits go on this branch.")
                                            .size(12.0)
                                            .weak(),
                                    );
                                }
                                // Orca's compact property list: Branch, Setup, then More options.
                                let p = theme::palette(ui.ctx());
                                let filled = parent.is_some()
                                    || !note.trim().is_empty()
                                    || sparse.is_some()
                                    || !path.is_empty();
                                if filled && !more.1 {
                                    more.0 = true;
                                }
                                more.1 = filled;
                                let gap = ui.spacing().item_spacing.y;
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let top = ui.cursor().top();
                                ui.painter().hline(ui.max_rect().x_range(), top, p.hairline());
                                property_row(ui, "Branch", |ui, key| {
                                    ui.add(
                                        egui::TextEdit::singleline(branch)
                                            .id_salt(("new-worktree-branch", &form_project.path))
                                            .hint_text("Auto")
                                            .font(theme::sans(12.5))
                                            .desired_width(f32::INFINITY),
                                    )
                                    .labelled_by(key)
                                });
                                if let Some(choice) = setup {
                                    creation::setup_rows(ui, choice, source.review_head, agent.is_some());
                                }
                                source.issue_rows(ui);
                                let saved = self.store.repo_settings(&form_project.path).unwrap_or_default();
                                let usual = settings::worktree_location::usual(&self.settings, saved.worktree_folder.as_deref());
                                let presets = saved.sparse_presets;
                                if more.0 {
                                    // The project's worktrees, field by field: the form is borrowed.
                                    let (listed, listed_metadata) = match self
                                        .listings
                                        .get(&form_project.path)
                                    {
                                        _ if self.project.as_ref() == Some(&*form_project) => {
                                            (&self.workspaces[..], &self.metadata)
                                        }
                                        Some(listing) => (&listing.workspaces[..], &listing.metadata),
                                        None => (&[][..], &sidebar::NO_METADATA),
                                    };
                                    let named = |path: &Path| {
                                        listed
                                            .iter()
                                            .find(|w| w.path == path)
                                            .map(|w| {
                                                sidebar::card_title(w, listed_metadata.get(&w.path))
                                                    .to_owned()
                                            })
                                            .unwrap_or_else(|| path.display().to_string())
                                    };
                                    // A value reads in the foreground and none is muted, and a
                                    // picker ends in a faint up-down chevron, as Orca's.
                                    let ink = |set: bool| if set { p.foreground } else { p.muted_foreground };
                                    let updown = |color: egui::Color32| {
                                        move |ui: &egui::Ui, rect: egui::Rect, _: &egui::style::WidgetVisuals, _: bool| {
                                            let faint = color.gamma_multiply(0.5);
                                            icons::paint(ui.painter(), rect, icons::Icon::ChevronsUpDown, faint);
                                        }
                                    };
                                    property_row(ui, "Nest under", |ui, key| {
                                        let shown = parent.as_deref().map_or("None".to_owned(), named);
                                        let combo = egui::ComboBox::from_id_salt("new-worktree-parent")
                                            .width(ui.available_width())
                                            .icon(updown(ink(parent.is_some())))
                                            .selected_text(
                                                egui::RichText::new(shown)
                                                    .size(12.5)
                                                    .color(ink(parent.is_some())),
                                            )
                                            .show_ui(ui, |ui| {
                                                // A new worktree has no children, so any workspace can
                                                // be its parent; Orca's search narrows them.
                                                let id = ui.id().with("parent-search");
                                                let mut search: String =
                                                    ui.data(|d| d.get_temp(id)).unwrap_or_default();
                                                ui.add(
                                                    egui::TextEdit::singleline(&mut search)
                                                        .hint_text("Search worktrees..."),
                                                );
                                                let needle = search.to_lowercase();
                                                ui.selectable_value(parent, None, "None");
                                                for w in listed {
                                                    let name = named(&w.path);
                                                    if name.to_lowercase().contains(&needle) {
                                                        ui.selectable_value(
                                                            parent,
                                                            Some(w.path.clone()),
                                                            name,
                                                        );
                                                    }
                                                }
                                                ui.data_mut(|d| d.insert_temp(id, search));
                                            })
                                            .response;
                                        controls::label_combo(&combo, key);
                                    });
                                    note_field = Some(property_row(ui, "Note", |ui, key| {
                                        ui.add(
                                            egui::TextEdit::multiline(note)
                                                .hint_text("Add note")
                                                .font(theme::sans(12.5))
                                                .desired_rows(1)
                                                .desired_width(f32::INFINITY),
                                        )
                                        .labelled_by(key)
                                    }));
                                    destination = Some(property_row(ui, "Destination", |ui, key| {
                                        let field = egui::TextEdit::singleline(path)
                                            .hint_text(usual)
                                            .font(theme::sans(12.5))
                                            .desired_width(f32::INFINITY);
                                        let salt = ("new-worktree-destination", &form_project.path);
                                        ui.add(controls::name_edit(salt, field)).labelled_by(key)
                                    }));
                                    // Orca's Checkout: a searchable list of the project's sparse
                                    // presets, with a new one or a change to one made right here.
                                    property_row(ui, "Checkout", |ui, key| {
                                        let shown = sparse.clone().unwrap_or_else(|| "Full".to_owned());
                                        let combo = egui::ComboBox::from_id_salt("new-worktree-sparse")
                                            .width(ui.available_width() - 30.0)
                                            .icon(updown(ink(sparse.is_some())))
                                            .selected_text(
                                                egui::RichText::new(shown)
                                                    .size(12.5)
                                                    .color(ink(sparse.is_some())),
                                            )
                                            .show_ui(ui, |ui| {
                                                let id = ui.id().with("preset-search");
                                                let mut search: String =
                                                    ui.data(|d| d.get_temp(id)).unwrap_or_default();
                                                ui.add(
                                                    egui::TextEdit::singleline(&mut search)
                                                        .hint_text("Find a preset…"),
                                                );
                                                let needle = search.to_lowercase();
                                                ui.selectable_value(sparse, None, "Full");
                                                let matching: Vec<&String> = presets
                                                    .keys()
                                                    .filter(|n| n.to_lowercase().contains(&needle))
                                                    .collect();
                                                if matching.is_empty() {
                                                    ui.label(
                                                        egui::RichText::new("No matching presets.")
                                                            .size(12.0)
                                                            .weak(),
                                                    );
                                                }
                                                for name in matching {
                                                    ui.selectable_value(
                                                        sparse,
                                                        Some(name.clone()),
                                                        name,
                                                    );
                                                }
                                                ui.separator();
                                                if ui.button("New preset").clicked() {
                                                    self.preset_edit =
                                                        Some((None, String::new(), String::new()));
                                                }
                                                ui.data_mut(|d| d.insert_temp(id, search));
                                            })
                                            .response;
                                        controls::label_combo(&combo, key);
                                        let chosen = sparse.as_ref().and_then(|n| presets.get(n));
                                        if let (Some(name), Some(dirs)) = (sparse.as_ref(), chosen)
                                            && controls::small_icon_button(
                                                ui,
                                                icons::Icon::Pencil,
                                                "Edit sparse preset",
                                            )
                                            .clicked()
                                        {
                                            self.preset_edit = Some((
                                                Some(name.clone()),
                                                name.clone(),
                                                dirs.join("\n"),
                                            ));
                                        }
                                    });
                                }
                                ui.spacing_mut().item_spacing.y = gap;
                                // The preset editor opens under Checkout.
                                if more.0
                                    && let Some((original, name, dirs)) =
                                        preset_editor(ui, &mut self.preset_edit, &presets, form_project)
                                {
                                    let path = &form_project.path;
                                    // A renamed preset leaves its old name behind.
                                    let saved = self
                                        .store
                                        .sparse_preset(path, &name, Some(&dirs))
                                        .and_then(|settings| match original {
                                            Some(old) if old != name => {
                                                self.store.sparse_preset(path, &old, None)
                                            }
                                            _ => Ok(settings),
                                        });
                                    match saved {
                                        Ok(_) => *sparse = Some(name),
                                        Err(e) => self.error = Some(e.to_string()),
                                    }
                                }
                                // Orca's More options and Fewer options, its chevron turned up.
                                let chevron =
                                    icons::widget(icons::Icon::ChevronDown, 12.0, p.muted_foreground);
                                let (label, chevron) = if more.0 {
                                    ("Fewer options", chevron.rotate(std::f32::consts::PI, egui::Vec2::splat(0.5)))
                                } else {
                                    ("More options", chevron)
                                };
                                let label = egui::RichText::new(label).size(11.5).color(p.muted_foreground);
                                if ui.add(egui::Button::new((label, chevron)).frame(false)).clicked() {
                                    more.0 = !more.0;
                                }
                            });
                        let fields = [(prompt_field, prompt), (note_field, note)];
                        creation::file_drop::fields(ui, &form_project.path, fields);
                        let destination = destination.is_some_and(|d| d.lost_focus());
                        (
                            !self.creation_lookup.active,
                            field.lost_focus() || destination || start.lost_focus(),
                        )
                    }
                });
                let (submittable, submitted_field) = body.inner;
                let submittable = submittable && !busy && !looking;
                // The scroll area measures its content on the first pass.
                // Recenter before publishing the new pointer targets.
                let height_key = body.id.with("last-height");
                let height = body.content_size.y;
                if ui.data_mut(|d| {
                    let before = d.get_temp::<f32>(height_key);
                    d.insert_temp(height_key, height);
                    before.is_none_or(|old| (old - height).abs() >= 1.)
                }) {
                    ctx.request_discard("workspace form height changed");
                }
                if let Some(provision) = self.provision.as_ref().filter(|_| busy) {
                    provision.show_progress(ui);
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add_space(8.0);
                // The affirmative action sits at the trailing edge; the way out stays quiet.
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let label = match form {
                            Form::Project { step, .. } => match step {
                                AddStep::Create if busy => "Creating…",
                                _ if busy => "Cloning…",
                                _ if looking => "Checking folder…",
                                AddStep::Start => "Add project",
                                AddStep::Clone => "Clone",
                                AddStep::Create => "Create project",
                                AddStep::Folder => "Open as Folder",
                            },
                            Form::Worktree { .. } => "Create",
                        };
                        // Orca's Command+Enter submits from any field, as the hint beside says.
                        let command_enter =
                            ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
                        let worktree = matches!(form, Form::Worktree { .. });
                        let submit = controls::primary_button(ui, submittable, label);
                        if busy || looking {
                            ui.add(crate::motion::Spinner::new().size(14.0));
                        }
                        if worktree {
                            let keys = ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                                egui::Modifiers::COMMAND,
                                egui::Key::Enter,
                            ));
                            ui.label(egui::RichText::new(keys).size(11.5).weak());
                            ui.checkbox(&mut self.create_more, "Create more");
                        }
                        if submit.clicked()
                            || (submittable && command_enter)
                            || (submittable
                                && submitted_field
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            match form {
                                Form::Project {
                                    step,
                                    path,
                                    url,
                                    name,
                                } => match step {
                                    AddStep::Start | AddStep::Folder => {
                                        match provision::typed_folder(path) {
                                            // A folder without Git is asked about first.
                                            Ok(folder) if *step == AddStep::Start => {
                                                look = Some(folder);
                                            }
                                            Ok(folder) => add = Some(folder),
                                            Err(e) => self.error = Some(e.to_string()),
                                        }
                                    }
                                    AddStep::Clone => {
                                        let folder = self.clone_folder.as_ref();
                                        let folder = folder.filter(|f| f.is_for(url, path));
                                        let name = folder.map(|f| f.name.clone());
                                        provision = Some((
                                            path.clone(),
                                            name.unwrap_or_default(),
                                            url.clone(),
                                        ));
                                    }
                                    AddStep::Create => {
                                        provision =
                                            Some((path.clone(), name.clone(), String::new()));
                                    }
                                },
                                Form::Worktree {
                                    project,
                                    name,
                                    branch,
                                    path,
                                    agent,
                                    base,
                                    prompt,
                                    setup,
                                    parent,
                                    sparse,
                                    note,
                                    full_access,
                                    source,
                                    existing_branch,
                                    ..
                                } => {
                                    // The branch given, else one made from the name, else an
                                    // automatic one.
                                    let stamp = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map_or(0, |d| d.as_secs());
                                    let made_up = self.settings.workspace_auto_name
                                        && !*existing_branch
                                        && creation::naming::unnamed(name, branch, &prefix);
                                    let branch = &branch_for(
                                        name,
                                        branch,
                                        &prefix,
                                        stamp,
                                    );
                                    // The first terminal's command, refused here while the
                                    // dialog can still say why.
                                    let chat = source.chat_provider(*agent, &self.settings)
                                        .map(|provider|creation::Composer::new(provider,*full_access,prompt.clone()));
                                    let argv =
                                        match self.agents.iter().find(|a| Some(a.id) == *agent) {
                                            Some(_) if chat.is_some() => Ok(vec![]),
                                            Some(agent) => agent_argv_with(
                                                agent,
                                                &self.settings,
                                                Some(prompt.as_str()),
                                                *full_access,
                                            ),
                                            None => Ok(vec![]),
                                        };
                                    match argv {
                                        Ok(argv) => {
                                            // Changes made for a PR head apply only to that review.
                                            let key = project.path.to_str();
                                            if let (Some(key), Some(choice)) = (key, &setup)
                                                && !source.review_head {
                                                let kept = &mut self.settings.setup_scripts;
                                                kept.remove(key);
                                                if choice.trust && choice.run {
                                                    kept.insert(
                                                        key.to_owned(),
                                                        choice.script.clone(),
                                                    );
                                                }
                                            }
                                            if let (Some(key), Some(choice)) = (key, source.issue_choice()) {
                                                let kept = &mut self.settings.issue_commands;
                                                kept.remove(key);
                                                if choice.trust && choice.run {
                                                    kept.insert(key.to_owned(), choice.script.clone());
                                                }
                                            }
                                            let (mut opening, argv, title) = creation::Opening::prepare(chat, setup.as_ref(), *agent, argv);
                                            opening.issue = source.issue_line();
                                            create = Some(NewWorktree {
                                                opening,
                                                source: source.clone(),
                                                project: project.clone(),
                                                branch: branch.clone(),
                                                path: provision::typed_destination(project, path),
                                                base: (!base.trim().is_empty())
                                                    .then(|| base.trim().to_owned()),
                                                argv,
                                                title,
                                                parent: parent.clone(),
                                                sparse: sparse.clone(),
                                                note: note.clone(),
                                                name: name.clone(),
                                                made_up,
                                                existing: *existing_branch,
                                            })
                                        }
                                        Err(e) => self.error = Some(e.to_string()),
                                    }
                                }
                            }
                        }
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                        // Orca's Back to the ways to add.
                        if let Form::Project { step, .. } = form
                            && *step != AddStep::Start
                            && controls::ghost_button(ui, true, "Back").clicked()
                        {
                            *step = AddStep::Start;
                            back = true;
                        }
                    },
                );
            });
        if browse && self.project_picker.is_none() {
            let several = matches!(
                &self.form,
                Some(Form::Project {
                    step: AddStep::Start,
                    ..
                })
            );
            self.project_picker = picker::project(ctx, several);
        }
        if self.project_picker.is_some() {
            return;
        }
        // A click beside the dialog does not throw a running clone away.
        let closed = modal.should_close() && !(busy && modal.backdrop_response.clicked());
        if let Some(provision) = self.provision.as_ref().filter(|_| busy && (back || closed)) {
            provision.cancel();
        }
        if closed {
            self.form = None;
            self.error = None;
        }
        if configure_agents {
            self.form = None;
            self.open_settings(ctx, Some(settings::Pane::Agents));
        }
        if let Some(project) = switch_project {
            self.switch_worktree_project(project);
        }
        if add_project_form {
            self.open_project_step(AddStep::Start);
        }
        if let Some(folder) = look.filter(|_| !closed) {
            add = self.look_at(ctx, folder);
        }
        // Its answer can come with the frame that Cancel is pressed in.
        if let Some(path) = add.filter(|_| !closed) {
            self.form = None;
            self.next = Some(Navigation::AddProject(path));
        }
        if let Some((parent, name, url)) = provision {
            self.start_provision(ctx, parent, name, url);
        }
        if let Some(asked) = create {
            // The draft is kept until the worktree is made, to reopen if it fails.
            self.set_creation_aside();
            self.last_draft = self.form.clone();
            self.start_creation(ctx, asked);
        }
    }

    /// What the window shows of the open workspace, which Git may not know.
    fn files_on_screen(&self) -> Vec<PathBuf> {
        let explorer = self.explorer.iter().flat_map(|e| e.shown());
        let previewed = self.workspace.iter().flat_map(|root| {
            let images = self.md_images.values();
            images.map(move |image| root.join(&image.path))
        });
        let pictures = self.pictures.keys().cloned();
        explorer.chain(pictures).chain(previewed).collect()
    }

    /// Follows what other programs, an agent in a terminal first of all, change in the open
    /// workspace: the tree, the documents without edits and the source control panel.
    fn follow_disk(&mut self, ctx: &egui::Context) {
        // On Windows a file or folder that is being read cannot be deleted. What changes
        // meanwhile is taken in after a deletion that failed.
        if !self.follows_disk || self.silent() || cfg!(windows) && self.deleting_worktree() {
            return;
        }
        if self.watched != self.workspace {
            self.watched.clone_from(&self.workspace);
            self.watch = self
                .workspace
                .as_ref()
                .map(|root| watch::Watch::start(ctx, root));
        }
        let root = self.workspace.as_deref();
        if let Some(mut watch) = self.watch.take() {
            watch.look(ctx, || self.files_on_screen());
            self.watch = Some(watch);
        }
        for (_, watch) in self.folder_tools.watches(root) {
            watch.look(ctx, Vec::new);
        }
        let outer = self.watch.as_ref();
        // At most once a second, however many files change.
        let wait = std::time::Duration::from_secs(1).saturating_sub(self.watched_at.elapsed());
        if !wait.is_zero() {
            if outer.is_some_and(watch::Watch::pending)
                || self.folder_tools.watches(root).any(|(_, w)| w.pending())
            {
                ctx.request_repaint_after(wait);
            }
            return;
        }
        // Drain every flag even when one edit was observed by several watchers.
        let workspace_changed = outer.is_some_and(watch::Watch::take);
        let attached = self.folder_tools.watches(root);
        let changed: Vec<_> = attached.filter(|(_, watch)| watch.take()).collect();
        if workspace_changed || !changed.is_empty() {
            watch::ask_again(ctx);
            self.watched_at = std::time::Instant::now();
        }
        for (path, _) in changed {
            self.review.invalidate_worktree(path);
        }
        if workspace_changed {
            self.notice_open_project();
            self.read_again(ctx);
        }
    }

    fn read_again(&mut self, ctx: &egui::Context) {
        watch::ask_again(ctx);
        self.review.invalidate();
        self.note_index.changed();
        self.blame.again();
        self.refresh_pictures(ctx);
        if let Some(explorer) = &mut self.explorer {
            explorer.refresh();
        }
    }

    /// Keeps the open documents to what is on disk. Called again once all is drawn, for what a
    /// frame asked for: nothing else may bring another one.
    fn poll_documents(&mut self, ctx: &egui::Context) {
        if self.poll_saves() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        // Windows does not delete a folder while a file in it is read.
        if !(cfg!(windows) && self.deleting_worktree())
            && let Some(explorer) = &mut self.explorer
        {
            explorer.poll_documents(ctx);
        }
    }

    /// Takes in the saves that were not waited for, as those that were. Whether one still goes on.
    fn poll_saves(&mut self) -> bool {
        let Some(explorer) = &mut self.explorer else {
            return false;
        };
        let workspace = self.workspace.as_ref();
        let mut tabs = workspace.and_then(|w| self.benches.get_mut(w));
        let (mut landed, mut edited) = (false, false);
        let writing = explorer.poll_saves(|doc, previous| {
            let tabs = tabs.as_mut();
            if let Some(note) = tabs.and_then(|tabs| tabs.untitled.get_mut(&doc.path)) {
                note.autosaved(doc, previous);
            }
            landed = true;
            edited |= doc.dirty();
        });
        if edited {
            // It was typed in meanwhile, maybe back to what the file had before.
            self.edited_at.get_or_insert_with(std::time::Instant::now);
        }
        if landed {
            self.review.invalidate();
            if !writing && !edited {
                self.error.take_if(|e| e.ends_with(navigation::NOT_YET));
            }
        }
        writing
    }

    /// With the setting on, saves every edited file once the editor has been still for the
    /// delay the settings give. A file that cannot be saved keeps its edits and says why.
    fn autosave(&mut self, ctx: &egui::Context) {
        self.autosave_at(ctx, std::time::Instant::now());
    }

    fn autosave_at(&mut self, ctx: &egui::Context, now: std::time::Instant) {
        let delay = u64::from(self.settings.autosave_delay_ms.clamp(200, 10_000));
        let still = std::time::Duration::from_millis(delay);
        // What is edited is saved once the disk answers.
        let edited = (self.edited_at).filter(|_| self.settings.autosave && !self.silent());
        let Some(edited) = edited else {
            return;
        };
        // Sample the clock once. The deadline can pass between a comparison and a second read.
        let wait = still.saturating_sub(now.saturating_duration_since(edited));
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        self.edited_at = None;
        let crlf = self.save_line_endings();
        if let Some(explorer) = &mut self.explorer {
            let mut tabs = self
                .workspace
                .as_ref()
                .and_then(|w| self.benches.get_mut(w));
            match explorer.save_all(
                self.settings.final_newline,
                crlf,
                self.disk_change.held_buffer(),
                |doc, previous| {
                    if let Some(note) = tabs
                        .as_mut()
                        .and_then(|tabs| tabs.untitled.get_mut(&doc.path))
                    {
                        note.autosaved(doc, previous);
                    }
                },
            ) {
                Ok(()) => self.review.invalidate(),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => self.edited_at = Some(now),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }

    /// Winit reads the zoom when it computes the first window's logical size.
    /// A deferred zoom would resize restored PTYs to temporary column counts,
    /// truncating existing output before the split settles at its saved width.
    fn prepare_window(&mut self, ctx: &egui::Context) {
        configure_shared_style(ctx);
        fold_words::install(ctx);
        if let Some(zoom) = self.saved.zoom.filter(|value| value.is_finite()) {
            ctx.options_mut(|options| options.zoom_factor = zoom.clamp(0.5, 2.0));
        }
        self.apply_workspace_fonts(ctx);
    }

    fn apply_scrollback(&mut self) {
        let rows = terminal_session::scrollback_rows(self.settings.scrollback_rows);
        if self.scrollback_applied == rows {
            return;
        }
        self.scrollback_applied = rows;
        for split in self
            .benches
            .values_mut()
            .flat_map(tabs::Tabs::terminals_mut)
        {
            for pane in split.leaves_mut() {
                pane.set_scrollback_rows(rows);
            }
        }
    }

    fn project_sidebar_visible(&self) -> bool {
        self.sidebar_open
            && self.page != Page::Settings
            && (!self.settings.app_rail || self.page == Page::Workbench)
    }

    fn show(&mut self, ctx: &egui::Context) {
        if self.chats_held(ctx) {
            return;
        }
        focus::begin(ctx);
        self.floating.shortcuts(ctx, &self.settings.shortcuts);
        self.front_escape(ctx);
        self.app_menu_frame(ctx);
        self.later_launches(ctx);
        self.poll_open_files(ctx);
        if let Some(target) = notify::clicked() {
            single_instance::bring_forward(ctx);
            if let Some(target) = target {
                self.queue_notification(ctx, target);
            }
        }
        self.follow_clicked(ctx);
        self.poll_keybindings(ctx);
        self.observe_tab_traversal(ctx);
        self.observe_tab_ime(ctx);
        self.sync_chat_drafts(ctx);
        self.offer_chat_agents(ctx);
        if github_refresh::observe(ctx) {
            self.refresh_stale_pull_badges();
            self.notice_projects();
        }
        if let Some(project) = github_refresh::take_signed_in(ctx) {
            self.forget_pulls(project.as_deref());
        }
        if let Some((path, confirmed)) = github_refresh::take_merged(ctx) {
            self.note_pull(&confirmed);
            self.refresh_after_pull(ctx, &path);
        }
        self.poll_picker(ctx);
        self.poll_pdf_export(ctx);
        chat::picture_out::poll(ctx);
        creation::file_drop::hold(ctx, matches!(self.form, Some(Form::Worktree { .. })));
        // A toast action is read one frame after the click. Enter before the
        // focus snapshot can be replaced by the now-dismissed action button.
        if toast::acted(ctx, shortcuts::OPEN_POLICY) {
            self.open_settings(ctx, Some(settings::Pane::Shortcuts));
            self.settings_target = Some(("Shortcuts in terminal".into(), None));
        }
        self.settings_frame(ctx);
        // Before anything takes a key from this frame: a key in it ends a double-tap.
        ctx.input(|i| self.taps.step(i));
        self.follow_silence(ctx);
        self.autosave(ctx);
        self.follow_disk(ctx);
        self.poll_file_paste(ctx);
        self.poll_note_pictures(ctx);
        self.read_headings(ctx);
        #[cfg(unix)]
        self.sync_agent_hooks(ctx);
        if ruca_sessions::chat::shell_env::take_fresh() {
            self.find_agents();
            sidebar::look_for_editors_again();
            self.try_tools_again(ctx);
            // Git may have failed for the lack of a helper that it finds now.
            self.read_again(ctx);
        }
        self.poll_documents(ctx);
        self.fill_strips(ctx);
        self.poll_sessions(ctx);
        self.poll_transcript_chat(ctx);
        // After the look at the terminals, which tells whether one is at work.
        self.cli_requests(ctx);
        self.review_browser(ctx);
        self.review_contact(ctx);
        self.poll_chat_activity(ctx);
        self.poll_unopened(ctx);
        self.stopped_chats(ctx);
        self.continue_queues(ctx);
        self.finish_creation(ctx);
        self.poll_formatting(std::time::Duration::ZERO);
        self.local_base.poll(
            ctx,
            &mut self.settings.refresh_local_base,
            &mut self.settings.local_base_suggestion_dismissed,
        );
        // Orca's Settings link of the suggestion's confirmation: the switch, in Settings › Git.
        if toast::acted(ctx, local_base::SETTINGS) {
            self.open_settings(ctx, Some(settings::Pane::Git));
            self.settings_target = Some(("Keep local main up to date".to_owned(), None));
        }
        if settings::github_way_asked(ctx) {
            self.open_settings(ctx, Some(settings::Pane::Integrations));
        }
        self.unshallow(ctx);
        self.finish_provision(ctx);
        self.finish_adding(ctx);
        self.finish_saves(ctx);
        self.poll_plugins(ctx);
        self.load_appearance();
        browser::zoom::load(ctx, &self.settings);
        if std::mem::take(&mut self.fullscreen_pending) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        }
        // Orca's Theme: light, dark, or the system's.
        let wanted = match self.settings.appearance.as_str() {
            "light" => egui::ThemePreference::Light,
            "dark" => egui::ThemePreference::Dark,
            _ => egui::ThemePreference::System,
        };
        if ctx.options(|o| o.theme_preference) != wanted {
            ctx.set_theme(wanted);
        }
        // Each mode's theme, styled again when a choice of them changes.
        let chosen = [
            &self.settings.dark_theme,
            &self.settings.light_theme,
            &self.settings.terminal_dark_theme,
            &self.settings.terminal_light_theme,
        ]
        .map(String::clone);
        if self.themes_applied.as_ref() != Some(&chosen) {
            theme::apply(
                ctx,
                self.app_theme(false).as_ref(),
                self.app_theme(true).as_ref(),
            );
            self.themes_applied = Some(chosen);
        }
        self.apply_scrollback();
        self.apply_workspace_fonts(ctx);
        editor_text::share(ctx, &self.settings);
        self.saving_notice(ctx);
        crate::chat::behavior::begin_frame(ctx, self.settings.chat_behavior);
        crate::diff::begin_frame(ctx, &self.settings);
        // The source control panel and the changes tab both read these.
        self.review.upstream = self.settings.compare_upstream;
        self.review.staged_first = self.settings.staged_first;
        let project = self.project.as_ref().map(|p| p.path.clone());
        self.lend_writing(ctx, project.as_deref());
        let s = &self.settings;
        let [r, g, b] = s.sidebar_tint;
        theme::set_sidebar_tint(
            ctx,
            s.sidebar_tinted.then(|| {
                (
                    egui::Color32::from_rgb(r, g, b),
                    s.sidebar_tint_strength.clamp(0.0, 1.0),
                )
            }),
        );
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(split::ATTENTION), s.terminal_attention));
        // Orca's file explorer options, taken up by the tree when they change.
        if let Some(explorer) = &mut self.explorer {
            explorer.set_options(!s.show_git_ignored, s.follow_symlinks, !s.show_dotfiles);
        }
        let palette = self.terminal_palette(ctx);
        theme::set_terminal_prefs(
            ctx,
            theme::TerminalPrefs {
                cursor_shape: self.settings.cursor_shape.clone(),
                copy_on_select: self.settings.copy_on_select,
                inactive_opacity: self.settings.inactive_pane_opacity.clamp(0.0, 1.0),
                padding: (
                    self.settings.terminal_padding_x.clamp(0.0, 32.0),
                    self.settings.terminal_padding_y.clamp(0.0, 32.0),
                ),
                plain_click: self.settings.plain_click.clone(),
                middle_click: self.settings.middle_click.clone(),
                osc52: self.settings.osc52_clipboard,
                right_click_paste: self.settings.right_click_paste,
                word_separators: self.settings.word_separators.clone(),
                option_as_alt: self.settings.option_as_alt,
                line_height: self.settings.terminal_line_height.clamp(0.8, 2.0),
                ligatures: self.settings.terminal_ligatures.enabled(
                    &self.settings.terminal_font_family,
                    theme::terminal_family_found(ctx),
                ),
                cursor_blink: self.settings.cursor_blink,
                feel: self.settings.terminal_feel.bounded(),
                palette: Some(palette),
            },
        );
        self.sessions.set_view(terminal::view(ctx, None));
        // Outermost first: the status bar spans the window, the sidebars span the height above
        // it, and the tab strip belongs to the workbench column between them.
        self.hold_awake(self.wants_awake());
        if self.settings.status_bar {
            self.status_bar(ctx);
        } else {
            self.usage.hide(ctx);
        }
        self.onboarding_dialog(ctx);
        self.new_bot_dialog(ctx);
        self.delete_dialog(ctx);
        self.follow_bot_change(std::time::Duration::ZERO);
        // Pull requests are read whether or not the sidebar shows: Checks needs them too.
        self.load_listings(ctx);
        self.refresh_sleeping_filter(ctx);
        self.dispatch_automations(ctx);
        self.finish_branch_switch(ctx);
        // The Open in menus are drawn by free functions; they read the apps from the context.
        let apps = sidebar::OpenIn {
            hidden: self.settings.open_in_hidden.clone(),
            custom: self.settings.open_in_apps.clone(),
        };
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(sidebar::OPEN_IN), apps));
        board::use_statuses(&self.settings.board_statuses);
        shortcuts::share(ctx, &self.settings.shortcuts);
        let customize = egui::Id::new(sidebar::CUSTOMIZE_APPS);
        if ctx.data_mut(|d| d.remove_temp::<bool>(customize)).is_some() {
            self.open_settings(ctx, Some(settings::Pane::General));
        }
        // Orca keeps the app rail beside Settings and replaces the workspace list.
        if self.settings.app_rail {
            self.app_rail(ctx);
        }
        self.left_gives_way(ctx);
        if self.project_sidebar_visible() {
            self.sidebar(ctx);
        } else {
            // Out of sight the list keeps no keyboard: Delete workspace would act on its card.
            self.list_cursor = None;
        }
        // An Escape that closed a menu of what is drawn so far is not for the rest.
        focus::spend_escape(ctx);
        if self.page == Page::Workbench {
            self.board_drawer(ctx);
        }
        self.right_gives_way(ctx);
        if self.right_sidebar_open && self.right_belongs() {
            self.right_sidebar(ctx);
            if self.activity != right_sidebar::Activity::Explorer {
                self.search.out_of_sight();
            }
        } else {
            self.search.out_of_sight();
        }
        focus::spend_escape(ctx);
        terminal::claude_panel::begin_frame(ctx, self.settings.claude_diff_panel_notice_seen);
        self.creation_panel(ctx);
        self.workbench(ctx);
        crate::diff::finish_frame(ctx, &mut self.settings);
        self.settings.claude_diff_panel_notice_seen |= terminal::claude_panel::seen(ctx);
        let pass = ctx.cumulative_pass_nr();
        self.pictures.retain(|_, image| image.seen == pass);
        self.md_images.retain(|uri, image| {
            if image.seen != pass {
                ctx.forget_image(uri);
            }
            image.seen == pass
        });
        self.poll_documents(ctx);
        self.disk_change_dialog(ctx);
        self.history_dialog(ctx);
        self.review.base_dialog(
            ctx,
            self.workspace
                .as_deref()
                .filter(|_| self.page == Page::Workbench),
        );
        self.tab_switcher(ctx);
        self.quick_command_dialog(ctx);
        history::page::open_asked(ctx);
        self.link_dialogs(ctx);
        self.zoom_overlay(ctx);
        self.nested_import_dialog(ctx);
        self.adding_dialog(ctx);
        self.reading_logs_dialog(ctx);
        self.agent_launch_dialog(ctx);
        self.agent_fork_dialog(ctx);
        self.review_recovery_dialog(ctx);
        self.open_failed_dialog(ctx);
        self.desktop_recovery(ctx);
        self.catalog_recovery(ctx);
        self.chat_recovery(ctx);
        self.updated_on_disk(ctx);
        // A dialog that is open says its own error in place.
        let quiet = self.form.is_some() || self.prompt.is_some();
        self.storage_notice(ctx, quiet);
        let front = ctx.memory(|m| m.top_modal_layer());
        let quiet = quiet || front.is_some_and(|front| front.id == "unsaved-changes".into());
        toast::show(ctx, &mut self.error, quiet);
        chat::rewind::show_files_back(ctx);
        self.remote.show(ctx);
        self.port_forwards(ctx);
        self.update_frame(ctx);
        self.bot_request_frame(ctx);
        self.install_frame(ctx);
        self.floating
            .show(ctx, &mut self.unsaved_files, &mut self.next);
        self.dialog(ctx);
        self.prompt_dialog(ctx);
        self.cleanup_frame(ctx);
        self.markdown_dialog(ctx);
        self.jump_palette(ctx);
        self.quick_open(ctx);
        self.terminal_preview(ctx);
        self.agent_session_dialogs(ctx);
        self.finish_file_drop(ctx);
        if !self.updates.installing() && !self.quit_all_frame(ctx) {
            self.finish_navigation(ctx);
        }
        self.finish_chat_drafts(ctx);
        self.open_side_chats(ctx);
        self.assist_chats(ctx);
        self.name_chats(ctx);
        self.follow_pointer(ctx);
        self.finish_terminal_keys(ctx);
        self.stop_hidden_tidy_ups();
        self.follow_bot_sign_ins(ctx);
        self.sync_window_title(ctx);
        #[cfg(target_os = "macos")]
        self.sync_dock_badge();
        self.file_copy.finish_frame(ctx);
        self.finish_put_back(ctx);
        self.finish_trash();
        self.move_region(ctx);
        self.note_moves_frame(ctx);
        self.keep_unsaved_files(ctx);
        focus::finish(ctx, self.app_menu.is_open(ctx));
        // At most once a second: a sidebar drag changes the state on every frame. A window
        // about to close has no later frame to save in.
        let closing = ctx.input(|i| i.viewport().close_requested());
        // Only with a look at the terminals: every other frame asks for the one that does both.
        let second = std::time::Duration::from_secs(1);
        if closing || self.polled_at.saturating_duration_since(self.saved_at) >= second {
            self.saved_at = self.polled_at;
            self.save_state(ctx);
        } else {
            // Never at once: egui then draws one frame more after the save, which asks again.
            let wait = second.saturating_sub(self.polled_at.elapsed());
            ctx.request_repaint_after(wait.max(std::time::Duration::from_millis(1)));
        }
    }
}

impl eframe::App for Desktop {
    // On macOS Command-Q can reach this callback without returning from run_native.
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.finish_forwards();
        self.finish_webhook_copy();
        self.finish_project_saves();
        self.finish_look_focus();
        self.poll_formatting(format::LIMIT);
        self.finish_automation_starts();
        self.finish_tidy_ups();
        // A bot that was paused just before Ruca quits stays paused.
        self.follow_bot_change(std::time::Duration::from_secs(5));
        self.finish_bot_sign_ins();
        self.finish_bot_deletion();
        self.agent_runs.finish();
        self.end_side_chats();
        self.workspace_naming.finish();
        self.chat_text.finish();
        self.file_copy.finish_writes();
        self.updates.finish();
        self.note_pictures.finish();
        self.note_moves.finish();
        self.finish_deletion();
        self.chat_recovery.finish();
        self.end_rewinds();
        self.finish_conflicts();
        self.end_creation();
        self.end_provision();
        self.finish_unsaved_files();
        self.end_saves(sidebar::END_LIMIT);
        self.finish_window_writes();
        #[cfg(unix)]
        self.agent_hooks.finish();
        #[cfg(target_os = "macos")]
        lifecycle::record(c"shutdown callback");
    }

    #[cfg(target_os = "macos")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        use right_sidebar::tree_drag::finder;
        let view = self.window_view.as_ref();
        finder::follow(ctx, raw, || finder::pointer(ctx, view?));
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        {
            if self.window_view.is_none() {
                self.window_view = right_sidebar::tree_drag::finder::view(frame);
            }
            self.mac_menu_action(ctx);
            if lifecycle::quit_asked() && !self.quit_all.open() && !self.updates.installing() {
                single_instance::bring_forward(ctx);
                self.put_form_aside();
                self.next = Some(Navigation::Quit);
            }
        }
        self.tray_frame(ctx, frame);
        motion::follow(ctx);
        self.show(ctx);
        self.window_writes.remember_context(ctx);
        terminal::finish_paste_frame(ctx);
        self.present_picker(ctx, frame);
        self.activate_initial_terminal(ctx, Desktop::start_terminal);
        #[cfg(target_os = "macos")]
        {
            let mut tabs = self.benches.values().flat_map(|tabs| &tabs.list);
            let open = tabs.any(|tab| matches!(tab, Tab::Browser));
            self.browser
                .embed(ctx, frame, open, self.settings.browser_idle_hours);
            for tabs in self.benches.values_mut() {
                tabs.browser_pages
                    .embed(ctx, frame, self.settings.browser_idle_hours);
            }
            self.window_close.finish_frame();
            lifecycle::hold_quit(
                ctx,
                self.quit_all.open() || self.updates.installing() || self.asks_before_quit(ctx),
            );
            self.sync_mac_menu(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    /// A previously used strip for fixtures that switch between the two tool tabs.
    pub(super) fn save_tool_tabs(store: &Store) -> io::Result<()> {
        let (mut saved, unreadable) = state::Saved::load(store.profile_dir());
        if unreadable {
            return Ok(());
        }
        for project in store.list()? {
            let key = project.path.to_str().unwrap().to_owned();
            saved
                .workspaces
                .entry(key)
                .or_insert_with(|| state::SavedTabs {
                    tabs: vec![state::SavedTab::Chat, state::SavedTab::Browser],
                    ..Default::default()
                });
        }
        saved.store(store.profile_dir())
    }

    /// A window over a folder project holding one file, driven by label like a user would.
    pub(super) fn window(root: &Path) -> io::Result<egui_kittest::Harness<'static, Desktop>> {
        let mut harness = window_at_once(root)?;
        job::calm::settle(&mut harness);
        Ok(harness)
    }

    /// The same while it still reads.
    pub(super) fn window_at_once(
        root: &Path,
    ) -> io::Result<egui_kittest::Harness<'static, Desktop>> {
        let folder = root.join("project");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("notes"), "local-only")?;
        let store = Store::new(root.join("state"));
        store.add(&folder)?;
        save_tool_tabs(&store)?;
        let app = Desktop::new(store)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.state_mut().explorer.as_mut().unwrap().settle()?;
        harness.run_steps(1);
        Ok(harness)
    }

    /// Git runs off the UI thread: keeps drawing until the window shows `label`.
    fn wait_for(harness: &mut egui_kittest::Harness<'_, Desktop>, label: &str) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < until {
            harness.run_steps(2);
            if harness.query_by_label(label).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the window never showed {label:?}");
    }

    /// The tree in view is read off the UI thread: keeps drawing until it shows what is there.
    pub(super) fn tree_read(harness: &mut egui_kittest::Harness<'_, Desktop>) {
        read(harness, |explorer| {
            explorer.settled() && explorer.looked_at()
        });
    }

    /// The same for the open documents alone, as the tree is only read while it is shown.
    pub(super) fn documents_read(harness: &mut egui_kittest::Harness<'_, Desktop>) {
        read(harness, explorer::Explorer::looked_at);
    }

    fn read(
        harness: &mut egui_kittest::Harness<'_, Desktop>,
        done: fn(&explorer::Explorer) -> bool,
    ) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
        harness.run_steps(2);
        while !done(harness.state().explorer.as_ref().unwrap()) {
            assert!(std::time::Instant::now() < until, "nothing was read");
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.run_steps(2);
        }
        // The answer may have come once the frame was drawn.
        harness.step();
    }

    /// A project's settings are saved off the UI thread.
    pub(super) fn project_saved(harness: &mut egui_kittest::Harness<'_, Desktop>) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        harness.run_steps(3);
        while !harness.state().saving_projects.is_empty() {
            assert!(std::time::Instant::now() < until, "the save never ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.run_steps(3);
        }
    }

    /// Runs Git in `repo` with an identity for commits and returns what it printed.
    fn git(repo: &Path, args: &[&str]) -> io::Result<String> {
        let out = std::process::Command::new("git")
            .current_dir(repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()?;
        assert!(out.status.success(), "git {args:?}");
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[test]
    fn the_branch_menu_switches_and_creates_a_branch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("readme"), "hi")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        git(&repo, &["branch", "feature"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);

        wait_for(&mut harness, "Branch main");
        harness.get_by_label("Branch main").click();
        wait_for(&mut harness, "feature");
        harness.get_by_label("feature").click();
        wait_for(&mut harness, "Branch feature");
        assert_eq!(git(&repo, &["branch", "--show-current"])?, "feature\n");
        // The status bar reads the branch from the workspace.
        let shown = harness.state().workspaces[0].branch.clone();
        assert_eq!(shown.as_deref(), Some("feature"));

        // A new branch starts at the checked-out commit and is switched to.
        harness.get_by_label("Branch feature").click();
        harness.run_steps(2);
        harness
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .find(|node| node.rect().left() > 900.0)
            .unwrap()
            .click();
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("topic/new".into()));
        harness.run_steps(2);
        harness.get_by_label("Create").click();
        wait_for(&mut harness, "Branch topic/new");
        assert_eq!(git(&repo, &["branch", "--show-current"])?, "topic/new\n");
        let head = git(&repo, &["rev-parse", "main"])?;
        assert_eq!(git(&repo, &["rev-parse", "topic/new"])?, head);

        // The history lists the commit, and choosing it shows what it changed.
        // Source Control loads the same commit asynchronously with an identical
        // label. Only the History tab should be able to satisfy this assertion.
        harness.state_mut().right_sidebar_open = false;
        let workspace = harness.state().workspace.clone().unwrap();
        let tabs = harness.state_mut().benches.get_mut(&workspace).unwrap();
        tabs.reveal(Tab::Changes);
        harness.run_steps(2);
        harness.get_by_label("History").click();
        let row = format!("{} t init", &head[..8]);
        wait_for(&mut harness, &row);
        harness.get_by_label(&row).click();
        wait_for(&mut harness, &head[..10]);
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    /// A repository whose `main` merged `feature`, with one commit more on `side`.
    fn branched(repo: &Path) -> io::Result<()> {
        std::fs::create_dir(repo)?;
        let commit = |file: &str, subject: &str| {
            std::fs::write(repo.join(file), subject)?;
            git(repo, &["add", "."])?;
            git(repo, &["commit", "-q", "-m", subject])
        };
        git(repo, &["init", "-q", "-b", "main"])?;
        commit("base", "base")?;
        git(repo, &["switch", "-q", "-c", "feature"])?;
        commit("feature", "on feature")?;
        git(repo, &["switch", "-q", "main"])?;
        commit("main", "on main")?;
        git(repo, &["merge", "-q", "--no-ff", "-m", "merged", "feature"])?;
        git(repo, &["switch", "-q", "-c", "side"])?;
        commit("side", "on side")?;
        git(repo, &["switch", "-q", "main"])?;
        Ok(())
    }

    #[test]
    fn repositories_in_a_folder_are_scanned_and_imported_as_a_group() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let parent = root.path().join("work");
        std::fs::create_dir_all(&parent)?;
        for name in ["api", "web"] {
            branched(&parent.join(name))?;
        }
        let store = Store::new(root.path().join("state"));
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let ctx = harness.ctx.clone();
        harness.state_mut().import_nested(&ctx, &parent);
        for _ in 0..200 {
            harness.run_steps(1);
            if harness
                .query_by_label_contains("Found 2 repositories")
                .is_some()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        harness.get_by_label_contains("Found 2 repositories");
        // The scan may finish before the dialog's first sizing pass. Let the results
        // lay out and the modal recenter before the harness reads the button position.
        harness.run_steps(2);
        harness.get_by_label("Yes, import as group").click();
        harness.run_steps(6);
        let app = harness.state();
        assert_eq!(app.error, None);
        assert_eq!(app.projects.len(), 2);
        assert_eq!(app.groups.len(), 1);
        assert_eq!(app.groups[0].name, "work");
        Ok(())
    }

    #[test]
    fn a_sparse_preset_is_made_in_the_create_dialog_and_chosen() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        branched(&repo)?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.state_mut().open_worktree_form();
        harness.run_steps(2);
        harness.get_by_label("Advanced").click();
        harness.run_steps(2);
        // Checkout is under Orca's More options; the dialog grows and is centred again.
        harness.get_by_label("More options").click();
        harness.run_steps(4);
        harness.state_mut().preset_edit = Some((None, "docs".into(), "src\n".into()));
        harness.run_steps(2);
        harness.get_by_label("New sparse preset");
        harness.get_by_label("Save preset").click();
        harness.run_steps(2);
        let project = harness.state().project.clone().unwrap();
        let settings = harness.state().store.repo_settings(&project.path)?;
        assert_eq!(
            settings.sparse_presets.get("docs"),
            Some(&vec!["src".to_owned()])
        );
        assert!(matches!(
            &harness.state().form,
            Some(Form::Worktree { sparse: Some(name), .. }) if name == "docs"
        ));
        Ok(())
    }

    #[test]
    fn the_create_dialog_switches_project_and_keeps_what_was_typed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("state"));
        for name in ["one", "two"] {
            let repo = root.path().join(name);
            branched(&repo)?;
            store.add(&repo)?;
        }
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let first = harness.state().project.clone().unwrap();
        harness.state_mut().open_worktree_form();
        if let Some(Form::Worktree { name, .. }) = &mut harness.state_mut().form {
            *name = "Kept".into();
        }
        harness.run_steps(2);
        // The dialog's pickers have no names of their own: Project is its topmost.
        let picker = harness
            .get_all_by_role(egui::accesskit::Role::ComboBox)
            .map(|node| node.rect())
            .filter(|rect| rect.top() > 150.0)
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap()
            .center();
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(picker));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: picker,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness.run_steps(1);
        let other = harness
            .state()
            .projects
            .iter()
            .find(|p| p.path != first.path)
            .cloned()
            .unwrap();
        // The sidebar names the project too; the popup's entry is drawn last.
        harness
            .get_all_by_label(&other.name)
            .last()
            .unwrap()
            .click();
        harness.run_steps(2);
        match &harness.state().form {
            Some(Form::Worktree { project, name, .. }) => {
                assert_eq!(project.path, other.path);
                assert_eq!(name, "Kept");
            }
            _ => panic!("the dialog closed"),
        }
        Ok(())
    }

    #[test]
    fn create_from_finds_a_branch_and_sets_it_as_the_default() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        branched(&repo)?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.state_mut().open_worktree_form();
        harness.run_steps(2);
        let field = harness
            .get_by_role_and_label(egui::accesskit::Role::TextInput, "Create From")
            .rect()
            .center();
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(field));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: field,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("fea".into()));
        harness.run_steps(2);
        idle(&mut harness);
        // The sidebar names the branch too; the dialog's is the lower one, in its middle.
        let pick = harness
            .get_all_by_label("feature")
            .map(|node| node.rect().center())
            .find(|at| (300.0..980.0).contains(&at.x))
            .unwrap();

        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pick));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: pick,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness.run_steps(1);
        let base = |app: &Desktop| match &app.form {
            Some(Form::Worktree { base, .. }) => base.clone(),
            _ => String::new(),
        };
        assert_eq!(base(harness.state()), "feature");
        let set = harness.get_by_label("Set as default").rect().center();
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(set));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: set,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness.run_steps(1);
        // Saved off the UI thread.
        harness.state_mut().end_saves(sidebar::END_LIMIT);
        let project = harness.state().project.clone().unwrap();
        let settings = harness.state().store.repo_settings(&project.path)?;
        assert_eq!(settings.base_ref.as_deref(), Some("feature"));
        Ok(())
    }

    #[test]
    fn a_card_dragged_in_the_sidebar_keeps_its_place_in_the_store() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        branched(&repo)?;
        // Worktrees Git already has: none is created here, so no session starts in one.
        git(
            &repo,
            &["worktree", "add", "-q", "../feature-tree", "feature"],
        )?;
        git(&repo, &["worktree", "add", "-q", "../side-tree", "side"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let branches = |workspaces: &[Workspace]| {
            let branches = workspaces.iter().map(|w| w.branch.clone().unwrap());
            branches.collect::<Vec<_>>()
        };
        assert_eq!(
            branches(&harness.state().workspaces),
            ["main", "feature", "side"]
        );

        // The card is what goes by the branch's name in the sidebar's column, right of the
        // rail: the status bar under the rail names the open branch, and the explorer on the
        // right lists files named like branches.
        let card = |harness: &egui_kittest::Harness<'_, Desktop>, branch: &str| {
            let named = harness.get_all_by_label(branch);
            let mut column = named.filter(|n| (rail::WIDTH..400.0).contains(&n.rect().left()));
            column.next().unwrap().rect()
        };
        let drag = |harness: &mut egui_kittest::Harness<'_, Desktop>, from, to| {
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            for event in [
                egui::Event::PointerMoved(from),
                button(from, true),
                egui::Event::PointerMoved(to),
                button(to, false),
            ] {
                harness.input_mut().events.push(event);
                harness.run_steps(2);
            }
            // The cards move at once; the store takes the order in off the UI thread.
            for _ in 0..200 {
                harness.run_steps(2);
                if harness.state().ordering.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(harness.state().ordering.is_none());
        };

        // Up, to the top of the list.
        let (from, to) = (card(&harness, "side"), card(&harness, "main"));
        drag(
            &mut harness,
            from.center(),
            to.center_top() + egui::vec2(0.0, 2.0),
        );
        let app = harness.state();
        assert_eq!(app.error, None);
        assert_eq!(branches(&app.workspaces), ["side", "main", "feature"]);
        let project = app.project.clone().unwrap();
        let listed = app.store.workspaces(&project, false)?;
        assert_eq!(branches(&listed), ["side", "main", "feature"]);

        // Down, past the last card.
        let (from, to) = (card(&harness, "side"), card(&harness, "feature"));
        drag(
            &mut harness,
            from.center(),
            to.center_bottom() - egui::vec2(0.0, 2.0),
        );
        let app = harness.state();
        assert_eq!(app.error, None);
        assert_eq!(branches(&app.workspaces), ["main", "feature", "side"]);
        let listed = app.store.workspaces(&project, false)?;
        assert_eq!(branches(&listed), ["main", "feature", "side"]);

        // A list in the order of its names switches to Manual where the card lands, and the
        // toast's Back returns to the names.
        harness.state_mut().settings.view.sort = state::workspaces::Sort::Name;
        harness.run_steps(2);
        let (from, to) = (card(&harness, "side"), card(&harness, "feature"));
        drag(
            &mut harness,
            from.center(),
            to.center_top() + egui::vec2(0.0, 2.0),
        );
        let listed = harness.state().store.workspaces(&project, false)?;
        assert_eq!(branches(&listed), ["side", "feature", "main"]);
        assert!(harness.state().settings.view.sort == state::workspaces::Sort::Manual);
        assert_eq!(
            harness.state().manual_switch,
            Some(state::workspaces::Sort::Name)
        );
        // As the toast's Back does; waiting on the store can outlast the toast's seconds.
        let back = egui::Id::new(sidebar::BACK_TO_SORT);
        harness.ctx.data_mut(|d| d.insert_temp(back, true));
        harness.run_steps(2);
        assert!(harness.state().settings.view.sort == state::workspaces::Sort::Name);

        // Onto the middle of another card, it goes under that card.
        let (from, to) = (card(&harness, "side"), card(&harness, "feature"));
        drag(&mut harness, from.center(), to.center());
        idle(&mut harness);
        let app = harness.state();
        assert_eq!(app.error, None);
        let path = |branch: &str| {
            let found = app
                .workspaces
                .iter()
                .find(|w| w.branch.as_deref() == Some(branch));
            found.unwrap().path.clone()
        };
        let parent = app
            .metadata
            .get(&path("side"))
            .and_then(|m| m.parent.clone());
        assert_eq!(parent, Some(path("feature")));
        Ok(())
    }

    #[test]
    fn the_history_draws_every_branch_as_a_graph() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        branched(&repo)?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let workspace = harness.state().workspace.clone().unwrap();
        let tabs = harness.state_mut().benches.get_mut(&workspace).unwrap();
        tabs.reveal(Tab::Changes);
        harness.run_steps(2);
        harness.get_by_label("History").click();
        let row = |branch: &str, subject: &str| -> io::Result<String> {
            let id = git(&repo, &["rev-parse", branch])?;
            Ok(format!("{} t {subject}", &id[..8]))
        };
        let (merged, side) = (row("main", "merged")?, row("side", "on side")?);

        // The list is the checked-out branch alone; the graph adds the others and their names.
        wait_for(&mut harness, &merged);
        assert!(harness.query_by_label(&side).is_none());
        harness.get_by_label("Graph of every branch").click();
        wait_for(&mut harness, &side);
        harness.get_by_label(&merged);
        harness.get_by_label(&row("feature", "on feature")?);
        // A commit of the graph opens as one of the list does.
        harness.get_by_label(&side).click();
        wait_for(&mut harness, &git(&repo, &["rev-parse", "side"])?[..10]);
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn a_note_is_written_on_a_line_of_the_diff() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("state"));
        for name in ["repo", "other"] {
            let repo = root.path().join(name);
            std::fs::create_dir(&repo)?;
            std::fs::write(repo.join("file"), "one\n")?;
            git(&repo, &["init", "-q", "-b", "main"])?;
            git(&repo, &["add", "."])?;
            git(&repo, &["commit", "-q", "-m", "init"])?;
            std::fs::write(repo.join("file"), "two\n")?;
            store.add(&repo)?;
        }
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        wait_for(&mut harness, "file");
        harness.get_by_label("file").click();
        let mut patch = None;
        for _ in 0..200 {
            harness.run_steps(2);
            patch = harness
                .query_by_label_contains("+two")
                .map(|node| node.rect());
            if patch.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // The patch has seven lines and an empty row after the last, which is the added one.
        let patch = patch.expect("the diff");
        let pos = egui::pos2(
            patch.left() + 20.0,
            patch.top() + patch.height() * 6.5 / 8.0,
        );
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pos));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(2);
        }
        harness.get_by_label("file:1");
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("Name the unit".into()));
        harness.run_steps(2);
        harness.get_by_label("Add note").click();
        harness.run_steps(3);
        let workspace = harness.state().workspace.clone().unwrap();
        let notes = &harness.state().review.notes[&workspace];
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].path.as_str(), notes[0].line), ("file", 1));
        assert_eq!(notes[0].text, "Name the unit");
        // Kept with the window, they come back with it.
        let kept = harness.state().snapshot(&harness.ctx).review_notes;
        assert_eq!(kept[workspace.to_str().unwrap()].len(), 1);
        // Without a running session there is nowhere to send it yet.
        harness.get_by_label("Start an agent in a terminal to send these.");

        // Another workspace's file diff cannot show this workspace's notes.
        let projects = harness.state().projects.clone();
        let other = projects[1].clone();
        harness.state_mut().next = Some(Navigation::Open(other.clone(), other.path));
        wait_for(&mut harness, "file");
        harness.get_by_label("file").click();
        harness.run_steps(3);
        assert!(
            matches!(harness.state().front_tab(), Some(Tab::Diff(view)) if view.target.path == "file")
        );
        assert!(harness.query_by_label("Remove note 1").is_none());
        let first = projects[0].clone();
        harness.state_mut().next = Some(Navigation::Open(first.clone(), first.path));
        harness.run_steps(3);
        harness.get_by_label("Remove note 1").click();
        harness.run_steps(2);
        assert!(harness.state().review.notes[&workspace].is_empty());
        Ok(())
    }

    #[test]
    fn a_pull_request_is_drafted_from_the_branch_and_its_last_commit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        git(&repo, &["switch", "-q", "-c", "feature"])?;
        std::fs::write(repo.join("file"), "two\n")?;
        git(&repo, &["commit", "-q", "-am", "Count to two"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        let workspace = app.workspace.clone().unwrap();
        app.benches
            .get_mut(&workspace)
            .unwrap()
            .reveal(Tab::Changes);
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.get_by_label("Pull requests").click();
        // The repository has no GitHub remote: the list says so, and a draft can still start.
        wait_for(&mut harness, "New pull request");
        harness.get_by_label("New pull request").click();
        wait_for(&mut harness, "Create pull request");
        let value = |harness: &egui_kittest::Harness<'_, Desktop>, label: &str| {
            harness
                .get_by_role_and_label(egui::accesskit::Role::TextInput, label)
                .value()
        };
        assert_eq!(value(&harness, "Title").as_deref(), Some("Count to two"));
        assert_eq!(value(&harness, "Into branch").as_deref(), Some("main"));
        harness.get_by_label_contains("Offers feature");

        // Creating it is refused before anything is sent, and the draft stays to be fixed.
        harness.get_by_label("Create pull request").click();
        for _ in 0..200 {
            harness.run_steps(2);
            if harness.query_by_label("Create pull request").is_some()
                && harness
                    .query_by_label("This project needs a GitHub.com origin remote")
                    .is_some()
            {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the refusal never showed");
    }

    #[test]
    fn a_diff_is_shown_in_one_column_or_side_by_side() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "one\nsame\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        std::fs::write(repo.join("file"), "two\nsame\n")?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        let workspace = app.workspace.clone().unwrap();
        app.benches
            .get_mut(&workspace)
            .unwrap()
            .reveal(Tab::Changes);
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        // The texts that hold the changed lines: one in a column, one per side in two.
        let holding = |harness: &egui_kittest::Harness<'_, Desktop>, line: &str| {
            let texts = harness.query_all_by_role(egui::accesskit::Role::Label);
            texts
                .filter(|node| node.value().is_some_and(|text| text.contains(line)))
                .map(|node| node.rect())
                .collect::<Vec<_>>()
        };
        for _ in 0..200 {
            harness.run_steps(2);
            if !holding(&harness, "+two").is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(holding(&harness, "-one"), holding(&harness, "+two"));

        harness.get_by_label("Side by side").click();
        harness.run_steps(3);
        let (old, new) = (holding(&harness, "-one"), holding(&harness, "+two"));
        assert_eq!((old.len(), new.len()), (1, 1));
        assert!(old[0].right() < new[0].left(), "{old:?} {new:?}");
        // The line both sides share stands in both, on the same row.
        let shared = holding(&harness, " same");
        assert_eq!(shared.len(), 2);
        assert_eq!(old[0].height(), new[0].height());
        assert!(harness.state().settings.split_diff);

        harness.get_by_label("Inline").click();
        harness.run_steps(3);
        assert_eq!(holding(&harness, "-one"), holding(&harness, "+two"));
        Ok(())
    }

    #[test]
    fn the_tasks_page_opens_from_the_rail_and_closes_back_to_the_workspaces() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.get_by_label("Tasks").click();
        harness.run_steps(2);
        // Tasks is a page beside the sidebar, as in Orca, not a tab of the strip.
        assert_eq!(harness.state().page, Page::Tasks);
        assert!(harness.query_by_label("New tab").is_none());
        // Without a GitHub remote nothing is asked of the network.
        wait_for(
            &mut harness,
            "This project needs a GitHub.com origin remote",
        );
        assert_eq!(harness.state().tasks.view, issues::View::PRs);
        assert!(
            harness.get_by_label("PRs").rect().right()
                < harness.get_by_label("Issues").rect().left()
        );
        harness.get_by_label("Retry").click();
        wait_for(
            &mut harness,
            "This project needs a GitHub.com origin remote",
        );

        // A draft is local. Switching lists must neither submit it nor drop it.
        harness.get_by_label("New pull request").click();
        wait_for(&mut harness, "Create pull request");
        harness.get_by_label("Issues").click();
        harness.run_steps(2);
        wait_for(&mut harness, "Retry");
        assert!(harness.query_by_label("Create pull request").is_none());
        assert_eq!(harness.state().tasks.view, issues::View::Issues);
        let ctx = harness.ctx.clone();
        harness.state_mut().save_state(&ctx);
        let reopened = Desktop::new(Store::new(root.path().join("state")))?;
        assert_eq!(reopened.page, Page::Tasks);
        assert_eq!(reopened.tasks.view, issues::View::Issues);
        harness.get_by_label("PRs").click();
        harness.run_steps(2);
        harness.get_by_label("Create pull request");
        // With Orca's app rail the page hides the workspace list; Close goes back to it.
        assert!(
            harness
                .query_by_label("Search worktrees and browser tabs")
                .is_none()
        );
        harness.get_by_label("Close · Esc").click();
        harness.run_steps(2);
        assert_eq!(harness.state().page, Page::Workbench);
        assert!(
            harness
                .query_by_label("Search worktrees and browser tabs")
                .is_some()
        );
        assert!(harness.query_by_label("New tab").is_some());
        Ok(())
    }

    #[test]
    fn the_rail_hides_off_the_edge_and_floats_back_over_the_content() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let point = |harness: &mut egui_kittest::Harness<'_, Desktop>, x: f32| {
            let at = egui::pos2(x, 400.0);
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(at));
            harness.run_steps(6);
        };
        // The rail's first button, and a button of the list's, which moves with the list.
        let rail = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.get_by_label("Workspaces").rect()
        };
        let options = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.get_by_label("Workspace options").rect().left()
        };
        let toggle = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.get_by_label("Toggle sidebar").rect().left()
        };
        let (beside, toggled) = (options(&harness), toggle(&harness));
        // The grabber on the rail's edge hides it: the list takes its column, and the rail
        // stays out under the pointer until it leaves.
        harness.get_by_label("Hide rail").click();
        harness.run_steps(2);
        assert!(harness.state().settings.rail_auto_hide);
        assert_eq!(options(&harness), beside - rail::WIDTH);
        assert!(rail(&harness).left() > 0.0);
        // The list's header still leaves the window buttons their room.
        let freed = (rail::WIDTH - theme::TRAFFIC_LIGHTS).max(0.0);
        // Off macOS the Application menu moves there from the rail's top.
        let menu = if cfg!(target_os = "macos") { 0.0 } else { 32.0 };
        assert_eq!(toggle(&harness), toggled - freed + menu);
        point(&mut harness, 640.0);
        assert!(rail(&harness).right() <= 0.0);
        assert_eq!(options(&harness), beside - rail::WIDTH);
        // Hovering the window's edge floats it back over the list.
        point(&mut harness, 2.0);
        assert!(rail(&harness).left() > 0.0);
        assert_eq!(options(&harness), beside - rail::WIDTH);
        point(&mut harness, 640.0);
        assert!(rail(&harness).right() <= 0.0);
        // So do the keys, until they move on.
        harness.get_by_label("Tasks").focus();
        harness.run_steps(6);
        assert!(rail(&harness).left() > 0.0);
        harness.get_by_label("Workspace options").focus();
        harness.run_steps(6);
        assert!(rail(&harness).right() <= 0.0);
        // The pin docks it again.
        point(&mut harness, 2.0);
        harness.get_by_label("Keep rail open").click();
        harness.run_steps(2);
        assert!(!harness.state().settings.rail_auto_hide);
        assert_eq!(options(&harness), beside);
        // The rail's Customize has the same switch.
        harness.get_by_label("Customize").click();
        harness.run_steps(1);
        harness.get_by_label("Auto-hide rail").click();
        harness.run_steps(1);
        assert!(harness.state().settings.rail_auto_hide);
        Ok(())
    }

    /// The window of [`window`], `step` seconds a frame, to catch an animation part way.
    fn window_stepping(
        root: &Path,
        step: f32,
    ) -> io::Result<egui_kittest::Harness<'static, Desktop>> {
        let folder = root.join("project");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("notes"), "local-only")?;
        let store = Store::new(root.join("state"));
        store.add(&folder)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_step_dt(step)
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        Ok(harness)
    }

    /// Every shape the last frame painted, those nested in others too.
    fn painted(harness: &egui_kittest::Harness<'_, Desktop>) -> Vec<egui::Shape> {
        fn flat(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| flat(shape, out)),
                shape => out.push(shape.clone()),
            }
        }
        let mut out = vec![];
        for clipped in &harness.output().shapes {
            flat(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn the_gutter_between_tab_groups_has_orca_s_band_and_the_sidebars_edges_only_a_cursor()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window_stepping(root.path(), 0.05)?;
        std::fs::write(root.path().join("project/todo"), "later")?;
        harness.state_mut().settings.preview_tabs = false;
        for file in ["notes", "todo"] {
            harness.state_mut().next = Some(Navigation::File(file.into()));
            harness.run_steps(3);
        }
        let workspace = harness.state().workspace.clone().unwrap();
        let tabs = harness.state_mut().benches.get_mut(&workspace).unwrap();
        let todo = tabs
            .list
            .iter()
            .position(|tab| matches!(tab, Tab::File(path) if path.ends_with("todo")))
            .unwrap();
        tabs.move_to_group(todo, true, false, false);
        harness.run_steps(3);
        let group_id = split::Divider::group(&workspace, false, false).id;
        let panel = |harness: &egui_kittest::Harness<'_, Desktop>, id: egui::Id| {
            egui::containers::panel::PanelState::load(&harness.ctx, id)
                .unwrap()
                .rect
        };
        let point = |harness: &mut egui_kittest::Harness<'_, Desktop>, at: egui::Pos2| {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(at));
        };
        let press = |harness: &mut egui_kittest::Harness<'_, Desktop>, pos, pressed| {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        };
        let (band_fill, _) = theme::palette(&harness.ctx).divider_band();
        let band = |harness: &egui_kittest::Harness<'_, Desktop>| {
            painted(harness).iter().any(|shape| {
                matches!(shape, egui::Shape::Rect(r)
                    if r.fill == band_fill && (r.rect.width() - 10.0).abs() < 0.1)
            })
        };
        // egui's own line on a panel's edge, which Orca's dividers do without.
        let line_at = |harness: &egui_kittest::Harness<'_, Desktop>, x: f32| {
            painted(harness).iter().any(|shape| {
                matches!(shape, egui::Shape::LineSegment { points, stroke }
                    if stroke.width > 0.0
                        && stroke.color.a() > 0
                        && points.iter().all(|at| (at.x - x).abs() <= 1.0)
                        && (points[0].y - points[1].y).abs() > 100.0)
            })
        };
        // The gutter is the 6pt left of the group on the right. A pointer crossing it does
        // not light it: the band waits for a 200ms rest.
        let group = panel(&harness, group_id);
        let gutter = egui::pos2(group.left() - 3.0, group.center().y);
        point(&mut harness, gutter);
        harness.run_steps(3);
        assert!(!band(&harness));
        assert!(!line_at(&harness, group.left()));
        harness.run_steps(6);
        assert!(band(&harness));
        let middle = painted(&harness).iter().find_map(|shape| match shape {
            egui::Shape::Rect(r) if r.fill == band_fill => Some(r.rect.center().x),
            _ => None,
        });
        assert_eq!(middle, Some(gutter.x));
        // It leaves with the pointer, and a drag shows it at once.
        point(
            &mut harness,
            egui::pos2(group.left() - 200.0, group.center().y),
        );
        harness.run_steps(6);
        assert!(!band(&harness));
        point(&mut harness, gutter);
        press(&mut harness, gutter, true);
        harness.run_steps(1);
        let dragged = gutter - egui::vec2(40.0, 0.0);
        point(&mut harness, dragged);
        harness.run_steps(1);
        assert!(band(&harness));
        assert!(!line_at(&harness, panel(&harness, group_id).left()));
        press(&mut harness, dragged, false);
        harness.run_steps(2);
        assert!(panel(&harness, group_id).left() < group.left());

        // The sidebars' edges resize with the cursor alone.
        let resizing = |harness: &egui_kittest::Harness<'_, Desktop>| {
            matches!(
                harness.output().platform_output.cursor_icon,
                egui::CursorIcon::ResizeHorizontal
                    | egui::CursorIcon::ResizeEast
                    | egui::CursorIcon::ResizeWest
            )
        };
        for (id, inside) in [("project-navigation", -2.0), ("right-sidebar", 2.0)] {
            let rect = panel(&harness, egui::Id::new(id));
            let edge = if inside < 0.0 {
                rect.right()
            } else {
                rect.left()
            };
            point(&mut harness, egui::pos2(edge + inside, 400.0));
            harness.run_steps(2);
            assert!(resizing(&harness), "{id}");
            assert!(!line_at(&harness, edge), "{id}");
        }
        Ok(())
    }

    #[test]
    fn the_table_of_contents_folds_out_and_in_and_settles_whole() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window_stepping(root.path(), 0.05)?;
        std::fs::write(
            root.path().join("project/guide.md"),
            "# Getting started\n\n## Install\n",
        )?;
        harness.state_mut().next = Some(Navigation::File("guide.md".into()));
        harness.run_steps(3);
        assert!(harness.query_by_label("Getting started").is_none());
        let card = theme::palette(&harness.ctx).card;
        // The width of the card-filled panel the list lies on.
        let panel = |harness: &egui_kittest::Harness<'_, Desktop>| {
            let inside = harness
                .get_by_label("Getting started")
                .rect()
                .right_center();
            painted(harness)
                .iter()
                .find_map(|shape| match shape {
                    egui::Shape::Rect(r) if r.fill == card && r.rect.contains(inside) => {
                        Some(r.rect.width())
                    }
                    _ => None,
                })
                .unwrap()
        };
        harness.get_by_label("Table of Contents").click();
        // Part way, the panel is narrower and the list comes in with its inner edge.
        harness.run_steps(1);
        let (part, row) = (
            panel(&harness),
            harness.get_by_label("Getting started").rect(),
        );
        harness.run_steps(6);
        let whole = panel(&harness);
        assert!(part < whole, "{part} {whole}");
        let settled = harness.get_by_label("Getting started").rect();
        assert!(row.left() > settled.left() && row.width() == settled.width());
        // Settled, its rows take a click: the cursor goes to the heading, and the status bar
        // tells it a frame after the editor does.
        harness.get_by_label("Install").click();
        harness.run_steps(4);
        assert!(harness.query_by_label("Ln 3").is_some());
        // Folded away, nothing of it is left.
        harness.state_mut().md_toc = false;
        harness.run_steps(6);
        assert!(harness.query_by_label("Getting started").is_none());
        assert!(harness.query_by_label("Install").is_none());
        Ok(())
    }

    #[test]
    fn the_jump_palette_shows_a_skeleton_till_the_lists_come_then_glides_to_its_answer()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window_stepping(root.path(), 0.05)?;
        // The projects' worktree lists are read again, and this read has not answered yet.
        let (answer, asked) = std::sync::mpsc::channel::<()>();
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        // The open project's own list is there already.
        let open = app.project.clone().unwrap();
        app.projects.push(Project {
            path: root.path().join("unread"),
            ..open.clone()
        });
        app.listings.clear();
        app.listings.insert(open.path, Default::default());
        app.listings_stale = false;
        let unread = job::Job::start(&ctx, move || {
            let _ = asked.recv();
            Ok(Default::default())
        });
        let answered = std::sync::Arc::new(true.into());
        app.readings = Default::default();
        (app.readings).start(root.path().join("unread"), unread, answered);
        app.palette = Some("zzz".into());
        harness.run_steps(2);
        assert!(harness.query_by_label("Loading search results").is_some());
        assert!(harness.query_by_label("No matches").is_none());
        // The list's height: from under the dialog's field to its key hints.
        let list = |harness: &egui_kittest::Harness<'_, Desktop>| {
            let hints = harness
                .get_by_label("↑↓ Move    Enter Open    Esc Close")
                .rect();
            let field = harness
                .get_all_by_role(egui::accesskit::Role::TextInput)
                .map(|node| node.rect())
                .filter(|r| (r.left() - hints.left()).abs() < 20.0 && r.bottom() < hints.top())
                .max_by(|a, b| a.bottom().total_cmp(&b.bottom()))
                .unwrap();
            hints.top() - field.bottom()
        };
        answer.send(()).unwrap();
        // The frame the lists come in says there are none, still at the skeleton's height.
        for _ in 0..500 {
            harness.run_steps(1);
            if harness.query_by_label("No matches").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let before = list(&harness);
        harness.run_steps(1);
        let gliding = list(&harness);
        harness.run_steps(6);
        let after = list(&harness);
        assert!(harness.query_by_label("Loading search results").is_none());
        assert!(harness.query_by_label("No matches").is_some());
        assert!(
            before > gliding && gliding > after,
            "{before} {gliding} {after}"
        );
        // Growing to a long list of actions, it glides too, and is there within the 150ms.
        harness.state_mut().palette = Some("o".into());
        harness.run_steps(2);
        let growing = list(&harness);
        harness.run_steps(2);
        let grown = list(&harness);
        harness.run_steps(6);
        assert!(
            after < growing && growing < grown,
            "{after} {growing} {grown}"
        );
        assert_eq!(list(&harness), grown);
        Ok(())
    }

    #[test]
    fn the_composer_names_its_folder_and_branch_until_the_setting_hides_them() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        git(&repo, &["worktree", "add", "-q", "--detach", "../loose"])?;
        let head = git(&repo, &["rev-parse", "HEAD"])?.trim().to_owned();
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let open_chat = |harness: &mut egui_kittest::Harness<'_, Desktop>| {
            let workspace = harness.state().workspace.clone().unwrap();
            let app = harness.state_mut();
            app.benches.entry(workspace).or_default().reveal(Tab::Chat);
            harness.run_steps(3);
        };
        // Under the composer: the main checkout, named by its branch as its card is, and the
        // branch.
        open_chat(&mut harness);
        harness.get_by_label("Copy main");
        harness.get_by_label("Switch branch: main");
        // A worktree on no branch: its folder and the commit, copied whole.
        let workspaces = &harness.state().workspaces;
        let loose = workspaces.iter().find(|w| !w.is_main).unwrap().path.clone();
        harness.state_mut().next = Some(Navigation::Workspace(loose));
        harness.run_steps(3);
        open_chat(&mut harness);
        harness.get_by_label("Copy loose");
        let commit = format!("Copy Commit {} (not a branch)", &head[..7]);
        harness.get_by_label(&commit).click();
        harness.run_steps(1);
        let copied = &harness.output().platform_output.commands;
        assert!(copied.contains(&egui::OutputCommand::CopyText(head)));
        // Appearance's Display folder and branch details hides the row.
        harness.state_mut().page = Page::Settings;
        harness.state_mut().settings_pane = settings::Pane::Appearance;
        harness.run_steps(3);
        let switch = "Display folder and branch details";
        harness.get_by_label(switch).scroll_to_me();
        harness.run_steps(3);
        harness.get_by_label(switch).click();
        harness.run_steps(2);
        harness.state_mut().page = Page::Workbench;
        harness.run_steps(3);
        assert!(!harness.state().settings.composer_details);
        assert!(harness.query_by_label("Copy loose").is_none());
        Ok(())
    }

    #[test]
    fn a_changed_page_or_markdown_file_opens_from_source_control_and_its_diff() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        for file in ["guide.md", "page.html", "gone.md"] {
            std::fs::write(repo.join(file), "one\n")?;
        }
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        for file in ["guide.md", "page.html"] {
            std::fs::write(repo.join(file), "two\n")?;
        }
        std::fs::remove_file(repo.join("gone.md"))?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        wait_for(&mut harness, "Changes, 3 files");
        let menu = |harness: &mut egui_kittest::Harness<'_, Desktop>, row: &str| {
            harness.key_press(egui::Key::Escape);
            harness.get_by_label(row).click_secondary();
            harness.run_steps(2);
        };
        // A page opens in the browser, and a file the working tree no longer has not at all.
        menu(&mut harness, "page.html");
        harness.get_by_label("Open in Ruca Browser");
        assert!(harness.query_by_label("Open Markdown Preview").is_none());
        // Where the page shows inside the window, it is served from the workspace's own
        // files; elsewhere the click would start a browser window.
        #[cfg(target_os = "macos")]
        {
            harness.get_by_label("Open in Ruca Browser").click();
            harness.run_steps(3);
            let app = harness.state();
            assert_eq!(app.error, None);
            let Some(Tab::BrowserPage(id)) = app.front_tab() else {
                panic!("Expected a workspace-owned HTML preview");
            };
            let tabs = &app.benches[app.workspace.as_ref().unwrap()];
            assert_eq!(
                tabs.browser_pages.title(*id).as_deref(),
                Some("page.html · Preview")
            );
            assert!(tabs.browser_pages.saved_address(*id).is_none());
            assert!(app.browser.address().is_none());
        }
        menu(&mut harness, "gone.md");
        harness.get_by_label("Copy Relative Path");
        assert!(harness.query_by_label("Open Markdown Preview").is_none());
        // Markdown opens rendered.
        menu(&mut harness, "guide.md");
        harness.get_by_label("Open Markdown Preview").click();
        harness.run_steps(3);
        let guide = |app: &Desktop| matches!(app.front_tab(), Some(Tab::File(f)) if f == Path::new("guide.md"));
        assert!(harness.state().previews.contains(Path::new("guide.md")));
        assert!(guide(harness.state()));
        // The diff offers the same, opened to its side so that it stays in view.
        let workspace = harness.state().workspace.clone().unwrap();
        let bench = harness.state_mut().benches.entry(workspace.clone());
        bench.or_default().reveal(Tab::Changes);
        wait_for(&mut harness, "Open Markdown Preview to the Side");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !harness.state().review.settled() {
            assert!(std::time::Instant::now() < until, "the diff was never read");
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.run_steps(1);
        }
        harness.run_steps(3);
        harness.get_by_label("Open in Ruca Browser to the Side");
        let offered = harness.get_all_by_label("Open Markdown Preview to the Side");
        assert_eq!(offered.count(), 1);
        harness
            .get_by_label("Open Markdown Preview to the Side")
            .click();
        harness.run_steps(3);
        assert!(guide(harness.state()));
        let diff_beside = |app: &Desktop| {
            let tabs = &app.benches[&workspace];
            matches!(
                tabs.beside().map(|side| &tabs.list[side]),
                Some(Tab::Changes)
            )
        };
        assert!(diff_beside(harness.state()));
        // Asked again from the diff, now the tab beside, the diff still stays in view.
        harness
            .get_by_label("Open Markdown Preview to the Side")
            .click();
        harness.run_steps(3);
        assert!(guide(harness.state()) && diff_beside(harness.state()));
        #[cfg(target_os = "macos")]
        {
            harness
                .get_by_label("Open in Ruca Browser to the Side")
                .click();
            harness.run_steps(3);
            let app = harness.state();
            assert_eq!(app.error, None);
            assert!(matches!(app.front_tab(), Some(Tab::BrowserPage(_))) && diff_beside(app));
            assert_eq!(
                app.benches[&workspace]
                    .list
                    .iter()
                    .filter(|tab| matches!(tab, Tab::BrowserPage(_)))
                    .count(),
                1
            );
        }
        Ok(())
    }

    #[test]
    fn a_closing_window_saves_what_changed_in_its_last_second() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let workspace = harness.state().workspace.clone().unwrap();
        let saved = |root: &Path| std::fs::read_to_string(root.join("state/desktop.json"));
        harness
            .state_mut()
            .benches
            .get_mut(&workspace)
            .unwrap()
            .reveal(Tab::Browser);
        // The once-a-second save has just run, so it is not the one that writes this.
        harness.state_mut().saved_at = std::time::Instant::now();
        let viewport = harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default();
        viewport.events.push(egui::ViewportEvent::Close);
        harness.run_steps(1);
        assert!(saved(root.path())?.contains("Browser"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_agent_launch_picker_finds_sets_up_and_opens_an_agent_as_a_chat() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        for name in ["claude", "codex"] {
            std::fs::write(bin.join(name), "#!/bin/sh\n")?;
            crate::program::executable(bin.join(name))?;
        }
        let mut harness = window(root.path())?;
        let app = harness.state_mut();
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        app.agents = offered(&app.installed_agents, &app.agent_preferences);
        let workspace = app.workspace.clone().unwrap();
        let mut tabs = tabs::Tabs::new(vec![Tab::Chat, Tab::Browser], 0);
        tabs.move_to_group(1, true, false, false);
        tabs.focus(0);
        app.benches.insert(workspace.clone(), tabs);
        harness.run_steps(3);
        // Open the picker from the inactive strip. Configuring an agent must
        // not silently change its destination to the globally focused strip.
        harness
            .get_all_by_label("New tab")
            .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
            .unwrap()
            .click();
        harness.run_steps(3);
        harness.get_by_label("Select agent…").click();
        harness.run_steps(3);
        harness.get_by_label("Blank Terminal");
        // The search narrows the agents.
        // The search field has the keyboard as the picker opens.
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("cod".into()));
        harness.run_steps(2);
        assert!(harness.query_by_label("Configure claude").is_none());
        harness.get_by_label("Configure codex").click();
        harness.run_steps(2);
        harness.get_by_label("GPT-5.6 Sol").click();
        harness.run_steps(1);
        harness.get_by_label("Open as chat").click();
        harness.run_steps(1);
        harness.get_by_label("Launch chat").click();
        harness.run_steps(2);
        let app = harness.state();
        assert!(app.agent_launch.is_none());
        assert!(matches!(app.front_tab(), Some(Tab::Draft(_))));
        let tabs = &app.benches[&workspace];
        assert_eq!(tabs.group_fronts(), Some((0, 2)));
        assert_eq!(tabs.front, 2);
        assert!(app.session_starts.is_empty());
        Ok(())
    }

    #[test]
    fn the_agents_list_pages_its_sessions_and_resumes_one_in_a_tab() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let workspace = harness.state().workspace.clone().unwrap();
        let provider = ruca_sessions::chat::Provider::Codex;
        let id = harness
            .state()
            .sessions
            .chats()?
            .create(&workspace, provider)?;
        harness.state_mut().activity = right_sidebar::Activity::Agents;
        let name = id.to_string();
        for _ in 0..200 {
            harness.run_steps(2);
            if harness.query_by_label(&name).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        harness.get_by_label("1 of 1 sessions");
        harness.get_by_label(&name).click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Resume in New Tab").click();
        harness.run_steps(3);
        assert!(
            matches!(harness.state().front_tab(), Some(Tab::Conversation(shown, _)) if *shown == id)
        );
        Ok(())
    }

    #[test]
    fn a_selection_in_the_editor_is_added_to_chat() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        harness.run_steps(2);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.run_steps(2);
        harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Add to chat").click();
        harness.run_steps(3);
        let app = harness.state();
        assert!(matches!(app.front_tab(), Some(Tab::Chat)));
        let workspace = app.workspace.clone().unwrap();
        assert_eq!(
            app.chat_panes[&workspace].composer(),
            "notes:1\n```\nlocal-only\n```"
        );
        Ok(())
    }

    #[test]
    fn the_activity_bell_swaps_the_projects_for_the_agents() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        harness.state_mut().settings.app_rail = false;
        harness.run_steps(2);
        harness.get_by_label("Activity").click();
        harness.run_steps(2);
        harness.get_by_label("No activity yet.");
        assert!(
            harness.query_by_label("Expand all projects").is_some()
                || harness.query_by_label("Collapse all projects").is_some()
        );
        harness.get_all_by_label("Activity").next().unwrap().click();
        harness.run_steps(2);
        assert!(harness.query_by_label("No activity yet.").is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_bot_is_made_from_a_template_and_renamed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        std::fs::write(bin.join("codex"), "#!/bin/sh\n")?;
        crate::program::executable(bin.join("codex"))?;
        let mut harness = window(root.path())?;
        harness.state_mut().installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        harness.run_steps(2);
        wait_for(&mut harness, "No bots yet.");
        harness.get_by_label("New bot or group").click();
        harness.run_steps(2);
        harness.get_by_label("New bot").click();
        harness.run_steps(2);
        // A Modal's row takes pointer presses, not accessibility clicks.
        let press = |harness: &mut egui_kittest::Harness<'_, Desktop>, label: &str| {
            harness.run_steps(1);
            let at = harness.get_by_label(label).rect().center();
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(1);
            }
        };
        press(&mut harness, "Code reviewer");
        press(&mut harness, "Create");
        harness.run_steps(3);
        assert!(
            harness.state().new_bot.is_none(),
            "{:?}",
            harness.state().error
        );
        let Some(Tab::Conversation(home, _)) = harness.state().front_tab() else {
            panic!("A bot starts on its Home Chat");
        };
        let made = harness.state().sessions.chats()?.bots()?;
        assert_eq!(
            *home,
            harness
                .state()
                .sessions
                .chats()?
                .open_bot_thread(made[0].id, "home")?
        );
        let tabs = &harness.state().benches[harness.state().workspace.as_ref().unwrap()];
        assert!(tabs.front < tabs.pinned);
        assert_eq!(made.len(), 1);
        // The bot's panel names it too, but only its sidebar row is a button. That one moves while
        // the rows above it are still being read.
        let button = egui::accesskit::Role::Button;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while harness.query_by_label("Rename…").is_none() {
            assert!(std::time::Instant::now() < until, "its menu never opened");
            if let Some(row) = harness.query_by_role_and_label(button, "Code reviewer") {
                row.click_secondary();
            }
            harness.run_steps(3);
        }
        harness.get_by_label("Rename…").click();
        harness.run_steps(2);
        harness.state_mut().renaming_bot.as_mut().unwrap().1 = "Reviewer".into();
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert_eq!(
            harness.state().sessions.chats()?.bot(made[0].id)?.role.name,
            "Reviewer"
        );
        harness.get_by_role_and_label(button, "Reviewer");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_automation_is_made_from_a_template() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        std::fs::write(bin.join("codex"), "#!/bin/sh\n")?;
        crate::program::executable(bin.join("codex"))?;
        let mut harness = window(root.path())?;
        let app = harness.state_mut();
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        app.page = Page::Automations;
        automations::settled(&mut harness);
        harness.get_by_label("Start from a template");
        harness.get_by_label("Weekday repo audit").click();
        harness.run_steps(3);
        harness.get_by_label("What should it do?");
        // A Modal's row takes pointer presses, not accessibility clicks.
        let at = harness.get_by_label("Create").rect().center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness.run_steps(3);
        assert!(
            harness.state().automations_error().is_none(),
            "{:?}",
            harness.state().automations_error()
        );
        automations::settled(&mut harness);
        harness.get_by_label("Weekdays at 09:00");
        harness.get_by_label("Never ran");
        // Paused, it stays paused through an edit.
        let chats = harness.state().sessions.chats()?;
        let id = chats.schedules(None)?[0].id;
        chats.set_schedule_enabled(id, false)?;
        harness.state_mut().automations_refresh();
        automations::settled(&mut harness);
        harness.get_by_label("Weekday repo audit").click();
        harness.run_steps(2);
        harness.get_by_label("Edit").click();
        harness.run_steps(2);
        let at = harness.get_by_label("Save Changes").rect().center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness.run_steps(2);
        let after = chats.schedules(None)?;
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, id);
        assert!(!after[0].enabled);
        Ok(())
    }

    #[test]
    fn an_artifact_is_previewed_and_deleted() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let workspace = harness.state().workspace.clone().unwrap();
        let profile = harness.state().store.profile_dir().to_owned();
        let store = ruca_artifacts::Artifacts::at(&profile, &workspace)?;
        let doc = ruca_artifacts::Document {
            filename: "notes.md",
            title: Some("Release notes"),
            mime: "text/markdown",
            content: "# Shipped today\n",
        };
        store.publish("release-notes", &doc)?;
        harness.state_mut().page = Page::Artifacts;
        harness.run_steps(3);
        harness.get_by_label("Release notes").click();
        harness.run_steps(3);
        harness.get_by_label("Shipped today");
        harness.get_by_label("Delete artifact").click();
        harness.run_steps(2);
        // A Modal's row takes pointer presses, not accessibility clicks.
        let at = harness.get_by_label("Delete").rect().center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness.run_steps(3);
        harness.get_by_label("No shared artifacts");
        assert!(store.list(None, 10)?.artifacts.is_empty());
        Ok(())
    }

    #[test]
    fn the_skills_page_lists_a_skill_and_shows_its_details() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        std::fs::create_dir_all(home.join(".claude/skills/pdf"))?;
        std::fs::write(
            home.join(".claude/skills/pdf/SKILL.md"),
            "---\nname: pdf\ndescription: Read PDFs\n---\n# Reading PDFs\n",
        )?;
        let mut harness = window(root.path())?;
        let app = harness.state_mut();
        app.skills.own.home = Some(home);
        app.page = Page::Skills;
        wait_for(&mut harness, "1 skill");
        harness.get_by_label("Global skills");
        harness.get_by_label("Read PDFs").click();
        harness.run_steps(3);
        harness.get_by_label("About this skill");
        wait_for(&mut harness, "Reading PDFs");
        Ok(())
    }

    #[test]
    fn the_onboarding_sets_where_agents_open_and_the_look() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        // A Modal's row takes pointer presses, not accessibility clicks.
        let press = |harness: &mut egui_kittest::Harness<'_, Desktop>, label: &str| {
            harness.run_steps(2);
            let at = harness.get_by_label(label).rect().center();
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(1);
            }
            harness.run_steps(1);
        };
        harness.get_by_label_contains("Getting started").click();
        harness.run_steps(2);
        press(&mut harness, "Review setup");
        harness.get_by_label("How do you want to work with agents?");
        press(&mut harness, "Terminal UI");
        assert_eq!(harness.state().settings.agents_open_as, "terminal");
        press(&mut harness, "Continue");
        press(&mut harness, "Continue");
        harness.get_by_label("Make it feel like home");
        press(&mut harness, "Dark");
        assert_eq!(harness.state().settings.appearance, "dark");
        press(&mut harness, "Set up later");
        let app = harness.state();
        assert!(app.onboarding.is_none() && app.settings.onboarded);
        Ok(())
    }

    #[test]
    fn the_plugins_page_lists_a_theme_pack_and_removes_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let pack = root.path().join("pack");
        std::fs::create_dir(&pack)?;
        std::fs::write(
            pack.join("orca-plugin.json"),
            r#"{"manifestVersion":2,"execution":"data","id":"palette","name":"Palette","version":"1.0","contributes":{"themes":[{"id":"dawn","title":"Dawn","path":"theme.json"}]}}"#,
        )?;
        std::fs::write(
            pack.join("theme.json"),
            r##"{"schemaVersion":1,"base":"light","tokens":{"--foreground":"#123456"}}"##,
        )?;
        harness.state().store.install_theme_pack(&pack)?;
        let app = harness.state_mut();
        // The themes the app offers are read again with the pack in them.
        app.appearance = None;
        app.page = Page::Settings;
        app.settings_pane = settings::Pane::Plugins;
        wait_for(&mut harness, "Palette");
        harness.get_by_label("App theme · 1.0");
        harness.get_by_label("More actions for Palette").click();
        harness.run_steps(2);
        harness.get_by_label("Remove…").click();
        harness.run_steps(2);
        harness.get_by_label("Remove Palette?");
        // A Modal's row takes pointer presses, not accessibility clicks.
        let at = harness.get_by_label("Remove").rect().center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        for _ in 0..500 {
            harness.run_steps(2);
            if harness.query_by_label("Palette").is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(harness.query_by_label("Palette").is_none());
        let installed = harness.state().store.installed_theme_packs()?;
        assert!(!installed.contains_key("palette"));
        // Its themes are no longer offered.
        let offered = harness.state().appearance.as_ref().unwrap();
        assert!(!offered.packs.contains_key("palette"));
        Ok(())
    }

    #[test]
    fn the_agents_settings_show_every_section() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        harness.state_mut().page = Page::Settings;
        harness.state_mut().settings_pane = settings::Pane::Agents;
        harness.run_steps(3);
        harness.get_by_label("Prompt cache timer");
        harness.get_by_label("Session Search");
        Ok(())
    }

    #[test]
    fn the_status_bar_menu_hides_segments_and_the_bar() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        // A right click on the bar, at the window's bottom edge.
        let pos = egui::pos2(700.0, 800.0 - theme::STATUS_BAR_HEIGHT / 2.0);
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pos));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(2);
        }
        harness.get_by_label("Git Blame").click();
        harness.run_steps(2);
        assert_eq!(harness.state().settings.status_hidden, ["blame"]);
        harness.get_by_label("Hide status bar").click();
        harness.run_steps(2);
        assert!(!harness.state().settings.status_bar);
        Ok(())
    }

    #[test]
    fn a_chat_started_before_its_pane_shows_stays_new() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let workspace = harness.state().workspace.clone().unwrap();
        let provider = ruca_sessions::chat::Provider::Codex;
        harness
            .state()
            .sessions
            .chats()?
            .create(&workspace, provider)?;
        let app = harness.state_mut();
        // A pane the window has not shown yet, as a launch can reach before it.
        let chat = app
            .chat_panes
            .entry(workspace.clone())
            .insert_entry(chat::Chat::default());
        chat.into_mut()
            .start_with(provider, None, None, "fix it".into());
        app.benches
            .entry(workspace.clone())
            .or_default()
            .reveal(Tab::Chat);
        harness.run_steps(3);
        let chat = &harness.state().chat_panes[&workspace];
        assert_eq!(chat.conversation(), None);
        assert_eq!(chat.composer(), "fix it");
        Ok(())
    }

    #[test]
    fn a_new_conversation_drops_the_last_one_s_goal() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let workspace = harness.state().workspace.clone().unwrap();
        let provider = ruca_sessions::chat::Provider::Codex;
        let chats = harness.state().sessions.chats()?;
        let id = chats.create(&workspace, provider)?;
        chats.options(id, None, Some(Some("Ship it".into())))?;
        let app = harness.state_mut();
        app.chat_panes
            .entry(workspace.clone())
            .or_default()
            .open(id);
        app.benches
            .entry(workspace.clone())
            .or_default()
            .reveal(Tab::Chat);
        harness.run_steps(3);
        harness.get_by_label("Exit goal mode");
        let app = harness.state_mut();
        app.chat_panes
            .get_mut(&workspace)
            .unwrap()
            .start_with(provider, None, None, String::new());
        harness.run_steps(3);
        assert!(harness.query_by_label("Exit goal mode").is_none());
        Ok(())
    }

    #[test]
    fn a_session_of_another_folder_opens_in_its_own_workspace() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let open = harness.state().workspace.clone().unwrap();
        let other = root.path().join("other");
        std::fs::create_dir(&other)?;
        let provider = ruca_sessions::chat::Provider::Codex;
        let id = harness.state().sessions.chats()?.create(&other, provider)?;
        let app = harness.state_mut();
        app.activity = right_sidebar::Activity::Agents;
        app.agent_list.everywhere = true;
        let name = id.to_string();
        for _ in 0..200 {
            harness.run_steps(2);
            if harness.query_by_label(&name).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        harness.get_by_label(&name).click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Resume in New Tab").click();
        harness.run_steps(2);
        let owner = other.canonicalize()?;
        let tabs = &harness.state().benches;
        assert!(tabs.get(&owner).is_some_and(|t| {
            t.list
                .iter()
                .any(|tab| matches!(tab, Tab::Conversation(shown, _) if *shown == id))
        }));
        assert!(
            !tabs[&open]
                .list
                .iter()
                .any(|tab| matches!(tab, Tab::Conversation(..)))
        );
        Ok(())
    }

    #[test]
    fn find_focus_follows_the_active_chat_tab() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let workspace = harness.state().workspace.clone().unwrap();
        let id = harness
            .state()
            .sessions
            .chats()?
            .create(&workspace, ruca_sessions::chat::Provider::Codex)?;
        for tab in [Tab::Chat, Tab::Conversation(id, String::new())] {
            harness
                .state_mut()
                .benches
                .entry(workspace.clone())
                .or_default()
                .reveal(tab);
            harness.run_steps(3);
            harness
                .get_by_role(egui::accesskit::Role::MultilineTextInput)
                .click();
            harness.run_steps(1);
            harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
            harness.run_steps(2);
            harness.get_by_label("Close find");
            harness
                .input_mut()
                .events
                .push(egui::Event::Text("missing".into()));
            wait_for(&mut harness, "No results");
            harness.key_press(egui::Key::Escape);
            harness.run_steps(2);
            assert!(harness.query_by_label("Close find").is_none());
        }
        Ok(())
    }

    #[test]
    fn a_chat_opens_in_a_tab_of_its_own() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let workspace = harness.state().workspace.clone().unwrap();
        let provider = ruca_sessions::chat::Provider::Codex;
        let id = harness
            .state()
            .sessions
            .chats()?
            .create(&workspace, provider)?;
        let app = harness.state_mut();
        app.chat_panes
            .entry(workspace.clone())
            .or_default()
            .open(id);
        app.benches.entry(workspace).or_default().reveal(Tab::Chat);
        harness.run_steps(3);
        harness.get_by_label("Open in new tab").click();
        harness.run_steps(3);
        assert!(
            matches!(harness.state().front_tab(), Some(Tab::Conversation(shown, _)) if *shown == id)
        );
        // In its own tab the chat stays on its conversation.
        assert!(harness.query_by_label("Open in new tab").is_none());
        assert!(harness.query_by_label("New conversation").is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_opens_as_a_chat_when_the_settings_say_so() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        for name in ["claude", "codex"] {
            std::fs::write(bin.join(name), "#!/bin/sh\n")?;
            crate::program::executable(bin.join(name))?;
        }
        let mut harness = window(root.path())?;
        let app = harness.state_mut();
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        app.agents = offered(&app.installed_agents, &app.agent_preferences);
        let claude = agent_argv(&app.agents[0], &app.settings, None)?;
        let prompted = agent_argv(&app.agents[0], &app.settings, Some("fix it"))?;
        // Orca's default is the terminal.
        assert_eq!(app.opens_as_chat(&claude), None);
        app.settings.agents_open_as = "chat".into();
        assert_eq!(
            app.opens_as_chat(&claude),
            Some(ruca_sessions::chat::Provider::Claude)
        );
        // A launch that carries a prompt stays in its terminal.
        assert_eq!(app.opens_as_chat(&prompted), None);
        // Chosen per agent: codex keeps its terminal.
        app.settings.agents_open_as = "per-agent".into();
        app.settings
            .agent_surfaces
            .insert("claude".into(), "chat".into());
        let codex = agent_argv(&app.agents[1], &app.settings, None)?;
        assert_eq!(app.opens_as_chat(&codex), None);
        // An independent composer opens without starting a session.
        let workspace = app.workspace.clone().unwrap();
        let ctx = harness.ctx.clone();
        harness
            .state_mut()
            .start_session(&ctx, workspace, claude, None);
        harness.run_steps(2);
        assert!(matches!(harness.state().front_tab(), Some(Tab::Draft(_))));
        assert!(harness.state().session_starts.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn settings_choose_the_agents_the_menus_offer_and_the_default() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        for name in ["claude", "codex"] {
            std::fs::write(bin.join(name), "#!/bin/sh\n")?;
            crate::program::executable(bin.join(name))?;
        }
        let mut harness = window(root.path())?;
        let app = harness.state_mut();
        // Only the two programs made here, whatever this machine has installed.
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        app.agents = offered(&app.installed_agents, &app.agent_preferences);
        let listed = |app: &Desktop| app.agents.iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(listed(app), ["claude", "codex"]);
        // An agent starts with the arguments the settings give it, set before its prompt.
        let extra = " --model  opus --dangerously-skip-permissions ";
        app.settings
            .agent_arguments
            .insert("claude".into(), extra.into());
        let (claude, codex) = (&app.agents[0], &app.agents[1]);
        let started = agent_argv(claude, &app.settings, Some("fix it"))?;
        let own = claude.command().len();
        assert_eq!(started[..own], claude.command());
        let given = ["--model", "opus", "--dangerously-skip-permissions"];
        assert_eq!(started[own..own + 3], given.map(std::ffi::OsString::from));
        assert_eq!(started[own + 3..], claude.argv(Some("fix it"))?[own..]);
        // One the settings say nothing of starts in Orca's Full access; an empty choice
        // starts it with nothing added.
        let full = agent_argv(codex, &app.settings, None)?;
        assert_eq!(full[..own_codex(codex)], codex.command());
        let added = ["--dangerously-bypass-approvals-and-sandbox"];
        assert_eq!(
            full[own_codex(codex)..],
            added.map(std::ffi::OsString::from)
        );
        // Without Full access, chosen per launch for an issue's prompt, the bypass is left out:
        // Orca's default, and the part of the arguments set for the agent that bypasses.
        assert_eq!(
            agent_argv_with(codex, &app.settings, None, false)?,
            codex.command()
        );
        let model_given = ["--model", "opus"].map(std::ffi::OsString::from);
        let safe = agent_argv_with(claude, &app.settings, Some("fix it"), false)?;
        assert_eq!(safe[own..own + 2], model_given);
        assert!(!safe.iter().any(|a| a == "--dangerously-skip-permissions"));
        app.settings
            .agent_arguments
            .insert("codex".into(), String::new());
        assert_eq!(agent_argv(codex, &app.settings, None)?, codex.command());
        // Orca's binary path and environment: set by `env`, a name that is not one left out,
        // and the agent still known by its program.
        app.settings
            .agent_paths
            .insert("codex".into(), "/opt/codex".into());
        app.settings.agent_env.insert(
            "codex".into(),
            vec![
                ("API_BASE".into(), "x".into()),
                ("bad name".into(), "y".into()),
            ],
        );
        let wrapped = agent_argv(codex, &app.settings, None)?;
        let leading = ["/usr/bin/env", "API_BASE=x", "/opt/codex"];
        assert_eq!(wrapped[..3], leading.map(std::ffi::OsString::from));
        let program = ruca_terminal::agents::program(&wrapped);
        assert_eq!(program, Some(std::ffi::OsStr::new("/opt/codex")));
        app.settings.agent_paths.clear();
        app.settings.agent_env.clear();
        app.page = Page::Settings;
        app.settings_pane = settings::Pane::Advanced;
        harness.run_steps(3);
        // The page reports on the machine and on the open workspace, once that was looked at.
        harness.get_by_label("Diagnostics");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let space = "available on the workspace volume";
        while harness.query_by_label_contains(space).is_none() {
            assert!(std::time::Instant::now() < until, "no diagnostics");
            std::thread::sleep(std::time::Duration::from_millis(10));
            harness.step();
        }
        harness.state_mut().settings_pane = settings::Pane::Agents;
        // The rows are below the texts of the page, and only what is in view can be clicked.
        harness.set_size(egui::vec2(1280.0, 1200.0));
        harness.run_steps(3);
        // One row per agent, in the order they are installed.
        let nth = |harness: &egui_kittest::Harness<'_, Desktop>, label: &str, row: usize| {
            let mut found: Vec<_> = harness
                .get_all_by_label(label)
                .map(|node| node.rect())
                .collect();
            found.sort_by(|a, b| a.top().total_cmp(&b.top()));
            found[row].center()
        };
        let click = |harness: &mut egui_kittest::Harness<'_, Desktop>, pos: egui::Pos2| {
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
        };

        let pos = nth(&harness, "Set as default", 1);
        click(&mut harness, pos);
        assert_eq!(listed(harness.state()), ["codex", "claude"]);
        harness.get_by_label("Clear default agent");
        let pos = harness.get_by_label("claude availability").rect().center();
        click(&mut harness, pos);
        assert_eq!(listed(harness.state()), ["codex"]);
        // Hiding the default takes the default away with it.
        let pos = harness.get_by_label("codex availability").rect().center();
        click(&mut harness, pos);
        assert!(listed(harness.state()).is_empty());
        let saved = harness.state().store.agent_preferences()?;
        assert_eq!(saved.default_tui_agent, None);
        assert_eq!(saved.disabled_tui_agents.len(), 2);
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_file_saved_by_hand_is_formatted_by_its_project_s_program() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let folder = root.path().join("project");
        std::fs::write(folder.join("plain.md"), "as typed")?;
        let program = root.path().join("upper");
        std::fs::write(&program, "#!/bin/sh\ntr a-z A-Z\n")?;
        crate::program::executable(&program)?;
        let project = harness.state().projects[0].clone();

        // The settings page's Save chooses the program; one with no files to format is refused.
        for (include, accepted) in [("", false), ("notes *.txt", true)] {
            harness.state_mut().page = Page::Settings;
            harness.state_mut().settings_project = Some(sidebar::ProjectPage {
                icon: Default::default(),
                setup: Default::default(),
                own: Default::default(),
                mcp: Default::default(),
                project: project.clone(),
                bare: Some(false),
                name: project.name.clone(),
                base: String::new(),
                base_picker: Default::default(),
                formatter: sidebar::FormatterFields {
                    program: program.display().to_string(),
                    include: include.into(),
                    ..Default::default()
                },
                presets: vec![],
                shared: vec![],
                adding: String::new(),
                check: Default::default(),
                location: String::new(),
                fork: Default::default(),
                saved: None,
                #[cfg(unix)]
                agents_ask_trust: false,
            });
            harness.run_steps(2);
            harness.get_by_label("Include globs (one per line)");
            harness.get_by_label("Save").click();
            project_saved(&mut harness);
            assert_eq!(harness.state().error.is_none(), accepted, "{include:?}");
            let chosen = harness.state().store.formatter(&project.path)?;
            assert_eq!(chosen.is_some(), accepted);
        }
        assert_eq!(harness.state().error, None);
        harness.state_mut().page = Page::Workbench;

        let save = |harness: &mut egui_kittest::Harness<'_, Desktop>, file: &str| {
            harness.state_mut().next = Some(Navigation::File(file.into()));
            harness.run_steps(3);
            let explorer = harness.state_mut().explorer.as_mut().unwrap();
            let doc = &mut explorer.documents[explorer.active];
            doc.text.push_str(" and more");
            let ctx = harness.ctx.clone();
            harness.state_mut().save_file(&ctx)
        };
        let edit = |harness: &mut egui_kittest::Harness<'_, Desktop>, file: &str| {
            let saved = save(harness, file);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
            while !harness.state().formatting.is_empty() {
                assert!(
                    std::time::Instant::now() < until,
                    "the formatter never ended"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
                harness.run_steps(1);
            }
            saved
        };
        let read = |file: &str| std::fs::read_to_string(folder.join(file));
        // A file the program is for is saved as the program leaves it, another as typed.
        assert!(edit(&mut harness, "notes"));
        assert_eq!(read("notes")?, "LOCAL-ONLY AND MORE");
        let explorer = harness.state().explorer.as_ref().unwrap();
        assert_eq!(
            explorer.documents[explorer.active].text,
            "LOCAL-ONLY AND MORE"
        );
        assert!(edit(&mut harness, "plain.md"));
        assert_eq!(read("plain.md")?, "as typed and more");
        assert_eq!(harness.state().error, None);

        // A program replaced since is not run: the file is saved as typed, and the window
        // says why. The settings page then shows that saving chooses the program again.
        std::fs::write(&program, "#!/bin/sh\ntr a-z A-Z | tr -d ' '\n")?;
        assert!(edit(&mut harness, "notes"));
        assert_eq!(read("notes")?, "LOCAL-ONLY AND MORE and more");
        let said = harness.state_mut().error.take().unwrap_or_default();
        assert!(
            said.starts_with("Saved notes without formatting: "),
            "{said}"
        );
        let page = harness.state().project_page(project.clone());
        harness.state_mut().page = Page::Settings;
        harness.state_mut().settings_project = Some(page);
        wait_for(
            &mut harness,
            "The program is not the one that was chosen. Saving chooses it as it is now.",
        );
        harness.state_mut().page = Page::Workbench;
        harness.run_steps(2);

        // One saved just before the window closes is formatted still.
        std::fs::write(&program, "#!/bin/sh\ntr a-z A-Z\n")?;
        assert!(save(&mut harness, "notes"));
        assert_eq!(read("notes")?, "LOCAL-ONLY AND MORE and more and more");
        eframe::App::on_exit(harness.state_mut(), None);
        assert_eq!(read("notes")?, "LOCAL-ONLY AND MORE AND MORE AND MORE");
        Ok(())
    }

    #[test]
    fn a_command_takes_the_keys_pressed_for_it_in_settings() -> io::Result<()> {
        use egui::{Key, Modifiers};
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let app = harness.state_mut();
        app.page = Page::Settings;
        app.settings_pane = settings::Pane::Shortcuts;
        harness.run_steps(3);
        let shown = |harness: &egui_kittest::Harness<'_, Desktop>, modifiers, key| {
            let keys = egui::KeyboardShortcut::new(modifiers, key);
            harness.ctx.format_shortcut(&keys)
        };
        // The list is long: a row is brought into view before it is clicked.
        let click = |harness: &mut egui_kittest::Harness<'_, Desktop>, label: &str| {
            harness.get_by_label(label).scroll_to_me();
            harness.run_steps(3);
            harness.get_by_label(label).click();
            harness.run_steps(2);
        };
        let (command, shift) = (Modifiers::COMMAND, Modifiers::SHIFT);
        let sidebar = shown(&harness, command, Key::B);

        // Keys another command has are refused, and that command does not run meanwhile.
        click(&mut harness, &sidebar);
        harness.get_by_label("Press keys…");
        harness.key_press_modifiers(command, Key::L);
        harness.run_steps(2);
        let app = harness.state_mut();
        assert!(app.right_sidebar_open);
        assert!(app.settings.shortcuts.is_empty());
        let refused = app.error.take();
        assert_eq!(
            refused.as_deref(),
            Some("Those keys are for \"Toggle right sidebar\".")
        );

        // So are keys that always do one thing.
        click(&mut harness, &sidebar);
        harness.key_press_modifiers(command, Key::S);
        harness.run_steps(2);
        let refused = harness.state_mut().error.take();
        assert_eq!(
            refused.as_deref(),
            Some("Those keys are for \"Save file\".")
        );
        assert!(harness.state().settings.shortcuts.is_empty());

        // Escape leaves the keys as they were.
        click(&mut harness, &sidebar);
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert_eq!(harness.state().rebinding, None);
        assert!(harness.state().settings.shortcuts.is_empty());

        click(&mut harness, &sidebar);
        harness.key_press_modifiers(command | shift, Key::U);
        harness.run_steps(2);
        let chosen = shown(&harness, command | shift, Key::U);
        harness.get_by_label(&chosen);
        assert!(harness.query_by_label(&sidebar).is_none());
        // The new keys do it from now on, the old ones no more, and the choice is saved.
        assert!(harness.state().sidebar_open);
        harness.key_press_modifiers(command, Key::B);
        harness.run_steps(2);
        assert!(harness.state().sidebar_open);
        harness.key_press_modifiers(command | shift, Key::U);
        harness.run_steps(2);
        assert!(!harness.state().sidebar_open);
        let kept = harness.state().snapshot(&harness.ctx).settings.shortcuts;
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["ToggleSidebar"]);

        // Orca's Add another shortcut: both keys do it.
        click(&mut harness, "Add another shortcut for Toggle left sidebar");
        harness.key_press_modifiers(command | Modifiers::ALT, Key::Y);
        harness.run_steps(2);
        harness.get_by_label(&chosen);
        harness.get_by_label(&shown(&harness, command | Modifiers::ALT, Key::Y));
        harness.key_press_modifiers(command | Modifiers::ALT, Key::Y);
        harness.run_steps(2);
        assert!(harness.state().sidebar_open);

        click(&mut harness, "Reset shortcuts");
        harness.get_by_label(&sidebar);
        assert!(harness.state().settings.shortcuts.is_empty());
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[cfg(unix)]
    fn own_codex(codex: &Agent) -> usize {
        codex.command().len()
    }

    #[test]
    fn a_part_that_panicked_says_so_and_retry_draws_it_again() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        harness
            .state_mut()
            .broken_parts
            .insert("workbench", "index out of range".into());
        harness.run_steps(2);
        harness.get_by_label("This part of Ruca hit an error.");
        assert!(harness.query_by_label("New tab").is_some());
        harness.get_by_label("Retry").click();
        harness.run_steps(2);
        assert!(harness.state().broken_parts.is_empty());
        assert!(
            harness
                .query_by_label("This part of Ruca hit an error.")
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn a_workspace_directory_places_new_worktrees_by_project_and_branch() {
        let project = Project {
            path: "/src/app".into(),
            name: "app".into(),
            kind: ruca_workspace::ProjectKind::Git,
        };
        let mut settings = state::Settings::default();
        assert_eq!(workspace_destination(&settings, &project, "x"), None);
        settings.workspace_directory = "/w".into();
        assert_eq!(
            workspace_destination(&settings, &project, "feature/login"),
            Some(PathBuf::from("/w/app/feature-login"))
        );
        settings.folder_per_project = false;
        assert_eq!(
            workspace_destination(&settings, &project, "fix"),
            Some(PathBuf::from("/w/fix"))
        );
        // A relative directory is inside each project, with no folder per project.
        settings.workspace_directory = ".ruca/worktrees".into();
        settings.folder_per_project = true;
        assert_eq!(
            workspace_destination(&settings, &project, "fix"),
            Some(PathBuf::from("/src/app/.ruca/worktrees/fix"))
        );
        // As a shell reads it: one shared folder in the home folder, not a folder named `~`.
        let home = std::env::home_dir().unwrap();
        for (typed, root) in [(" ~/w ", home.join("w")), ("~", home)] {
            settings.workspace_directory = typed.into();
            assert_eq!(
                workspace_destination(&settings, &project, "fix"),
                Some(root.join("app/fix"))
            );
        }
    }

    #[test]
    fn a_new_worktree_runs_the_setup_script_only_when_asked() -> io::Result<()> {
        use egui::accesskit::Role;
        let script = "echo ready > marker\n";
        let wrapped = after_setup(script, vec!["claude".into(), "fix it".into()]);
        let text = |argv: &[std::ffi::OsString]| {
            argv.iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        // The agent's own arguments follow untouched: the script never quotes them.
        assert_eq!(
            text(&wrapped),
            [
                "/bin/sh",
                "-c",
                "echo ready > marker\n\ncommand -v \"$1\" >/dev/null && printf '\\033]7501;setup=over\\007'\nexec \"$@\"",
                "sh",
                "claude",
                "fix it"
            ]
        );
        assert!(text(&after_setup(script, vec![]))[2].ends_with("exec \"${SHELL:-/bin/sh}\""));

        let root = tempfile::tempdir()?;
        let repo = ruca_workspace::canonical_path(root.path())?.join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(
            repo.join("orca.yaml"),
            "scripts:\n  setup: |\n    echo ready > marker\n",
        )?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        // A shell, whatever agent this machine prefers.
        app.agents.clear();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let key = harness.state().project.as_ref().unwrap().path.clone();
        let key = key.to_str().unwrap().to_owned();
        // Only hosts with the command's POSIX shell offer setup by default. Exercise
        // both the native policy and the full opt-in flow without starting that shell.
        harness.state_mut().open_worktree_form();
        assert_eq!(
            matches!(
                harness.state().form,
                Some(Form::Worktree { setup: Some(_), .. })
            ),
            cfg!(unix)
        );
        let open = |app: &mut Desktop| app.open_worktree_form_with_shell(app.project.clone(), true);
        // One frame after the click: the creation is taken before its worktree can open a
        // terminal, which a test must never start.
        let create = |harness: &mut egui_kittest::Harness<'_, Desktop>, branch: &str, run: bool| {
            open(harness.state_mut());
            if let Some(Form::Worktree { branch: name, .. }) = &mut harness.state_mut().form {
                *name = branch.to_owned();
            }
            harness.run_steps(4);
            // Advanced opens for it, and the script is shown before anything runs.
            harness.get_by_label_contains("echo ready > marker");
            let offered = harness.get_by_role_and_label(Role::CheckBox, "Run setup");
            if run {
                offered.click();
                harness.run_steps(2);
                // Kept for the next worktree only when trusted.
                let trust = harness.get_by_role_and_label(Role::CheckBox, "Always trust");
                trust.click();
                harness.run_steps(2);
            }
            harness.get_by_label("Create").click();
            harness.step();
            harness.state_mut().creation.take().expect("a creation")
        };

        let plain = create(&mut harness, "plain", false);
        assert!(plain.argv.is_empty());
        assert!(harness.state().settings.setup_scripts.is_empty());
        let prepared = create(&mut harness, "prepared", true);
        assert_eq!(text(&prepared.argv)[..2], ["/bin/sh", "-c"]);
        assert!(text(&prepared.argv)[2].starts_with("echo ready > marker"));
        assert_eq!(prepared.title.as_deref(), Some("Shell"));
        // The choice is remembered for the project's next worktree.
        let kept = &harness.state().settings.setup_scripts;
        assert!(kept[&key].starts_with("echo ready > marker"));
        open(harness.state_mut());
        let form = harness.state().form.as_ref();
        assert!(matches!(
            form,
            Some(Form::Worktree {
                setup: Some(SetupChoice { run: true, .. }),
                ..
            })
        ));
        // The choice was for the script as it was shown: another one is asked about again.
        std::fs::write(
            repo.join("orca.yaml"),
            "scripts:\n  setup: |\n    echo other > marker\n",
        )?;
        open(harness.state_mut());
        let form = harness.state().form.as_ref();
        assert!(matches!(
            form,
            Some(Form::Worktree { setup: Some(SetupChoice { script, run: false, .. }), .. })
                if script.starts_with("echo other")
        ));
        Ok(())
    }

    #[test]
    fn a_new_workspace_offers_sync_for_commits_only_its_local_base_has() -> io::Result<()> {
        assert!(!state::Settings::default().refresh_local_base);
        // `main` has two commits its remote, a bare repository beside it, lacks, and lacks
        // one the remote has; no checkout has it, which Orca's Sync needs.
        let root = tempfile::tempdir()?;
        let (repo, other) = (root.path().join("repo"), root.path().join("other"));
        let remote = root.path().join("remote.git").to_str().unwrap().to_owned();
        git(
            root.path(),
            &["init", "-q", "--bare", "-b", "main", &remote],
        )?;
        std::fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"])?;
        git(&repo, &["branch", "develop"])?;
        git(&repo, &["remote", "add", "origin", &remote])?;
        git(&repo, &["push", "-q", "origin", "main"])?;
        git(root.path(), &["clone", "-q", &remote, "other"])?;
        git(&other, &["commit", "-q", "--allow-empty", "-m", "up"])?;
        git(&other, &["push", "-q", "origin", "main"])?;
        git(&repo, &["fetch", "-q", "origin"])?;
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "local a"])?;
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "local b"])?;
        git(&repo, &["switch", "-q", "develop"])?;
        let tip = |name: &str| git(&repo, &["rev-parse", name]).map(|id| id.trim().to_owned());
        let (local, upstream) = (tip("main")?, tip("origin/main")?);
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.settings.refresh_local_base = true;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(2);

        // One frame after the click the creation is taken, before its worktree can open a
        // terminal; its work goes on and is waited for here.
        harness.state_mut().open_worktree_form();
        if let Some(Form::Worktree { branch, base, .. }) = &mut harness.state_mut().form {
            (*branch, *base) = ("topic".into(), "origin/main".into());
        }
        harness.run_steps(2);
        harness.get_by_label("Create").click();
        harness.step();
        let creation = harness.state_mut().creation.take().expect("a creation");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let (workspace, report) = loop {
            if let Some(made) = creation.result.poll() {
                break made?;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no workspace was made"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(workspace.branch.as_deref(), Some("topic"));
        let report = report.expect("the commits only local main has");
        // What the window does with it once the workspace is made. The toasts stand on the
        // window's bottom edge, so a card that grows moves for a few frames: clicks wait.
        let ctx = harness.ctx.clone();
        let project = creation.project.path.clone();
        harness
            .state_mut()
            .local_base
            .report(&ctx, project.clone(), report.clone());
        harness.run_steps(4);
        harness.get_by_label("2 commits only on local main.");
        // Stop checking waits behind the title's chevron.
        assert!(harness.query_by_label("Stop checking main").is_none());
        harness.get_by_label("main not updated").click();
        harness.run_steps(4);
        harness.get_by_label("Stop checking main");

        harness.get_by_label("Sync").click();
        wait_for(&mut harness, "main synced");
        harness.run_steps(4);
        harness.get_by_label("New branch main-backup has your 2 commits");
        assert_eq!(
            (tip("main")?, tip("main-backup")?),
            (upstream, local.clone())
        );
        // A card that names a new branch keeps its place: a newer report waits.
        let again = report.clone();
        harness
            .state_mut()
            .local_base
            .report(&ctx, project.clone(), again);
        harness.run_steps(4);
        harness.get_by_label("main synced");
        harness.get_by_label("Undo").click();
        wait_for(&mut harness, "main restored");
        harness.run_steps(4);
        harness.get_by_label("Your commits stay on main-backup");
        assert_eq!((tip("main")?, tip("main-backup")?), (local.clone(), local));
        assert!(harness.query_by_label("Undo").is_none());

        // Stop checking turns the check off and says where it turns back on.
        harness.state_mut().local_base.report(&ctx, project, report);
        harness.run_steps(4);
        harness.get_by_label("main not updated").click();
        harness.run_steps(4);
        harness.get_by_label("Stop checking main").click();
        harness.run_steps(2);
        assert!(!harness.state().settings.refresh_local_base);
        harness.get_by_label("Ruca will no longer update local main");
        harness.get_by_label("Turn it back on in Settings › Keep local main up to date.");
        assert!(harness.query_by_label("main not updated").is_none());
        Ok(())
    }

    #[test]
    fn a_new_workspace_suggests_keeping_a_local_base_only_behind_up_to_date() -> io::Result<()> {
        let defaults = state::Settings::default();
        assert!(!defaults.refresh_local_base && !defaults.local_base_suggestion_dismissed);
        // `main` lacks two commits its remote, a bare repository beside it, has, and no
        // checkout has it: what the setting, were it on, would move.
        let root = tempfile::tempdir()?;
        let (repo, other) = (root.path().join("repo"), root.path().join("other"));
        let remote = root.path().join("remote.git").to_str().unwrap().to_owned();
        git(
            root.path(),
            &["init", "-q", "--bare", "-b", "main", &remote],
        )?;
        std::fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"])?;
        git(&repo, &["branch", "develop"])?;
        git(&repo, &["remote", "add", "origin", &remote])?;
        git(&repo, &["push", "-q", "origin", "main"])?;
        git(root.path(), &["clone", "-q", &remote, "other"])?;
        git(&other, &["commit", "-q", "--allow-empty", "-m", "up a"])?;
        git(&other, &["commit", "-q", "--allow-empty", "-m", "up b"])?;
        git(&other, &["push", "-q", "origin", "main"])?;
        git(&repo, &["fetch", "-q", "origin"])?;
        git(&repo, &["switch", "-q", "develop"])?;
        let local = git(&repo, &["rev-parse", "main"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);

        // One frame after the click the creation is taken, before its worktree can open a
        // terminal; its work goes on and is waited for here.
        let create = |harness: &mut egui_kittest::Harness<'_, Desktop>, name: &str| {
            harness.state_mut().open_worktree_form();
            if let Some(Form::Worktree { branch, base, .. }) = &mut harness.state_mut().form {
                (*branch, *base) = (name.into(), "origin/main".into());
            }
            harness.run_steps(2);
            harness.get_by_label("Create").click();
            harness.step();
            let creation = harness.state_mut().creation.take().expect("a creation");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                if let Some(made) = creation.result.poll() {
                    return made.map(|(_, report)| (creation.project.path.clone(), report));
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "no workspace was made"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let (project, report) = create(&mut harness, "topic")?;
        let report = report.expect("local main only behind");
        let counted = ruca_workspace::local_base::Status::Behind { commits: 2 };
        assert_eq!(report.status, counted);
        // It only counted: the setting is off, so `main` stays where it was.
        assert_eq!(git(&repo, &["rev-parse", "main"])?, local);
        // What the window does with it once the workspace is made. The toasts stand on the
        // window's bottom edge, so a card that grows moves for a few frames: clicks wait.
        let ctx = harness.ctx.clone();
        let suggest = |harness: &mut egui_kittest::Harness<'_, Desktop>| {
            let (project, report) = (project.clone(), report.clone());
            harness.state_mut().local_base.report(&ctx, project, report);
            harness.run_steps(4);
        };
        let title = "Keep main up to date?";
        suggest(&mut harness);
        harness.get_by_label(title);
        harness.get_by_label(
            "Local main is 2 commits behind. Ruca can sync it so AI diffs stay accurate.",
        );
        // Not now only puts it away: nothing is kept, so the next workspace asks again.
        harness.get_by_label("Not now").click();
        harness.run_steps(2);
        assert!(harness.query_by_label(title).is_none());
        let settings = &harness.state().settings;
        assert!(!settings.refresh_local_base && !settings.local_base_suggestion_dismissed);

        // Its close button keeps it from being asked again, and the setting stays off.
        suggest(&mut harness);
        let row = harness.get_by_label(title).rect().center().y;
        harness
            .get_all_by_label("Close")
            .find(|close| (close.rect().center().y - row).abs() < 12.0)
            .expect("the suggestion's close button")
            .click();
        harness.run_steps(2);
        assert!(harness.query_by_label(title).is_none());
        let settings = &harness.state().settings;
        assert!(!settings.refresh_local_base && settings.local_base_suggestion_dismissed);
        let (_, unasked) = create(&mut harness, "later")?;
        assert_eq!(unasked, None);

        // Keep up to date turns the setting on and says so; its Settings link lands on the
        // switch in Settings › Git.
        harness.state_mut().settings.local_base_suggestion_dismissed = false;
        suggest(&mut harness);
        harness.get_by_label("Keep up to date").click();
        harness.run_steps(4);
        assert!(harness.state().settings.refresh_local_base);
        harness.get_by_label("Auto-sync is on");
        harness.get_by_label("Ruca updates main when you create a workspace.");
        harness
            .get_all_by_label("Settings")
            .max_by(|a, b| a.rect().right().total_cmp(&b.rect().right()))
            .expect("the confirmation's Settings link")
            .click();
        harness.run_steps(2);
        let app = harness.state();
        assert_eq!(
            (app.page, app.settings_pane),
            (Page::Settings, settings::Pane::Git)
        );
        let landed = &app.settings_target;
        assert!(matches!(landed, Some((name, _)) if name == "Keep local main up to date"));
        assert!(harness.query_by_label("Auto-sync is on").is_none());
        Ok(())
    }

    #[test]
    fn a_failed_worktree_scan_marks_its_project_and_its_card_scans_again() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        // Beta's folder goes away, so its next scan fails.
        let (beta, away) = (root.path().join("beta"), root.path().join("beta-away"));
        std::fs::rename(&beta, &away)?;
        harness.state_mut().listings_stale = true;
        let mark = "Worktree scan failed for beta. Retry scan";
        wait_for(&mut harness, mark);
        // A hover shows Orca's card; its Details hold Git's words and their copy button.
        harness.get_by_label(mark).hover();
        harness.run_steps(4);
        harness.get_by_label("Couldn't scan worktrees");
        assert!(harness.query_by_label("Copy details").is_none());
        harness.get_by_label("Details").click();
        harness.run_steps(2);
        harness.get_by_label("Copy details").click();
        harness.run_steps(2);
        harness.get_by_label("Copied details");
        // With the folder back, Retry scans again and the mark goes.
        std::fs::rename(&away, &beta)?;
        harness.get_by_label("Retry").click();
        for _ in 0..200 {
            harness.run_steps(2);
            if harness.query_by_label(mark).is_none() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the mark stayed after a scan that could read the project");
    }

    #[test]
    fn board_project_badges_toggle_independently_without_switching_workspaces() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = pair(root.path())?;
        let first = h.state().workspace.clone();
        h.state_mut().settings.workspace_board = true;
        h.state_mut().board_open = true;
        wait_for(&mut h, "Project name · beta");
        h.get_by_label("Project icon · beta");
        let tall = h.get_by_label("beta, beta").rect().height();
        h.get_by_label("Board settings").click();
        h.run_steps(3);
        h.get_by_label("Project icon").click();
        h.run_steps(3);
        assert!(h.query_by_label("Project icon · beta").is_none());
        h.get_by_label("Project name · beta");
        h.get_by_label("Project name").click();
        h.run_steps(3);
        assert!(h.query_by_label("Project name · beta").is_none());
        assert!(h.get_by_label("beta, beta").rect().height() < tall);
        h.get_by_label("Project icon").click();
        h.run_steps(3);
        h.get_by_label("Project icon · beta");
        assert!(h.query_by_label("Project name · beta").is_none());
        h.get_by_label("Project name").click();
        h.run_steps(3);
        h.get_by_label("Board settings").click();
        h.run_steps(3);
        // Compact cards have no metadata row. A hidden project does not
        // make the name badge necessary on the remaining visible project.
        h.state_mut().settings.compact_cards = true;
        h.run_steps(2);
        assert!(h.query_by_label("Project name · beta").is_none());
        h.get_by_label("Project icon · beta");
        h.state_mut().settings.compact_cards = false;
        let hidden = h.state().projects[0].path.display().to_string();
        h.state_mut().settings.hidden_projects = vec![hidden];
        h.run_steps(2);
        assert!(h.query_by_label("Project name · beta").is_none());
        assert!(h.query_by_label("alpha, alpha").is_none());
        h.state_mut().settings.hidden_projects.clear();
        // A temporary search must keep the name on the remaining card.
        h.state_mut().board_search = "beta".into();
        h.run_steps(2);
        h.get_by_label("Project name · beta").click();
        h.run_steps(3);
        assert!(h.state().page == Page::Settings);
        assert_eq!(
            h.state().settings_project.as_ref().unwrap().project.name,
            "beta"
        );
        assert_eq!(h.state().workspace, first);
        Ok(())
    }

    #[test]
    fn pinned_project_icons_are_separate_from_group_headers() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let workspace = h.state().workspace.clone().unwrap();
        assert!(h.query_by_label("Project icon · project").is_none());
        h.state_mut().metadata.entry(workspace).or_default().pinned = true;
        h.run_steps(3);
        h.get_by_label("Project icon · project");
        h.state_mut().settings.card_project_icon = false;
        h.run_steps(3);
        assert!(h.query_by_label("Project icon · project").is_none());
        h.get_by_label("project, pinned");
        assert!(h.query_all_by_label("project").next().is_some());
        Ok(())
    }

    #[test]
    fn the_board_moves_a_workspace_between_statuses() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        // A profile from before new ones lost the board.
        harness.state_mut().settings.workspace_board = true;
        harness.run_steps(1);
        harness.get_by_label("Workspace board").click();
        harness.run_steps(3);
        assert!(harness.state().board_open);
        harness.get_by_label("No status  1");
        let status = |harness: &egui_kittest::Harness<'_, Desktop>| {
            let noted = harness.state().metadata.values().next();
            noted.and_then(|meta| meta.status.clone())
        };
        let pointer = |harness: &mut egui_kittest::Harness<'_, Desktop>,
                       pos: egui::Pos2,
                       button: Option<(egui::PointerButton, bool)>| {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pos));
            if let Some((button, pressed)) = button {
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            harness.run_steps(2);
        };
        let card = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.get_by_label("project, project").rect().center()
        };

        // From the card's menu.
        let pos = card(&harness);
        pointer(
            &mut harness,
            pos,
            Some((egui::PointerButton::Secondary, true)),
        );
        pointer(
            &mut harness,
            pos,
            Some((egui::PointerButton::Secondary, false)),
        );
        harness.get_by_label("Move to In progress").click();
        harness.run_steps(3);
        idle(&mut harness);
        assert_eq!(status(&harness).as_deref(), Some("in-progress"));
        harness.get_by_label("In progress  1");
        harness.get_by_label("No status  0");

        // By dragging it onto another column, one that is in view at this width.
        let from = card(&harness);
        let to = harness.get_by_label("Todo  0").rect().center() + egui::vec2(0.0, 120.0);
        pointer(
            &mut harness,
            from,
            Some((egui::PointerButton::Primary, true)),
        );
        pointer(&mut harness, from + egui::vec2(30.0, 10.0), None);
        pointer(&mut harness, to, None);
        pointer(
            &mut harness,
            to,
            Some((egui::PointerButton::Primary, false)),
        );
        harness.run_steps(2);
        idle(&mut harness);
        assert_eq!(status(&harness).as_deref(), Some("todo"));
        harness.get_by_label("Todo  1");

        // Back to none: the status is cleared, not stored as an empty name.
        let pos = card(&harness);
        pointer(
            &mut harness,
            pos,
            Some((egui::PointerButton::Secondary, true)),
        );
        pointer(
            &mut harness,
            pos,
            Some((egui::PointerButton::Secondary, false)),
        );
        harness.get_by_label("Move to No status").click();
        harness.run_steps(3);
        idle(&mut harness);
        assert_eq!(status(&harness), None);
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn new_profiles_have_no_board_and_the_rail_takes_reveal_current() -> io::Result<()> {
        use egui::accesskit::Role;
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let shown = |harness: &egui_kittest::Harness<'_, Desktop>, label: &str| {
            harness
                .query_by_role_and_label(Role::Button, label)
                .is_some()
        };
        let on_rail = |harness: &egui_kittest::Harness<'_, Desktop>, label: &str| {
            let button = harness.get_by_role_and_label(Role::Button, label);
            button.rect().center().x < rail::WIDTH
        };
        // A new profile: Reveal current on the rail, at the sidebar's foot without it, and
        // no board either way.
        assert!(on_rail(&harness, "Reveal current"));
        assert!(!shown(&harness, "Workspace board"));
        harness.state_mut().settings.app_rail = false;
        harness.run_steps(2);
        assert!(!on_rail(&harness, "Reveal current"));
        assert!(!shown(&harness, "Workspace board"));
        // One saved before keeps the board, at the foot or on the rail.
        harness.state_mut().settings.workspace_board = true;
        harness.run_steps(2);
        assert!(!on_rail(&harness, "Workspace board"));
        harness.state_mut().settings.app_rail = true;
        harness.run_steps(2);
        assert!(on_rail(&harness, "Workspace board"));
        harness
            .get_by_role_and_label(Role::Button, "Reveal current")
            .click();
        harness.run_steps(2);
        assert!(harness.state().revealed_at.is_some());
        harness
            .get_by_role_and_label(Role::Button, "Workspace board")
            .click();
        harness.run_steps(2);
        assert!(harness.state().board_open);
        // Only while the workspace list they act on shows.
        harness.state_mut().sidebar_open = false;
        harness.run_steps(2);
        assert!(!shown(&harness, "Reveal current"));
        assert!(!shown(&harness, "Close workspace board"));
        Ok(())
    }

    #[test]
    fn autosave_waits_until_the_deadline_and_accepts_a_late_frame() -> io::Result<()> {
        use std::time::{Duration, Instant};
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().join("state")))?;
        let ctx = egui::Context::default();
        app.settings.autosave = true;
        app.settings.autosave_delay_ms = 500;
        let edited = Instant::now();
        let due = edited + Duration::from_millis(500);
        app.edited_at = Some(edited);
        app.autosave_at(&ctx, due - Duration::from_nanos(1));
        assert_eq!(app.edited_at, Some(edited));
        app.autosave_at(&ctx, due);
        assert!(app.edited_at.is_none());
        app.edited_at = Some(edited);
        app.autosave_at(&ctx, due + Duration::from_secs(30));
        assert!(app.edited_at.is_none());
        Ok(())
    }

    #[test]
    fn edits_are_saved_by_themselves_only_with_the_setting_on() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let file = root.path().join("project/notes");
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        let pos = harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .rect()
            .center();
        let typed = |harness: &mut egui_kittest::Harness<'_, Desktop>, text: &str| {
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
            harness
                .input_mut()
                .events
                .push(egui::Event::Text(text.into()));
            harness.run_steps(2);
            // As if the editor had been still for a while.
            let long_ago = std::time::Instant::now() - std::time::Duration::from_secs(5);
            let edited = &mut harness.state_mut().edited_at;
            assert!(edited.is_some(), "typing marks the edit");
            *edited = Some(long_ago);
            harness.run_steps(2);
        };

        typed(&mut harness, "A");
        assert_eq!(std::fs::read_to_string(&file)?, "local-only");
        harness.state_mut().settings.autosave = true;
        typed(&mut harness, "B");
        let saved = std::fs::read_to_string(&file)?;
        assert!(saved.contains('A') && saved.contains('B'), "{saved}");
        assert_eq!(harness.state().edited_at, None);
        let dirty = |app: &Desktop| app.explorer.as_ref().unwrap().documents[0].dirty();
        assert!(!dirty(harness.state()));

        // A file that changed on disk is not written over: the edits stay and the bar says why.
        std::fs::remove_file(&file)?;
        std::fs::write(&file, "theirs")?;
        typed(&mut harness, "C");
        assert_eq!(std::fs::read_to_string(&file)?, "theirs");
        assert!(dirty(harness.state()));
        assert!(harness.state().error.is_some());
        Ok(())
    }

    #[test]
    fn a_tab_is_shown_beside_the_front_one_and_remembered() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        // The file is in front and alone: the chat's composer is not drawn.
        harness.get_by_label("Save");
        assert!(harness.query_by_label("Send").is_none());
        let pos = harness.get_by_label("Chat").rect().center();
        let secondary = |harness: &mut egui_kittest::Harness<'_, Desktop>, pos: egui::Pos2| {
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
        };
        secondary(&mut harness, pos);
        harness.get_by_label("Show Beside").click();
        harness.run_steps(3);
        // Both are in view, the file on the left of the chat.
        let editor = harness.get_by_label("Save").rect();
        let chat = harness.get_by_label("Send").rect();
        assert!(editor.right() < chat.left(), "{editor:?} {chat:?}");
        assert!(matches!(harness.state().front_tab(), Some(Tab::File(_))));
        let workspace = ruca_workspace::canonical_path(&root.path().join("project"))?;
        let saved = harness.state().snapshot(&harness.ctx);
        let strip = &saved.workspaces[workspace.to_str().unwrap()];
        assert!(matches!(
            strip.side.map(|side| &strip.tabs[side]),
            Some(state::SavedTab::Chat)
        ));

        // Chosen in the strip, the tab beside takes the front and the split ends.
        harness.get_by_label("Chat").click();
        harness.run_steps(3);
        assert!(matches!(harness.state().front_tab(), Some(Tab::Chat)));
        assert!(harness.query_by_label("Save").is_none());
        Ok(())
    }

    #[test]
    fn a_file_moves_into_another_folder_and_its_tab_follows() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let folder = root.path().join("project");
        std::fs::create_dir(folder.join("docs"))?;
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        let workspace = harness.state().workspace.clone().unwrap();
        for (into, moved) in [("missing", false), (" docs/ ", true)] {
            harness.state_mut().prompt = Some(sidebar::Prompt::Move {
                workspace: workspace.clone(),
                path: "notes".into(),
                folder: into.into(),
            });
            harness.run_steps(2);
            harness
                .get_by_role_and_label(egui::accesskit::Role::Button, "Move")
                .click();
            harness.run_steps(3);
            // A refusal keeps the dialog and what was typed.
            assert_eq!(harness.state().prompt.is_none(), moved, "{into}");
            assert_eq!(folder.join("docs/notes").is_file(), moved);
        }
        assert!(!folder.join("notes").exists());
        let app = harness.state();
        assert!(matches!(app.front_tab(), Some(Tab::File(path)) if path.ends_with("docs/notes")));
        assert_eq!(app.error, None);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_source_control_agent_writes_the_commit_message() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("kept"), "one\n")?;
        let git = |args: &[&str]| -> io::Result<()> {
            let out = std::process::Command::new("git")
                .current_dir(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()?;
            assert!(out.status.success(), "git {args:?}");
            Ok(())
        };
        git(&["init", "-q", "-b", "main"])?;
        git(&["add", "."])?;
        git(&["commit", "-q", "-m", "init"])?;
        std::fs::write(repo.join("kept"), "two\n")?;
        git(&["add", "kept"])?;
        // An agent that reads its prompt and answers in a fence, as some do.
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        let script = "#!/bin/sh\ncat >/dev/null\nprintf '```\\nKeep the second value\\n```\\n'\n";
        std::fs::write(bin.join("claude"), script)?;
        crate::program::executable(bin.join("claude"))?;

        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        app.agents = offered(&app.installed_agents, &app.agent_preferences);
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        wait_for(&mut harness, "Staged changes, 1 files");
        harness.get_by_label("Generate commit message").click();
        // The commit box is the multi-line field that holds text.
        let message = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness
                .get_all_by_role(egui::accesskit::Role::MultilineTextInput)
                .find_map(|node| node.value().filter(|v| !v.is_empty()))
                .unwrap_or_default()
        };
        for _ in 0..200 {
            harness.run_steps(2);
            if !message(&harness).is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(message(&harness), "Keep the second value");
        Ok(())
    }

    #[test]
    fn the_conflict_review_tab_settles_a_conflict_and_marks_it_resolved() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "base\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["config", "--local", "core.autocrlf", "false"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "base"])?;
        git(&repo, &["checkout", "-q", "-b", "feature"])?;
        std::fs::write(repo.join("file"), "feature\n")?;
        git(&repo, &["commit", "-qam", "feature"])?;
        git(&repo, &["checkout", "-q", "main"])?;
        std::fs::write(repo.join("file"), "main\n")?;
        git(&repo, &["commit", "-qam", "main"])?;
        let merged = std::process::Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "merge",
                "feature",
            ])
            .output()?;
        assert!(!merged.status.success());
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let app = Desktop::new(store)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(3);
        let workspace = harness.state().workspace.clone().unwrap();
        harness
            .state_mut()
            .benches
            .entry(workspace)
            .or_default()
            .reveal(Tab::Conflicts);
        conflicts::tests::wait(&mut harness, "1 unresolved conflict");
        let before = std::fs::read(repo.join("file"))?;
        harness.get_by_label("Accept Incoming: feature").click();
        conflicts::tests::wait(&mut harness, "Save and mark as resolved");
        // Nothing is written before that.
        assert_eq!(std::fs::read(repo.join("file"))?, before);
        harness.get_by_label("Save and mark as resolved").click();
        conflicts::tests::wait(&mut harness, "All conflicts resolved");
        assert_eq!(std::fs::read_to_string(repo.join("file"))?, "feature\n");
        assert_eq!(git(&repo, &["diff", "--name-only", "--diff-filter=U"])?, "");
        Ok(())
    }

    #[test]
    fn a_conflicted_file_that_is_not_utf8_is_left_alone() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        // Windows-1252: é is the byte E9, which is not UTF-8.
        std::fs::write(repo.join("file"), b"caf\xe9 base\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "base"])?;
        git(&repo, &["checkout", "-q", "-b", "feature"])?;
        std::fs::write(repo.join("file"), b"caf\xe9 feature\n")?;
        git(&repo, &["commit", "-qam", "feature"])?;
        git(&repo, &["checkout", "-q", "main"])?;
        std::fs::write(repo.join("file"), b"caf\xe9 main\n")?;
        git(&repo, &["commit", "-qam", "main"])?;
        let merged = std::process::Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "merge",
                "feature",
            ])
            .output()?;
        assert!(!merged.status.success());
        let before = std::fs::read(repo.join("file"))?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let app = Desktop::new(store)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(3);
        let workspace = harness.state().workspace.clone().unwrap();
        harness
            .state_mut()
            .benches
            .entry(workspace)
            .or_default()
            .reveal(Tab::Conflicts);
        conflicts::tests::wait(&mut harness, "not UTF-8");
        // Nothing offers to rewrite it: its bytes would not survive.
        assert!(harness.query_by_label_contains("Accept Incoming").is_none());
        assert_eq!(std::fs::read(repo.join("file"))?, before);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_conflicted_path_that_is_a_link_is_not_followed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "base\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "base"])?;
        git(&repo, &["checkout", "-q", "-b", "feature"])?;
        std::fs::write(repo.join("file"), "feature\n")?;
        git(&repo, &["commit", "-qam", "feature"])?;
        git(&repo, &["checkout", "-q", "main"])?;
        std::fs::write(repo.join("file"), "main\n")?;
        git(&repo, &["commit", "-qam", "main"])?;
        let merged = std::process::Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "merge",
                "feature",
            ])
            .output()?;
        assert!(!merged.status.success());
        // The conflicted path is now a link to a file outside the worktree.
        let outside = root.path().join("outside");
        let markers = "<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";
        std::fs::write(&outside, markers)?;
        std::fs::remove_file(repo.join("file"))?;
        std::os::unix::fs::symlink(&outside, repo.join("file"))?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let app = Desktop::new(store)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(3);
        let workspace = harness.state().workspace.clone().unwrap();
        harness
            .state_mut()
            .benches
            .entry(workspace)
            .or_default()
            .reveal(Tab::Conflicts);
        conflicts::tests::wait(&mut harness, "This is a link");
        assert!(harness.query_by_label_contains("Accept Incoming").is_none());
        assert_eq!(std::fs::read_to_string(&outside)?, markers);
        Ok(())
    }

    #[test]
    fn the_git_graph_tab_makes_a_branch_at_a_commit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "first"])?;
        std::fs::write(repo.join("file"), "two\n")?;
        git(&repo, &["commit", "-qam", "second"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let app = Desktop::new(store)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(3);
        let workspace = harness.state().workspace.clone().unwrap();
        harness
            .state_mut()
            .benches
            .entry(workspace)
            .or_default()
            .reveal(Tab::Graph);
        for _ in 0..200 {
            harness.run_steps(2);
            if harness.query_by_label_contains("first").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        job::calm::settle(&mut harness);
        harness.get_by_label_contains("first").click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Create branch here…").click();
        harness.run_steps(2);
        harness
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .last()
            .unwrap()
            .click();
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("from-first".into()));
        // The button waits for a look at what is checked out, whose answer also moves it.
        job::calm::settle(&mut harness);
        harness.get_by_label("Create").click();
        for _ in 0..200 {
            harness.run_steps(2);
            if git(&repo, &["branch", "--show-current"])? == "from-first\n" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(git(&repo, &["branch", "--show-current"])?, "from-first\n");
        assert_eq!(git(&repo, &["log", "-1", "--format=%s"])?, "first\n");
        Ok(())
    }

    #[test]
    fn changes_picked_together_are_staged_from_the_bulk_bar() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        for name in ["first", "second", "third"] {
            std::fs::write(repo.join(name), "one\n")?;
        }
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        for name in ["first", "second", "third"] {
            std::fs::write(repo.join(name), "two\n")?;
        }
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        wait_for(&mut harness, "Changes, 3 files");
        harness
            .get_by_label("first")
            .click_modifiers(egui::Modifiers::COMMAND);
        harness.run_steps(2);
        harness
            .get_by_label("third")
            .click_modifiers(egui::Modifiers::COMMAND);
        harness.run_steps(2);
        harness.get_by_label("2 selected");
        harness.get_by_label("Stage (2)").click();
        wait_for(&mut harness, "Staged changes, 2 files");
        let staged = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["diff", "--cached", "--name-only"])
            .output()?;
        assert_eq!(String::from_utf8_lossy(&staged.stdout), "first\nthird\n");
        assert!(harness.query_by_label("2 selected").is_none());
        Ok(())
    }

    #[test]
    fn source_control_stages_commits_and_discards() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("kept"), "one\n")?;
        std::fs::write(repo.join("reverted"), "one\n")?;
        let git = |args: &[&str]| -> io::Result<String> {
            let out = std::process::Command::new("git")
                .current_dir(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()?;
            assert!(out.status.success(), "git {args:?}");
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        git(&["init", "-q", "-b", "main"])?;
        git(&["config", "--local", "core.autocrlf", "false"])?;
        // The commit made from the panel needs an identity of its own.
        git(&["config", "user.name", "t"])?;
        git(&["config", "user.email", "t@example.invalid"])?;
        git(&["add", "."])?;
        git(&["commit", "-q", "-m", "init"])?;
        std::fs::write(repo.join("kept"), "two\n")?;
        std::fs::write(repo.join("reverted"), "two\n")?;

        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        let hover = |harness: &mut egui_kittest::Harness<'_, Desktop>, row: &str| {
            let pos = harness.get_by_label(row).rect().center();
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pos));
            harness.run_steps(2);
        };

        // A changed file's row shows only that file's diff.
        wait_for(&mut harness, "kept");
        harness.get_by_label("kept").click();
        harness.run_steps(2);
        assert!(
            matches!(harness.state().front_tab(), Some(Tab::Diff(view)) if view.target.path == "kept")
        );
        hover(&mut harness, "kept");
        harness.get_by_label("Stage kept").click();
        wait_for(&mut harness, "Staged changes, 1 files");
        assert_eq!(git(&["diff", "--cached", "--name-only"])?, "kept\n");

        // Commit takes what is staged and leaves the rest of the work alone.
        harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("Keep the second value".into()));
        harness.run_steps(2);
        harness.get_by_label("Commit").click();
        for _ in 0..200 {
            harness.run_steps(2);
            if git(&["log", "-1", "--format=%s"])? == "Keep the second value\n" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(
            git(&["log", "-1", "--format=%s"])?,
            "Keep the second value\n"
        );
        assert_eq!(std::fs::read_to_string(repo.join("reverted"))?, "two\n");

        // Discard asks first, then puts the committed content back. The list is read again
        // after the commit: until then the row's actions are off and the row is yet to move.
        for _ in 0..200 {
            harness.run_steps(2);
            if harness.query_by_label_contains("Staged changes").is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        wait_for(&mut harness, "Changes, 1 files");
        hover(&mut harness, "reverted");
        harness.get_by_label("Discard reverted").click();
        harness.run_steps(2);
        assert_eq!(std::fs::read_to_string(repo.join("reverted"))?, "two\n");
        review::wait_for_discard(&mut harness);
        harness.get_by_label("Discard").click();
        for _ in 0..200 {
            harness.run_steps(2);
            // Git takes the file away for a moment while it puts the old content back.
            if std::fs::read_to_string(repo.join("reverted")).unwrap_or_default() == "one\n" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(repo.join("reverted"))?, "one\n");
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn the_source_control_header_switches_between_list_and_tree() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join("src"))?;
        std::fs::write(repo.join("src/lib.rs"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        std::fs::write(repo.join("src/lib.rs"), "two\n")?;
        let other = root.path().join("other");
        std::fs::create_dir_all(other.join("docs"))?;
        git(&other, &["init", "-q", "-b", "main"])?;
        git(&other, &["commit", "--allow-empty", "-q", "-m", "init"])?;
        std::fs::write(other.join("docs/plan.md"), "# Plan")?;
        git(&other, &["add", "docs/plan.md"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        store.add(&other)?;
        let mut app = Desktop::new(store.clone())?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        // Clicks the header button, then takes the pointer away so its tooltip is gone.
        let switch = |harness: &mut egui_kittest::Harness<'_, Desktop>, label: &str| {
            harness.get_by_label(label).click();
            harness.run_steps(2);
            harness.input_mut().events.push(egui::Event::PointerGone);
            harness.run_steps(2);
        };

        // A list has no folder rows; the button offers the tree, and then the list again.
        wait_for(&mut harness, "src/lib.rs");
        assert!(harness.query_by_label("src").is_none());
        switch(&mut harness, "View as tree");
        harness.get_by_label("src");
        assert!(harness.query_by_label("View as tree").is_none());
        // The preference survives both an in-memory worktree change and a new Desktop.
        visit(&mut harness, 1);
        wait_for(&mut harness, "docs");
        let ctx = harness.ctx.clone();
        harness.state_mut().end_saves(sidebar::END_LIMIT);
        harness.state_mut().save_state(&ctx);
        *harness.state_mut() = Desktop::new(store.clone())?;
        wait_for(&mut harness, "docs");
        harness.get_by_label("View as list");
        visit(&mut harness, 0);
        wait_for(&mut harness, "src");
        switch(&mut harness, "View as list");
        assert!(harness.query_by_label("src").is_none());
        assert!(harness.query_by_label("View as list").is_none());
        harness.state_mut().end_saves(sidebar::END_LIMIT);
        harness.state_mut().save_state(&ctx);
        *harness.state_mut() = Desktop::new(store)?;
        wait_for(&mut harness, "src/lib.rs");
        assert!(harness.query_by_label("src").is_none());

        // The menu no longer has the entry: the header button is the only one.
        harness.get_by_label("More source control actions").click();
        harness.run_steps(2);
        harness.get_by_label("Refresh branch compare");
        assert_eq!(harness.query_all_by_label("View as tree").count(), 1);
        Ok(())
    }

    #[test]
    fn the_command_button_shows_only_once_a_quick_command_is_saved_here() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let command = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness
                .query_by_role_and_label(egui::accesskit::Role::Button, "More quick commands")
                .is_some()
        };
        // None saved: Orca's Pane Actions holds the slot and offers to add one.
        assert!(!command(&harness));
        harness.get_by_label("Pane Actions").click();
        harness.run_steps(2);
        harness.get_by_label("Add command…").click();
        harness.run_steps(2);
        harness.get_by_label("Add Quick Command");
        harness.state_mut().quick_edit = None;
        harness.input_mut().events.push(egui::Event::PointerGone);
        harness.run_steps(2);
        // One saved for another project leaves the slot as it was; one for every project
        // brings the Command button.
        harness
            .state_mut()
            .settings
            .quick_commands
            .push(state::QuickCommand {
                text: "echo hi".into(),
                project: Some("/elsewhere".into()),
                ..Default::default()
            });
        harness.run_steps(2);
        assert!(!command(&harness));
        harness.state_mut().settings.quick_commands[0].project = None;
        harness.run_steps(2);
        assert!(command(&harness));
        assert!(harness.query_by_label("Pane Actions").is_none());
        Ok(())
    }

    #[test]
    fn the_shortcuts_page_lists_orca_s_unbound_commands_and_mission_control_s_keys()
    -> io::Result<()> {
        use egui::{Key, Modifiers};
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let app = harness.state_mut();
        app.page = Page::Settings;
        app.settings_pane = settings::Pane::Shortcuts;
        harness.run_steps(3);
        // Listed with no keys, only a way to add some; a new profile has no board to toggle.
        for title in ["Open tasks", "Send review notes to agent"] {
            harness.get_by_label(title);
            harness.get_by_label(&format!("Add shortcut for {title}"));
        }
        let input = "Switch input source / language (native)";
        harness.get_by_label(input);
        assert_eq!(
            harness
                .query_by_label(&format!("Add shortcut for {input}"))
                .is_some(),
            cfg!(any(windows, target_os = "macos"))
        );
        if !cfg!(any(windows, target_os = "macos")) {
            harness.get_by_label_contains("Use your system keyboard settings");
        }
        assert!(harness.query_by_label("Toggle workspace board").is_none());
        harness.state_mut().settings.workspace_board = true;
        harness.run_steps(2);
        harness.get_by_label("Toggle workspace board");

        // Mission Control's keys are read off the UI thread once the page is open; a test
        // reads none of the machine's.
        for _ in 0..100 {
            if harness.state().mission_control.is_some() {
                break;
            }
            harness.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(harness.state().mission_control, Some(vec![]));
        assert!(harness.query_by_label(shortcuts::MISSION_CONTROL).is_none());
        // Control+1 is Go to tab by number's on macOS and Select workspace 1–9's elsewhere:
        // with Mission Control on it, that row says so, and the Conflicts filter shows it.
        harness.state_mut().mission_control = Some(vec![(Modifiers::CTRL, Key::Num1)]);
        harness.run_steps(2);
        let warnings = harness.query_all_by_label(shortcuts::MISSION_CONTROL);
        assert_eq!(warnings.count(), 1);
        harness.get_by_label("Conflicts").click();
        harness.run_steps(2);
        harness.get_by_label(if cfg!(target_os = "macos") {
            "Go to tab by number"
        } else {
            "Select workspace 1–9"
        });
        assert!(harness.query_by_label("Open tasks").is_none());
        // Leaving the page forgets them: they are read again when it opens next.
        harness.state_mut().page = Page::Workbench;
        harness.run_steps(2);
        assert_eq!(harness.state().mission_control, None);
        Ok(())
    }

    #[test]
    fn keys_and_double_taps_given_to_orca_s_unbound_commands_do_their_action() -> io::Result<()> {
        use egui::{Key, Modifiers};
        use shortcuts::{Bound, Chord, Command};
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("file"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        std::fs::write(repo.join("file"), "two\n")?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let (shift, keys) = (Modifiers::SHIFT, Modifiers::COMMAND | Modifiers::ALT);
        // The list is long: a row is brought into view before it is clicked.
        let click = |harness: &mut egui_kittest::Harness<'_, Desktop>, label: &str| {
            harness.get_by_label(label).scroll_to_me();
            harness.run_steps(3);
            harness.get_by_label(label).click();
            harness.run_steps(2);
            harness.input_mut().events.push(egui::Event::PointerGone);
            harness.run_steps(1);
        };
        // A modifier alone, a frame each: down, up, down and up again.
        let tap = |harness: &mut egui_kittest::Harness<'_, Desktop>, modifiers| {
            for held in [modifiers, Modifiers::NONE, modifiers, Modifiers::NONE] {
                harness.input_mut().modifiers = held;
                harness.step();
            }
            harness.run_steps(2);
        };

        // The recorder takes a double-tap of Shift for Open tasks and shows it as Orca does.
        let app = harness.state_mut();
        app.page = Page::Settings;
        app.settings_pane = settings::Pane::Shortcuts;
        harness.run_steps(3);
        click(&mut harness, "Add shortcut for Open tasks");
        harness.get_by_label_contains("or double-tap a modifier");
        tap(&mut harness, shift);
        let once = harness.ctx.format_modifiers(shift);
        let shown = harness
            .get_by_label(&format!("{once} {once}"))
            .rect()
            .center();
        let saved = &harness.state().settings.shortcuts["OpenTasks"];
        assert!(saved.chords()[0].double_tap);
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(shown));
        harness.run_steps(4);
        harness.get_by_label(&format!("Double-tap {once}"));
        harness.input_mut().events.push(egui::Event::PointerGone);
        harness.run_steps(1);
        // Only platforms with native switching can assign Shift+Space here.
        if cfg!(any(windows, target_os = "macos")) {
            click(
                &mut harness,
                "Add shortcut for Switch input source / language (native)",
            );
            harness.key_press_modifiers(shift, Key::Space);
            harness.run_steps(2);
            let space = egui::KeyboardShortcut::new(shift, Key::Space);
            harness.get_by_label(&harness.ctx.format_shortcut(&space));
            assert_eq!(harness.state().error, None);
        }
        click(&mut harness, "Add another shortcut for Open tasks");
        harness.key_press_modifiers(shift, Key::Space);
        harness.run_steps(2);
        assert_eq!(
            harness.state_mut().error.take().as_deref(),
            Some("Hold Ctrl, Alt or Command with the key, or use a function key.")
        );

        // Out of settings, typing with Shift opens nothing; the double-tap opens Tasks. The
        // queued Shift+A takes its frames first, then Shift is pressed alone soon after.
        harness.state_mut().page = Page::Workbench;
        harness.run_steps(2);
        harness.key_press_modifiers(shift, Key::A);
        harness.step();
        for held in [shift, Modifiers::NONE] {
            harness.input_mut().modifiers = held;
            harness.step();
        }
        assert_eq!(harness.state().page, Page::Workbench);
        tap(&mut harness, shift);
        assert_eq!(harness.state().page, Page::Tasks);

        // The board's keys do nothing in a profile without the board, and in one with it
        // go back to the workspaces with the board open.
        let bind = |harness: &mut egui_kittest::Harness<'_, Desktop>, command, key| {
            let chord = Chord::of(command, keys, key).unwrap();
            let chords = &mut harness.state_mut().settings.shortcuts;
            chords.insert(shortcuts::name(command), Bound::Many(vec![chord]));
        };
        bind(&mut harness, Command::ToggleBoard, Key::Y);
        harness.key_press_modifiers(keys, Key::Y);
        harness.run_steps(2);
        assert_eq!(harness.state().page, Page::Tasks);
        assert!(!harness.state().board_open);
        harness.state_mut().settings.workspace_board = true;
        harness.key_press_modifiers(keys, Key::Y);
        harness.run_steps(2);
        assert_eq!(harness.state().page, Page::Workbench);
        assert!(harness.state().board_open);
        harness.state_mut().board_open = false;

        // Send review notes to agent: nothing while every note was sent; with one not sent,
        // the changes tab with the notes and where to send them. Nothing is sent here.
        bind(&mut harness, Command::SendReviewNotes, Key::U);
        let workspace = harness.state().workspace.clone().unwrap();
        let note = |sent| diff::Note {
            selected_text: None,
            start_line: None,
            source: None,
            path: "file".into(),
            line: 1,
            text: "Name the unit".into(),
            sent,
        };
        let notes = &mut harness.state_mut().review.notes;
        notes.insert(workspace.clone(), vec![note(true)]);
        harness.key_press_modifiers(keys, Key::U);
        harness.run_steps(2);
        assert!(!matches!(harness.state().front_tab(), Some(Tab::Changes)));
        let notes = &mut harness.state_mut().review.notes;
        notes.insert(workspace, vec![note(true), note(false)]);
        harness.key_press_modifiers(keys, Key::U);
        harness.run_steps(2);
        assert!(matches!(harness.state().front_tab(), Some(Tab::Changes)));
        harness.get_by_label("Remove note 2");
        harness.get_by_label("Send to new agent");
        harness.get_by_label("Send to Chat");
        // Above the changes they are about, read before the folder goes.
        for _ in 0..200 {
            if harness.query_by_label_contains("+two").is_some() {
                break;
            }
            harness.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        harness.get_by_label_contains("+two");
        Ok(())
    }

    #[test]
    fn the_create_dialog_advanced_section_is_a_property_list() -> io::Result<()> {
        use egui::accesskit::Role;
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        branched(&repo)?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.state_mut().open_worktree_form();
        harness.run_steps(2);
        harness.get_by_label("Advanced").click();
        harness.run_steps(2);
        // A row by its key: the field it labels, or the key of a picker, which has none.
        let rows = [
            (Role::MultilineTextInput, "Note"),
            (Role::TextInput, "Destination"),
            (Role::Label, "Nest under"),
            (Role::Label, "Checkout"),
        ];
        let shown = |harness: &egui_kittest::Harness<'_, Desktop>| {
            rows.map(|(role, key)| harness.query_by_role_and_label(role, key).is_some())
        };

        // Branch is always a row; the others wait under More options.
        harness.get_by_role_and_label(Role::TextInput, "Branch");
        assert_eq!(shown(&harness), [false; 4]);
        // The dialog grows and is centred again a frame later: clicks wait for it.
        harness.get_by_label("More options").click();
        harness.run_steps(4);
        assert_eq!(shown(&harness), [true; 4]);
        harness.get_by_label("Fewer options").click();
        harness.run_steps(2);
        assert_eq!(shown(&harness), [false; 4]);
        // A value that arrives opens them, so nothing is created unseen.
        if let Some(Form::Worktree { note, .. }) = &mut harness.state_mut().form {
            *note = "Look at the login".into();
        }
        harness.run_steps(2);
        let note = harness.get_by_role_and_label(Role::MultilineTextInput, "Note");
        assert_eq!(note.value().as_deref(), Some("Look at the login"));
        Ok(())
    }

    #[test]
    fn the_plugins_heading_carries_the_alpha_tag() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let tagged = |harness: &egui_kittest::Harness<'_, Desktop>| {
            let notice = "The plugin interface may change. Expect nuances.";
            harness
                .query_by_role_and_label(egui::accesskit::Role::Note, notice)
                .is_some()
        };
        harness.state_mut().page = Page::Settings;
        harness.state_mut().settings_pane = settings::Pane::Plugins;
        harness.run_steps(3);
        assert!(tagged(&harness));
        // Only the Plugins page is in Alpha.
        harness.state_mut().settings_pane = settings::Pane::Advanced;
        harness.run_steps(3);
        assert!(!tagged(&harness));
        Ok(())
    }

    #[test]
    fn a_clean_worktree_is_deleted_and_one_with_changes_is_refused() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("readme"), "hi")?;
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        ] {
            let done = std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status()?;
            assert!(done.success(), "git {args:?}");
        }
        let store = Store::new(root.path().join("state"));
        let project = store.add(&repo)?;
        let clean =
            store.create_worktree(&project, "feature/clean", Some(&root.path().join("clean")))?;
        let changed = store.create_worktree(
            &project,
            "feature/changed",
            Some(&root.path().join("changed")),
        )?;
        std::fs::write(changed.path.join("untracked"), "work in progress")?;

        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let ask_to_delete = |harness: &mut egui_kittest::Harness<'_, Desktop>, card: &str| {
            let pos = harness.get_by_label(card).rect().center();
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
            harness.get_by_label("Delete").click();
            harness.run_steps(2);
            idle(harness);
        };

        // Work that is not committed is never deleted: the dialog only explains.
        ask_to_delete(&mut harness, "feature/changed");
        assert!(harness.query_by_label("Delete").is_none());
        // The dialog still grows with what a forced deletion would lose, so not by a click.
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(harness.state().prompt.is_none());
        assert!(changed.path.join("untracked").is_file());

        ask_to_delete(&mut harness, "feature/clean");
        harness.get_by_label("Delete").click();
        deleted(&mut harness);
        let app = harness.state();
        assert_eq!(app.error, None);
        assert!(!clean.path.exists());
        let left: Vec<_> = app
            .workspaces
            .iter()
            .filter_map(|w| w.branch.as_deref())
            .collect();
        assert_eq!(left, ["main", "feature/changed"]);
        Ok(())
    }

    /// Lets what Git was asked for end, which goes on beside the frames.
    fn idle(harness: &mut egui_kittest::Harness<'_, Desktop>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while harness.state().busy() {
            assert!(std::time::Instant::now() < deadline, "it never ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.step();
        }
        harness.run_steps(2);
    }

    /// Lets a deletion that was confirmed end.
    fn deleted(harness: &mut egui_kittest::Harness<'_, Desktop>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
        harness.run_steps(2);
        while harness.state().deletion.is_some() {
            assert!(std::time::Instant::now() < deadline, "it never ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.step();
        }
        harness.run_steps(4);
        idle(harness);
    }

    #[test]
    fn a_worktree_with_children_is_deleted_with_them_or_leaves_them_detached() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("readme"), "hi")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        let store = Store::new(root.path().join("state"));
        let project = store.add(&repo)?;
        let made = |branch: &str, parent: Option<&Path>| -> io::Result<ruca_workspace::Workspace> {
            let at = root.path().join(branch.replace('/', "-"));
            let workspace = store.create_worktree(&project, branch, Some(&at))?;
            if let Some(parent) = parent {
                store.set_parent(&project, &workspace.path, Some(parent))?;
            }
            Ok(workspace)
        };
        // Worktrees made once the window is up, by the same store.
        let made_after = |harness: &egui_kittest::Harness<'_, Desktop>,
                          branch: &str,
                          parent: Option<&Path>|
         -> io::Result<ruca_workspace::Workspace> {
            let store = &harness.state().store;
            let at = root.path().join(branch.replace('/', "-"));
            let workspace = store.create_worktree(&project, branch, Some(&at))?;
            if let Some(parent) = parent {
                store.set_parent(&project, &workspace.path, Some(parent))?;
            }
            Ok(workspace)
        };
        let kept_parent = made("keep/parent", None)?;
        let kept_child = made("keep/child", Some(&kept_parent.path))?;
        let gone_parent = made("gone/parent", None)?;
        let gone_child = made("gone/child", Some(&gone_parent.path))?;
        let mut harness = egui_kittest::Harness::builder()
            // Tall enough for every card the test makes.
            .with_size(egui::vec2(1280.0, 1800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        let press = |harness: &mut egui_kittest::Harness<'_, Desktop>, label: &str, button| {
            let pos = harness.get_by_label(label).rect().center();
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
        };
        let delete =
            |harness: &mut egui_kittest::Harness<'_, Desktop>, card: &str, choice: &str| {
                press(harness, card, egui::PointerButton::Secondary);
                harness.get_by_label("Delete").click();
                harness.run_steps(2);
                idle(harness);
                press(harness, choice, egui::PointerButton::Primary);
                deleted(harness);
            };
        delete(
            &mut harness,
            "keep/parent",
            "Detach and keep child workspaces",
        );
        assert!(!kept_parent.path.exists());
        assert!(kept_child.path.exists());
        let lineage = harness.state().store.lineage(&project)?;
        assert!(!lineage.contains_key(&kept_child.path));
        delete(&mut harness, "gone/parent", "Delete all");
        assert!(!gone_parent.path.exists());
        assert!(!gone_child.path.exists());
        // A worktree that changed after it was chosen is not deleted.
        let moved = made_after(&harness, "moved/parent", None)?;
        made_after(&harness, "moved/child", Some(&moved.path))?;
        harness.state_mut().next = Some(Navigation::Refresh);
        harness.run_steps(4);
        idle(&mut harness);
        press(&mut harness, "moved/parent", egui::PointerButton::Secondary);
        harness.get_by_label("Delete").click();
        harness.run_steps(2);
        idle(&mut harness);
        std::fs::write(moved.path.join("later"), "x")?;
        git(&moved.path, &["add", "later"])?;
        git(&moved.path, &["commit", "-q", "-m", "later"])?;
        press(
            &mut harness,
            "Detach and keep child workspaces",
            egui::PointerButton::Primary,
        );
        deleted(&mut harness);
        // The dialog is there again, with what is there now.
        let back = |harness: &mut egui_kittest::Harness<'_, Desktop>| {
            idle(harness);
            assert!(harness.state().prompt.is_some());
            harness.key_press(egui::Key::Escape);
            harness.run_steps(2);
        };
        back(&mut harness);
        assert!(moved.path.exists());
        // Its child was not detached for a deletion that did not happen.
        let lineage = harness.state().store.lineage(&project)?;
        assert!(lineage.values().any(|parent| *parent == moved.path));
        // Nor when, after the dialog opened, the parent got work or its children changed.
        let busy = made_after(&harness, "busy/parent", None)?;
        let busy_child = made_after(&harness, "busy/child", Some(&busy.path))?;
        harness.state_mut().next = Some(Navigation::Refresh);
        harness.run_steps(4);
        idle(&mut harness);
        press(&mut harness, "busy/parent", egui::PointerButton::Secondary);
        harness.get_by_label("Delete").click();
        harness.run_steps(2);
        idle(&mut harness);
        std::fs::write(busy.path.join("unsaved work"), "x")?;
        press(&mut harness, "Delete all", egui::PointerButton::Primary);
        deleted(&mut harness);
        assert!(busy.path.exists() && busy_child.path.exists());
        std::fs::remove_file(busy.path.join("unsaved work"))?;
        press(
            &mut harness,
            "busy/parent, delete failed",
            egui::PointerButton::Secondary,
        );
        harness.get_by_label("Delete").click();
        harness.run_steps(2);
        idle(&mut harness);
        harness
            .state()
            .store
            .set_parent(&project, &busy_child.path, None)?;
        press(&mut harness, "Delete all", egui::PointerButton::Primary);
        deleted(&mut harness);
        back(&mut harness);
        assert!(busy.path.exists() && busy_child.path.exists());
        // A parent on no branch is not offered the choices: the store would refuse it.
        let detached = made_after(&harness, "detached/parent", None)?;
        let detached_child = made_after(&harness, "detached/child", Some(&detached.path))?;
        git(&detached.path, &["checkout", "-q", "--detach"])?;
        harness.state_mut().next = Some(Navigation::Refresh);
        harness.run_steps(4);
        idle(&mut harness);
        press(
            &mut harness,
            detached.path.file_name().unwrap().to_str().unwrap(),
            egui::PointerButton::Secondary,
        );
        harness.get_by_label("Delete").click();
        harness.run_steps(2);
        idle(&mut harness);
        harness.get_by_label("It is on no branch.");
        assert!(harness.query_by_label("Delete all").is_none());
        // Close moves when the force delete has been read.
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(detached_child.path.exists());
        // Delete all touches nothing when a worktree below would lose work: here a pinned
        // child, whose own child stays too.
        let top = made_after(&harness, "deep/top", None)?;
        let middle = made_after(&harness, "deep/middle", Some(&top.path))?;
        let bottom = made_after(&harness, "deep/bottom", Some(&middle.path))?;
        let pin = ruca_workspace::workspace_meta::Patch {
            pinned: Some(true),
            ..Default::default()
        };
        harness
            .state()
            .store
            .workspace_metadata(&project, &middle, pin)?;
        harness.state_mut().next = Some(Navigation::Refresh);
        harness.run_steps(4);
        idle(&mut harness);
        delete(&mut harness, "deep/top", "Delete all");
        assert!(top.path.exists() && middle.path.exists() && bottom.path.exists());
        // A pinned parent is not offered either: its children would go before it refused.
        let pinned_parent = made_after(&harness, "pin/parent", None)?;
        let pinned_child = made_after(&harness, "pin/child", Some(&pinned_parent.path))?;
        let patch = ruca_workspace::workspace_meta::Patch {
            pinned: Some(true),
            ..Default::default()
        };
        harness
            .state()
            .store
            .workspace_metadata(&project, &pinned_parent, patch)?;
        harness.state_mut().next = Some(Navigation::Refresh);
        harness.run_steps(4);
        idle(&mut harness);
        press(
            &mut harness,
            "pin/parent, pinned",
            egui::PointerButton::Secondary,
        );
        harness.get_by_label("Delete").click();
        harness.run_steps(2);
        idle(&mut harness);
        harness.get_by_label("It is pinned.");
        assert!(harness.query_by_label("Delete all").is_none());
        assert!(pinned_child.path.exists());
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        // Nor when a worktree below is open with unsaved edits, which the store cannot see:
        // the one below it stays too.
        let edit_top = made_after(&harness, "edit/top", None)?;
        let edit_middle = made_after(&harness, "edit/middle", Some(&edit_top.path))?;
        let edit_bottom = made_after(&harness, "edit/bottom", Some(&edit_middle.path))?;
        harness.state_mut().next = Some(Navigation::Refresh);
        harness.run_steps(4);
        idle(&mut harness);
        harness.state_mut().next = Some(Navigation::Workspace(edit_middle.path.clone()));
        harness.run_steps(4);
        harness.state_mut().next = Some(Navigation::File("readme".into()));
        harness.run_steps(4);
        let explorer = harness.state_mut().explorer.as_mut().unwrap();
        let open = explorer.active;
        explorer.documents[open].text.push_str(" unsaved");
        harness.run_steps(2);
        press(&mut harness, "edit/top", egui::PointerButton::Secondary);
        harness.get_by_label("Delete").click();
        harness.run_steps(2);
        idle(&mut harness);
        press(&mut harness, "Delete all", egui::PointerButton::Primary);
        deleted(&mut harness);
        assert!(edit_top.path.exists() && edit_middle.path.exists() && edit_bottom.path.exists());
        Ok(())
    }

    #[test]
    fn every_project_lists_its_workspaces_and_any_of_them_opens() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("state"));
        for name in ["alpha", "beta"] {
            std::fs::create_dir(root.path().join(name))?;
            store.add(&root.path().join(name))?;
        }
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        let open = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.state().project.as_ref().map(|p| p.name.clone())
        };
        // The other project's worktrees are read off the UI thread.
        for _ in 0..50 {
            harness.run_steps(2);
            if harness.state().listings.len() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        harness.run_steps(2);
        assert_eq!(open(&harness).as_deref(), Some("alpha"));

        // Each project shows a row and its workspace card; the card is the lower of the two.
        let card = harness
            .get_all_by_label("beta")
            .map(|node| node.rect())
            .filter(|rect| rect.right() < 500.0)
            .max_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap()
            .center();
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(card));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: card,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(2);
        }
        harness.run_steps(2);
        assert_eq!(open(&harness).as_deref(), Some("beta"));

        // The palette finds a workspace of any project by part of its name.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.run_steps(3);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("alp".into()));
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
        assert_eq!(open(&harness).as_deref(), Some("alpha"));
        assert!(harness.state().palette.is_none());

        // Stepping walks the sidebar's order and wraps.
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::ArrowDown,
        );
        harness.run_steps(4);
        assert_eq!(open(&harness).as_deref(), Some("beta"));

        // History goes back through the workspaces as they were opened, and forward again.
        let alt = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
        for (key, expected) in [
            (egui::Key::ArrowLeft, "alpha"),
            (egui::Key::ArrowLeft, "beta"),
            (egui::Key::ArrowRight, "alpha"),
            (egui::Key::ArrowRight, "beta"),
            (egui::Key::ArrowRight, "beta"),
        ] {
            harness.key_press_modifiers(alt, key);
            harness.run_steps(4);
            assert_eq!(open(&harness).as_deref(), Some(expected));
        }
        Ok(())
    }

    #[test]
    fn the_sidebar_edits_a_workspace_and_removes_a_project() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let card = |harness: &egui_kittest::Harness<'_, Desktop>| {
            // The project row and its workspace card carry the same name; the card is lower.
            harness
                .get_all_by_label("project")
                .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
                .unwrap()
                .rect()
                .center()
        };
        let secondary = |harness: &mut egui_kittest::Harness<'_, Desktop>, pos: egui::Pos2| {
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
        };

        let pos = card(&harness);
        secondary(&mut harness, pos);
        harness.get_by_label("Edit Details…").click();
        harness.run_steps(2);
        // The field takes the keyboard a frame after it is clicked.
        let name = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness
                .get_by_role_and_label(egui::accesskit::Role::TextInput, "Display Name")
                .rect()
                .center()
        };
        let pos = name(&harness);
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pos));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(2);
        }
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("Scratch".into()));
        harness.run_steps(2);
        harness.get_by_label("Save").click();
        // The dialog waits until its changes are written off the UI thread.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while harness.state().prompt.is_some() {
            assert!(std::time::Instant::now() < until, "the save never ended");
            harness.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let app = harness.state();
        let named: Vec<_> = app
            .metadata
            .values()
            .filter_map(|m| m.name.as_deref())
            .collect();
        assert_eq!(named, ["Scratch"]);

        // Removing the project only forgets it: the folder and its file stay.
        // The explorer names the folder too; the project row is the one in the left sidebar.
        let row = harness
            .get_all_by_label("project")
            .map(|node| node.rect())
            .find(|rect| rect.right() < 500.0)
            .unwrap()
            .center();
        secondary(&mut harness, row);
        harness.get_by_label("Remove Project").click();
        harness.run_steps(2);
        harness.get_by_label("Remove").click();
        harness.run_steps(3);
        assert!(harness.state().projects.is_empty());
        assert!(root.path().join("project/notes").is_file());
        Ok(())
    }

    #[test]
    fn a_repository_is_cloned_created_and_given_a_name_and_a_base() -> io::Result<()> {
        // Creating a repository commits as whoever Git takes the user for, and a test cannot
        // name one for its own process: the flow runs in a child that is given a name.
        if std::env::var_os("GIT_COMMITTER_NAME").is_none() {
            let name = "tests::a_repository_is_cloned_created_and_given_a_name_and_a_base";
            let child = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", name])
                .envs([
                    ("GIT_AUTHOR_NAME", "t"),
                    ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
                    ("GIT_COMMITTER_NAME", "t"),
                    ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
                ])
                .status()?;
            assert!(child.success());
            return Ok(());
        }
        assert_eq!(clone_name("https://host/owner/name.git"), Some("name"));
        assert_eq!(clone_name("git@host:owner/name"), Some("name"));
        assert_eq!(clone_name("git@host:name.git/"), Some("name"));
        assert_eq!(clone_name(r"C:\dev\app.git\"), Some("app"));
        assert_eq!(clone_name(r"\\server\share\app"), Some("app"));
        assert_eq!(clone_name(" "), None);
        assert_eq!(clone_name("https://host/.."), None);

        let root = tempfile::tempdir()?;
        let base = ruca_workspace::canonical_path(root.path())?;
        let source = base.join("source");
        std::fs::create_dir(&source)?;
        std::fs::write(source.join("readme"), "hi")?;
        git(&source, &["init", "-q", "-b", "main"])?;
        git(&source, &["add", "."])?;
        git(&source, &["commit", "-qm", "first"])?;
        let mut harness = window(&base)?;
        let parent = base.join("clones");
        std::fs::create_dir(&parent)?;
        let finished = |harness: &mut egui_kittest::Harness<'_, Desktop>, count: usize| {
            for _ in 0..400 {
                harness.run_steps(2);
                if harness.state().projects.len() == count {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("{:?}", harness.state().error);
        };

        // A URL makes the directory the place the clone goes under.
        harness.state_mut().form = Some(Form::Project {
            step: AddStep::Clone,
            path: parent.display().to_string(),
            url: source.display().to_string(),
            name: String::new(),
        });
        harness.run_steps(2);
        harness.get_by_label("Clone").click();
        finished(&mut harness, 2);
        let clone = parent.join("source");
        assert_eq!(std::fs::read_to_string(clone.join("readme"))?, "hi");
        let app = harness.state();
        assert_eq!(app.project.as_ref().map(|p| p.path.clone()), Some(clone));
        assert_eq!(app.error, None);

        // A new project becomes an empty repository in the parent folder.
        harness.state_mut().form = Some(Form::Project {
            step: AddStep::Create,
            path: parent.display().to_string(),
            url: String::new(),
            name: "fresh".into(),
        });
        harness.run_steps(2);
        harness.get_by_label("Create project").click();
        finished(&mut harness, 3);
        assert!(parent.join("fresh/.git").exists());

        // Without a parent folder it goes where a clone would, not where the app was started.
        let usual = base.join("usual");
        harness
            .state()
            .store
            .set_default_create_parent(Some(usual.clone()))?;
        let app = harness.state_mut();
        app.start_provision(
            &egui::Context::default(),
            String::new(),
            "placed".into(),
            String::new(),
        );
        // A second one waits for the first, which would otherwise never be opened.
        app.open_project_form();
        app.start_provision(
            &egui::Context::default(),
            parent.display().to_string(),
            "second".into(),
            String::new(),
        );
        assert!(app.form.is_some() && app.error.take().is_some());
        app.form = None;
        finished(&mut harness, 4);
        assert!(usual.join("placed/.git").exists() && !parent.join("second").exists());

        // The cloned project takes another name and a base branch; a branch it lacks is refused.
        let project = harness.state().projects[1].clone();
        assert_eq!(project.name, "source");
        for (base, accepted) in [("no-such-branch", false), ("main", true)] {
            harness.state_mut().page = Page::Settings;
            harness.state_mut().settings_project = Some(sidebar::ProjectPage {
                icon: Default::default(),
                setup: Default::default(),
                own: Default::default(),
                mcp: Default::default(),
                project: project.clone(),
                bare: Some(false),
                name: "Renamed".into(),
                base: base.into(),
                base_picker: Default::default(),
                formatter: Default::default(),
                presets: vec![],
                shared: vec![],
                adding: String::new(),
                check: Default::default(),
                location: String::new(),
                fork: Default::default(),
                saved: None,
                #[cfg(unix)]
                agents_ask_trust: false,
            });
            harness.run_steps(2);
            harness.get_by_label("Save").click();
            project_saved(&mut harness);
            assert_eq!(harness.state().error.is_none(), accepted, "{base}");
        }
        // Orca's shared paths are kept as each is added, and a path out of the checkout refused.
        harness
            .state_mut()
            .settings_project
            .as_mut()
            .unwrap()
            .adding = ".env".into();
        harness.run_steps(1);
        harness.get_by_label("Add").scroll_to_me();
        harness.run_steps(12);
        harness.get_by_label("Add").click();
        harness.run_steps(2);
        assert_eq!(
            harness
                .state()
                .store
                .repo_settings(&project.path)?
                .symlink_paths,
            [".env"]
        );
        harness.get_by_label("Remove .env");
        // The key that ends a syllable adds none.
        harness.get_by_label("Shared path").focus();
        harness.run_steps(2);
        end_syllable(&mut harness);
        let page = harness.state_mut().settings_project.as_mut().unwrap();
        assert_eq!((page.adding.as_str(), page.shared.len()), ("한", 1));
        page.adding = "../out".into();
        harness.run_steps(1);
        harness.get_by_label("Add").scroll_to_me();
        harness.run_steps(12);
        harness.get_by_label("Add").click();
        harness.run_steps(2);
        assert!(harness.state_mut().error.take().is_some());
        let app = harness.state();
        assert!(app.projects.iter().any(|p| p.name == "Renamed"));
        let settings = app.store.repo_settings(&project.path)?;
        assert_eq!(settings.base_ref.as_deref(), Some("main"));
        Ok(())
    }

    #[test]
    fn the_status_bar_names_who_changed_the_line_under_the_cursor() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("readme"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        std::fs::write(repo.join("readme"), "one\ntwo\n")?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        let shown = |harness: &mut egui_kittest::Harness<'_, Desktop>, line: usize| {
            harness.state_mut().reveal_line = Some(("readme".into(), line));
            for _ in 0..200 {
                harness.run_steps(2);
                // The bar is drawn before the editor: the line shows a frame after the cursor.
                if harness.query_by_label(&format!("Ln {line}")).is_some()
                    && let Some(answer) = harness.state().blame.answer.clone()
                {
                    let said = answer.line(blame::now());
                    harness.get_by_label(&said);
                    return said;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("no blame for line {line}");
        };

        harness.state_mut().next = Some(Navigation::File("readme".into()));
        harness.run_steps(3);
        assert_eq!(shown(&mut harness, 1), "t, just now");
        assert_eq!(shown(&mut harness, 2), "Uncommitted changes");
        Ok(())
    }

    #[test]
    fn a_picture_opens_in_a_tab_of_its_own() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let folder = root.path().join("project");
        image::RgbaImage::from_pixel(4, 3, image::Rgba([200, 30, 30, 255]))
            .save(folder.join("dot.PNG"))
            .map_err(io::Error::other)?;
        std::fs::write(folder.join("broken.jpg"), "not a picture")?;
        harness.state_mut().next = Some(Navigation::File("dot.PNG".into()));
        harness.run_steps(4);
        let app = harness.state();
        assert!(matches!(app.front_tab(), Some(Tab::Image(path)) if path.ends_with("dot.PNG")));
        // It is no document: nothing to save, and the editor holds only text.
        assert!(app.explorer.as_ref().unwrap().documents.is_empty());
        assert!(app.pictures.values().all(|view| view.error.is_none()));
        assert_eq!(app.pictures.len(), 1);
        assert_eq!(app.error, None);

        // The same picture is one tab, and the strip remembers it like a file.
        harness.state_mut().next = Some(Navigation::File("dot.PNG".into()));
        harness.run_steps(3);
        let saved = harness.state().snapshot(&harness.ctx);
        let strip = &saved.workspaces[ruca_workspace::canonical_path(&folder)?.to_str().unwrap()];
        let pictures = |tab: &&state::SavedTab| matches!(tab, state::SavedTab::Image(_));
        assert_eq!(strip.tabs.iter().filter(pictures).count(), 1);

        // A file that only carries the name still gets its tab, which says what is wrong.
        harness.state_mut().next = Some(Navigation::File("broken.jpg".into()));
        harness.run_steps(4);
        assert!(matches!(harness.state().front_tab(), Some(Tab::Image(_))));
        Ok(())
    }

    #[test]
    fn the_explorer_creates_and_renames_a_file_and_its_tab_follows() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let folder = root.path().join("project");
        let front = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.state().front_tab().and_then(|tab| match tab {
                Tab::File(path) => Some(path.clone()),
                _ => None,
            })
        };

        // Orca's background menu, on the empty area under the tree.
        let background = |harness: &mut egui_kittest::Harness<'_, Desktop>, item: &str| {
            harness
                .get_by_label("Explorer background")
                .click_secondary();
            harness.run_steps(2);
            // The menu's item: the landing has one of its own.
            let opened = harness.get_by_label("Explorer background").rect();
            let at = harness
                .get_all_by_label(item)
                .map(|node| node.rect().center())
                .find(|at| at.x >= opened.left())
                .unwrap_or_else(|| panic!("no menu with {item}"));
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(at));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(1);
            }
            harness.run_steps(2);
            assert!(harness.state().prompt.is_some(), "{item} asked for no name");
        };
        // The dialog's field has the keyboard, and Enter confirms.
        background(&mut harness, "New File");
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("todo.md".into()));
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert!(folder.join("todo.md").is_file());
        assert_eq!(front(&harness), Some("todo.md".into()));
        tree_read(&mut harness);

        // The tab carries the name too; the tree's row is the one in the right sidebar.
        harness
            .get_all_by_label("todo.md")
            .find(|node| node.rect().left() > 900.0)
            .unwrap()
            .click_secondary();
        harness.run_steps(2);
        // Orca's Rename edits the name in the row; Enter keeps it.
        harness.get_by_label_contains("Rename").click();
        harness.run_steps(2);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.run_steps(1);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("plan.md".into()));
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert!(folder.join("plan.md").is_file());
        assert!(!folder.join("todo.md").exists());
        assert_eq!(front(&harness), Some("plan.md".into()));

        // A name that is taken is refused and the dialog stays with what was typed.
        background(&mut harness, "New Folder");
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("notes".into()));
        harness.run_steps(2);
        harness.get_by_label("Create").click();
        harness.run_steps(3);
        assert!(folder.join("notes").is_file());
        assert!(harness.state().prompt.is_some());
        assert!(harness.state().error.is_some());
        Ok(())
    }

    #[test]
    fn the_editor_finds_replaces_and_jumps_to_a_line() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        std::fs::write(root.path().join("project/notes"), "one\ntwo one\nONE\n")?;
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        let text = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.state().explorer.as_ref().unwrap().documents[0]
                .text
                .clone()
        };
        // The find and replace fields sit in the workbench, in that order.
        let field = |harness: &egui_kittest::Harness<'_, Desktop>, index: usize| {
            let mut fields: Vec<_> = harness
                .get_all_by_role(egui::accesskit::Role::TextInput)
                .map(|node| node.rect())
                .filter(|rect| rect.left() > 200.0 && rect.right() < 950.0)
                .collect();
            fields.sort_by(|a, b| a.left().total_cmp(&b.left()));
            fields[index].center()
        };
        let click = |harness: &mut egui_kittest::Harness<'_, Desktop>, pos: egui::Pos2| {
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
        };
        let type_text = |harness: &mut egui_kittest::Harness<'_, Desktop>, text: &str| {
            harness
                .input_mut()
                .events
                .push(egui::Event::Text(text.into()));
            harness.run_steps(2);
        };

        // The bar opens with the keyboard in it. Case is ignored.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        harness.run_steps(2);
        type_text(&mut harness, "one");
        assert!(harness.query_by_label("3 found").is_some());
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);
        assert!(harness.query_by_label("1 of 3").is_some());

        let replace = field(&harness, 1);
        click(&mut harness, replace);
        type_text(&mut harness, "1");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Replace")
            .click();
        harness.run_steps(2);
        assert_eq!(text(&harness), "1\ntwo one\nONE\n");
        assert!(harness.query_by_label("1 of 2").is_some());
        harness.get_by_label("Replace all").click();
        harness.run_steps(2);
        assert_eq!(text(&harness), "1\ntwo 1\n1\n");

        // `:3` puts the cursor at the start of the third line.
        let find = field(&harness, 0);
        click(&mut harness, find);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.run_steps(1);
        type_text(&mut harness, ":3");
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert_eq!(harness.state().find.as_ref().unwrap().cursor, 8..8);

        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(harness.state().find.is_none());
        Ok(())
    }

    #[test]
    fn a_file_is_found_by_name_and_by_content() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let folder = root.path().join("project");
        std::fs::create_dir(folder.join("deep"))?;
        std::fs::write(folder.join("deep/log.txt"), "one\ntwo\nneedle here\n")?;
        let type_text = |harness: &mut egui_kittest::Harness<'_, Desktop>, text: &str| {
            harness
                .input_mut()
                .events
                .push(egui::Event::Text(text.into()));
            harness.run_steps(2);
        };

        // Go to File lists the workspace off the UI thread and takes letters in order.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
        harness.run_steps(2);
        type_text(&mut harness, "dlog");
        wait_for(&mut harness, "log.txt");
        // The palette stays quiet once its listing has arrived.
        harness.run_steps(3);
        assert_eq!(harness.state().error, None);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert!(harness.state().quick_open.is_none());
        assert!(
            matches!(harness.state().front_tab(), Some(Tab::File(path)) if path == Path::new("deep/log.txt"))
        );
        // The tree opens the folder of the file that came to the front: its row is listed
        // beside its tab.
        tree_read(&mut harness);
        assert_eq!(harness.query_all_by_label("log.txt").count(), 2);

        // No name holds the text, so once the names are in, Enter asks for the text, and a
        // line found opens its file with the match selected: the cursor is behind it.
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::F,
        );
        harness.run_steps(2);
        type_text(&mut harness, "NEEDLE");
        wait_for(&mut harness, "No files");
        harness.key_press(egui::Key::Enter);
        wait_for(&mut harness, "Line 3: needle here");
        harness.get_by_label("Line 3: needle here").click();
        harness.run_steps(4);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        harness.run_steps(3);
        assert_eq!(harness.state().find.as_ref().unwrap().cursor, 8..14);
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn one_field_lists_names_as_typed_and_finds_text_once_asked() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let folder = root.path().join("project");
        std::fs::create_dir(folder.join("deep"))?;
        std::fs::write(folder.join("needle.md"), "nothing to see\n")?;
        std::fs::write(folder.join("deep/log.txt"), "one\ntwo\nneedle here\n")?;
        let type_text = |harness: &mut egui_kittest::Harness<'_, Desktop>, text: &str| {
            harness
                .input_mut()
                .events
                .push(egui::Event::Text(text.into()));
            harness.run_steps(2);
        };
        let ask = |harness: &mut egui_kittest::Harness<'_, Desktop>| {
            harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
        };

        // Find gives the Explorer's one field the keyboard; what is typed lists names alone.
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::F,
        );
        harness.run_steps(2);
        type_text(&mut harness, "needle");
        wait_for(&mut harness, "needle.md");
        harness.get_by_label("Search text for \"needle\"");
        assert!(harness.query_by_label("Line 3: needle here").is_none());
        assert!(harness.query_by_label("notes").is_none());

        // Command-Enter asks for the text: the names stay, the lines found follow.
        ask(&mut harness);
        wait_for(&mut harness, "Line 3: needle here");
        harness.get_by_label("needle.md");
        harness.get_by_label("log.txt, deep, 1 match, expanded");

        // Clearing the field gives the tree back.
        harness.get_by_label("Clear search").click();
        wait_for(&mut harness, "notes");
        assert!(harness.query_by_label("Line 3: needle here").is_none());

        // Text over the limit is not searched for, and says so; Escape clears it.
        type_text(&mut harness, &"x".repeat(9000));
        ask(&mut harness);
        wait_for(&mut harness, "Search text is too long");
        harness.key_press(egui::Key::Escape);
        wait_for(&mut harness, "notes");
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn the_window_follows_changes_made_on_disk() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        harness.state_mut().follows_disk = true;
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        tree_read(&mut harness);
        let folder = root.path().join("project");
        // An agent in a terminal edits the open file and adds another.
        std::fs::write(folder.join("notes"), "changed elsewhere")?;
        std::fs::write(folder.join("added"), "")?;
        wait_for(&mut harness, "added");
        let explorer = harness.state().explorer.as_ref().unwrap();
        assert_eq!(explorer.documents[0].text, "changed elsewhere");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_ports_panel_lists_what_listens_from_inside_the_workspace() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        // A free port, taken again by a process that runs inside the workspace.
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let listener = std::process::Command::new("nc")
            .args(["-l", "127.0.0.1", &port.to_string()])
            .current_dir(root.path().join("project"))
            .spawn();
        // Without netcat there is nothing to list.
        let Ok(mut listener) = listener else {
            return Ok(());
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        harness.state_mut().activity = right_sidebar::Activity::Ports;
        let label = format!("Port {port}");
        // The list is read off the UI thread, and again every few seconds.
        let found = (0..400).any(|_| {
            harness.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(20));
            harness.query_by_label(&label).is_some()
        });
        let _ = listener.kill();
        let _ = listener.wait();
        assert!(found, "the panel never listed {label}");
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn a_markdown_file_switches_between_source_and_preview() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        std::fs::write(
            root.path().join("project/guide.md"),
            "# Getting started\n\nRun `make`.\n",
        )?;
        harness.state_mut().next = Some(Navigation::File("guide.md".into()));
        harness.run_steps(3);
        assert!(harness.query_by_label("Getting started").is_none());
        harness.get_by_label("Preview").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Getting started").is_some());
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::V,
        );
        harness.run_steps(3);
        assert!(harness.query_by_label("Getting started").is_none());

        // Only Markdown has a preview.
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        assert!(harness.query_by_label("Preview").is_none());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_web_page_is_offered_to_the_default_browser() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().join("page.html");
        std::fs::write(&file, "<p>hi</p>")?;
        let mut harness = window(root.path())?;
        let ctx = harness.ctx.clone();
        let offered = |harness: &egui_kittest::Harness<'_, Desktop>| {
            // The sidebar has the same button, for a web page only.
            let mut items = harness.get_all_by_label("Open Page In Default Browser");
            items.all(|item| !egui_kittest::kittest::NodeT::accesskit_node(&item).is_disabled())
        };

        harness
            .state_mut()
            .browser
            .open("http://localhost:3000/a", &ctx)?;
        harness.run_steps(3);
        harness.get_by_label("Browser menu").click();
        harness.run_steps(3);
        assert!(offered(&harness));

        // A local page's address is this window's own: another browser can do nothing with
        // it. The menu stays open over the change.
        harness
            .state_mut()
            .browser
            .open_file(root.path(), &file, &ctx)?;
        harness.run_steps(3);
        assert!(!offered(&harness));
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_address_waits_in_the_browser_tab_and_its_page_steps_aside_for_a_menu() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let waiting = |harness: &egui_kittest::Harness<'_, Desktop>| {
            let wanted = harness.state().browser.page.wanted.as_ref();
            wanted.map(|url| url.to_string())
        };

        // A link from elsewhere brings the tab to the front with its address in the field.
        // No page is made here: the test has no window to put one in.
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        assert!(app.browser.open("file:///etc/passwd", &ctx).is_err());
        app.browser.open("http://localhost:3000/a", &ctx)?;
        harness.run_steps(3);
        assert!(matches!(harness.state().front_tab(), Some(Tab::Browser)));
        assert_eq!(
            waiting(&harness).as_deref(),
            Some("http://localhost:3000/a")
        );

        // An address typed without a scheme is an HTTP one.
        let field = |harness: &egui_kittest::Harness<'_, Desktop>| {
            let mut fields = harness.get_all_by_role(egui::accesskit::Role::TextInput);
            let field = fields.find(|f| f.value().is_some_and(|v| v.contains("localhost")));
            field.expect("the address field").rect().center()
        };
        let at = field(&harness);
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(2);
        }
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("127.0.0.1:8080/b".into()));
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert_eq!(
            waiting(&harness).as_deref(),
            Some("http://127.0.0.1:8080/b")
        );

        // The page is a native view over the tab's space: a menu that drops onto that space
        // has to hide it, and the space is free again once the menu closes.
        let place = harness
            .state()
            .browser
            .page
            .place
            .expect("the page's space");
        assert!(place.width() > 300.0 && place.height() > 300.0);
        assert!(!browser::covered(&harness.ctx, place));
        harness.get_by_label("New tab").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Session history…").is_some());
        assert!(browser::covered(&harness.ctx, place));
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert!(harness.query_by_label("Session history…").is_none());
        assert!(!browser::covered(&harness.ctx, place));
        Ok(())
    }

    #[test]
    fn a_file_opens_in_a_tab_in_front_and_closes_onto_its_neighbor() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        // The saved workspace opens on Chat, with no launcher tab added.
        assert!(matches!(harness.state().front_tab(), Some(Tab::Chat)));
        assert!(harness.query_by_label("New session").is_none());

        // Dragging a tab onto another moves it there and leaves the front tab in front.
        let (from, to) = (
            harness.get_by_label("Chat").rect().center(),
            harness.get_by_label("Browser").rect().center(),
        );
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for event in [
            egui::Event::PointerMoved(from),
            button(from, true),
            egui::Event::PointerMoved(to),
            button(to, false),
        ] {
            harness.input_mut().events.push(event);
            harness.run_steps(2);
        }
        let app = harness.state();
        let tabs = &app.benches[app.workspace.as_ref().unwrap()];
        assert!(matches!(tabs.list[..], [Tab::Browser, Tab::Chat]));
        assert!(matches!(app.front_tab(), Some(Tab::Chat)));

        harness.get_by_label("notes").click();
        harness.run_steps(3);
        let app = harness.state();
        assert!(matches!(app.front_tab(), Some(Tab::File(_))));
        assert_eq!(app.explorer.as_ref().unwrap().documents.len(), 1);

        harness.get_by_label("Close notes").click();
        harness.run_steps(3);
        let app = harness.state();
        assert!(app.explorer.as_ref().unwrap().documents.is_empty());
        // A closed tab returns to the tab used before it, and comes back on request.
        assert!(matches!(app.front_tab(), Some(Tab::Chat)));
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::T,
        );
        harness.run_steps(3);
        assert!(matches!(harness.state().front_tab(), Some(Tab::File(_))));
        harness.get_by_label("Close notes").click();
        harness.run_steps(3);

        // The plus menu opens a workspace tool; the tab menu closes everything else.
        harness.get_by_label("Close Chat").click();
        harness.run_steps(2);
        harness.get_by_label("New tab").click();
        harness.run_steps(2);
        harness.get_by_label("Chat").click();
        harness.run_steps(2);
        assert!(matches!(harness.state().front_tab(), Some(Tab::Draft(_))));
        // A chat tab's menu can change its title and move it one place, as a drag does.
        let place = |app: &Desktop| {
            let tabs = &app.benches[app.workspace.as_ref().unwrap()];
            let chat = tabs
                .list
                .iter()
                .position(|tab| matches!(tab, Tab::Draft(_)));
            (chat.unwrap(), tabs.list.len())
        };
        let (at, count) = place(harness.state());
        assert!(at == count - 1 && at > 0, "{at} of {count}");
        let app = harness.state();
        let title = app.benches[app.workspace.as_ref().unwrap()].title(at);
        harness.get_by_label(&title).click_secondary();
        harness.run_steps(2);
        assert!(harness.query_by_label_contains("Change Title").is_some());
        assert!(harness.query_by_label("Move Right").is_some());
        harness.get_by_label("Move Left").click();
        harness.run_steps(2);
        assert_eq!(place(harness.state()).0, at - 1);
        assert!(matches!(harness.state().front_tab(), Some(Tab::Draft(_))));
        harness.get_by_label(&title).click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Close Others").click();
        harness.run_steps(2);
        let app = harness.state();
        let tabs = &app.benches[app.workspace.as_ref().unwrap()];
        assert!(matches!(tabs.list[..], [Tab::Draft(_)]));

        // A second window on the same profile opens with the strip the first one left.
        harness.get_by_label("notes").click();
        harness.run_steps(3);
        harness.get_by_label("Toggle right sidebar").click();
        harness.run_steps(2);
        let ctx = harness.ctx.clone();
        harness.state_mut().save_state(&ctx);
        let reopened = Desktop::new(Store::new(root.path().join("state")))?;
        assert!(!reopened.right_sidebar_open);
        assert!(
            matches!(reopened.front_tab(), Some(Tab::File(path)) if path.as_os_str() == "notes")
        );
        assert_eq!(reopened.explorer.as_ref().unwrap().documents.len(), 1);
        Ok(())
    }

    #[test]
    fn an_unreadable_saved_state_is_kept_and_said_so() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        std::fs::create_dir_all(&state)?;
        std::fs::write(state.join("desktop.json"), "{ not json")?;
        let mut harness = window(root.path())?;
        harness.get_by_label("Session restore failed");
        harness.get_by_label("Restart now");
        // Nothing is written over it, however the window changes.
        harness.get_by_label("Toggle right sidebar").click();
        harness.run_steps(2);
        let ctx = harness.ctx.clone();
        harness.state_mut().save_state(&ctx);
        assert_eq!(
            std::fs::read_to_string(state.join("desktop.json"))?,
            "{ not json"
        );
        Ok(())
    }

    #[test]
    fn the_page_left_open_comes_back_but_a_workspace_page_needs_a_workspace() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        let mut harness = window(root.path())?;
        let ctx = harness.ctx.clone();
        harness.state_mut().page = Page::Automations;
        harness.state_mut().save_state(&ctx);
        // The next window opens on it, and its first frames leave it there.
        let mut reopened = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(
                |ctx, app: &mut Desktop| app.show(ctx),
                Desktop::new(Store::new(state.clone()))?,
            );
        configure_style(&reopened.ctx);
        reopened.state_mut().saved_at -= std::time::Duration::from_secs(1);
        reopened.run_steps(3);
        assert_eq!(reopened.state().page, Page::Automations);
        reopened.get_by_label("Close · Esc");
        // With its project gone there is no workspace for Automations to be about: the window
        // opens on the workspaces. Settings needs none and comes back.
        Store::new(state.clone()).remove(&root.path().join("project"))?;
        let mut empty = Desktop::new(Store::new(state.clone()))?;
        assert!(empty.workspace.is_none());
        assert_eq!(empty.page, Page::Workbench);
        // The reopened window saved a newer activity timestamp. Only the
        // window that loaded that revision should save the next page.
        empty.page = Page::Settings;
        empty.save_state(&ctx);
        assert_eq!(Desktop::new(Store::new(state))?.page, Page::Settings);
        Ok(())
    }

    #[test]
    fn the_window_is_saved_and_goes_full_screen_again_once_shown() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        let mut harness = window(root.path())?;
        let root_viewport = egui::ViewportId::ROOT;
        let viewport = harness.input_mut().viewports.get_mut(&root_viewport);
        let viewport = viewport.unwrap();
        let rect = egui::Rect::from_min_size(egui::pos2(80.0, 60.0), egui::vec2(1000.0, 700.0));
        (viewport.inner_rect, viewport.outer_rect) = (Some(rect), Some(rect));
        viewport.monitor_size = Some(egui::vec2(1512.0, 982.0));
        harness.run_steps(1);
        let ctx = harness.ctx.clone();
        harness.state_mut().save_state(&ctx);
        let saved = state::Saved::load(&state).0.window;
        assert_eq!(saved.position, Some([80.0, 60.0]));
        assert_eq!(saved.size, Some([1000.0, 700.0]));
        assert_eq!(saved.display, Some([1512.0, 982.0]));
        // Full screen, it keeps the size it returns to; the next window asks for full screen on
        // its first frame only.
        let viewport = harness.input_mut().viewports.get_mut(&root_viewport);
        viewport.unwrap().fullscreen = Some(true);
        harness.run_steps(1);
        harness.state_mut().save_state(&ctx);
        let saved = state::Saved::load(&state).0.window;
        assert!(saved.fullscreen && saved.size == Some([1000.0, 700.0]));
        let mut app = Desktop::new(Store::new(state))?;
        let ctx = egui::Context::default();
        configure_style(&ctx);
        let mut asks_full_screen = || {
            let output = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
            let commands = &output.viewport_output[&root_viewport].commands;
            commands.contains(&egui::ViewportCommand::Fullscreen(true))
        };
        assert!(asks_full_screen());
        assert!(!asks_full_screen());
        Ok(())
    }

    #[test]
    fn a_workspace_reopens_with_its_running_sessions_in_start_order() {
        let session = |cwd: &str, state, created_ms| ruca_sessions::Info {
            id: ruca_sessions::Uuid::new_v4(),
            cwd: cwd.into(),
            title: "sh".into(),
            state,
            exit_code: None,
            created_ms,
            error: None,
        };
        use ruca_sessions::State::{Exited, Running};
        let list = vec![
            session("/w", Running, 30),
            session("/other", Running, 10),
            session("/w", Exited, 5),
            session("/w", Running, 20),
        ];
        let expected = vec![list[3].id, list[0].id];
        let owners = terminal_owners::Owners::default();
        let here = Path::new("/w");
        let here_only = list
            .into_iter()
            .filter(|info| owners.includes(info, None, here, here))
            .collect();
        assert_eq!(running_sessions(here_only), expected);
    }

    #[test]
    fn navigation_waits_for_edits_and_clears_stale_file_after_switch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("project");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("notes"), "local-only")?;
        let store = Store::new(root.path().join("state"));
        store.add(&folder)?;
        let mut app = Desktop::new(store)?;
        app.explorer.as_mut().unwrap().preview("notes".into())?;
        let ctx = egui::Context::default();
        configure_style(&ctx);
        let output = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
        assert!(
            !ctx.tessellate(output.shapes, output.pixels_per_point)
                .is_empty()
        );

        if system_cjk_font().is_some() {
            ctx.fonts(|fonts| {
                assert!(fonts.has_glyphs(&egui::FontId::proportional(14.0), "한글경로"));
                assert!(fonts.has_glyphs(&egui::FontId::monospace(14.0), "한글경로"));
            });
        }
        app.explorer
            .as_mut()
            .unwrap()
            .documents
            .get_mut(0)
            .unwrap()
            .text
            .push('!');
        app.next = Some(Navigation::Workspace(root.path().join("missing")));
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
        assert!(app.has_edits());
        assert!(app.next.is_some());
        assert_eq!(std::fs::read_to_string(folder.join("notes"))?, "local-only");
        assert!(app.save_file(&ctx));
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
        assert_eq!(
            std::fs::read_to_string(folder.join("notes"))?,
            "local-only!"
        );
        assert!(app.explorer.is_none());
        assert!(app.error.is_some());
        Ok(())
    }

    /// A window on two folders, "alpha" in front and "beta", each with a file "notes".
    pub(super) fn pair(root: &Path) -> io::Result<egui_kittest::Harness<'static, Desktop>> {
        let store = Store::new(root.join("state"));
        for name in ["alpha", "beta"] {
            std::fs::create_dir(root.join(name))?;
            std::fs::write(root.join(name).join("notes"), format!("needle in {name}\n"))?;
            store.add(&root.join(name))?;
        }
        save_tool_tabs(&store)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        Ok(harness)
    }

    /// Opens the workspace of the project at `index`, the way a card of the sidebar does.
    pub(super) fn visit(harness: &mut egui_kittest::Harness<'_, Desktop>, index: usize) {
        let project = harness.state().projects[index].clone();
        harness.state_mut().next = Some(Navigation::Open(project.clone(), project.path));
        harness.run_steps(3);
    }

    #[test]
    fn the_plus_menu_row_hides_items_and_resets_from_customize() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        harness.get_by_label("New tab").click();
        harness.run_steps(2);
        // The rail has a Customize of its own; the menu's is drawn after it.
        harness
            .get_all_by_label("Customize")
            .last()
            .unwrap()
            .click();
        harness.run_steps(2);
        harness.get_all_by_label("Hide").next().unwrap().click();
        harness.run_steps(2);
        assert_eq!(harness.state().settings.plus_hidden, ["terminal"]);
        harness.get_by_label("Show").click();
        harness.run_steps(2);
        assert!(harness.state().settings.plus_hidden.is_empty());
        harness.get_all_by_label("Down").next().unwrap().click();
        harness.run_steps(2);
        assert_eq!(
            harness.state().settings.plus_order[..2],
            ["browser", "terminal"]
        );
        harness.get_by_label("Reset Order").click();
        harness.run_steps(2);
        assert!(harness.state().settings.plus_order.is_empty());
        Ok(())
    }

    #[test]
    fn the_plus_menu_search_opens_a_file_it_finds() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        harness.get_by_label("New tab").click();
        harness.run_steps(2);
        // No agent's name holds this word, so Enter cannot start a session.
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("notes".into()));
        harness.run_steps(2);
        // The explorer names the file too: wait for the menu's own listing.
        for _ in 0..100 {
            harness.run_steps(1);
            let listed = harness.state().plus_files.as_ref();
            if listed.is_some_and(|f| !f.files.is_empty()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        crate::job::calm::settle(&mut harness);
        tree_read(&mut harness);
        harness.get_by_label("notes");
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
        assert!(matches!(
            harness.state().front_tab(),
            Some(Tab::File(path)) if path.as_os_str() == "notes"
        ));
        assert!(harness.state().plus_query.is_empty());
        Ok(())
    }

    #[test]
    fn new_markdown_opens_immediately_and_cleans_up_the_untouched_file() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        harness.get_by_label("New tab").click();
        harness.run_steps(2);
        harness.get_by_label("New Markdown").click();
        harness.run_steps(4);
        let workspace = harness.state().workspace.clone().unwrap();
        assert!(workspace.join("untitled.md").is_file());
        assert!(matches!(
            harness.state().front_tab(),
            Some(Tab::File(path)) if path.as_os_str() == "untitled.md"
        ));
        // Its tab's menu has Orca's editor items. The explorer and the editor name the file
        // too; the tab is the top-most.
        let tab = |harness: &egui_kittest::Harness<'_, Desktop>| {
            let named = harness.get_all_by_label("untitled.md");
            let top = named.min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
            top.unwrap().rect().center()
        };
        let menu = |harness: &mut egui_kittest::Harness<'_, Desktop>| {
            let pos = tab(harness);
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                });
                harness.run_steps(2);
            }
        };
        menu(&mut harness);
        harness.get_by_label("Open Markdown Preview").click();
        harness.run_steps(2);
        assert!(harness.state().previews.contains(Path::new("untitled.md")));
        menu(&mut harness);
        harness.run_steps(2);
        harness.get_by_label("Close All Editor Tabs").click();
        harness.run_steps(3);
        let tabs = &harness.state().benches[&workspace];
        assert!(!tabs.list.iter().any(|tab| matches!(tab, Tab::File(_))));
        assert!(!workspace.join("untitled.md").exists());
        Ok(())
    }

    #[test]
    fn an_overflowing_strip_scrolls_from_its_chevrons() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let workspace = harness.state().workspace.clone().unwrap();
        let tabs = harness.state_mut().benches.get_mut(&workspace).unwrap();
        for n in 0..20 {
            tabs.list
                .push(Tab::Image(format!("picture-{n}.png").into()));
        }
        harness.run_steps(2);
        assert!(harness.query_by_label("Scroll tabs left").is_none());
        harness.get_by_label("Scroll tabs right").click();
        harness.run_steps(2);
        harness.get_by_label("Scroll tabs left");
        Ok(())
    }

    #[test]
    fn the_workspace_list_takes_the_keyboard_and_opens_the_card_it_is_on() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        harness.key_press_modifiers(shift, egui::Key::Num0);
        harness.run_steps(2);
        assert_eq!(harness.state().list_position(), Some(0));
        harness.key_press(egui::Key::ArrowDown);
        harness.run_steps(2);
        assert_eq!(harness.state().list_position(), Some(1));
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
        assert_eq!(harness.state().project.as_ref().unwrap().name, "beta");
        assert_eq!(harness.state().list_cursor, None);
        Ok(())
    }

    #[test]
    fn a_quick_command_saved_from_its_dialog_shows_in_the_command_menu() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let command = state::QuickCommand {
            label: "Say hi".into(),
            text: "echo hi".into(),
            ..Default::default()
        };
        harness.state_mut().quick_edit = Some((None, command));
        harness.run_steps(2);
        let asked = unsent::tests::asked;
        assert_eq!(asked(&harness), ["Quick command: Say hi"]);
        harness.get_by_label("Add Quick Command");
        harness.get_by_label("Save").click();
        harness.run_steps(2);
        assert!(harness.state().quick_edit.is_none());
        let saved = harness.state().settings.quick_commands[0].clone();
        assert_eq!(saved.name(), "Say hi");
        harness.state_mut().quick_edit = Some((Some(0), saved));
        assert!(asked(&harness).is_empty(), "nothing is changed");
        harness.state_mut().quick_edit = None;
        harness.get_by_label("More quick commands").click();
        harness.run_steps(2);
        harness.get_by_label("Say hi");
        Ok(())
    }

    #[test]
    fn terminals_draw_with_the_theme_chosen_and_its_overrides() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        // Whichever look the app has, the theme for it is Dracula.
        app.settings.terminal_dark_theme = "Dracula".into();
        app.settings.terminal_light_theme = "Dracula".into();
        assert_eq!(app.terminal_palette(&ctx).background, 0x282a36);
        app.settings.terminal_overrides = vec![("color1".into(), "#010203".into())];
        assert_eq!(app.terminal_palette(&ctx).ansi[1], 0x010203);
        Ok(())
    }

    #[test]
    fn initial_scale_is_bounded_and_saved_fonts_are_ready_before_layout() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut desktop = Desktop::new(Store::new(root.path().join("state")))?;
        desktop.saved.zoom = Some(25.0);
        desktop.settings.terminal_font_size = 18.0;
        let ctx = egui::Context::default();
        desktop.prepare_window(&ctx);
        assert_eq!(ctx.zoom_factor(), 2.0);
        let _ = ctx.run(Default::default(), |ctx| {
            let font = theme::terminal_font(ctx);
            assert_eq!(font.size, 18.0);
            assert_eq!(
                font.family,
                egui::FontFamily::Name(theme::TERMINAL_FAMILY.into())
            );
        });
        Ok(())
    }

    #[test]
    fn the_zoom_keys_scale_the_window_when_no_terminal_has_the_keyboard() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Equals);
        harness.run_steps(2);
        assert!((harness.ctx.zoom_factor() - 1.1).abs() < 0.01);
        harness.get_by_label("Zoom 110%");
        // With Alt they are other keys, which a command can have.
        let other = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
        harness.key_press_modifiers(other, egui::Key::Minus);
        harness.run_steps(2);
        assert!((harness.ctx.zoom_factor() - 1.1).abs() < 0.01);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num0);
        harness.run_steps(2);
        assert!((harness.ctx.zoom_factor() - 1.0).abs() < 0.01);
        Ok(())
    }

    #[test]
    fn a_link_asks_once_where_links_open_and_offers_its_actions() -> io::Result<()> {
        use crate::terminal::{Link, LinkClick};
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let ctx = harness.ctx.clone();
        let link = Link::Url("https://example.org".into());
        harness
            .state_mut()
            .open_link(&ctx, link.clone(), LinkClick::Open);
        harness.run_steps(2);
        harness.get_by_label("Where should links open?");
        harness.get_by_label("Open in default browser").click();
        harness.run_steps(2);
        assert_eq!(harness.state().settings.links_in_ruca, Some(false));
        // Asked once: the next link opens without the question; actions come on request.
        let at = egui::pos2(500.0, 400.0);
        harness
            .state_mut()
            .open_link(&ctx, link, LinkClick::Actions(at));
        harness.run_steps(2);
        harness.get_by_label("Open in Ruca Browser");
        harness.get_by_label("Copy").click();
        harness.run_steps(2);
        assert!(harness.state().link_actions.is_none());
        Ok(())
    }

    #[test]
    fn the_empty_workbench_s_landing_finds_and_opens_a_file() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let workspace = harness.state().workspace.clone().unwrap();
        harness
            .state_mut()
            .benches
            .get_mut(&workspace)
            .unwrap()
            .list
            .clear();
        harness.run_steps(2);
        harness.get_by_label("Terminal");
        // No agent, Terminal, Browser or Markdown holds this word: Enter takes the file.
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("notes".into()));
        // The explorer names the file too: wait for the landing's own listing.
        for _ in 0..100 {
            harness.run_steps(1);
            let listed = harness.state().plus_files.as_ref();
            if listed.is_some_and(|f| !f.files.is_empty()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        crate::job::calm::settle(&mut harness);
        assert_eq!(harness.state().landing_query, "notes");
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
        assert!(matches!(
            harness.state().front_tab(),
            Some(Tab::File(path)) if path.as_os_str() == "notes"
        ));
        Ok(())
    }

    #[test]
    fn a_tab_dragged_to_the_work_area_s_edge_splits_there() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let workspace = harness.state().workspace.clone().unwrap();
        let from = harness.get_by_label("Browser").rect().center();
        // Well inside the work area, nearer its right edge than any other.
        let to = egui::pos2(900.0, 420.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for event in [
            egui::Event::PointerMoved(from),
            button(from, true),
            egui::Event::PointerMoved(from + egui::vec2(10.0, 0.0)),
            egui::Event::PointerMoved(to),
            button(to, false),
        ] {
            harness.input_mut().events.push(event);
            harness.run_steps(2);
        }
        let tabs = &harness.state().benches[&workspace];
        let browser = tabs
            .list
            .iter()
            .position(|t| matches!(t, Tab::Browser))
            .unwrap();
        assert!(tabs.in_group(browser));
        let group = tabs.group.as_ref().unwrap();
        assert!(!group.down && !group.before);
        Ok(())
    }

    #[test]
    fn a_tab_moved_to_a_split_gets_a_group_and_strip_of_its_own() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let workspace = harness.state().workspace.clone().unwrap();
        harness.get_by_label("Browser").click_secondary();
        harness.run_steps(2);
        // A submenu's label ends with its arrow.
        harness.get_by_label_contains("Move Tab to Split").click();
        harness.run_steps(2);
        harness.get_by_label("Right").click();
        harness.run_steps(3);
        let tabs = &harness.state().benches[&workspace];
        let browser = tabs
            .list
            .iter()
            .position(|t| matches!(t, Tab::Browser))
            .unwrap();
        assert!(tabs.in_group(browser));
        assert_eq!(tabs.group_fronts().map(|(_, second)| second), Some(browser));
        // Closing the split closes its lone tab and leaves the other strip.
        harness.get_by_label("Browser").click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Close split pane").click();
        harness.run_steps(2);
        let tabs = &harness.state().benches[&workspace];
        assert!(tabs.group.is_none());
        assert!(!tabs.list.iter().any(|tab| matches!(tab, Tab::Browser)));
        Ok(())
    }

    #[test]
    fn a_pinned_tab_asks_before_it_closes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let workspace = harness.state().workspace.clone().unwrap();
        let count = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness.state().benches[&workspace].list.len()
        };
        let before = count(&harness);
        harness
            .state_mut()
            .benches
            .get_mut(&workspace)
            .unwrap()
            .pin(0);
        harness.state_mut().close_or_ask(&workspace, 0);
        harness.run_steps(2);
        harness.get_by_label("Close pinned tab?");
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        assert_eq!(count(&harness), before);
        harness.state_mut().close_or_ask(&workspace, 0);
        harness.run_steps(2);
        harness.get_by_label("Don't ask again").click();
        harness.run_steps(1);
        let dialog = harness.get_by_label("Close pinned tab?").rect();
        let close = harness
            .get_all_by_label("Close")
            .find(|node| dialog.bottom() < node.rect().top())
            .unwrap();
        close.click();
        harness.run_steps(2);
        assert_eq!(count(&harness), before - 1);
        let skipped = &harness.state().settings.skipped_confirmations;
        assert!(skipped.iter().any(|key| key == workbench::CLOSE_PINNED_KEY));
        Ok(())
    }

    #[test]
    fn a_failed_deletion_is_told_on_its_card_until_dismissed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let path = harness.state().projects[0].path.clone();
        harness
            .state_mut()
            .card_notices
            .insert(path, "the checkout is locked".into());
        harness.run_steps(2);
        // On a busy machine the terminal beside the cards can fail to start and offer the same.
        fn on_card<'a>(
            harness: &'a egui_kittest::Harness<'_, Desktop>,
            name: &'a str,
        ) -> Option<egui_kittest::Node<'a>> {
            harness
                .query_all_by_label(name)
                .find(|node| node.rect().right() < 400.)
        }
        assert!(on_card(&harness, "Retry").is_some());
        on_card(&harness, "Dismiss").unwrap().click();
        harness.run_steps(2);
        assert!(harness.state().card_notices.is_empty());
        assert!(on_card(&harness, "Dismiss").is_none());
        Ok(())
    }

    #[test]
    fn a_new_project_s_name_is_a_folder_name_not_already_there() {
        let parent = tempfile::tempdir().unwrap();
        std::fs::create_dir(parent.path().join("taken")).unwrap();
        let at = parent.path().display().to_string();
        let project_name_problem =
            |name, at| project_name_problem(name, at, |_, folder| folder.exists());
        assert_eq!(project_name_problem("fresh", &at), None);
        assert!(
            project_name_problem("taken", &at)
                .unwrap()
                .contains("already there")
        );
        assert!(
            project_name_problem("a/b", &at)
                .unwrap()
                .contains("not a path")
        );
    }

    #[test]
    fn settings_search_opens_shortcuts_by_its_other_names() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        h.state_mut().page = Page::Settings;
        for text in [
            "hotkey",
            "hotkeys",
            "KEYBIND",
            "keybindings",
            "keymaps",
            " keyboard shortcuts ",
        ] {
            h.state_mut().settings_search = text.into();
            h.run_steps(2);
            h.get_by_label("Shortcuts");
            assert!(h.query_by_label("Git & Source Control").is_none());
        }
        h.get_by_label("Shortcuts").click();
        h.run_steps(3);
        assert_eq!(h.state().settings_pane, settings::Pane::Shortcuts);
        h.get_by_label("Shortcuts in terminal");
        Ok(())
    }

    #[test]
    fn a_settings_search_lands_on_the_single_setting_and_esc_clears_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("state"));
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.state_mut().page = Page::Settings;
        harness.state_mut().settings_search = "word sep".into();
        harness.run_steps(2);
        // Only Terminal holds it; the result sits under it.
        assert!(harness.query_by_label("Git & Source Control").is_none());
        harness.get_by_label("Word separators").click();
        harness.run_steps(2);
        let app = harness.state();
        assert_eq!(app.settings_pane, settings::Pane::Terminal);
        // Found on the page and lit.
        assert!(matches!(&app.settings_target, Some((name, Some(_))) if name == "Word separators"));
        harness.state_mut().settings_search = "nothing like it".into();
        harness.run_steps(2);
        harness.get_by_label_contains("No settings match");
        // Esc clears the search and stays.
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(harness.state().settings_search.is_empty());
        assert_eq!(harness.state().page, Page::Settings);
        Ok(())
    }

    #[test]
    fn each_mode_s_theme_is_built_in_a_pack_s_or_the_terminal_s() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().join("state")))?;
        assert!(app.app_theme(true).is_none());
        let terminal = &terminal_themes::BUILT_IN[0];
        app.settings.terminal_dark_theme = terminal.name.to_owned();
        app.settings.dark_theme = "terminal".into();
        let matched = app.app_theme(true).unwrap();
        let [_, r, g, b] = terminal.background.to_be_bytes();
        assert_eq!(matched.colors["--background"], [r, g, b]);
        // The light mode keeps its own.
        assert!(app.app_theme(false).is_none());
        app.settings.light_theme = "no-pack/theme".into();
        assert!(app.app_theme(false).is_none());
        Ok(())
    }

    #[test]
    fn a_workspace_of_a_hidden_project_is_known_as_hidden() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().join("state")))?;
        let inside = Path::new("/src/app/.ruca/worktrees/fix");
        assert!(!app.in_hidden_project(inside));
        app.settings.hidden_projects = vec!["/src/app".into()];
        assert!(app.in_hidden_project(inside));
        assert!(!app.in_hidden_project(Path::new("/src/other")));
        Ok(())
    }

    #[test]
    fn tree_rows_are_picked_moved_through_with_keys_and_a_rename_undone() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("project");
        let mut harness = window(root.path())?;
        for name in ["alpha", "beta"] {
            std::fs::write(folder.join(name), name)?;
        }
        let explorer = harness.state_mut().explorer.as_mut().unwrap();
        explorer.refresh();
        explorer.settle()?;
        harness.run_steps(2);
        // The tree's row, not a tab of the same name.
        let row = |harness: &egui_kittest::Harness<'_, Desktop>, name: &str| {
            harness
                .get_all_by_label(name)
                .find(|node| node.rect().left() > 900.0)
                .unwrap()
                .rect()
        };
        let click = |harness: &mut egui_kittest::Harness<'_, Desktop>,
                     name: &str,
                     held: egui::Modifiers| {
            let at = row(harness, name).center();
            for pressed in [true, false] {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(at));
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: held,
                });
                harness.input_mut().modifiers = held;
                harness.run_steps(1);
            }
            harness.input_mut().modifiers = egui::Modifiers::NONE;
            harness.run_steps(1);
        };
        let picked = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness
                .state()
                .tree_selection
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        };
        click(&mut harness, "alpha", egui::Modifiers::NONE);
        // Each arrow stays with the tree, not only the first one.
        for name in ["beta", "notes"] {
            harness.key_press(egui::Key::ArrowDown);
            harness.run_steps(2);
            assert_eq!(picked(&harness), [name]);
        }
        click(&mut harness, "alpha", egui::Modifiers::NONE);
        click(&mut harness, "notes", egui::Modifiers::SHIFT);
        assert_eq!(picked(&harness), ["alpha", "beta", "notes"]);
        click(&mut harness, "beta", egui::Modifiers::COMMAND);
        assert_eq!(picked(&harness), ["alpha", "notes"]);
        // Delete asks about every row picked; it is not confirmed here.
        harness.state_mut().tree_keys = true;
        harness.key_press(egui::Key::Delete);
        harness.run_steps(2);
        assert!(
            matches!(&harness.state().prompt, Some(sidebar::Prompt::TrashMany { paths, .. }) if paths.len() == 2)
        );
        harness.state_mut().prompt = None;
        // The tree gets the keyboard back from the dialog.
        harness.run_steps(8);
        // The arrows move the pick, Escape lets it go.
        harness.state_mut().tree_selection = vec!["alpha".into()];
        harness.state_mut().tree_anchor = Some("alpha".into());
        harness.key_press(egui::Key::ArrowDown);
        harness.run_steps(2);
        assert_eq!(picked(&harness), ["beta"]);
        // Enter renames in the row, and Command-Z puts the name back.
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.run_steps(1);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("gamma".into()));
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert!(folder.join("gamma").is_file());
        harness.state_mut().tree_keys = true;
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        harness.run_steps(3);
        assert!(folder.join("beta").is_file());
        assert!(!folder.join("gamma").exists());
        Ok(())
    }

    #[test]
    fn a_file_the_editor_refuses_is_opened_anyway_and_kept_as_it_is() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("project");
        let mut harness = window(root.path())?;
        std::fs::write(folder.join("blob.bin"), b"head\0tail")?;
        harness.state_mut().next = Some(Navigation::File("blob.bin".into()));
        harness.run_steps(3);
        assert!(harness.state().open_failed.is_some());
        harness.get_by_label("This file contains binary data.");
        // A button in a row of a dialog takes a pointer's click.
        let at = harness.get_by_label("Open anyway").rect().center();
        for pressed in [true, false] {
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(at));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.run_steps(1);
        }
        harness.run_steps(2);
        let app = harness.state_mut();
        assert!(app.open_failed.is_none());
        let explorer = app.explorer.as_mut().unwrap();
        let doc = &mut explorer.documents[explorer.active];
        assert!(doc.read_only && doc.text.starts_with("head"));
        doc.text.push_str(" more");
        assert!(!app.save_file(&egui::Context::default()));
        assert_eq!(std::fs::read(folder.join("blob.bin"))?, b"head\0tail");
        Ok(())
    }

    #[test]
    fn the_explorer_s_names_filter_finds_files_anywhere_and_opens_one() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("project");
        let mut harness = window(root.path())?;
        std::fs::create_dir_all(folder.join("docs/deep"))?;
        std::fs::write(folder.join("docs/deep/plan.md"), "# plan")?;
        harness.state_mut().search.draft.query = "plan".into();
        wait_for(&mut harness, "plan.md");
        assert!(harness.query_by_label("notes").is_none());
        harness.get_by_label("plan.md").click();
        harness.run_steps(3);
        let front = harness.state().front_tab();
        assert!(matches!(front, Some(Tab::File(path)) if path == Path::new("docs/deep/plan.md")));
        harness.state_mut().search.draft.query = "nothing like it".into();
        wait_for(&mut harness, "No files");
        Ok(())
    }

    #[test]
    fn the_branch_prefix_is_the_one_typed_or_none() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().join("state")))?;
        app.settings.branch_prefix = "me/".into();
        assert_eq!(app.branch_prefix(), "me/");
        app.settings.branch_prefix_mode = "none".into();
        assert_eq!(app.branch_prefix(), "");
        Ok(())
    }

    #[test]
    fn a_new_worktree_s_branch_comes_from_what_was_typed_or_its_name() {
        assert_eq!(branch_for("Fix login", "", "me/", 0), "me/fix-login");
        assert_eq!(branch_for("Fix login", "hotfix/x", "me/", 0), "hotfix/x");
        // The prefix alone in the branch field is no branch.
        assert_eq!(branch_for("Fix login", "me/", "me/", 0), "me/fix-login");
        assert_eq!(branch_for("🚀 Ship it!", "", "", 0), "ship-it");
        assert_eq!(branch_for("", "", "me/", 0xabc), "me/workspace-abc");
        // A sentence is a name too, whatever Git refuses in a branch.
        for (name, branch) in [
            ("Fix the login.", "fix-the-login"),
            ("Wait... what?", "wait.-what"),
            ("Update Cargo.lock", "update-cargo-lock"),
            ("/tmp//files/", "tmp/files"),
            ("docs/.github", "docs/github"),
            ("...", "workspace-abc"),
            ("로그인 수정", "로그인-수정"),
            ("修复登录", "修复登录"),
            ("Ünïcode E\u{301}té", "ünïcode-été"),
            ("हिन्दी", "हिन्दी"),
            ("1\u{fe0f}\u{20e3} Fix ❤\u{fe0f}", "1-fix"),
        ] {
            assert_eq!(branch_for(name, "", "", 0xabc), branch);
        }
    }

    /// Types a syllable with an input method, with an Escape on the way, and ends it with Enter:
    /// some leave these keys to the window as well.
    pub(crate) fn end_syllable(harness: &mut egui_kittest::Harness<'_, Desktop>) {
        use egui::{Event, ImeEvent};
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let typing = |text: &str| Event::Ime(ImeEvent::Preedit(text.into()));
        for events in [
            vec![Event::Ime(ImeEvent::Enabled), typing("하")],
            vec![key(egui::Key::Escape)],
            vec![typing("한")],
            vec![
                Event::Ime(ImeEvent::Commit("한".into())),
                key(egui::Key::Enter),
            ],
        ] {
            harness.input_mut().events.extend(events);
            harness.run_steps(2);
        }
    }

    #[test]
    fn the_key_that_ends_a_syllable_makes_no_workspace_and_no_project() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        branched(&repo)?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.state_mut().open_worktree_form();
        harness.run_steps(3);
        end_syllable(&mut harness);
        let app = harness.state_mut();
        assert!(matches!(&app.form, Some(Form::Worktree { name, .. }) if name == "한"));
        assert!(app.creation.is_none());
        app.form = Some(Form::Project {
            step: AddStep::Create,
            path: root.path().display().to_string(),
            url: String::new(),
            name: String::new(),
        });
        harness.run_steps(3);
        end_syllable(&mut harness);
        let app = harness.state();
        assert!(matches!(&app.form, Some(Form::Project { name, .. }) if name == "한"));
        assert!(app.provision.is_none() && !root.path().join("한").exists());
        Ok(())
    }

    #[test]
    fn a_card_is_renamed_in_place_and_escape_keeps_its_name() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        visit(&mut harness, 0);
        let path = harness.state().projects[0].path.clone();
        // The card is the lower of the sidebar's two rows named after the project.
        let card = |harness: &egui_kittest::Harness<'_, Desktop>, name: &str| {
            harness
                .get_all_by_label(name)
                .map(|node| node.rect())
                .filter(|rect| (rail::WIDTH..400.0).contains(&rect.left()))
                .max_by(|a, b| a.top().total_cmp(&b.top()))
                .unwrap()
                .center()
        };
        let double_click = |harness: &mut egui_kittest::Harness<'_, Desktop>, pos| {
            // In one frame: the harness's steps are longer than a double-click's window.
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(pos));
            for pressed in [true, false, true, false] {
                harness.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            harness.run_steps(3);
        };
        let name = |harness: &egui_kittest::Harness<'_, Desktop>| {
            harness
                .state()
                .metadata
                .get(&path)
                .and_then(|m| m.name.clone())
        };

        let at = card(&harness, "alpha");
        double_click(&mut harness, at);
        assert!(harness.state().renaming.is_some());
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("two".into()));
        harness.run_steps(1);
        end_syllable(&mut harness);
        assert!(harness.state().renaming.is_some());
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        idle(&mut harness);
        assert!(harness.state().renaming.is_none());
        let renamed = name(&harness).unwrap();
        assert!(
            renamed.contains("two") && renamed.contains("alpha"),
            "{renamed}"
        );

        // While a change is still being written, the name shown can be the one before it.
        let (go, waits) = std::sync::mpsc::channel::<()>();
        let project = harness.state().project.clone().unwrap();
        harness
            .state_mut()
            .save_change(sidebar::AfterSave::Notes(project), move |_| {
                let _ = waits.recv();
                Ok(())
            });
        double_click(&mut harness, at);
        assert!(harness.state().renaming.is_none());
        go.send(()).unwrap();
        idle(&mut harness);

        double_click(&mut harness, at);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("three".into()));
        harness.run_steps(1);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert!(harness.state().renaming.is_none());
        assert_eq!(name(&harness), Some(renamed));
        Ok(())
    }

    #[test]
    fn a_workspace_left_and_come_back_to_keeps_its_file_tabs() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        visit(&mut harness, 1);
        assert_eq!(harness.state().project.as_ref().unwrap().name, "beta");
        visit(&mut harness, 0);
        let app = harness.state();
        assert!(matches!(app.front_tab(), Some(Tab::File(path)) if path == Path::new("notes")));
        let documents = &app.explorer.as_ref().unwrap().documents;
        assert_eq!(documents.len(), 1);
        assert_eq!(documents[0].text, "needle in alpha\n");
        assert_eq!(app.error, None);
        Ok(())
    }

    #[test]
    fn a_folder_dropped_on_the_sidebar_becomes_a_project() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let extra = root.path().join("extra");
        std::fs::create_dir(&extra)?;
        std::fs::write(extra.join("readme"), "hi")?;
        let drop =
            |harness: &mut egui_kittest::Harness<'_, Desktop>, path: &Path, at: egui::Pos2| {
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(at));
                harness.input_mut().dropped_files.push(egui::DroppedFile {
                    path: Some(path.to_owned()),
                    ..Default::default()
                });
                harness.run_steps(3);
            };
        // The explorer is open beside: it takes only what lands on it.
        let app = harness.state_mut();
        app.right_sidebar_open = true;
        app.activity = right_sidebar::Activity::Explorer;
        harness.run_steps(2);
        // Over the workbench the drop is not the sidebar's; neither is a file anywhere.
        drop(&mut harness, &extra, egui::pos2(700.0, 400.0));
        drop(
            &mut harness,
            &extra.join("readme"),
            egui::pos2(100.0, 400.0),
        );
        assert_eq!(harness.state().projects.len(), 1);
        drop(&mut harness, &extra, egui::pos2(100.0, 400.0));
        idle(&mut harness);
        let names: Vec<_> = harness
            .state()
            .projects
            .iter()
            .map(|p| p.name.clone())
            .collect();
        assert!(names.contains(&"extra".to_owned()), "{names:?}");
        assert_eq!(harness.state().error, None);
        // The explorer copies in only what is dropped on it, not on the sidebar or the workbench.
        assert!(!root.path().join("project/extra").exists());
        assert!(!root.path().join("project/readme").exists());
        // Dropped on the explorer, a file is copied into the workspace it shows.
        let note = root.path().join("note.txt");
        std::fs::write(&note, "n")?;
        drop(&mut harness, &note, egui::pos2(1200.0, 400.0));
        // It is copied off the UI thread.
        let copied = harness.state().workspace.clone().unwrap().join("note.txt");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !copied.is_file() {
            assert!(std::time::Instant::now() < end, "not copied");
            std::thread::sleep(std::time::Duration::from_millis(10));
            harness.step();
        }
        Ok(())
    }

    #[test]
    fn keys_fold_every_project_and_ask_for_the_workspace_s_name() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        let (command, alt, shift) = (
            egui::Modifiers::COMMAND,
            egui::Modifiers::ALT,
            egui::Modifiers::SHIFT,
        );
        let fold = |harness: &mut egui_kittest::Harness<'_, Desktop>| {
            if cfg!(target_os = "macos") {
                harness.key_press_modifiers(command | alt, egui::Key::P);
            } else {
                harness.key_press_modifiers(command | shift, egui::Key::H);
            }
            harness.run_steps(2);
        };
        // With one project folded by hand, the key folds the rest; again, and all are open.
        let alpha = harness.state().projects[0].path.clone();
        harness.state_mut().collapsed.insert(alpha);
        fold(&mut harness);
        assert_eq!(harness.state().collapsed.len(), 2);
        assert!(harness.state().quick_open.is_none());
        fold(&mut harness);
        assert!(harness.state().collapsed.is_empty());

        if cfg!(target_os = "macos") {
            harness.key_press_modifiers(command | alt, egui::Key::R);
            harness.run_steps(2);
            harness.get_by_label("Workspace details");
            harness.key_press(egui::Key::Escape);
            harness.run_steps(2);
            harness.key_press_modifiers(command | shift, egui::Key::I);
            harness.run_steps(2);
            assert!(harness.state().activity == right_sidebar::Activity::Ports);
        }
        Ok(())
    }

    #[test]
    fn the_file_palette_of_one_workspace_closes_in_the_next() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
        harness.run_steps(2);
        assert!(harness.state().quick_open.is_some());
        // Its rows are files of the workspace it was opened in.
        visit(&mut harness, 1);
        assert_eq!(harness.state().project.as_ref().unwrap().name, "beta");
        assert!(harness.state().quick_open.is_none());
        Ok(())
    }

    #[test]
    fn the_explorer_toggle_shows_both_keyboard_shortcuts_on_hover() -> io::Result<()> {
        use shortcuts::Command;
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let bindings = &h.state().settings.shortcuts;
        let local = shortcuts::keys(&h.ctx, bindings, Command::Find).unwrap();
        let global = shortcuts::keys(&h.ctx, bindings, Command::Search).unwrap();
        h.ctx.style_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        h.get_by_label("Search files").hover();
        h.run_steps(8);
        let tooltip = format!("Search files ({local} / {global})");
        assert!(
            h.output().shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == tooltip)
            }),
            "missing {tooltip}"
        );
        Ok(())
    }

    #[test]
    fn explorer_search_is_a_disclosure_and_local_find_selects_without_scanning() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let visible = |h: &egui_kittest::Harness<'_, Desktop>| {
            h.query_all_by_role(egui::accesskit::Role::TextInput)
                .any(|field| field.rect().left() > 900.0)
        };
        assert!(!visible(&h));
        h.get_by_label("Search files").click();
        h.run_steps(3);
        assert!(visible(&h));
        h.get_by_label("Close search");
        h.input_mut()
            .events
            .push(egui::Event::Text("가나다".into()));
        h.run_steps(2);
        assert_eq!(h.state().search.draft.query, "가나다");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        h.run_steps(3);
        h.input_mut().events.push(egui::Event::Text("local".into()));
        wait_for(&mut h, "Search text for \"local\"");
        assert_eq!(h.state().search.draft.query, "local");
        assert!(h.query_by_label("Line 1: local-only").is_none());
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        h.get_by_label("Close search");
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(!visible(&h));
        assert!(h.state().search.owns_focus(&h.ctx));
        assert!(h.get_by_label("Search files").is_focused());
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        h.run_steps(3);
        h.get_by_label("Close search").click();
        h.run_steps(2);
        assert!(!visible(&h));
        Ok(())
    }

    #[test]
    fn explorer_focus_handles_slash_and_text_but_leaves_find_to_the_editor_on_click()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        h.get_by_label("Explorer background").click();
        h.run_steps(2);
        assert!(h.state().search.tree_focused(&h.ctx));
        h.key_press(egui::Key::Slash);
        h.run_steps(2);
        h.get_by_label("Close search");
        assert!(h.state().search.draft.query.is_empty());
        h.get_by_label("Search files").click();
        h.run_steps(2);

        h.get_by_label("notes").click();
        h.run_steps(3);
        h.input_mut().events.push(egui::Event::Text("no".into()));
        h.run_steps(2);
        assert_eq!(h.state().search.draft.query, "no");
        h.input_mut().events.push(egui::Event::Text("tes".into()));
        h.run_steps(2);
        assert_eq!(h.state().search.draft.query, "notes");
        h.get_by_label("Search files").click();
        h.run_steps(2);
        assert!(h.state().search.draft.query.is_empty());

        h.get_by_label("Explorer background").click();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        h.run_steps(2);
        h.get_by_label("Close search");
        assert!(h.state().find.is_none());
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        h.run_steps(2);
        assert!(h.state().find.is_some());
        Ok(())
    }

    #[test]
    fn an_open_explorer_search_does_not_take_find_from_a_chat() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let workspace = h.state().workspace.clone().unwrap();
        h.state_mut()
            .benches
            .entry(workspace)
            .or_default()
            .reveal(Tab::Chat);
        h.run_steps(3);
        h.get_by_label("Search files").click();
        h.run_steps(2);
        h.input_mut().events.push(egui::Event::Text("notes".into()));
        wait_for(&mut h, "Search text for \"notes\"");
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        h.run_steps(3);
        h.get_by_label("Close find");
        h.input_mut()
            .events
            .push(egui::Event::Text("missing".into()));
        wait_for(&mut h, "No results");
        assert_eq!(h.state().search.draft.query, "notes");
        Ok(())
    }

    #[test]
    fn scoped_explorer_find_uses_remapped_keys_and_skips_filter_fields() -> io::Result<()> {
        use shortcuts::{Bound, Chord, Command};
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        h.state_mut().settings.shortcuts.insert(
            shortcuts::name(Command::Find),
            Bound::One(Chord::of(Command::Find, egui::Modifiers::NONE, egui::Key::F6).unwrap()),
        );
        h.get_by_label("Explorer background").click();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        h.run_steps(3);
        assert!(h.query_by_label("Close search").is_none());
        h.key_press(egui::Key::F6);
        h.run_steps(3);
        h.get_by_label("Toggle search details").click();
        h.run_steps(2);
        let filter = h
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .filter(|node| node.rect().left() > 900.0)
            .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .unwrap();
        filter.click();
        h.run_steps(2);
        assert!(h.state().search.editing_filter(&h.ctx));
        h.key_press(egui::Key::F6);
        h.run_steps(2);
        assert!(h.state().search.editing_filter(&h.ctx));
        Ok(())
    }

    #[test]
    fn explorer_drafts_restore_each_workspaces_query_and_text_intent() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = pair(root.path())?;
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::F,
        );
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("alpha".into()));
        // No name holds it: once the names are in, Enter asks for the text.
        wait_for(&mut harness, "No files");
        // Leave during the debounce. Beta starts with an empty field and no text results.
        harness.key_press(egui::Key::Enter);
        visit(&mut harness, 1);
        wait_for(&mut harness, "Explorer background");
        assert!(harness.state().search.draft.query.is_empty());
        assert!(harness.query_by_label_contains("needle in alpha").is_none());
        harness.state_mut().search.draft.query = "notes".into();
        wait_for(&mut harness, "Search text for \"notes\"");

        // The suspended text search resumes in alpha. Beta keeps its name-only filter.
        visit(&mut harness, 0);
        // Act on the very first result frame, while the field still showed
        // its loading indicator. The next frame removes that indicator.
        for _ in 0..250 {
            harness.step();
            if harness.query_by_label("Line 1: needle in alpha").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        harness.get_by_label("Line 1: needle in alpha");
        assert!(harness.query_by_label_contains("needle in beta").is_none());
        let at = harness.get_by_label("Clear search").rect().center();
        for pressed in [true, false] {
            harness.input_mut().events.extend([
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            harness.step();
        }
        assert!(
            harness.state().search.draft.query.is_empty(),
            "Clear did not take effect"
        );
        wait_for(&mut harness, "Explorer background");
        visit(&mut harness, 1);
        wait_for(&mut harness, "Search text for \"notes\"");
        visit(&mut harness, 0);
        wait_for(&mut harness, "Explorer background");
        Ok(())
    }

    #[test]
    fn explorer_name_menus_act_on_one_match_and_reveal_it_for_rename() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        let folder = root.path().join("project/deep");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("guide.md"), "# Hello")?;
        harness.state_mut().tree_selection = vec!["notes".into(), "deep/guide.md".into()];
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::F,
        );
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("guide".into()));
        wait_for(&mut harness, "guide.md");
        harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
        wait_for(&mut harness, "Copy Relative Path");
        harness.get_by_label("Open Markdown Preview");
        harness.get_by_label("Delete").click();
        harness.run_steps(2);
        assert!(
            matches!(&harness.state().prompt, Some(sidebar::Prompt::Trash { path, .. }) if path == Path::new("deep/guide.md"))
        );
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        harness.get_by_label("guide.md").click_secondary();
        wait_for(&mut harness, "Duplicate");
        harness.get_by_label("Duplicate").click();
        wait_for(&mut harness, "guide copy.md");
        assert_eq!(
            std::fs::read_to_string(folder.join("guide copy.md"))?,
            "# Hello"
        );

        harness.get_by_label("guide.md").click_secondary();
        wait_for(&mut harness, "Move to…");
        harness.get_by_label_contains("Rename").click();
        harness.run_steps(3);
        tree_read(&mut harness);
        assert!(harness.state().search.draft.query.is_empty());
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.run_steps(1);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("intro.md".into()));
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert!(folder.join("intro.md").is_file());
        assert!(!folder.join("guide.md").exists());
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn text_deleted_while_finding_leaves_no_match_past_its_end() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        std::fs::write(root.path().join("project/notes"), "abc x")?;
        harness.state_mut().next = Some(Navigation::File("notes".into()));
        harness.run_steps(3);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        harness.run_steps(2);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("x".into()));
        harness.run_steps(2);
        harness.get_by_label("1 found");
        // The editor takes the keyboard and loses all its text while the match is marked.
        harness
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        harness.run_steps(2);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.key_press(egui::Key::Backspace);
        harness.run_steps(3);
        let documents = &harness.state().explorer.as_ref().unwrap().documents;
        assert_eq!(documents[0].text, "");
        Ok(())
    }

    #[test]
    fn a_question_about_one_workspace_is_not_asked_in_the_next() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("state"));
        for name in ["repo", "other"] {
            let repo = root.path().join(name);
            std::fs::create_dir(&repo)?;
            std::fs::write(repo.join("file"), "one\n")?;
            git(&repo, &["init", "-q", "-b", "main"])?;
            git(&repo, &["add", "."])?;
            git(&repo, &["commit", "-q", "-m", "init"])?;
            std::fs::write(repo.join("file"), "two\n")?;
            store.add(&repo)?;
        }
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        wait_for(&mut harness, "file");
        let row = harness.get_by_label("file").rect().center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(row));
        harness.run_steps(2);
        harness.get_by_label("Discard file").click();
        harness.run_steps(2);
        harness.get_by_label("Discard changes?");

        // The other workspace has a file of the same name: the answer would discard that one.
        visit(&mut harness, 1);
        assert!(harness.query_by_label("Discard changes?").is_none());
        wait_for(&mut harness, "file");
        for name in ["repo", "other"] {
            let file = root.path().join(name).join("file");
            assert_eq!(std::fs::read_to_string(file)?, "two\n");
        }
        Ok(())
    }

    #[test]
    fn a_staged_rename_is_unstaged_whole_and_everything_at_once() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("old"), "one\ntwo\nthree\n")?;
        std::fs::write(repo.join("kept"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        git(&repo, &["mv", "old", "new"])?;
        std::fs::write(repo.join("kept"), "two\n")?;
        git(&repo, &["add", "-A"])?;
        let staged = || {
            git(
                &repo,
                &["diff", "--cached", "--name-status", "--no-renames"],
            )
        };
        assert_eq!(staged()?, "M\tkept\nA\tnew\nD\told\n");

        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        let settled = |harness: &mut egui_kittest::Harness<'_, Desktop>, want: &str| {
            for _ in 0..200 {
                harness.run_steps(2);
                if staged().unwrap_or_default() == want {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("staged: {:?}, {:?}", staged(), harness.state().error);
        };

        // The row of a rename gives back both of its names, not only the new one.
        wait_for(&mut harness, "Staged changes, 2 files");
        let row = harness.get_by_label("old -> new").rect().center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(row));
        harness.run_steps(2);
        harness.get_by_label("Unstage old -> new").click();
        settled(&mut harness, "M\tkept\n");

        // Everything staged goes back at once.
        wait_for(&mut harness, "Staged changes, 1 files");
        harness.get_by_label("Unstage all").click();
        settled(&mut harness, "");
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn the_checks_panel_is_for_repositories_and_explains_a_missing_github_remote() -> io::Result<()>
    {
        // A folder has no pull requests to check.
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        assert!(harness.query_by_label("Checks").is_none());
        harness.state_mut().activity = right_sidebar::Activity::Checks;
        harness.run_steps(2);
        assert!(harness.state().activity == right_sidebar::Activity::Explorer);

        // A missing remote cannot establish whether there is an open pull request.
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("kept"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        harness.get_by_label("Checks").click();
        wait_for(
            &mut harness,
            "This project needs a GitHub.com origin remote",
        );
        harness.get_by_label("Checks unavailable");
        harness.get_by_label("Retry");
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn a_conflict_is_settled_from_its_row_by_what_is_kept() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        let write = |name: &str, text: &str| std::fs::write(repo.join(name), text);
        write("both", "one\n")?;
        write("gone", "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        git(&repo, &["switch", "-q", "-c", "other"])?;
        write("both", "theirs\n")?;
        git(&repo, &["rm", "-q", "gone"])?;
        git(&repo, &["commit", "-q", "-am", "theirs"])?;
        git(&repo, &["switch", "-q", "main"])?;
        write("both", "ours\n")?;
        write("gone", "ours\n")?;
        git(&repo, &["commit", "-q", "-am", "ours"])?;
        // The merge stops: one file changed on both sides, one changed here and deleted there.
        let merge = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["merge", "-q", "other"])
            .output()?;
        assert!(!merge.status.success());
        let status = || git(&repo, &["status", "--short"]);
        assert_eq!(status()?, "UU both\nUD gone\n");

        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        // Orca's Resolve conflicts: the launch dialog holds its prompt, the files named.
        wait_for(&mut harness, "Resolve with AI");
        harness.get_by_label("Resolve with AI").click();
        harness.run_steps(2);
        let prompt = harness
            .state()
            .agent_launch_prompt()
            .unwrap_or_default()
            .to_owned();
        assert!(
            prompt.starts_with("Resolve the current merge conflicts"),
            "{prompt}"
        );
        assert!(
            prompt.contains("\"gone\" (Deleted by the incoming side)"),
            "{prompt}"
        );
        harness.state_mut().agent_launch = None;
        harness.run_steps(2);
        let hover = |harness: &mut egui_kittest::Harness<'_, Desktop>, row: &str| {
            // Off the panel first: a row the pointer rested on shows its path a second time.
            harness.input_mut().events.push(egui::Event::PointerGone);
            harness.run_steps(2);
            wait_for(harness, row);
            let at = harness.get_by_label(row).rect().center();
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(at));
            harness.run_steps(2);
        };
        // The rows move when the notice of the stopped merge arrives, and a row's actions
        // are off while the change before is under way: a click that lands on neither is
        // made again.
        let settle = |harness: &mut egui_kittest::Harness<'_, Desktop>,
                      row: &str,
                      action: &str,
                      want: &str| {
            for _ in 0..40 {
                hover(harness, row);
                if let Some(button) = harness.query_by_label(action) {
                    button.click();
                }
                for _ in 0..10 {
                    harness.run_steps(2);
                    if status().unwrap_or_default() == want {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            panic!("status: {:?}, {:?}", status(), harness.state().error);
        };

        // A file both sides changed is resolved as it stands; it has no other way out here.
        write("both", "ours and theirs\n")?;
        hover(&mut harness, "both");
        assert!(harness.query_by_label("Stage both").is_none());
        assert!(harness.query_by_label("Keep both deleted").is_none());
        settle(
            &mut harness,
            "both",
            "Mark both resolved",
            "M  both\nUD gone\n",
        );

        // One side deleted the other file: it is kept as it is, or the deletion is.
        wait_for(&mut harness, "Staged changes, 1 files");
        hover(&mut harness, "gone");
        harness.get_by_label("Keep gone as it is");
        settle(
            &mut harness,
            "gone",
            "Keep gone deleted",
            "M  both\nD  gone\n",
        );
        assert!(!repo.join("gone").exists());
        assert_eq!(harness.state().error, None);
        Ok(())
    }

    #[test]
    fn a_file_named_outside_ascii_is_staged_from_its_row() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("kept"), "one\n")?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "init"])?;
        std::fs::write(repo.join("메모.txt"), "하나\n")?;

        let store = Store::new(root.path().join("state"));
        store.add(&repo)?;
        let mut app = Desktop::new(store)?;
        app.activity = right_sidebar::Activity::SourceControl;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);

        // The row reads as the file is named, and its actions are there.
        wait_for(&mut harness, "메모.txt");
        let row = harness.get_by_label("메모.txt").rect().center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(row));
        harness.run_steps(2);
        harness.get_by_label("Stage 메모.txt").click();
        wait_for(&mut harness, "Staged changes, 1 files");
        let staged = git(
            &repo,
            &[
                "-c",
                "core.quotePath=false",
                "diff",
                "--cached",
                "--name-only",
            ],
        )?;
        assert_eq!(staged, "메모.txt\n");
        assert_eq!(harness.state().error, None);
        Ok(())
    }
}
