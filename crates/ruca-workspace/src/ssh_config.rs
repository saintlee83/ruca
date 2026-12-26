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

/// The arguments of a line, as OpenSSH splits them.
fn words(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('#', None) if word.is_empty() => break,
            ('\\', _)
                if chars.as_str().starts_with(['"', '\'', '\\'])
                    || quote.is_none() && chars.as_str().starts_with(' ') =>
            {
                word.extend(chars.next())
            }
            ('"' | '\'', None) => quote = Some(c),
            (_, Some(q)) if c == q => quote = None,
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

/// None for a path that only OpenSSH can tell.
fn include_paths(root: &Path, home: &Path, value: &str) -> io::Result<Option<Vec<PathBuf>>> {
    // Destination-dependent tokens can only be resolved when OpenSSH connects.
    let value = value.replace("%d", &home.to_string_lossy());
    if value.contains('%')
        || value.contains("${")
        || (value.starts_with('~') && !value.starts_with("~/"))
    {
        return Ok(None);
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
    Ok(Some(paths))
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

/// Whether a Match block is surely not for `alias`, as long as no HostName was found for it. Most
/// criteria only OpenSSH can judge when it connects, some by starting a program.
fn for_others(criteria: &[String], alias: &str) -> bool {
    let mut rest = criteria.iter();
    while let Some(criterion) = rest.next() {
        match criterion.to_ascii_lowercase().as_str() {
            "all" | "canonical" | "final" => {}
            "host" | "originalhost" => {
                // Unlike Host, these do not tell capital letters apart.
                let list = rest.next().map_or("", String::as_str).to_ascii_lowercase();
                let patterns: Vec<_> = list.split(',').map(str::to_owned).collect();
                if !matches_host(&patterns, &alias.to_ascii_lowercase()) {
                    return true;
                }
            }
            _ => drop(rest.next()),
        }
    }
    false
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
    /// Whether the block being read is a Match that may be for the selected alias.
    maybe: bool,
    /// Something that may give the selected alias another HostName first was passed over.
    doubtful: bool,
}

impl Config<'_> {
    /// Something was passed over that can hold a HostName. After the first one it does not matter.
    fn doubt(&mut self) {
        self.doubtful |= self.hosts.first().is_some_and(|h| h.hostname.is_none());
    }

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
            self.doubt();
            return Ok(());
        }
        let mut open = fs::File::options();
        open.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
        let file = open.open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            self.doubt();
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
            // After a quoted keyword an equals sign belongs to the value.
            let quoted = line.strip_prefix('"').and_then(|l| l.split_once('"'));
            let Some((key, value)) = quoted.or_else(|| {
                let (key, tail) = line.split_once(|c: char| c.is_ascii_whitespace() || c == '=')?;
                let tail = tail.trim_start();
                Some((key, tail.strip_prefix('=').unwrap_or(tail)))
            }) else {
                continue;
            };
            let value = value.trim_start();
            match key.to_ascii_lowercase().as_str() {
                "include" | "hostname" if self.maybe => self.doubt(),
                "include" if self.selected.is_none() || !self.active.is_empty() => {
                    for pattern in words(value) {
                        let Some(children) = include_paths(self.root, self.home, &pattern)? else {
                            self.doubt();
                            continue;
                        };
                        for child in children {
                            self.parse(&child)?;
                            if self.selected.is_some() {
                                // Each Include returns to its caller's active block.
                                self.active.clear();
                                self.active.push(0);
                                self.maybe = false;
                            }
                        }
                    }
                }
                "host" => {
                    self.active.clear();
                    self.maybe = false;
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
                    let Some(alias) = self.selected else { continue };
                    let criteria = words(value);
                    if matches!(criteria.as_slice(), [one] if one.eq_ignore_ascii_case("all")) {
                        self.maybe = false;
                        self.active.push(0);
                    } else {
                        self.maybe = !for_others(&criteria, alias);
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
    read(path, home, selected).map(|(hosts, _)| hosts)
}

/// The server that OpenSSH connects to for `alias`. None if the configuration has no HostName for
/// it, or if another one can come first that only OpenSSH knows of.
pub(crate) fn hostname(path: &Path, home: &Path, alias: &str) -> Option<String> {
    let (hosts, doubtful) = read(path, home, Some(alias)).ok()?;
    let name = hosts.into_iter().next()?.hostname?;
    (!doubtful).then(|| name.replace("%h", alias))
}

fn read(path: &Path, home: &Path, selected: Option<&str>) -> io::Result<(Vec<Host>, bool)> {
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
        maybe: false,
        doubtful: false,
    };
    if let Some(alias) = selected {
        cfg.hosts.push(Host {
            alias: alias.to_owned(),
            ..Host::default()
        });
        cfg.active.push(0);
    }
    cfg.parse(&absolute)?;
    Ok((cfg.hosts, cfg.doubtful))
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

    #[test]
    fn the_server_of_an_alias_is_only_told_when_nothing_else_can_come_first() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let marker = root.join("started");
        fs::write(root.join("more"), "Host work\n HostName github.com\n")?;
        let server = |text: &str| -> io::Result<Option<String>> {
            fs::write(root.join("config"), text)?;
            Ok(hostname(&root.join("config"), root, "work"))
        };
        let exec = format!("exec \"touch {}\"", marker.display());
        let own = "Host work\n HostName github.com\n";
        for known in [
            own.to_owned(),
            "Host other work\n User git\n HostName=github.com\n".into(),
            format!("Host w*\n User git\n{own}Host *\n HostName never\n"),
            "Include more\n".into(),
            "Host work\n Include more\n".into(),
            "Match all\n HostName github.com\n".into(),
            // Blocks for other hosts, and ones that come too late or say nothing of the server.
            format!("Match host other {exec}\n HostName never\n{own}"),
            format!("Match {exec} host other\n HostName never\n Include never\n{own}"),
            format!("Match {exec}\n IdentityFile never\n{own}"),
            format!("{own}Match {exec}\n HostName never\n Include %h\n"),
            format!("Host other\n Include %h\n{own}"),
            format!("Host work#x \"work \"\n HostName never\n{own}"),
        ] {
            assert_eq!(server(&known)?.as_deref(), Some("github.com"), "{known}");
        }
        assert_eq!(
            server("Host work\n HostName %h.example\n")?.as_deref(),
            Some("work.example")
        );
        assert_eq!(
            server("Host work\n \"HostName\"=github.com\n")?.as_deref(),
            Some("=github.com")
        );
        for unknown in [
            "Host other\n HostName github.com\n".to_owned(),
            "Host * !work\n HostName github.com\n".into(),
            "Host work\n User git\n".into(),
            "Host work#x\n HostName github.com\n".into(),
            "Host work\n\"Host\" other\n HostName github.com\n".into(),
            format!("Match {exec}\n HostName never\n{own}"),
            format!("Match {exec}\n Include never\n{own}"),
            format!("Match host work {exec}\n HostName github.com\n"),
            format!("Match originalhost Play,W*\n HostName never\n{own}"),
            format!("Match user git\n HostName never\n{own}"),
            format!("Match final\n HostName never\n{own}"),
            format!("Match !host other\n HostName never\n{own}"),
            format!("Include ~other/config\n{own}"),
            format!("Include %h.conf\n{own}"),
        ] {
            assert_eq!(server(&unknown)?, None, "{unknown}");
        }
        assert!(!marker.exists());
        // OpenSSH reads it, and there is no telling what it gets.
        #[cfg(unix)]
        assert_eq!(server(&format!("Include /dev/null\n{own}"))?, None);
        assert_eq!(hostname(&root.join("none"), root, "work"), None);
        Ok(())
    }

    #[test]
    fn a_line_is_split_as_openssh_does() {
        let line = r#""C:\Users\a b\x" a\ b 'c#d' e#f "g\"h" \\i # j"#;
        assert_eq!(
            words(line),
            [r"C:\Users\a b\x", "a b", "c#d", "e#f", "g\"h", r"\i"]
        );
    }
}
