use super::*;
use std::fs;

/// The folders a skill can be copied into, below `root`, each with its readers.
fn offered(own: &Own, project: &Project, root: &Path) -> Vec<String> {
    let targets = own.targets(project).into_iter();
    let row = |(place, readers): (Place, Vec<Provider>)| {
        let path = place.path();
        let path = path.strip_prefix(root).unwrap();
        format!("{} {readers:?}", crate::slash_path(path))
    };
    targets.map(row).collect()
}

#[test]
fn a_copy_goes_where_its_agents_read_it_once() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = canonical_path(root.path())?;
    let work = root.join("repo/app");
    fs::create_dir_all(root.join("repo/.git"))?;
    fs::create_dir_all(&work)?;
    let mut own = Own::at(&root.join("home"));
    let project = Project::of(&work, own.home.as_deref());
    // Nothing goes above the workspace, though it is read there.
    let of_project = [
        "repo/app/.claude/skills [Claude, Copilot, OpenCode]",
        "repo/app/.codex/skills [Codex]",
        "repo/app/.agents/skills [Codex, Copilot, OpenCode, Gemini]",
    ];
    let usual = [
        "home/.claude/skills [Claude, OpenCode]",
        "home/.codex/skills [Codex]",
        "home/.agents/skills [Codex, Copilot, OpenCode, Gemini]",
    ];
    let all = |user: &[&'static str]| [user, &of_project].concat();
    assert_eq!(offered(&own, &project, &root), all(&usual));

    // An agent whose moved folder leaves the shared one out has a place of its own.
    own.copilot = Some(root.join("pilot"));
    own.gemini = Some(root.join("gem"));
    own.claude = Some(root.join("claude"));
    let moved = [
        "claude/skills [Claude]",
        "home/.codex/skills [Codex]",
        "pilot/skills [Copilot]",
        "home/.agents/skills [Codex, OpenCode]",
        "gem/.agents/skills [Gemini]",
    ];
    assert_eq!(offered(&own, &project, &root), all(&moved));

    // A relative folder is another one wherever the agent runs.
    own.copilot = Some("pilot".into());
    own.gemini = Some("gem".into());
    own.claude = Some("claude".into());
    let left = [
        "home/.codex/skills [Codex]",
        "home/.agents/skills [Codex, OpenCode]",
    ];
    assert_eq!(offered(&own, &project, &root), all(&left));
    Ok(())
}

#[test]
fn open_code_reads_its_folders_wherever_they_are_put() {
    let root = Path::new(if cfg!(windows) { r"C:\r" } else { "/r" });
    let own = Own {
        config: Some(root.join("config")),
        open_code: Some(root.join("more")),
        ..Own::at(&root.join("home"))
    };
    let places = own.places(Provider::OpenCode, &Project::default());
    let below = |place: &Place| {
        let path = place.path();
        crate::slash_path(path.strip_prefix(root).unwrap()).to_string()
    };
    assert_eq!(
        places.iter().map(below).collect::<Vec<_>>(),
        [
            "config/opencode/skills",
            "config/opencode/skill",
            "more/skills",
            "more/skill",
            "home/.opencode/skills",
            "home/.opencode/skill",
            "home/.claude/skills",
            "home/.agents/skills",
        ]
    );
}
