//! The MCP config files a project can have, as Orca lists them, read without their secrets: of
//! environment variables and headers only the names, of a command its program, of a URL its host.
use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, OpenOptions};
use serde_json::Value;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

const CANDIDATES: [(&str, &str); 4] = [
    ("Workspace", ".mcp.json"),
    ("Cursor", ".cursor/mcp.json"),
    ("Claude", ".claude.json"),
    ("Claude workspace", ".claude/mcp.json"),
];
const STARTER: &str = "{\n  \"mcpServers\": {}\n}\n";
const FILE: u64 = 256 * 1024;
const SERVERS: usize = 256;
const NAME: usize = 120;
const DETAIL: usize = 300;

pub(super) struct Config {
    pub label: &'static str,
    pub path: &'static str,
    pub exists: bool,
    /// Why its servers cannot be listed.
    pub error: Option<String>,
    pub servers: Vec<Server>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Server {
    pub name: String,
    pub transport: &'static str,
    pub status: &'static str,
    /// The program or the host, or what is wrong with the entry.
    pub detail: String,
    pub env: String,
    pub headers: String,
}

fn root(path: &Path) -> io::Result<Dir> {
    Dir::open_ambient_dir(path, cap_std::ambient_authority()).map_err(|e| {
        io::Error::other(format!(
            "This workspace path is not available on disk: {e}. Check the folder, then refresh."
        ))
    })
}

pub(super) fn inspect(path: &Path) -> io::Result<Vec<Config>> {
    let root = root(path)?;
    let read = |(label, path)| {
        let (exists, error, servers) = match text(&root, path) {
            Ok(None) => (false, None, vec![]),
            Ok(Some(text)) => match servers(&text) {
                Ok(servers) => (true, None, servers),
                Err(error) => (true, Some(error), vec![]),
            },
            Err(error) => (true, Some(error.to_string()), vec![]),
        };
        Config {
            label,
            path,
            exists,
            error,
            servers,
        }
    };
    Ok(CANDIDATES.into_iter().map(read).collect())
}

/// The file's text. None if there is none; a link is refused, wherever it leads.
fn text(root: &Dir, path: &str) -> io::Result<Option<String>> {
    let refused = |what: &str| {
        Err(io::Error::other(format!(
            "{what}, so it was not read. Replace it with the file itself."
        )))
    };
    let missing = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    let (dir, name) = match path.split_once('/') {
        None => (root.try_clone()?, path),
        Some((parent, name)) => {
            match root.symlink_metadata(parent) {
                Err(e) if missing(&e) => return Ok(None),
                Err(e) => return Err(e),
                // A file of that name holds no config.
                Ok(meta) if meta.is_file() => return Ok(None),
                Ok(meta) if meta.is_symlink() => {
                    return refused(&format!("{parent} is a link"));
                }
                Ok(_) => {}
            }
            (root.open_dir_nofollow(parent)?, name)
        }
    };
    match dir.symlink_metadata(name) {
        Err(e) if missing(&e) => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if meta.is_symlink() => return refused("This is a link"),
        Ok(meta) if !meta.is_file() => return refused("This is not a file"),
        Ok(meta) if meta.len() > FILE => {
            return Err(io::Error::other(
                "MCP config exceeds the inspection size limit of 256 KiB.",
            ));
        }
        Ok(_) => {}
    }
    match ruca_workspace::repo_hooks::read_single_config(&dir, name, FILE as usize)? {
        Some(text) => Ok(Some(text)),
        None => refused("This file is linked from another place"),
    }
}

fn servers(text: &str) -> Result<Vec<Server>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // serde_json names the place of a mistake, not what stands there.
    let config: Value = serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?;
    if !config.is_object() {
        return Err("MCP config must be an object.".into());
    }
    let servers = match &config["mcpServers"] {
        Value::Null => return Ok(vec![]),
        Value::Object(servers) => servers,
        _ => return Err("mcpServers must be an object.".into()),
    };
    if servers.len() > SERVERS {
        return Err(format!("MCP config has more than {SERVERS} servers."));
    }
    Ok(servers.iter().map(|(n, entry)| server(n, entry)).collect())
}

fn server(name: &str, entry: &Value) -> Server {
    let text = |key: &str| {
        let text = entry[key].as_str().map(str::trim);
        text.filter(|text| !text.is_empty())
    };
    let command = text("command").or_else(|| entry["command"][0].as_str());
    let url = text("url").or_else(|| text("httpUrl"));
    let transport = match entry["type"].as_str() {
        Some("stdio" | "local") => "stdio",
        Some("http" | "streamable-http" | "sse" | "remote") => "http",
        _ if url.is_some() => "http",
        _ if command.is_some() => "stdio",
        _ => "unknown",
    };
    let found = match (transport, command, url) {
        _ if !entry.is_object() => Err("Server entry must be an object."),
        ("stdio", Some(command), _) => Ok(program(command)),
        ("stdio", ..) => Err("Missing command."),
        ("http", _, Some(url)) => Ok(host(url)),
        ("http", ..) => Err("Missing URL."),
        _ => Err("Missing command or URL."),
    };
    let status = match &found {
        Err(_) => "invalid",
        Ok(_) if entry["enabled"] == false || entry["disabled"] == true => "disabled",
        Ok(_) => "enabled",
    };
    Server {
        name: plain(name, NAME),
        transport,
        status,
        detail: found.unwrap_or_else(str::to_owned),
        env: names(&entry["env"]),
        headers: names(&entry["headers"]),
    }
}

/// Arguments and assignments written into the command can hold a secret.
fn program(command: &str) -> String {
    if command.contains(|c: char| c.is_whitespace() || c == '=') || command.contains("://") {
        "Command with arguments, not shown".into()
    } else {
        plain(command, DETAIL)
    }
}

fn host(url: &str) -> String {
    let url = url::Url::parse(url).ok();
    let host = url.as_ref().and_then(|url| {
        let host = url.host_str()?;
        Some(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        })
    });
    host.map_or_else(|| "HTTP server".into(), |host| plain(&host, DETAIL))
}

fn names(values: &Value) -> String {
    let names = values.as_object().into_iter().flat_map(|map| map.keys());
    let names: Vec<_> = names.take(SERVERS).map(|name| plain(name, NAME)).collect();
    plain(&names.join(", "), DETAIL)
}

/// One line of at most `limit` characters.
fn plain(text: &str, limit: usize) -> String {
    let mut chars = text.chars().filter(|c| !c.is_control());
    let mut line: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        line.push('…');
    }
    line
}

/// Writes the workspace's empty config where there is none.
pub(super) fn create(path: &Path) -> io::Result<PathBuf> {
    let root = root(path)?;
    let name = CANDIDATES[0].1;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = root.open_with(name, &options).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => io::Error::other(format!(
            "{name} exists already and was left as it is. Refresh to see it."
        )),
        _ => io::Error::other(format!("Failed to create {name}: {e}")),
    })?;
    if let Err(e) = file.write_all(STARTER.as_bytes()) {
        let _ = root.remove_file(name);
        return Err(io::Error::other(format!("Failed to create {name}: {e}")));
    }
    Ok(path.join(name))
}

#[cfg(test)]
mod tests;
