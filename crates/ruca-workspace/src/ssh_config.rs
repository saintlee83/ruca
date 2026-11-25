//! Discover concrete aliases without opening an SSH connection or evaluating Match exec.
use crate::invalid;
use globset::GlobBuilder;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

#[derive(Default, Serialize)]
pub struct Host {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
}

impl Host {
    pub fn matches(&self, query: &str) -> bool {
        [
            &*self.alias,
            self.hostname.as_deref().unwrap_or(""),
            self.user.as_deref().unwrap_or(""),
        ]
        .iter()
        .any(|s| s.to_ascii_lowercase().contains(query))
    }
}

fn words(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('#', None) => break,
            ('"' | '\'', None) => quote = Some(c),
            (_, Some(q)) if c == q => quote = None,
            ('\\', Some('"')) => word.extend(chars.next()),
            (_, None) if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn include_paths(root: &Path, home: &Path, value: &str) -> io::Result<Vec<PathBuf>> {
    // Destination-dependent tokens can only be resolved when OpenSSH connects.
    let value = value.replace("%d", &home.to_string_lossy());
    if value.contains('%')
        || value.contains("${")
        || (value.starts_with('~') && !value.starts_with("~/"))
    {
        return Ok(Vec::new());
    }
    let path = match value.strip_prefix("~/") {
        Some(tail) => home.join(tail),
        None => root.join(value),
    };
    let mut paths = vec![PathBuf::new()];
    for component in path.components() {
        let name = component.as_os_str().to_string_lossy();
        if matches!(component, Component::Normal(_)) && name.contains(['*', '?', '[']) {
            let matcher = GlobBuilder::new(&name)
                .backslash_escape(false)
                .build()
                .map_err(|e| invalid(e.to_string()))?
                .compile_matcher();
            let mut next = Vec::new();
            for parent in paths {
                let entries = match fs::read_dir(&parent) {
                    Ok(entries) => entries,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                for entry in entries {
                    let entry = entry?;
                    let leaf = entry.file_name();
                    if (!leaf.to_string_lossy().starts_with('.') || name.starts_with('.'))
                        && matcher.is_match(&leaf)
                    {
                        next.push(entry.path());
                        if next.len() > 256 {
                            return Err(invalid("SSH Include expanded to more than 256 paths"));
                        }
                    }
                }
            }
            next.sort();
            paths = next;
        } else {
            for path in &mut paths {
                path.push(component);
            }
        }
    }
    Ok(paths)
}

fn concrete(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 255
        && !alias.starts_with('-')
        && alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn matches_host(patterns: &[String], alias: &str) -> bool {
    let mut positive = false;
    for term in patterns {
        let pattern = term.strip_prefix('!').unwrap_or(term);
        // OpenSSH Host recognizes only * and ?. Other punctuation cannot match a concrete alias.
        if !pattern
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-*?".contains(&c))
        {
            continue;
        }
        let matches = if pattern.contains(['*', '?']) {
            GlobBuilder::new(pattern)
                .build()
                .is_ok_and(|g| g.compile_matcher().is_match(alias))
        } else {
            pattern == alias
        };
        if matches {
            if term.starts_with('!') {
                return false;
            }
            positive = true;
        }
    }
    positive
}

struct Config<'a> {
    selected: Option<&'a str>,
    root: &'a Path,
    home: &'a Path,
    stack: BTreeSet<PathBuf>,
    consumed: usize,
    aliases: BTreeMap<String, usize>,
    active: Vec<usize>,
    hosts: Vec<Host>,
}

impl Config<'_> {
    fn parse(&mut self, path: &Path) -> io::Result<()> {
        let path = match fs::canonicalize(path) {
            Ok(path) => path,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if self.stack.contains(&path) {
            return Ok(());
        }
        if self.stack.len() >= 16 || self.consumed > 8 * 1024 * 1024 {
            return Err(invalid("SSH Include nesting or total size exceeded"));
        }
        if !path.metadata()?.is_file() {
            return Ok(());
        }
        let mut open = fs::File::options();
        open.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
        let file = open.open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Ok(());
        }
        let mut text = String::new();
        file.take(1024 * 1024 + 1).read_to_string(&mut text)?;
        // Charge at least one unit per visit so a tree of empty repeats is bounded.
        self.consumed += text.len().max(1024);
        if text.len() > 1024 * 1024 || self.consumed > 8 * 1024 * 1024 {
            return Err(invalid("SSH config exceeds size limit"));
        }
        self.stack.insert(path.clone());
        for line in text.lines() {
            let line = line.trim();
            let Some((key, tail)) = line.split_once(|c: char| c.is_ascii_whitespace() || c == '=')
            else {
                continue;
            };
            let value = tail
                .trim_start()
                .strip_prefix('=')
                .unwrap_or(tail.trim_start())
                .trim_start();
            match key.to_ascii_lowercase().as_str() {
                "include" if self.selected.is_none() || !self.active.is_empty() => {
                    for pattern in words(value) {
                        for child in include_paths(self.root, self.home, &pattern)? {
                            self.parse(&child)?;
                            if self.selected.is_some() {
                                // Each Include returns to its caller's active block.
                                self.active.clear();
                                self.active.push(0);
                            }
                        }
                    }
                }
                "host" => {
                    self.active.clear();
                    let patterns = words(value);
                    if let Some(alias) = self.selected {
                        if matches_host(&patterns, alias) {
                            self.active.push(0)
                        }
                        continue;
                    }
                    for alias in patterns {
                        if !concrete(&alias) {
                            continue;
                        }
                        let idx = *self
                            .aliases
                            .entry(alias.to_ascii_lowercase())
                            .or_insert_with(|| {
                                self.hosts.push(Host {
                                    alias,
                                    ..Host::default()
                                });
                                self.hosts.len() - 1
                            });
                        self.active.push(idx);
                    }
                }
                "match" => {
                    self.active.clear();
                    if self.selected.is_some()
                        && matches!(words(value).as_slice(), [token] if token.eq_ignore_ascii_case("all"))
                    {
                        self.active.push(0);
                    }
                }
                key @ ("hostname" | "user" | "port") if !self.active.is_empty() => {
                    let tokens = words(value);
                    let [param] = tokens.as_slice() else { continue };
                    for i in &self.active {
                        let host = &mut self.hosts[*i];
                        match key {
                            "hostname" => {
                                host.hostname.get_or_insert_with(|| param.clone());
                            }
                            "user" => {
                                host.user.get_or_insert_with(|| param.clone());
                            }
                            _ if host.port.is_none() => {
                                host.port =
                                    param.parse::<std::num::NonZeroU16>().ok().map(|v| v.get())
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        self.stack.remove(&path);
        Ok(())
    }
}

pub fn hosts(path: &Path, home: &Path) -> io::Result<Vec<Host>> {
    select(path, home, None)
}

/// With a chosen alias, include settings from matching Host patterns and their active Include files.
pub fn select(path: &Path, home: &Path, selected: Option<&str>) -> io::Result<Vec<Host>> {
    if selected.is_some_and(|alias| !concrete(alias)) {
        return Err(invalid("Choose a concrete OpenSSH host alias"));
    }
    let absolute = std::path::absolute(path)?;
    let root = absolute
        .parent()
        .ok_or_else(|| invalid("Choose an SSH config file"))?;
    let mut cfg = Config {
        selected,
        root,
        home,
        stack: BTreeSet::new(),
        consumed: 0,
        aliases: BTreeMap::new(),
        active: Vec::new(),
        hosts: Vec::new(),
    };
    if let Some(alias) = selected {
        cfg.hosts.push(Host {
            alias: alias.to_owned(),
            ..Host::default()
        });
        cfg.active.push(0);
    }
    cfg.parse(&absolute)?;
    Ok(cfg.hosts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_alias_inherits_only_active_host_defaults_in_order() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::write(
            root.join("config"),
            "Host *.lab !prod.lab\n Include nodes.conf\n User outer\nHost dev?.lab\n Port 3333\nMatch exec false\n HostName never\nMatch all # fallback\n User global\nHost *\n Port 22\n",
        )?;
        fs::write(
            root.join("nodes.conf"),
            "User from-include\nHost dev?.lab\n HostName %h.internal\nHost ignored\n Port 1\n",
        )?;
        let lookup = |alias| -> io::Result<Host> {
            Ok(select(&root.join("config"), root, Some(alias))?.remove(0))
        };
        let dev = lookup("dev7.lab")?;
        assert_eq!(dev.hostname.as_deref(), Some("%h.internal"));
        assert_eq!(dev.user.as_deref(), Some("from-include"));
        assert_eq!(dev.port, Some(3333));
        let prod = lookup("prod.lab")?;
        assert_eq!(prod.hostname, None);
        assert_eq!(prod.user.as_deref(), Some("global"));
        assert_eq!(prod.port, Some(22));
        let other = lookup("DEV7.LAB")?;
        assert_eq!(other.hostname, None);
        assert_eq!(other.port, Some(22));
        assert!(lookup("-oProxyCommand").is_err());
        Ok(())
    }

    #[test]
    fn nested_includes_find_concrete_aliases_and_do_not_execute_match() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir(root.join("conf d"))?;
        fs::write(
            root.join("config"),
            "Include \"conf d/*.conf\"\nHost * !x\n Port 65535\nHost=Build A # comment\n User first\nMatch exec \"touch should-not-exist\"\n User nope\nHost build\n Port=2222\n User second\n",
        )?;
        fs::write(
            root.join("conf d/a.conf"),
            "Host First\n HostName first.invalid\nInclude \"conf d/b.conf\"\n",
        )?;
        fs::write(
            root.join("conf d/b.conf"),
            "Include config\nHost second\n Port 33\n",
        )?;
        let hosts = hosts(&root.join("config"), root)?;
        assert_eq!(
            hosts.iter().map(|h| h.alias.as_str()).collect::<Vec<_>>(),
            ["First", "second", "Build", "A"]
        );
        assert_eq!(hosts[2].port, Some(2222));
        assert_eq!(hosts[2].user.as_deref(), Some("first"));
        assert!(hosts[0].matches("first.invalid"));
        assert!(!hosts[3].matches("nope"));
        assert_eq!(hosts[3].port, None);
        assert!(!root.join("should-not-exist").exists());
        Ok(())
    }
}
