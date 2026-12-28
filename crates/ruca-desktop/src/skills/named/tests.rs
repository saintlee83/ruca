use super::super::{Listing, discover, listing, offers::offers, source};
use super::*;
use serde_json::json;
use std::{fs, io};

struct Folders {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Folders {
    /// A home folder, and a repository with a folder `app` in it.
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = canonical_path(temp.path())?;
        for folder in ["home", "repo/.git", "repo/app"] {
            fs::create_dir_all(root.join(folder))?;
        }
        Ok(Self { _temp: temp, root })
    }

    fn at(&self, path: &str) -> PathBuf {
        path.split('/')
            .fold(self.root.clone(), |at, part| at.join(part))
    }

    fn write(&self, path: &str, text: impl ToString) -> io::Result<()> {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, text.to_string())
    }

    /// A skill in each of the folders, named after the last part.
    fn skills(&self, folders: &[&str]) -> io::Result<()> {
        for folder in folders {
            let name = folder.rsplit('/').next().unwrap();
            let head = format!("---\nname: {name}\ndescription: About {name}\n---\n");
            self.write(&format!("{folder}/SKILL.md"), head)?;
        }
        Ok(())
    }

    fn own(&self) -> Own {
        Own::at(&self.at("home"))
    }

    /// What `agent` is told to look in, below the root, with whose folder it is.
    fn named(&self, own: &Own, agent: Provider, workspace: &str) -> Vec<String> {
        let project = Project::of(&self.at(workspace), own.home.as_deref());
        let found = folders(own, agent, &project).into_iter();
        let shown = |path: &Path| {
            let below = path.strip_prefix(&self.root).unwrap_or(path);
            crate::slash_path(below).to_string()
        };
        let row = |named: Named| match named.level {
            Some(level) => format!("{} of {}", shown(&named.folder), shown(&level)),
            None => shown(&named.folder),
        };
        found.map(row).collect()
    }
}

/// Each skill with where it comes from.
fn rows(found: &Listing) -> Vec<String> {
    let skills = found.skills.iter();
    skills
        .map(|s| format!("{}: {}", s.name, source(s)))
        .collect()
}

fn names(agent: Provider, own: &Own, workspace: &Path) -> Vec<String> {
    let offers = offers(agent, own, workspace, None).into_iter();
    offers.map(|offer| offer.name).collect()
}

#[test]
fn copilot_looks_where_its_variable_and_then_its_settings_say() -> io::Result<()> {
    let f = Folders::new()?;
    f.skills(&[
        "set/one",
        "home/til/two",
        "home/given/three",
        "repo/app/near/four",
    ])?;
    let set = f.at("set").display().to_string().replace('\\', "\\\\");
    // Comments and a comma too many are fine there.
    let settings = format!(
        "// Mine\n{{\"skillDirectories\": [\"{set}\", /* x */ \" ~/til \", \"\", \"near\",],}}"
    );
    f.write("home/.copilot/settings.json", settings)?;
    let mut own = f.own();
    own.copilot_skills = Some("~/given, near ,,~/til".into());
    let named = |own: &Own, workspace| f.named(own, Provider::Copilot, workspace);
    let near = "repo/app/near of repo/app";
    assert_eq!(
        named(&own, "repo/app"),
        ["home/given", near, "home/til", "set"]
    );
    // A relative one is below the folder it runs in.
    assert!(!named(&own, "repo").iter().any(|row| row.contains("app")));
    let found = discover(&own, Some(&f.at("repo/app")));
    let all = [
        "four: Copilot",
        "one: Copilot",
        "three: Copilot",
        "two: Copilot",
    ];
    assert_eq!(rows(&found), all);
    let four = found.skills.iter().find(|s| s.name == "four").unwrap();
    assert_eq!(four.level, Some(f.at("repo/app")));
    assert_eq!(
        names(Provider::Copilot, &own, &f.at("repo/app")),
        ["four", "one", "three", "two"]
    );
    // Without a workspace there is nothing to be relative to.
    let nowhere = folders(&own, Provider::Copilot, &Project::default());
    assert_eq!(nowhere.len(), 3);

    // It takes none of a list with something else in it.
    own.copilot_skills = Some("~".into());
    f.write(
        "home/.copilot/settings.json",
        json!({"skillDirectories": [f.at("set"), 5]}),
    )?;
    assert_eq!(named(&own, "repo"), ["home"]);
    // The settings are where the variable has Copilot's folder.
    f.write(
        "moved/settings.json",
        json!({"skillDirectories": [f.at("set")]}),
    )?;
    own = Own {
        copilot: Some(f.at("moved")),
        ..f.own()
    };
    assert_eq!(named(&own, "repo"), ["set"]);
    Ok(())
}

#[test]
fn a_repository_names_copilot_only_folders_of_its_own_once_it_is_trusted() -> io::Result<()> {
    let f = Folders::new()?;
    f.skills(&["repo/one/a", "repo/two/b", "out/c", "home/hh/d"])?;
    let (first, second) = (
        "repo/.github/copilot/settings.json",
        "repo/.github/copilot/settings.local.json",
    );
    let paths = ["one", "../out", "~/hh", "missing", "one/../../out"];
    let absolute = f.at("repo/two");
    let list = |paths: &[&str]| json!({"skillDirectories": paths});
    f.write(
        first,
        list(&[&paths[..], &[absolute.to_str().unwrap()]].concat()),
    )?;
    let own = f.own();
    let named = || f.named(&own, Provider::Copilot, "repo/app");
    assert!(named().is_empty());
    let trust = |folder: &str| {
        let folders = json!({"trustedFolders": [f.at(folder)]});
        f.write(
            "home/.copilot/config.json",
            format!("// Written by Copilot\n{folders}"),
        )
    };
    trust("repo/app")?;
    assert!(named().is_empty());
    trust("repo")?;
    // They are relative to the top of the repository.
    assert_eq!(named(), ["repo/one of repo"]);
    let found = discover(&own, Some(&f.at("repo/app")));
    assert_eq!(rows(&found), ["a: Copilot"]);
    // The local settings take the place of the shared ones, and the user's come after.
    f.write(second, list(&["two"]))?;
    f.write(
        "home/.copilot/settings.json",
        json!({"skillDirectories": [f.at("out")]}),
    )?;
    assert_eq!(named(), ["repo/two of repo", "out"]);
    Ok(())
}

#[test]
fn copilot_takes_the_skill_of_the_project_before_a_named_one() -> io::Result<()> {
    let f = Folders::new()?;
    let folders = [
        "repo/.github/skills",
        "repo/named",
        "home/.copilot/skills",
        "given",
        "set",
    ];
    for folder in folders {
        f.skills(&[&format!("{folder}/same")])?;
    }
    f.write(
        "repo/.github/copilot/settings.json",
        json!({"skillDirectories": ["named"]}),
    )?;
    f.write(
        "home/.copilot/config.json",
        json!({"trustedFolders": [f.at("repo")]}),
    )?;
    f.write(
        "home/.copilot/settings.json",
        json!({"skillDirectories": [f.at("set")]}),
    )?;
    let mut own = f.own();
    own.copilot_skills = f.at("given").to_str().map(str::to_owned);
    for folder in folders {
        let found = offers(Provider::Copilot, &own, &f.at("repo"), None);
        let told = found[0].row(true).1.replace('\\', "/");
        // The place that is told is the one Copilot takes the skill from.
        let short = folder.trim_start_matches("repo/").replace("home/", "~/");
        assert!(
            told.contains(&format!("{short}/same")),
            "{told}, not {short}"
        );
        fs::remove_dir_all(f.at(folder))?;
    }
    Ok(())
}

#[test]
fn open_code_takes_the_list_of_the_last_file_that_has_one() -> io::Result<()> {
    let f = Folders::new()?;
    let list = |name: &str| json!({"skills": {"paths": [f.at(&format!("lists/{name}"))]}});
    let mut own = f.own();
    own.open_code = Some(f.at("more"));
    own.open_code_file = Some(f.at("file.json"));
    // From the least to the one that counts most.
    let files = [
        "home/.config/opencode/config.json",
        "home/.config/opencode/opencode.json",
        "home/.config/opencode/opencode.jsonc",
        "file.json",
        "home/.opencode/opencode.json",
        "home/.opencode/opencode.jsonc",
        "more/opencode.jsonc",
    ];
    let named = |own: &Own| f.named(own, Provider::OpenCode, "repo/app");
    for (at, file) in files.iter().enumerate() {
        f.write(file, list(&at.to_string()))?;
        assert_eq!(named(&own), [format!("lists/{at}")]);
    }
    own.open_code_given = Some(list("given").to_string());
    assert_eq!(named(&own), ["lists/given"]);
    // One without a list changes nothing, an empty list takes them all away.
    own.open_code_given = Some("{}".into());
    assert_eq!(named(&own), ["lists/6"]);
    own.open_code_given = Some(r#"{"skills":{"paths":[]}}"#.into());
    assert!(named(&own).is_empty());
    Ok(())
}

#[test]
fn a_project_names_open_code_only_folders_of_its_own() -> io::Result<()> {
    let f = Folders::new()?;
    f.skills(&["mine/a", "repo/app/near/b", "repo/top/c", "out/d"])?;
    f.write(
        "home/.config/opencode/opencode.json",
        json!({"skills": {"paths": [f.at("mine")]}}),
    )?;
    let own = f.own();
    let named = || f.named(&own, Provider::OpenCode, "repo/app");
    assert_eq!(named(), ["mine"]);
    // The nearest of these files wins, and the highest of those in a hidden folder.
    let files = [
        "repo/opencode.json",
        "repo/app/opencode.json",
        "repo/app/opencode.jsonc",
        "repo/app/.opencode/opencode.json",
        "repo/.opencode/opencode.json",
    ];
    for file in files {
        assert_eq!(named().len(), 1);
        // Wherever the file is, a relative path begins in the folder OpenCode runs in.
        let paths = json!(["near", "../top", "../../out", f.at("out"), "~/x"]);
        f.write(
            file,
            format!("// {file}\n{}", json!({"skills": {"paths": paths}})),
        )?;
        assert_eq!(named(), ["repo/app/near of repo/app", "repo/top of repo"]);
        f.write(file, json!({"skills": {"paths": ["near"]}}))?;
    }
    let found = discover(&own, Some(&f.at("repo/app")));
    assert_eq!(rows(&found), ["b: OpenCode"]);
    assert_eq!(names(Provider::OpenCode, &own, &f.at("repo/app")), ["b"]);
    Ok(())
}

#[test]
fn open_code_s_paths_have_variables_and_can_stand_beside_addresses() -> io::Result<()> {
    let settings = json!({"skills": ["https://example.com/x", "a{env:RUCA_NOT_SET}/b", "~/c"]});
    assert_eq!(open_code_paths(&settings).unwrap(), ["a/b", "~/c"]);
    let path = std::env::var("PATH").unwrap();
    let settings = json!({"skills": {"paths": ["{env:PATH}"], "urls": ["https://example.com"]}});
    assert_eq!(open_code_paths(&settings).unwrap(), [path]);
    assert!(open_code_paths(&json!({"skills": {"urls": []}})).is_none());
    assert!(open_code_paths(&json!({"skills": {"paths": "a"}})).is_none());
    Ok(())
}

#[test]
fn a_repository_that_names_a_thousand_folders_is_read_up_to_a_limit() -> io::Result<()> {
    let f = Folders::new()?;
    let paths: Vec<_> = (0..MOST + 5).map(|n| format!("s{n}")).collect();
    for path in &paths {
        fs::create_dir(f.at("repo").join(path))?;
    }
    f.write("repo/opencode.json", json!({"skills": {"paths": paths}}))?;
    assert_eq!(f.named(&f.own(), Provider::OpenCode, "repo").len(), MOST);
    // They do not keep out what the user names.
    f.write(
        "repo/.github/copilot/settings.json",
        json!({"skillDirectories": paths}),
    )?;
    f.write(
        "home/.copilot/config.json",
        json!({"trustedFolders": [f.at("repo")]}),
    )?;
    fs::create_dir(f.at("home/mine"))?;
    let mut own = f.own();
    own.copilot_skills = Some("~/mine".into());
    let named = f.named(&own, Provider::Copilot, "repo");
    assert_eq!(named.len(), MOST + 1);
    assert_eq!(named.last().unwrap(), "home/mine");
    Ok(())
}

#[cfg(unix)]
#[test]
fn settings_that_are_a_pipe_or_endless_are_not_read() -> io::Result<()> {
    let f = Folders::new()?;
    f.skills(&["mine/a"])?;
    f.write(
        "home/.config/opencode/opencode.json",
        json!({"skills": {"paths": [f.at("mine")]}}),
    )?;
    let made = std::process::Command::new("mkfifo")
        .arg(f.at("repo/opencode.json"))
        .status()?;
    assert!(made.success());
    std::os::unix::fs::symlink("/dev/zero", f.at("repo/opencode.jsonc"))?;
    let (own, repo) = (f.own(), f.at("repo"));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || _ = tx.send(names(Provider::OpenCode, &own, &repo)));
    let found = rx.recv_timeout(std::time::Duration::from_secs(60));
    assert_eq!(found.expect("the scan waits for something"), ["a"]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_does_not_lead_a_project_s_settings_out_of_it() -> io::Result<()> {
    let f = Folders::new()?;
    f.skills(&["out/a"])?;
    std::os::unix::fs::symlink(f.at("out"), f.at("repo/link"))?;
    f.write("repo/opencode.json", json!({"skills": {"paths": ["link"]}}))?;
    let own = f.own();
    assert!(f.named(&own, Provider::OpenCode, "repo").is_empty());
    // A relative one of the user's leads into every project, and it is the project's link.
    f.write("repo/opencode.json", "{}")?;
    let set = |path: &Path| {
        f.write(
            "home/.opencode/opencode.json",
            json!({"skills": {"paths": [path]}}),
        )
    };
    set(Path::new("link"))?;
    assert!(f.named(&own, Provider::OpenCode, "repo").is_empty());
    // Nor does a link inside such a folder count, also not one into the home folder.
    f.skills(&["repo/kept/b", "home/private/c"])?;
    std::os::unix::fs::symlink(f.at("home/private/c"), f.at("repo/kept/c"))?;
    set(Path::new("kept"))?;
    assert_eq!(names(Provider::OpenCode, &own, &f.at("repo")), ["b"]);
    // A folder elsewhere can be a link: the user names that one.
    std::os::unix::fs::symlink(f.at("out"), f.at("home/link"))?;
    set(&f.at("home/link"))?;
    assert_eq!(f.named(&own, Provider::OpenCode, "repo"), ["out"]);
    assert_eq!(names(Provider::OpenCode, &own, &f.at("repo")), ["a"]);
    Ok(())
}

impl Folders {
    /// Installs an extension as Gemini does: `at` is where its files are.
    fn extension(&self, at: &str, name: &str, skills: &[&str]) -> io::Result<()> {
        let manifest = json!({"name": name, "version": "1.0.0"});
        self.write(&format!("{at}/gemini-extension.json"), manifest)?;
        for skill in skills {
            self.skills(&[&format!("{at}/skills/{skill}")])?;
        }
        Ok(())
    }

    fn installed(&self, names: &[&str]) -> io::Result<()> {
        let store = names
            .iter()
            .map(|name| ((*name).to_owned(), json!({"hash": "x"})));
        let store: serde_json::Map<_, _> = store.collect();
        self.write(
            "home/.gemini/extension_integrity.json",
            json!({"store": store}),
        )
    }
}

const EXTENSIONS: &str = "home/.gemini/extensions";

#[test]
fn the_skills_of_gemini_s_extensions_are_listed_under_their_names() -> io::Result<()> {
    let f = Folders::new()?;
    f.extension(
        &format!("{EXTENSIONS}/alpha"),
        "alpha",
        &["one", "same", "group/deep", ".hidden"],
    )?;
    f.extension(&format!("{EXTENSIONS}/by-hand"), "by-hand", &["never"])?;
    // Gemini refuses the name, which could be made to look like another.
    f.extension(&format!("{EXTENSIONS}/odd"), "odd\u{202e}", &["never"])?;
    fs::create_dir_all(f.at(EXTENSIONS).join("empty"))?;
    // A linked one is used where it lies.
    f.extension("work/beta", "beta", &["same", "two"])?;
    let link = json!({"type": "link", "source": f.at("work/beta")});
    f.write(
        &format!("{EXTENSIONS}/beta/.gemini-extension-install.json"),
        link,
    )?;
    f.installed(&["alpha", "beta", "empty", "odd\u{202e}"])?;
    f.skills(&["home/.gemini/skills/one"])?;
    let own = f.own();
    let found = listing(&own, Some(&f.at("repo")));
    assert_eq!(
        rows(&found),
        [
            "one: Gemini extension · alpha",
            "one: Gemini",
            "same: Gemini extension · alpha",
            "same: Gemini extension · beta",
            "two: Gemini extension · beta",
        ]
    );
    assert!(found.unread.is_empty(), "{:?}", found.unread);
    // The user's own comes before that of an extension, and the last extension before the others.
    let offers = offers(Provider::Gemini, &own, &f.at("repo"), None);
    let told: Vec<_> = offers
        .iter()
        .map(|offer| offer.row(true).1.replace('\\', "/"))
        .collect();
    assert_eq!(told.len(), 3);
    assert!(told[0].contains("~/.gemini/skills/one"), "{told:?}");
    assert!(told[1].contains("beta/skills/same"), "{told:?}");
    Ok(())
}

#[test]
fn an_extension_that_is_off_here_brings_no_skills() -> io::Result<()> {
    let f = Folders::new()?;
    for name in ["alpha", "beta"] {
        f.extension(
            &format!("{EXTENSIONS}/{name}"),
            name,
            &[&format!("of-{name}")],
        )?;
    }
    f.installed(&["alpha", "beta"])?;
    let own = f.own();
    let slashed = |path: &str| {
        let path = f.at(path).to_string_lossy().replace('\\', "/");
        format!("/{}", path.trim_start_matches('/'))
    };
    let rules = |alpha: &[String]| {
        let rules = json!({"alpha": {"overrides": alpha}});
        f.write(&format!("{EXTENSIONS}/extension-enablement.json"), rules)
    };
    let on = |workspace: &str| -> Vec<_> {
        let found = extensions(&own, Some(&f.at(workspace))).into_iter();
        found.map(|(name, _)| name).collect()
    };
    let (home, repo) = (slashed("home/*"), slashed("repo/*"));
    rules(&[home.clone(), format!("!{repo}")])?;
    assert_eq!(on("repo"), ["beta"]);
    assert_eq!(on("repo/app"), ["beta"]);
    assert_eq!(on("home"), ["beta", "alpha"]);
    // The last rule that fits counts.
    rules(&[format!("!{repo}"), slashed("repo/app/")])?;
    assert_eq!(on("repo"), ["beta"]);
    assert_eq!(on("repo/app"), ["beta", "alpha"]);
    // Without a workspace the home folder counts.
    rules(&[format!("!{home}")])?;
    assert_eq!(extensions(&own, None).len(), 1);
    assert_eq!(on("repo"), ["beta", "alpha"]);
    // Gemini passes over rules it cannot read.
    f.write(
        &format!("{EXTENSIONS}/extension-enablement.json"),
        r#"{"alpha":{"overrides":"!*"}}"#,
    )?;
    assert_eq!(on("home").len(), 2);
    Ok(())
}

#[test]
fn a_path_is_judged_by_its_spelling_before_it_is_looked_up() {
    let spelled = |path: &str| crate::slash_path(&without_dots(Path::new(path))).to_string();
    assert_eq!(spelled("/repo/./a/../b"), "/repo/b");
    assert_eq!(spelled("/repo/../../net/x"), "/net/x");
}
