//! The local profile owner chooses the formatter and its arguments. Repository files cannot set them.
use crate::{Store, canonical_path, invalid, project_index};
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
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
        let program = canonical_path(program)?;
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
