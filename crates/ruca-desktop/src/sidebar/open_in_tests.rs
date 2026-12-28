use super::*;
use crate::login_path::tests::alone;
use ruca_sessions::chat::shell_env;
use std::time::{Duration, Instant};

#[test]
fn an_editor_and_a_custom_command_are_found_where_the_login_shell_looks() -> io::Result<()> {
    let name = "sidebar::open_in_tests::an_editor_and_a_custom_command_are_found_where_the_login_shell_looks";
    let Some(alone) = alone(name)? else {
        return Ok(());
    };
    // Each writes down how it was called, whole or not at all.
    let editor = |name: &str| {
        let got = format!("\"$RUCA_LOGIN_PATH_TEST/got-{name}\"");
        let script = format!(
            "#!/bin/sh\n[ -n \"$1\" ] || exit 0\nprintf '<%s>' \"$@\" >{got}.part\nmv {got}.part {got}\n"
        );
        alone.program(&format!("shell-bin/{name}"), &script)
    };
    editor("code")?;
    editor("my-editor")?;
    alone.plant(&["code", "my-editor", "cursor"])?;
    let file = alone.root.join("project/it's a file");
    std::fs::write(&file, "")?;
    std::fs::create_dir(alone.root.join("project/.git"))?;
    let got = |name: &str| {
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            if let Ok(got) = std::fs::read_to_string(alone.root.join(format!("got-{name}"))) {
                return got;
            }
            assert!(Instant::now() < until, "{name} was not started");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let ctx = egui::Context::default();
    assert!(editors().is_empty(), "the system has none");
    shell_env::read(|| {});
    assert!(editors().is_empty());
    // It waits for the shell, as its command is only known there.
    launch_command(&ctx, "my-editor --new", &file);
    alone.open_gate()?;
    assert_eq!(got("my-editor"), format!("<--new><{}>", file.display()));
    assert!(editors().contains(&("VS Code", "code")));
    open_in_editor(&ctx, "code", &file);
    assert_eq!(got("code"), format!("<{}>", file.display()));
    alone.nothing_planted_ran();

    // One that was installed since shows after another reading, though the PATH is the same.
    let mut h = crate::tests::window(&alone.root.join("home"))?;
    assert!(!editors().contains(&("Zed", "zed")));
    editor("zed")?;
    assert!(!editors().contains(&("Zed", "zed")));
    shell_env::read(|| {});
    assert!(shell_env::settle());
    h.run_steps(1);
    assert!(editors().contains(&("Zed", "zed")));
    Ok(())
}

#[test]
fn the_rows_of_an_open_menu_stay_while_the_login_shell_is_read() -> io::Result<()> {
    use egui_kittest::kittest::Queryable;
    let name =
        "sidebar::open_in_tests::the_rows_of_an_open_menu_stay_while_the_login_shell_is_read";
    let Some(alone) = alone(name)? else {
        return Ok(());
    };
    alone.program("shell-bin/code", "#!/bin/sh\n")?;
    let mut h = egui_kittest::Harness::new_ui_state(
        |ui, open: &mut bool| {
            if *open {
                open_in_menu(ui, Path::new("/"));
            }
        },
        true,
    );
    h.run_steps(2);
    assert!(h.query_by_label("VS Code").is_none());
    shell_env::read(|| {});
    alone.open_gate()?;
    assert!(shell_env::settle());
    h.run_steps(3);
    assert!(h.query_by_label("VS Code").is_none());
    *h.state_mut() = false;
    h.run_steps(2);
    *h.state_mut() = true;
    h.run_steps(2);
    assert!(h.query_by_label("VS Code").is_some());
    Ok(())
}
