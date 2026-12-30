use super::*;
use std::{fs, io};
use unicode_normalization::UnicodeNormalization;

struct Folders {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Folders {
    /// A home folder and a repository.
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fs::create_dir_all(root.join("home"))?;
        fs::create_dir_all(root.join("repo/.git"))?;
        Ok(Self { _temp: temp, root })
    }

    fn write(&self, path: &str, text: &str) -> io::Result<PathBuf> {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, text)?;
        Ok(path)
    }

    fn skill(&self, folder: &str, name: &str) -> io::Result<PathBuf> {
        let head = format!("---\nname: {name}\ndescription: About {name}\n---\nDo it.\n");
        self.write(&format!("{folder}/SKILL.md"), &head)
    }

    fn offers(&self, agent: Provider, workspace: &str) -> Vec<Offer> {
        self.of_bot(agent, workspace, None)
    }

    fn of_bot(&self, agent: Provider, workspace: &str, bot: Option<&str>) -> Vec<Offer> {
        let own = Own::at(&self.root.join("home"));
        let bot = bot.map(|folder| self.root.join(folder));
        offers(agent, &own, &self.root.join(workspace), bot)
    }

    /// What is written for each at the start of a message.
    fn texts(&self, agent: Provider, workspace: &str) -> Vec<String> {
        let offers = self.offers(agent, workspace);
        offers.iter().map(|offer| offer.text(true)).collect()
    }
}

/// The rows as the list shows them.
fn rows(offers: &[Offer]) -> Vec<String> {
    let row = |offer: &Offer| {
        let (name, about) = offer.row(false);
        format!("{name} {about}")
    };
    offers.iter().map(row).collect()
}

#[test]
fn a_bot_s_own_skills_are_asked_for_as_its_agent_knows_them() -> io::Result<()> {
    let f = Folders::new()?;
    f.skill("profile/bot/skills/pdf", "pdf")?;
    f.skill("profile/bot/skills/lint", "lint")?;
    f.skill("profile/another/skills/zip", "zip")?;
    f.skill("repo/.claude/skills/lint", "lint")?;
    let bot = Some("profile/bot/skills");
    let texts = |agent, bot| -> Vec<_> {
        let offers = f.of_bot(agent, "repo", bot);
        offers.iter().map(|offer| offer.text(true)).collect()
    };
    let claude = ["/lint", "/ruca-bot:lint", "/ruca-bot:pdf"];
    assert_eq!(texts(Provider::Claude, bot), claude);
    assert_eq!(texts(Provider::Copilot, bot), ["/lint", "/pdf"]);
    let words = ["Use the lint skill", "Use the pdf skill"];
    assert_eq!(texts(Provider::OpenCode, bot), words);
    assert_eq!(texts(Provider::Codex, bot), ["$lint", "$pdf"]);
    assert_eq!(
        texts(Provider::Gemini, bot),
        ["Review ruca-bot:lint…", "Review ruca-bot:pdf…"]
    );
    let offers = f.of_bot(Provider::Claude, "repo", bot);
    assert_eq!(rows(&offers)[2], "/ruca-bot:pdf Skill · About pdf");
    assert_eq!(texts(Provider::Claude, None), ["/lint"]);
    // A bot without any has no folder.
    assert_eq!(
        texts(Provider::Claude, Some("profile/new/skills")),
        ["/lint"]
    );
    Ok(())
}

#[test]
fn claude_s_commands_have_the_names_and_the_words_claude_gives_them() -> io::Result<()> {
    let f = Folders::new()?;
    let commands = "repo/.claude/commands";
    f.write(
        &format!("{commands}/deploy.md"),
        "---\ndescription: \"Deploys: the app\"\nargument-hint: [stage]\n---\nDeploy $1\n",
    )?;
    f.write(
        &format!("{commands}/front/deep/page.md"),
        "\n# A new page\nText",
    )?;
    f.write(
        &format!("{commands}/한글.md"),
        "---\ndescription: |\n  두\n  줄\n---\n",
    )?;
    f.write(&format!("{commands}/open.md"), "---\nname: x\nNo end\n")?;
    f.write(&format!("{commands}/empty.md"), "")?;
    // One command, with files of its own.
    f.write(&format!("{commands}/pack/SKILL.md"), "Packs")?;
    f.write(&format!("{commands}/pack/parts.md"), "")?;
    f.write(&format!("{commands}/pack/more/in.md"), "")?;
    f.write(&format!("{commands}/node_modules/left/README.md"), "")?;
    // Nothing Claude would run. Whatever is no yes is a no to it.
    for (at, no) in ["\"false\"", "no", "off", "0"].iter().enumerate() {
        let head = format!("---\nuser-invocable: {no}\n---\n");
        f.write(&format!("{commands}/quiet{at}.md"), &head)?;
    }
    f.write(
        &format!("{commands}/told.md"),
        "---\nuser-invocable: Yes # by hand\n---\n",
    )?;
    for name in ["two words.md", "BIG.MD", "notes.txt", ".hidden.md"] {
        f.write(&format!("{commands}/{name}"), "")?;
    }
    assert_eq!(
        rows(&f.offers(Provider::Claude, "repo")),
        [
            "/deploy [stage] Command · Deploys: the app",
            "/empty Command",
            "/front:deep:page Command · A new page",
            "/open Command · name: x",
            "/pack Command · Packs",
            "/pack:more:in Command",
            "/told Command",
            "/한글 Command · 두 줄",
        ]
    );
    Ok(())
}

#[test]
fn the_one_claude_runs_is_offered_with_where_it_is_from() -> io::Result<()> {
    let f = Folders::new()?;
    // The user's own before the project's, a skill before a command, the nearest folder first.
    f.skill("home/.claude/skills/ship", "ship")?;
    f.skill("repo/.claude/skills/ship", "ship")?;
    f.write("repo/.claude/commands/ship.md", "Command")?;
    f.write("repo/.claude/commands/note.md", "From the top")?;
    f.write("repo/app/.claude/commands/note.md", "From the app")?;
    f.write("home/.claude/commands/mine.md", "Mine")?;
    // Its folder is a name too, for a name Claude does not take.
    f.skill("repo/.claude/skills/plain", "bad name")?;
    // Only the first level holds skills, and what is above the repository is not its.
    f.skill("repo/.claude/skills/group/inner", "inner")?;
    f.write(".claude/commands/above.md", "")?;
    let app = rows(&f.offers(Provider::Claude, "repo/app"));
    assert_eq!(
        app,
        [
            "/mine Command · Mine",
            "/note Command in app/.claude/commands/note.md · From the app",
            "/plain Skill · About bad name",
            "/ship Skill in ~/.claude/skills/ship · About ship",
        ]
    );
    // The home folder opened as a workspace has only what is the user's.
    assert_eq!(f.texts(Provider::Claude, "home"), ["/mine", "/ship"]);
    // What is switched off stays off, and is not replaced by another of its name.
    f.write(
        "home/.claude/settings.json",
        r#"{"skillOverrides":{"ship":"off","mine":"off","note":"off"}}"#,
    )?;
    f.write(
        "repo/app/.claude/settings.local.json",
        r#"{"skillOverrides":{"mine":"on"}}"#,
    )?;
    assert_eq!(f.texts(Provider::Claude, "repo/app"), ["/mine", "/plain"]);
    Ok(())
}

#[test]
fn claude_goes_by_the_folder_of_a_skill_and_not_by_the_name_in_it() -> io::Result<()> {
    let f = Folders::new()?;
    // `/ship` is the second one, whatever the first one says.
    f.skill("home/.claude/skills/one", "ship")?;
    f.skill("repo/.claude/skills/ship", "other")?;
    f.skill("repo/.claude/skills/two words", "words")?;
    f.skill("repo/.claude/skills/off", "on")?;
    f.write(
        "home/.claude/settings.json",
        r#"{"skillOverrides":{"off":"off","ship":"user-invocable-only","words":"name-only"}}"#,
    )?;
    let found = f.offers(Provider::Claude, "repo");
    assert_eq!(
        rows(&found),
        [
            "/one Skill · About ship",
            "/ship Skill · About other",
            "/words Skill · About words",
        ]
    );
    // Only the user can call this one, so within a text it is none.
    assert!(found[0].inner && !found[1].inner);
    Ok(())
}

#[test]
fn a_skill_that_waits_for_its_files_is_none_yet() -> io::Result<()> {
    let f = Folders::new()?;
    let waits = [
        "src/**",
        "\n- \"src/**\"",
        "\n  - '**'\n  - src/**",
        "[src/*.rs]",
    ];
    let paths = ["\"**\"", "[]", "\n- '**'"];
    for (at, paths) in waits.iter().chain(&paths).enumerate() {
        let head = format!("---\ndescription: x\npaths: {paths}\n---\n");
        f.write(&format!("repo/.claude/skills/s{at}/SKILL.md"), &head)?;
        // It leaves its name to another one until then.
        f.write(&format!("repo/.claude/commands/s{at}.md"), &head)?;
    }
    let found = f.offers(Provider::Claude, "repo");
    let skills: Vec<_> = found.iter().map(|offer| offer.skill).collect();
    assert_eq!(skills, [false, false, false, false, true, true, true]);
    Ok(())
}

#[test]
fn a_bare_repository_has_no_main_checkout_beside_it() -> io::Result<()> {
    let f = Folders::new()?;
    for (bare, tree) in [("bare/foo.git", "bare/tree"), ("proj/.bare", "proj/tree")] {
        let own = f.root.join(bare).join("worktrees/tree");
        f.write(&format!("{bare}/worktrees/tree/commondir"), "../..\n")?;
        f.write(
            &format!("{tree}/.git"),
            &format!("gitdir: {}\n", own.display()),
        )?;
    }
    f.write("proj/.git", "gitdir: ./.bare\n")?;
    f.write("bare/.claude/commands/beside.md", "")?;
    f.write("proj/.claude/commands/beside.md", "")?;
    assert!(f.texts(Provider::Claude, "bare/tree").is_empty());
    assert!(f.texts(Provider::Claude, "proj/tree").is_empty());
    Ok(())
}

#[test]
fn a_linked_worktree_without_commands_has_those_of_the_main_checkout() -> io::Result<()> {
    let f = Folders::new()?;
    f.write("repo/.claude/commands/ship.md", "")?;
    f.skill("repo/.claude/skills/pdf", "pdf")?;
    let main = f.root.join("repo/.git/worktrees/tree");
    f.write("repo/.git/worktrees/tree/commondir", "../..\n")?;
    f.write("tree/.git", &format!("gitdir: {}\n", main.display()))?;
    assert_eq!(f.texts(Provider::Claude, "tree"), ["/pdf", "/ship"]);
    f.write("tree/.claude/commands/own.md", "")?;
    assert_eq!(f.texts(Provider::Claude, "tree"), ["/own", "/pdf"]);
    Ok(())
}

#[test]
fn a_claude_plugin_puts_its_name_in_front() -> io::Result<()> {
    let f = Folders::new()?;
    let plugin = f.root.join("home/.claude/plugins/cache/docs");
    let at = "home/.claude/plugins/cache/docs";
    f.write(
        &format!("{at}/.claude-plugin/plugin.json"),
        r#"{"name":"papers"}"#,
    )?;
    f.skill(&format!("{at}/skills/pdf"), "pdf")?;
    f.write(&format!("{at}/commands/make/index.md"), "Index")?;
    let installed = serde_json::json!({"plugins": {
        "docs@market": [{"scope": "user", "installPath": plugin}]}});
    f.write(
        "home/.claude/plugins/installed_plugins.json",
        &installed.to_string(),
    )?;
    assert!(f.texts(Provider::Claude, "repo").is_empty());
    f.write(
        "home/.claude/settings.json",
        r#"{"enabledPlugins":{"docs@market":true}}"#,
    )?;
    let found = ["/papers:make:index", "/papers:pdf"];
    assert_eq!(f.texts(Provider::Claude, "repo"), found);

    // What its manifest names takes the place of the usual folder of commands.
    f.write(
        &format!("{at}/.claude-plugin/plugin.json"),
        r#"{"name":"papers","commands":["./extra.md","./more","../outside","./gone"]}"#,
    )?;
    f.write(&format!("{at}/extra.md"), "Extra")?;
    f.write(&format!("{at}/more/pdf.md"), "Made")?;
    f.write("home/.claude/plugins/cache/outside/x.md", "")?;
    // The settings for skills are for the user's own, and here a command comes first.
    f.write(
        "home/.claude/settings.json",
        r#"{"enabledPlugins":{"docs@market":true},"skillOverrides":{"papers:extra":"off"}}"#,
    )?;
    let place = "~/.claude/plugins/cache/docs/more/pdf.md";
    assert_eq!(
        rows(&f.offers(Provider::Claude, "repo")),
        [
            "/papers:extra Command · Extra".to_owned(),
            format!("/papers:pdf Command in {place} · Made"),
        ]
    );
    Ok(())
}

#[test]
fn a_claude_plugin_that_is_a_skill_has_its_own_name_twice() -> io::Result<()> {
    let f = Folders::new()?;
    let at = "home/.claude/plugins/cache/lone/1.2.3";
    f.write(
        &format!("{at}/.claude-plugin/plugin.json"),
        r#"{"name":"lone"}"#,
    )?;
    f.write(&format!("{at}/SKILL.md"), "Does it")?;
    let installed = serde_json::json!({"plugins": {
        "lone@market": [{"scope": "user", "installPath": f.root.join(at)}]}});
    f.write(
        "home/.claude/plugins/installed_plugins.json",
        &installed.to_string(),
    )?;
    f.write(
        "home/.claude/settings.json",
        r#"{"enabledPlugins":{"lone@market":true}}"#,
    )?;
    assert_eq!(f.texts(Provider::Claude, "repo"), ["/lone:lone"]);
    f.skill(at, "alone")?;
    assert_eq!(f.texts(Provider::Claude, "repo"), ["/lone:alone"]);
    Ok(())
}

#[test]
fn a_foreign_text_is_one_short_line_and_a_name_hides_nothing() -> io::Result<()> {
    let f = Folders::new()?;
    let long = "x".repeat(500);
    let text = format!(
        "---\ndescription: \"a\u{202e}b\u{200b}\\tc \u{e0041} {long}\"\nargument-hint: {long}\n---\n"
    );
    f.write("repo/.claude/commands/long.md", &text)?;
    f.skill("repo/.claude/skills/good", "tag\u{e0041}ged")?;
    #[cfg(unix)]
    f.write("repo/.claude/commands/turned\u{202e}dm.md", "")?;
    f.write("repo/.claude/commands/huge.md", &"---\n".repeat(200_000))?;
    fs::write(f.root.join("repo/.claude/commands/bytes.md"), [0xff, 0xfe])?;
    let found = f.offers(Provider::Claude, "repo");
    let names: Vec<_> = found.iter().map(|offer| &*offer.name).collect();
    assert_eq!(names, ["good", "huge", "long"]);
    let about = found[2].about.as_deref().unwrap();
    assert!(about.starts_with("ab c xxx") && about.ends_with("x…"));
    assert_eq!(about.chars().count(), ABOUT + 1);
    assert_eq!(found[2].hint.as_deref().unwrap().chars().count(), HINT + 1);
    Ok(())
}

#[test]
fn thousands_of_files_are_read_up_to_a_limit() -> io::Result<()> {
    let f = Folders::new()?;
    for n in 0..TAKEN + 50 {
        f.write(&format!("repo/.claude/commands/many/c{n}.md"), "")?;
        // These do not count.
        f.write(&format!("home/.claude/commands/node_modules/p{n}.md"), "")?;
    }
    f.write("home/.claude/commands/mine.md", "")?;
    f.write("home/.claude/commands/own/last.md", "")?;
    let found = f.texts(Provider::Claude, "repo");
    assert_eq!(found.len(), TAKEN + 2);
    assert_eq!(found[TAKEN..], ["/mine", "/own:last"]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_leads_nowhere_outside_the_repository_or_the_home_folder() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let f = Folders::new()?;
    f.write("outside/secret.md", "Secret")?;
    f.skill("outside/skill", "secret")?;
    f.write("repo/docs/inside.md", "")?;
    f.skill("home/dotfiles/pdf", "pdf")?;
    let at = |path: &str| f.root.join(path);
    for folder in [
        "repo/.claude/commands",
        "repo/.claude/skills",
        "home/.claude/skills",
    ] {
        fs::create_dir_all(at(folder))?;
    }
    symlink(at("outside/secret.md"), at("repo/.claude/commands/a.md"))?;
    symlink(at("outside"), at("repo/.claude/commands/b"))?;
    symlink(at("outside/skill"), at("repo/.claude/skills/c"))?;
    symlink(at("home/dotfiles/pdf"), at("repo/.claude/skills/d"))?;
    symlink(at("outside/skill"), at("home/.claude/skills/e"))?;
    // These stay inside, and one leads back above itself.
    symlink("../../docs", at("repo/.claude/commands/docs"))?;
    symlink("..", at("repo/.claude/commands/up"))?;
    symlink(at("home/dotfiles/pdf"), at("home/.claude/skills/pdf"))?;
    // Reading a pipe would wait for its writer.
    let pipe = std::process::Command::new("mkfifo")
        .arg(at("repo/.claude/commands/pipe.md"))
        .status()?;
    assert!(pipe.success());
    assert_eq!(f.texts(Provider::Claude, "repo"), ["/docs:inside", "/pdf"]);
    // Nor when the folder itself is a link.
    fs::remove_dir_all(at("repo/.claude/commands"))?;
    symlink(at("outside"), at("repo/.claude/commands"))?;
    assert_eq!(f.texts(Provider::Claude, "repo"), ["/pdf"]);
    Ok(())
}

#[test]
fn codex_is_asked_by_a_plain_name_or_by_the_file() -> io::Result<()> {
    let f = Folders::new()?;
    f.skill("home/.codex/skills/.system/make", "make")?;
    f.skill("home/.codex/skills/group/plan", "plan")?;
    let mine = f.skill("home/.agents/skills/ship", "ship")?;
    let theirs = f.skill("repo/.agents/skills/ship", "ship")?;
    let hangul = f.skill("repo/.codex/skills/han", "한글")?;
    // `$shell` could be a variable, so Codex leaves it alone.
    let shell = f.skill("repo/.codex/skills/shell", "shell")?;
    f.write(
        "repo/.codex/skills/nameless/SKILL.md",
        "---\ndescription: By its folder\n---\n",
    )?;
    // Codex loads none of these.
    f.write("repo/.codex/skills/bare/SKILL.md", "# Bare\n")?;
    f.skill("repo/.codex/skills/long", &"n".repeat(65))?;
    f.skill("repo/.claude/skills/claude", "claude")?;
    let off = f.skill("repo/.codex/skills/off", "off")?;
    f.skill("repo/.codex/skills/named", "named")?;
    f.write(
        "home/.codex/config.toml",
        &format!(
            "[[skills.config]]\npath = {off:?}\nenabled = false\n
             [[skills.config]]\nname = 'named'\nenabled = false\n"
        ),
    )?;
    let link = |label: &str, file: &Path| {
        let file = ruca_workspace::canonical_path(file).unwrap();
        format!("[${label}]({})", file.display())
    };
    let found = f.offers(Provider::Codex, "repo");
    let texts: Vec<_> = found.iter().map(|offer| offer.text(true)).collect();
    assert_eq!(
        texts,
        [
            "$make".to_owned(),
            "$nameless".into(),
            "$plan".into(),
            link("skill", &shell),
            link("ship", &theirs),
            link("ship", &mine),
            link("skill", &hangul),
        ]
    );
    let shown = rows(&found);
    assert_eq!(shown[2], "$plan Skill · About plan");
    assert_eq!(shown[4], "$ship Skill in .agents/skills/ship · About ship");
    assert_eq!(
        shown[5],
        "$ship Skill in ~/.agents/skills/ship · About ship"
    );
    assert_eq!(shown[6], "$한글 Skill · About 한글");
    // Its own way within a message, too.
    assert_eq!(found[2].text(false), "$plan");
    Ok(())
}

#[test]
fn codex_names_the_plugin_a_repository_is() -> io::Result<()> {
    let f = Folders::new()?;
    f.skill("repo/.agents/skills/ship", "ship")?;
    f.write("repo/.claude-plugin/plugin.json", r#"{"name":"harbour"}"#)?;
    assert_eq!(f.texts(Provider::Codex, "repo"), ["$harbour:ship"]);
    f.write("repo/.claude-plugin/plugin.json", "{}")?;
    assert_eq!(f.texts(Provider::Codex, "repo"), ["$repo:ship"]);
    f.write("repo/.claude-plugin/plugin.json", "broken")?;
    assert_eq!(f.texts(Provider::Codex, "repo"), ["$ship"]);
    Ok(())
}

#[test]
fn the_other_agents_have_the_skills_they_read() -> io::Result<()> {
    let f = Folders::new()?;
    for (folder, name) in [
        ("repo/.claude/skills/shared", "shared"),
        ("repo/.github/skills/hub", "hub"),
        ("repo/.opencode/skills/deep/open", "open"),
        ("repo/.codex/skills/codex", "codex"),
        ("home/.copilot/skills/pilot", "pilot"),
        ("home/.config/opencode/skill/config", "config"),
        ("home/.agents/skills/all", "all"),
        ("home/.claude/skills/mine", "mine"),
        ("home/.agents/skills/shared", "shared"),
    ] {
        f.skill(folder, name)?;
    }
    f.write("repo/.claude/commands/ship.md", "Command")?;
    f.skill("repo/.agents/skills/tale", &"word ".repeat(20))?;
    f.write(
        "repo/.agents/skills/quiet/SKILL.md",
        "---\nname: quiet\ndescription: x\nuser-invocable: false\n---\n",
    )?;
    f.write(
        "home/.copilot/settings.json",
        r#"{"disabledSkills":["hub"]}"#,
    )?;
    let copilot = f.offers(Provider::Copilot, "repo");
    assert_eq!(
        rows(&copilot),
        [
            "/all Skill · About all",
            "/pilot Skill · About pilot",
            "/shared Skill in .claude/skills/shared · About shared",
        ]
    );
    let open = f.offers(Provider::OpenCode, "repo");
    let names: Vec<_> = open.iter().map(|offer| &*offer.name).collect();
    assert_eq!(names, ["all", "config", "mine", "open", "quiet", "shared"]);
    assert_eq!(open[3].text(true), "Use the open skill");
    assert_eq!(open[3].text(false), "the open skill");
    assert_eq!(rows(&open[3..4]), ["open Skill · About open"]);
    // It loads any of two with one name.
    assert_eq!(
        rows(&open[5..]),
        ["shared Skill in .claude/skills/shared or ~/.agents/skills/shared · About shared"]
    );
    Ok(())
}

#[test]
fn an_agent_finds_what_is_at_the_top_of_the_repository_by_its_own_rules() -> io::Result<()> {
    let f = Folders::new()?;
    let folders = [
        ".github",
        ".agents",
        ".claude",
        ".codex",
        ".opencode",
        ".gemini",
    ];
    for folder in folders {
        let name = folder.trim_start_matches('.');
        f.skill(&format!("repo/{folder}/skills/{name}"), name)?;
        f.skill(&format!("repo/{folder}/skills/both"), "both")?;
        f.skill(&format!("repo/app/{folder}/skills/both"), "both")?;
    }
    f.skill("above/.agents/skills/up", "up")?;
    fs::create_dir_all(f.root.join("above/plain"))?;
    let place = |agent, workspace| -> Vec<_> {
        let found = f.offers(agent, workspace);
        found
            .iter()
            .map(|it| (it.name.clone(), it.place.clone()))
            .collect()
    };
    let one = |name: &str, place: &str| (name.to_owned(), place.to_owned());
    let agents = one("agents", ".agents/skills/agents");
    let claude = one("claude", ".claude/skills/claude");
    assert_eq!(
        place(Provider::Claude, "repo/app"),
        [one("both", "app/.claude/skills/both"), claude.clone()]
    );
    // It goes by the folder first: `.github` at the top comes before the nearer `.agents`.
    fs::remove_dir_all(f.root.join("repo/app/.github"))?;
    let copilot = place(Provider::Copilot, "repo/app");
    let hub = one("github", ".github/skills/github");
    let both = one("both", ".github/skills/both");
    assert_eq!(copilot, [agents.clone(), both, claude, hub]);
    let codex: Vec<_> = place(Provider::Codex, "repo/app");
    assert_eq!(codex.iter().filter(|(name, _)| name == "both").count(), 4);
    assert_eq!(codex.len(), 6);
    // Gemini stays in the folder it runs in.
    let both = one("both", "app/.agents/skills/both");
    assert_eq!(place(Provider::Gemini, "repo/app"), [both]);
    assert_eq!(place(Provider::Gemini, "repo").len(), 3);
    // Without a repository only some look further up.
    for (agent, found) in [
        (Provider::Codex, 0),
        (Provider::Copilot, 1),
        (Provider::OpenCode, 1),
        (Provider::Gemini, 0),
    ] {
        assert_eq!(f.offers(agent, "above/plain").len(), found, "{agent:?}");
    }
    Ok(())
}

#[test]
fn a_home_folder_is_above_a_folder_in_no_repository_and_can_be_one_itself() -> io::Result<()> {
    let f = Folders::new()?;
    for (folder, name) in [
        ("home/.github/skills/hub", "hub"),
        ("home/.copilot/skills/pdf", "pdf"),
        ("home/.agents/skills/pdf", "pdf"),
        ("home/.claude/skills/claude", "claude"),
        ("home/a/.agents/skills/up", "up"),
        ("home/a/.codex/skills/deep", "deep"),
        ("bot/skills/pdf", "pdf"),
    ] {
        f.skill(folder, name)?;
    }
    fs::create_dir_all(f.root.join("home/a/b"))?;
    fs::create_dir_all(f.root.join("home/repo/.git"))?;
    // Copilot goes up to the home folder then, but for Claude's skills.
    let copilot = |workspace, bot| rows(&f.of_bot(Provider::Copilot, workspace, bot));
    let (hub, up) = ("/hub Skill · About hub", "/up Skill · About up");
    let pdf = |at: &str| format!("/pdf Skill in {at}/skills/pdf · About pdf");
    let shared = pdf("~/.agents");
    assert_eq!(copilot("home/a/b", None), [hub, &shared, up]);
    assert_eq!(copilot("home/a/b", Some("bot/skills")), [hub, &shared, up]);
    for bot in [None, Some("bot/skills")] {
        assert_eq!(copilot("home", bot), [hub, &shared]);
    }
    assert_eq!(copilot("home/repo", None), [pdf("~/.copilot")]);
    assert_eq!(f.texts(Provider::Codex, "home/a/b"), ["$pdf"]);
    fs::create_dir(f.root.join("home/.git"))?;
    let found = ["$deep", "$pdf", "$up"];
    assert_eq!(f.texts(Provider::Codex, "home/a/b"), found);
    assert_eq!(copilot("home/a/b", None), [hub, &shared, up]);
    // What is the user's is still told as that.
    let own = f.offers(Provider::Claude, "home/a/b");
    assert_eq!(own[0].place, "~/.claude/skills/claude");
    Ok(())
}

#[test]
fn copilot_s_skills_have_the_names_it_takes() -> io::Result<()> {
    let f = Folders::new()?;
    let at = "home/.copilot/skills";
    f.skill(&format!("{at}/group/deep"), "Two words")?;
    f.skill(&format!("{at}/one"), "one")?;
    f.skill(&format!("{at}/one/examples/part"), "part")?;
    f.skill(&format!("{at}/hangul"), "한글")?;
    f.skill(&format!("{at}/path"), "a/b")?;
    f.write(&format!("{at}/bare/SKILL.md"), "Only text")?;
    f.write(
        &format!("{at}/plain/SKILL.md"),
        "---\nname: plain\n---\nIts words\n",
    )?;
    f.write(
        &format!("{at}/folder/SKILL.md"),
        "---\ndescription: x\n---\n",
    )?;
    let found = f.offers(Provider::Copilot, "repo");
    assert_eq!(
        rows(&found),
        [
            "/folder Skill · x",
            "/one Skill · About one",
            "/plain Skill · Its words",
            "/Two-words Skill · About Two words",
        ]
    );
    f.write(
        "home/.copilot/settings.json",
        r#"{"disabledSkills":["TWO-words"]}"#,
    )?;
    assert_eq!(f.offers(Provider::Copilot, "repo").len(), 3);
    // A bot's own come after the project's and before the user's.
    f.skill("repo/.claude/skills/plain", "plain")?;
    f.skill("bot/skills/plain", "plain")?;
    f.skill("bot/skills/one", "one")?;
    let found = f.of_bot(Provider::Copilot, "repo", Some("bot/skills"));
    // Windows writes such a path with its own separators.
    let place = std::path::Path::new(&found[1].place);
    assert!(found[1].name == "one" && place.ends_with("bot/skills/one"));
    assert!(found[2].name == "plain" && found[2].place == ".claude/skills/plain");
    Ok(())
}

#[test]
fn gemini_is_asked_in_words_for_the_skills_that_are_on() -> io::Result<()> {
    let f = Folders::new()?;
    f.skill("home/.gemini/skills/pdf", "pdf")?;
    f.skill("home/.agents/skills/pdf", "pdf")?;
    f.skill("home/.gemini/skills/colon", "tools: more")?;
    f.skill("home/.gemini/skills/off", "off")?;
    f.skill("home/.gemini/skills/group/deep", "deep")?;
    f.skill("repo/.gemini/skills/no", "No")?;
    // Gemini loads neither of these.
    f.write("repo/.gemini/skills/a/SKILL.md", "---\nname: a\n---\n")?;
    f.write(
        "repo/.gemini/skills/b/SKILL.md",
        "---\ndescription: b\n---\n",
    )?;
    f.skill("repo/.claude/skills/claude", "claude")?;
    f.write(
        "home/.gemini/settings.json",
        r#"{"skills":{"disabled":["off"]}}"#,
    )?;
    f.write(
        "repo/.gemini/settings.json",
        r#"{"skills":{"disabled":["no"]}}"#,
    )?;
    let found = f.offers(Provider::Gemini, "repo");
    assert_eq!(
        rows(&found),
        [
            "pdf Skill in ~/.agents/skills/pdf · About pdf",
            "tools- more Skill · About tools: more",
        ]
    );
    assert_eq!(found[0].text(true), "Use the pdf skill");
    assert!(!found[0].is_command() && found[0].inner);
    f.write(
        "home/.gemini/settings.json",
        r#"{"skills":{"enabled":false}}"#,
    )?;
    assert!(f.offers(Provider::Gemini, "repo").is_empty());
    // The project has the last word.
    let on = r#"{"skills":{"enabled":true,"disabled":["no"]}}"#;
    f.write("repo/.gemini/settings.json", on)?;
    assert_eq!(f.offers(Provider::Gemini, "repo").len(), 3);
    Ok(())
}

#[test]
fn a_name_is_written_as_its_file_has_it_and_found_as_a_keyboard_types_it() -> io::Result<()> {
    let f = Folders::new()?;
    let apart: String = "분해".nfd().collect();
    f.write(&format!("repo/.claude/commands/{apart}.md"), "")?;
    let found = f.offers(Provider::Claude, "repo");
    assert_eq!(found[0].key, "분해");
    // The file system can compose it, and what stands there is what Claude compares.
    let entry = fs::read_dir(f.root.join("repo/.claude/commands"))?.next();
    let on_disk = entry.unwrap()?.file_name().into_string().unwrap();
    assert_eq!(
        found[0].text(true),
        format!("/{}", on_disk.replace(".md", ""))
    );
    Ok(())
}

#[test]
fn a_claude_skill_that_is_only_run_by_hand_counts_at_the_start_alone() -> io::Result<()> {
    let f = Folders::new()?;
    f.skill("repo/.claude/skills/pdf", "pdf")?;
    f.write(
        "repo/.claude/skills/hand/SKILL.md",
        "---\nname: hand\ndisable-model-invocation: true\n---\n",
    )?;
    f.write("repo/.claude/commands/ship.md", "")?;
    let found = f.offers(Provider::Claude, "repo");
    let inner: Vec<_> = found.iter().map(|it| (&*it.name, it.inner)).collect();
    assert_eq!(inner, [("hand", false), ("pdf", true), ("ship", false)]);
    Ok(())
}

#[test]
fn bot_skill_names_use_codex_roots_or_explicit_gemini_review() -> io::Result<()> {
    let f = Folders::new()?;
    f.skill("bot/skills/facts", "facts")?;
    for agent in [Provider::Gemini, Provider::Codex] {
        assert!(f.of_bot(agent, "repo", None).is_empty());
        let found = f.of_bot(agent, "repo", Some("bot/skills"));
        assert_eq!(found.len(), 1);
        if agent == Provider::Codex {
            assert_eq!(found[0].text(true), "$facts");
            assert!(found[0].review().is_none());
        } else {
            assert_eq!(found[0].name, "ruca-bot:facts");
            assert!(found[0].review().unwrap().ends_with("facts/SKILL.md"));
        }
    }
    Ok(())
}
