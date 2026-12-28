use super::super::{TEMPLATES, tests::setup};
use crate::unsent::tests::asked;

#[test]
fn a_new_bot_is_asked_about_once_its_role_is_the_owner_s_own() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, ..) = setup(root.path())?;
    h.state_mut().create_bot(None);
    let (name, _, purpose) = TEMPLATES[0];
    let bot = h.state_mut().new_bot.as_mut().unwrap();
    bot.name = name.into();
    assert!(asked(&h).is_empty(), "a name alone");
    let change = |h: &mut super::super::tests::Window, text: String| {
        h.state_mut().new_bot.as_mut().unwrap().purpose = text;
        asked(h)
    };
    assert!(change(&mut h, " \n".into()).is_empty());
    assert!(change(&mut h, purpose.into()).is_empty(), "a template");
    let own = change(&mut h, format!("{purpose} And more."));
    assert_eq!(own, [format!("Bot: {name}")]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_bot_on_a_silent_disk_is_made_later_and_not_after_the_dialog_closed() -> std::io::Result<()> {
    use super::super::tests::pressed_at_once;
    use crate::reach::{
        GLANCE,
        tests::{Away, profile},
    };
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_sessions::chat::Provider;
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha"], "alpha")?;
    let mut app = crate::Desktop::new(store)?;
    // An agent that does nothing.
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin)?;
    std::fs::write(bin.join("codex"), "#!/bin/sh\n")?;
    std::fs::set_permissions(bin.join("codex"), std::fs::Permissions::from_mode(0o755))?;
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    let path = app.workspace.clone().unwrap();
    let mut h = Harness::builder()
        .with_size(eframe::egui::vec2(1000., 900.))
        .build_state(|ctx, app: &mut crate::Desktop| app.new_bot_dialog(ctx), app);
    crate::configure_style(&h.ctx);
    let away = Away::new(&path)?;
    GLANCE.set(Duration::ZERO);
    let ask = |h: &mut Harness<'static, crate::Desktop>, name: &str| {
        h.state_mut().create_bot(Some(Provider::Codex));
        let draft = h.state_mut().new_bot.as_mut().unwrap();
        (draft.name, draft.purpose) = (name.into(), "Looks".into());
        h.run_steps(3);
        pressed_at_once(h, "Create");
        h.get_by_label("Creating…");
    };
    ask(&mut h, "Closed");
    pressed_at_once(&mut h, "Cancel");
    assert!(h.state().new_bot.is_none());
    ask(&mut h, "Kept");
    away.end()?;
    let until = Instant::now() + Duration::from_secs(60);
    while h.state().new_bot.is_some() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    crate::job::calm::settle(&mut h);
    let bots = h.state().sessions.chats()?.bots()?;
    let names: Vec<_> = bots.iter().map(|bot| &bot.role.name).collect();
    assert_eq!(names, ["Kept"]);
    Ok(())
}
