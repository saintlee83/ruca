use super::*;
use crate::settings::Pane;
use egui_kittest::kittest::Queryable;
use std::os::unix::fs::PermissionsExt;

fn installed(root: &Path) -> io::Result<Vec<String>> {
    let text = fs::read_to_string(root.join("settings.json"))?;
    let read: serde_json::Value = serde_json::from_str(&text)?;
    let hooks = read["hooks"].as_object();
    Ok(hooks.map_or_else(Vec::new, |h| h.keys().cloned().collect()))
}

#[test]
fn only_events_the_release_knows_are_written() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let count = |version| -> io::Result<usize> {
        apply(root, true, version)?;
        Ok(installed(root)?.len())
    };
    assert_eq!(count(None)?, 5);
    assert_eq!(count(Some((2, 1, 300)))?, CLAUDE_EVENTS.len());
    // Not asked successfully this time: they stay. An older release would refuse them.
    assert_eq!(count(None)?, CLAUDE_EVENTS.len());
    assert_eq!(count(Some((2, 0, 50)))?, 6);
    apply(root, false, None)?;
    assert_eq!(fs::read_to_string(root.join("settings.json"))?, "{}\n");
    assert_eq!(parse("2.1.357 (Claude Code)\n"), Some((2, 1, 357)));
    assert_eq!(parse("npm 11.2.0\n"), None);
    Ok(())
}

#[test]
fn a_conversation_that_branches_off_in_claude_is_told_also_with_hooks_from_before() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("settings.json");
    apply(temp.path(), true, Some((2, 1, 358)))?;
    let now = fs::read_to_string(&path)?;
    let before = now.replace("startup|resume|clear|fork", "startup|resume|clear");
    assert_ne!(before, now);
    fs::write(&path, before)?;
    apply(temp.path(), true, Some((2, 1, 358)))?;
    assert_eq!(fs::read_to_string(&path)?, now);
    Ok(())
}

#[test]
fn a_test_cannot_reach_the_real_config() {
    // The refusal comes before the file is looked at.
    let real = std::env::home_dir().unwrap();
    for path in [
        ".claude/settings.json",
        ".claude/.claude.json",
        ".claude.json",
        ".codex/config.toml",
        ".copilot/hooks/ruca.json",
        ".gemini/settings.json",
    ] {
        let refused = config::update(&real.join(path), |_| panic!("it was read")).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{path}");
    }
    let mut hooks = Hooks::default();
    hooks.start([true; 3], Path::new("/nonexistent"));
    assert_eq!(hooks.roots, [None, None, None]);
}

type Window = egui_kittest::Harness<'static, Desktop>;

fn settle(h: &mut Window) {
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        h.run_steps(2);
        if h.state().agent_hooks.job.is_none() {
            return;
        }
        assert!(Instant::now() < until, "it never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_setting_adds_the_hooks_and_takes_them_out() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let mut h = crate::tests::window(&root)?;
    // Its runtime is only where the login shell looks.
    let claude = root.join("claude");
    let runtime = root.join("claude-runtime");
    fs::write(&claude, "#!/usr/bin/env claude-runtime\n")?;
    fs::write(&runtime, "#!/bin/sh\necho '2.1.357 (Claude Code)'\n")?;
    for program in [&claude, &runtime] {
        fs::set_permissions(program, fs::Permissions::from_mode(0o755))?;
    }
    let mut path = std::ffi::OsString::from(&root);
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    ruca_terminal::agents::set_search_path(path);
    assert_eq!(crate::settings::tool("claude-runtime"), Some(runtime));
    use crate::workbench::tools::{Trouble, trouble};
    assert_eq!(trouble("claude-runtime"), None);
    assert_eq!(trouble("claude-runtime-gone"), Some(Trouble::Missing));
    let broken = root.join("broken-tool");
    fs::write(
        &broken,
        "#!/bin/sh\necho 'no license for Xcode' >&2\nexit 69\n",
    )?;
    fs::set_permissions(&broken, fs::Permissions::from_mode(0o755))?;
    assert_eq!(trouble("broken-tool"), Some(Trouble::License));
    let config = root.join("config");
    fs::create_dir(&config)?;
    fs::write(config.join("settings.json"), "{ broken")?;
    let app = h.state_mut();
    let script = app.store.profile_dir().join("agent-hooks/status.sh");
    let path = claude.to_str().unwrap().to_owned();
    assert!(app.settings.agent_status_hooks, "on by default, as in Orca");
    app.agent_hooks.roots[0] = Some(config.clone());
    app.page = crate::Page::Settings;
    app.settings_pane = Pane::Agents;
    h.state_mut().installed_agents.clear();
    settle(&mut h);
    assert!(!script.exists(), "no Claude, no hooks");
    let plugin = script.with_file_name("opencode.js");
    assert!(plugin.exists(), "OpenCode has its own");
    let app = h.state_mut();
    app.settings.agent_paths.insert(CLAUDE.into(), path);
    settle(&mut h);
    h.get_by_label_contains("which was left as it is");
    assert_eq!(
        fs::read_to_string(config.join("settings.json"))?,
        "{ broken"
    );
    fs::write(config.join("settings.json"), "{}")?;
    h.get_by_label(LABEL).click();
    settle(&mut h);
    assert!(!script.exists() && !plugin.exists());
    assert_eq!(fs::read_to_string(config.join("settings.json"))?, "{}");
    assert!(
        h.query_by_label_contains("which was left as it is")
            .is_none()
    );
    h.get_by_label(LABEL).click();
    settle(&mut h);
    assert!(script.exists());
    assert_eq!(installed(&config)?.len(), CLAUDE_EVENTS.len());
    // Closed before the removal: the next start makes up for it, and only then.
    let mut next = Hooks::default();
    next.start([false; 3], h.state().store.profile_dir());
    assert_eq!(next.applied, [None; 3]);
    // While another agent has its hooks, one that is hidden may be in use by another profile.
    next.start([false, true, false], h.state().store.profile_dir());
    assert_eq!(next.applied, [Some(false), None, Some(false)]);
    // An agent hidden from Ruca has none, as in Orca.
    let app = h.state_mut();
    app.agent_preferences
        .disabled_tui_agents
        .insert(CLAUDE.into());
    settle(&mut h);
    assert!(installed(&config)?.is_empty() && plugin.exists());
    let app = h.state_mut();
    app.agent_preferences
        .disabled_tui_agents
        .insert(OPENCODE.into());
    settle(&mut h);
    assert!(!plugin.exists());
    next.start([false; 3], h.state().store.profile_dir());
    assert_eq!(next.applied, [Some(false); 3]);
    Ok(())
}

#[test]
fn copilot_and_gemini_follow_the_setting_and_not_each_other() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let mut h = crate::tests::window(&root)?;
    let folder = |name: &str| root.join(name);
    fs::create_dir(folder("gemini"))?;
    fs::write(folder("gemini/settings.json"), "{ broken")?;
    let app = h.state_mut();
    app.page = crate::Page::Settings;
    app.settings_pane = Pane::Agents;
    app.installed_agents.clear();
    app.agent_hooks.roots = ["claude", "copilot", "gemini"].map(|name| Some(folder(name)));
    // Neither is started to ask for its version.
    for agent in [COPILOT, GEMINI] {
        let path = "/nonexistent/agent".to_owned();
        app.settings.agent_paths.insert(agent.into(), path);
    }
    let script = app.store.profile_dir().join("agent-hooks/status.sh");
    let copilot = folder("copilot/hooks/ruca.json");
    settle(&mut h);
    h.get_by_label_contains("which was left as it is");
    assert!(copilot.exists() && script.exists());
    assert!(!folder("claude").exists(), "it is not installed");
    let hide = |h: &mut Window, agent: &str| {
        let hidden = &mut h.state_mut().agent_preferences.disabled_tui_agents;
        hidden.insert(agent.into());
        settle(h);
    };
    fs::write(folder("gemini/settings.json"), "{}")?;
    h.get_by_label(LABEL).click();
    settle(&mut h);
    assert!(!copilot.exists() && !script.exists());
    h.get_by_label(LABEL).click();
    settle(&mut h);
    assert!(copilot.exists());
    assert_eq!(installed(&folder("gemini"))?.len(), gemini::EVENTS.len());
    hide(&mut h, COPILOT);
    assert!(!copilot.exists() && script.exists());
    assert_eq!(installed(&folder("gemini"))?.len(), gemini::EVENTS.len());
    hide(&mut h, GEMINI);
    assert!(installed(&folder("gemini"))?.is_empty() && !script.exists());
    Ok(())
}
