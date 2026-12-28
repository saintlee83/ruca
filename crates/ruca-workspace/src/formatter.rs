//! The local profile owner chooses the formatter and its arguments. Repository files cannot set them.
use crate::{
    Store,
    accounts::gh_sign_in::variable,
    canonical_path,
    git::{finish, git_line},
    index::remote::GRACE,
    invalid, project_index,
};
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Formatter {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub include: Vec<String>,
    pub sha256: String,
}
impl Formatter {
    pub fn selected(program: &Path, args: Vec<String>, include: Vec<String>) -> io::Result<Self> {
        if !program.is_absolute() {
            return Err(invalid("Choose an absolute formatter executable"));
        }
        let program = match rustup_behind(program)? {
            Some(rustup) => rustfmt_of(&rustup)?,
            None => canonical_path(program)?,
        };
        let stem = program
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if [
            "sh",
            "bash",
            "dash",
            "zsh",
            "fish",
            "ksh",
            "cmd",
            "powershell",
            "pwsh",
            "env",
            "perl",
            "ruby",
            "node",
            "deno",
            "bun",
            "xargs",
            "make",
            "cargo",
            "rustup",
        ]
        .contains(&stem.as_str())
            || stem.starts_with("python")
        {
            return Err(invalid(
                "Choose a dedicated stdin/stdout formatter executable",
            ));
        }
        if args.len() > 64
            || args.iter().any(|a| {
                a.len() > 4096
                    || a.chars().any(char::is_control)
                    || matches!(
                        a.as_str(),
                        "-w" | "--write" | "-i" | "--in-place" | "--inplace"
                    )
                    || a.starts_with("--write=")
                    || a.starts_with("--in-place=")
            })
            || args.iter().map(|s| s.len() + 1).sum::<usize>() + program.as_os_str().len() > 4096
            || include.len() > 32
            || include
                .iter()
                .any(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
        {
            return Err(invalid(
                "Choose bounded stdin/stdout arguments and up to 32 include globs",
            ));
        }
        Include::compile(&include)?;
        #[cfg(windows)]
        if !program
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        {
            return Err(invalid("Choose a Windows formatter .exe"));
        }
        let file = File::open(&program)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > 256 * 1024 * 1024 {
            return Err(invalid(
                "Choose a regular formatter executable up to 256 MiB",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(invalid("Formatter is not executable"));
            }
        }
        Ok(Self {
            program,
            args,
            include,
            sha256: Self::hash(&file)?,
        })
    }
    pub fn hash(file: &File) -> io::Result<String> {
        let mut hash = Sha256::new();
        let copied = io::copy(&mut file.take(256 * 1024 * 1024 + 1), &mut hash)?;
        if copied > 256 * 1024 * 1024 {
            return Err(invalid("Formatter executable exceeds its limit"));
        }
        Ok(format!("{:x}", hash.finalize()))
    }
}

/// The `rustup` that the `rustfmt` at `chosen` really is: a link to the one beside it, or that very
/// file once more, as on Windows and from older versions of rustup.
fn rustup_behind(chosen: &Path) -> io::Result<Option<PathBuf>> {
    if chosen
        .file_stem()
        .is_none_or(|stem| !stem.eq_ignore_ascii_case("rustfmt"))
    {
        return Ok(None);
    }
    let real = canonical_path(chosen)?;
    let name = format!("rustup{}", std::env::consts::EXE_SUFFIX);
    // By this name: called by another, it is another program.
    for rustup in [chosen, &real].map(|path| path.with_file_name(&name)) {
        if rustup.is_file()
            && Formatter::hash(&File::open(&rustup)?)? == Formatter::hash(&File::open(&real)?)?
        {
            return Ok(Some(rustup));
        }
    }
    Ok(None)
}

/// The `rustfmt` of the user's default toolchain. If `rustup` ran as `rustfmt`, a
/// `rust-toolchain.toml` of the repository would choose the program, which can be one of its own
/// files.
fn rustfmt_of(rustup: &Path) -> io::Result<PathBuf> {
    let mut asked = Command::new(rustup);
    asked
        .args(["which", "rustfmt"])
        .current_dir(rustup.ancestors().last().unwrap_or(rustup))
        .env_remove("RUSTUP_TOOLCHAIN")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null());
    // An app from the Dock does not have them, and rustup would look in the usual place.
    for name in ["RUSTUP_HOME", "CARGO_HOME"] {
        if let Some(set) = variable(name) {
            asked.env(name, set);
        }
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut asked, 0x08000000); // CREATE_NO_WINDOW
    let said = finish(&mut asked, Duration::from_secs(30), GRACE)?
        .map_err(|_| invalid("rustup did not say where its rustfmt is. Try again."))?;
    if !said.status.success() {
        let why = String::from_utf8_lossy(&said.stderr);
        return Err(invalid(format!("rustup has no rustfmt. {}", why.trim())));
    }
    canonical_path(Path::new(git_line(&said.stdout)?.trim_end()))
}

impl Store {
    pub fn formatter(&self, path: &Path) -> io::Result<Option<Formatter>> {
        let catalog = self.catalog()?;
        let project = &catalog.projects[project_index(&catalog.projects, path)?];
        Ok(catalog
            .repo_settings
            .get(&project.path)
            .and_then(|s| s.formatter.clone()))
    }
    pub fn set_formatter(&self, path: &Path, selected: Option<Formatter>) -> io::Result<()> {
        self.change_catalog(|catalog| {
            let project = &catalog.projects[project_index(&catalog.projects, path)?];
            catalog
                .repo_settings
                .entry(project.path.clone())
                .or_default()
                .formatter = selected;
            Ok(())
        })
    }
}

/// Match individual path components so a wildcard cannot implicitly select hidden files or directories.
pub struct Include(Vec<Vec<Component>>);
enum Component {
    Tree,
    Name {
        literal_dot: bool,
        matcher: GlobMatcher,
    },
}
impl Include {
    pub fn compile(patterns: &[String]) -> io::Result<Self> {
        let mut result = Vec::new();
        for pattern in patterns {
            if ["@(", "+(", "?(", "!(", "*("]
                .iter()
                .any(|s| pattern.contains(s))
            {
                return Err(invalid(
                    "Use brace alternatives, wildcards or character classes in formatter globs",
                ));
            }
            let mut rule = Vec::new();
            for part in pattern.split('/') {
                if part == "**" {
                    rule.push(Component::Tree);
                    continue;
                }
                let matcher = GlobBuilder::new(part)
                    .literal_separator(true)
                    .case_insensitive(cfg!(any(windows, target_os = "macos")))
                    .build()
                    .map_err(|_| invalid("Invalid formatter include glob"))?
                    .compile_matcher();
                rule.push(Component::Name {
                    literal_dot: part.starts_with('.'),
                    matcher,
                });
            }
            result.push(rule);
        }
        Ok(Self(result))
    }
    pub fn matches(&self, path: &[&str]) -> bool {
        self.0.iter().any(|rule| {
            let mut reached = vec![false; path.len() + 1];
            reached[0] = true;
            for part in rule {
                match part {
                    Component::Tree => {
                        for (i, name) in path.iter().enumerate() {
                            reached[i + 1] |= reached[i] && !name.starts_with('.');
                        }
                    }
                    Component::Name {
                        literal_dot,
                        matcher,
                    } => {
                        for (i, name) in path.iter().enumerate().rev() {
                            reached[i + 1] = reached[i]
                                && (*literal_dot || !name.starts_with('.'))
                                && matcher.is_match(name);
                        }
                        reached[0] = false;
                    }
                }
            }
            reached[path.len()]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// As `rustup` sets up `~/.cargo/bin`.
    #[cfg(unix)]
    #[test]
    fn the_rustfmt_of_rustup_is_the_one_of_the_default_toolchain() -> io::Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt, os::unix::fs::symlink};
        let root = tempfile::tempdir()?;
        let dir = root.path().canonicalize()?;
        let program = |name: &str, script: &str| -> io::Result<PathBuf> {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            // macOS checks a new script before its first run, which can take long.
            Command::new(&path).stdin(Stdio::null()).output()?;
            Ok(path)
        };
        let real = program("toolchain-rustfmt", "cat")?;
        // Only at the top of the disk does no repository choose the toolchain.
        let says = format!(
            "[ \"$*\" = 'which rustfmt' ] && [ \"$PWD\" = / ] && [ -z \"$RUSTUP_TOOLCHAIN\" ] && echo '{}'",
            real.display()
        );
        let rustup = program("rustup", &says)?;
        for name in ["rustfmt", "cargo", "fmt"] {
            symlink(&rustup, dir.join(name))?;
        }
        let chosen = |name: &str| Formatter::selected(&dir.join(name), vec![], vec!["*.rs".into()]);
        assert_eq!(chosen("rustfmt")?.program, real);
        // As Homebrew has it: which program it is depends on the name.
        let brew = dir.join("brew");
        fs::create_dir(&brew)?;
        fs::rename(&rustup, brew.join("rustup-init"))?;
        for name in ["rustup", "rustfmt"] {
            symlink("rustup-init", brew.join(name))?;
        }
        assert_eq!(chosen("brew/rustfmt")?.program, real);
        fs::rename(brew.join("rustup-init"), &rustup)?;
        // As older versions of rustup have it, and a link to that from elsewhere.
        let linked = dir.join("linked");
        fs::create_dir(&linked)?;
        fs::hard_link(&rustup, linked.join("rustup"))?;
        fs::hard_link(&rustup, linked.join("rustfmt"))?;
        assert_eq!(chosen("linked/rustfmt")?.program, real);
        symlink(linked.join("rustfmt"), brew.join("own"))?;
        fs::remove_file(brew.join("rustfmt"))?;
        fs::rename(brew.join("own"), brew.join("rustfmt"))?;
        assert_eq!(chosen("brew/rustfmt")?.program, real);
        for name in ["cargo", "fmt", "rustup"] {
            assert!(chosen(name).is_err(), "{name}");
        }
        // Not a way to a program that would run the text of a file.
        fs::remove_file(dir.join("rustfmt"))?;
        symlink("/bin/sh", dir.join("rustfmt"))?;
        assert!(chosen("rustfmt").is_err());

        // What rustup says is shown.
        fs::remove_file(&rustup)?;
        fs::remove_file(dir.join("rustfmt"))?;
        program("rustup", "echo \"'rustfmt' is not installed\" >&2; exit 1")?;
        symlink(&rustup, dir.join("rustfmt"))?;
        let why = chosen("rustfmt").unwrap_err().to_string();
        assert!(why.contains("'rustfmt' is not installed"), "{why}");
        Ok(())
    }
    #[test]
    fn formatter_patterns_preserve_directory_and_hidden_file_boundaries() {
        let include = Include::compile(&[
            "**/*.{rs,js}".into(),
            ".chosen/*.txt".into(),
            "sub/.*.txt".into(),
        ])
        .unwrap();
        for path in [
            "root.rs",
            "src/deeper/view.js",
            ".chosen/one.txt",
            "sub/.name.txt",
        ] {
            assert!(include.matches(&path.split('/').collect::<Vec<_>>()));
        }
        for path in [
            ".secret.js",
            "src/.hidden/mod.rs",
            ".chosen/nested/no.txt",
            "sub/.name.rs",
            "root.md",
        ] {
            assert!(!include.matches(&path.split('/').collect::<Vec<_>>()));
        }
    }
}
