use super::*;
use crate::{right_sidebar::RowAsk, settings::Pane, state::Settings, tabs::Tabs, tests::window};
use egui::{Key, Modifiers, accesskit::Role};
use egui_kittest::kittest::Queryable;
use std::fs;

const TERMINAL: &str = "com.apple.Terminal";
type Request = (&'static str, Vec<OsString>);

fn take(ctx: &egui::Context) -> Option<Request> {
    ctx.data_mut(|data| data.remove_temp::<Request>(egui::Id::new("test-terminal-app")))
}

fn assert_folder(ctx: &egui::Context, cwd: &Path) {
    let (name, args) = take(ctx).expect("one external request");
    assert_eq!(name, "Terminal.app");
    assert_eq!(args.len(), 3);
    assert_eq!(args[0], "-a");
    assert!(Path::new(&args[1]).ends_with("Terminal.app"));
    assert_eq!(&args[2], &cwd.join("").into_os_string());
}

#[test]
fn the_macos_picker_finds_terminal_and_remembers_the_app_independently_of_the_shell()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let legacy: Settings =
        serde_json::from_str(r#"{"terminal_shell":"/bin/zsh","shell_arguments":"-l"}"#)?;
    assert!(legacy.terminal_application.is_empty());
    let app = h.state_mut();
    app.settings = legacy;
    app.open_settings(&ctx, Some(Pane::General));
    app.settings_search = "WezTerm".into();
    h.run_steps(4);
    h.get_by_label(LABEL).click();
    h.run_steps(4);
    assert_eq!(h.state().settings_pane, Pane::Terminal);
    h.get_all_by_role(Role::ComboBox).next().unwrap().click();
    h.run_steps(4);
    for app in APPS {
        let expected = match app.installed() {
            Some(_) => app.name.to_owned(),
            None => format!("{} (not installed)", app.name),
        };
        h.get_by_label(&expected);
    }
    h.get_by_label("Terminal.app").click();
    h.run_steps(3);
    assert_eq!(h.state().settings.terminal_application, TERMINAL);
    h.state_mut().save_state(&ctx);
    let restored = Desktop::new(crate::Store::new(root.path().join("state")))?;
    assert_eq!(restored.settings.terminal_application, TERMINAL);
    assert_eq!(restored.settings.terminal_shell, "/bin/zsh");
    assert_eq!(restored.settings.shell_arguments, "-l");

    // Follow the chosen setting through the real window command. Only the
    // operating-system dispatch at the end of this path is recorded.
    h.get_by_label("Back to app").click();
    h.run_steps(4);
    let path = h.state().workspace.clone().unwrap();
    let count = h.state().benches[&path].list.len();
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    h.run_steps(4);
    assert_folder(&ctx, &path);
    assert_eq!(h.state().benches[&path].list.len(), count);
    assert!(h.state().session_starts.is_empty());
    h.state_mut().open_settings(&ctx, Some(Pane::Terminal));
    h.run_steps(4);
    h.get_all_by_role(Role::ComboBox).next().unwrap().click();
    h.run_steps(4);
    h.get_by_label(BUILT_IN).click();
    h.run_steps(3);
    assert!(h.state().settings.terminal_application.is_empty());
    Ok(())
}

#[test]
fn each_launcher_passes_one_literal_working_directory_and_never_a_shell_command() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let cwd = root.path().join("작업 폴더 '🦀' ; $(echo) --args #1");
    fs::create_dir(&cwd)?;
    let bundle = Path::new("/Applications/Example Terminal.app");
    for item in APPS {
        let command = item.command(bundle, &cwd)?;
        assert_eq!(command.get_program(), "/usr/bin/open");
        let mut expected = vec![OsString::from("-a"), bundle.as_os_str().to_owned()];
        match item.name {
            "Terminal.app" | "iTerm2" | "Warp" => expected.push(cwd.join("").into_os_string()),
            "Ghostty" => {
                expected.extend(
                    [
                        "-n",
                        "--args",
                        "--window-save-state=never",
                        "--initial-window=true",
                    ]
                    .map(OsString::from),
                );
                expected.push(format!("--working-directory={}", cwd.display()).into());
            }
            "WezTerm" => {
                expected.extend(["-n", "--args", "start", "--cwd"].map(OsString::from));
                expected.push(cwd.as_os_str().to_owned());
            }
            "kitty" => {
                expected.extend(
                    ["-n", "--args", "--session", "none", "--working-directory"]
                        .map(OsString::from),
                );
                expected.push(cwd.as_os_str().to_owned());
            }
            "Alacritty" => {
                expected.extend(["-n", "--args", "--working-directory"].map(OsString::from));
                expected.push(cwd.as_os_str().to_owned());
            }
            _ => unreachable!(),
        }
        assert_eq!(command.get_args().collect::<Vec<_>>(), expected);
    }
    Ok(())
}

#[test]
fn new_terminal_from_the_menu_shortcut_explorer_picker_history_or_landing_preserves_tabs()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let path = h.state().workspace.clone().unwrap();
    let sub = path.join("한글 'folder'");
    fs::create_dir(&sub)?;
    let app = h.state_mut();
    app.settings.terminal_application = TERMINAL.into();
    app.settings.terminal_shell = root.path().join("missing-shell").display().to_string();
    let count = app.benches[&path].list.len();
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    h.run_steps(3);
    assert_folder(&ctx, &path);
    h.get_by_label("New tab").click();
    h.run_steps(3);
    h.get_by_label("New Terminal").click();
    h.run_steps(4);
    assert_folder(&ctx, &path);
    h.state_mut()
        .explorer_action(&ctx, &path, RowAsk::Terminal(sub.clone()));
    assert_folder(&ctx, &sub);
    h.state_mut()
        .open_agent_launch_in_group(path.clone(), false);
    h.run_steps(4);
    h.get_by_label("Blank Terminal").click();
    h.run_steps(3);
    assert_folder(&ctx, &path);
    h.state_mut().history_open = Some((path.clone(), false));
    h.run_steps(4);
    h.get_by_label("Shell").click();
    h.run_steps(3);
    assert_folder(&ctx, &path);
    assert!(h.state().history_open.is_none());
    assert_eq!(h.state().benches[&path].list.len(), count);
    assert!(h.state().session_starts.is_empty());
    h.state_mut().benches.insert(path.clone(), Tabs::default());
    h.run_steps(4);
    h.get_by_label("Terminal").click();
    h.run_steps(3);
    assert_folder(&ctx, &path);
    assert!(h.state().benches[&path].list.is_empty());
    assert!(h.state().session_starts.is_empty());
    Ok(())
}

#[test]
fn managed_shells_keep_their_launch_path_and_unavailable_targets_do_not_start_sessions()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.settings.terminal_shell = root.path().join("absent").display().to_string();
    app.new_terminal_in_group(&ctx, path.clone(), false);
    assert!(app.error.take().unwrap().contains("Shell not found"));
    app.settings.terminal_application = TERMINAL.into();
    app.start_session(
        &ctx,
        path.clone(),
        vec![],
        Some((ruca_sessions::Uuid::new_v4(), false)),
    );
    assert!(app.error.take().unwrap().contains("Shell not found"));
    let mut tabs = Tabs::default();
    tabs.initial_shell = true;
    app.benches.insert(path.clone(), tabs);
    app.activate_initial_terminal(&ctx, Desktop::start_terminal);
    assert!(app.error.take().unwrap().contains("Shell not found"));
    app.new_terminal_in_group(&ctx, path.join("notes"), false);
    assert!(app.error.take().unwrap().contains("folder is unavailable"));
    app.settings.terminal_application = "/Applications/untrusted.app".into();
    app.new_terminal_in_group(&ctx, path.clone(), false);
    assert!(app.error.take().unwrap().contains("Settings → Terminal"));
    assert!(take(&ctx).is_none());
    assert!(app.benches[&path].list.is_empty());
    assert!(app.session_starts.is_empty());
    Ok(())
}
