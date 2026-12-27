//! Finds and reads the configuration of Ghostty and kitty. It is not Ruca's: it is only read,
//! from a few regular files of a size that such files have, and nothing that it names is run.
use crate::terminal::open_regular;
use std::{
    collections::{HashSet, VecDeque},
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 64;
const MAX_BYTES: u64 = 256 * 1024;
const MAX_ENTRIES: usize = 1000;
const MAX_LEFT_OUT: usize = 100;

/// The settings in the order they are written.
pub(super) type Values = Vec<(String, String)>;

/// Where to look for files.
pub(super) struct Places<'a> {
    pub home: PathBuf,
    pub variable: &'a dyn Fn(&str) -> Option<OsString>,
    pub mac: bool,
}

impl Places<'_> {
    fn expanded(&self, path: &str) -> PathBuf {
        match path.strip_prefix('~') {
            Some("") => self.home.clone(),
            Some(rest) if rest.starts_with('/') => self.home.join(&rest[1..]),
            _ => path.into(),
        }
    }

    /// The absolute paths in a variable, with a colon between two.
    fn paths(&self, name: &str) -> Vec<PathBuf> {
        let value = (self.variable)(name).unwrap_or_default();
        let paths = std::env::split_paths(&value);
        let paths = paths.map(|path| match path.to_str() {
            Some(text) => self.expanded(text),
            None => path,
        });
        paths.filter(|path| path.is_absolute()).collect()
    }

    fn config(&self) -> PathBuf {
        let own = self.paths("XDG_CONFIG_HOME").into_iter().next();
        own.unwrap_or_else(|| self.home.join(".config"))
    }
}

#[derive(Default)]
pub(super) struct Reader {
    /// By their real paths: files can include each other.
    seen: HashSet<PathBuf>,
    pub files: Vec<PathBuf>,
    /// What is not taken over, and why if that is not plain.
    pub left_out: Vec<String>,
}

/// `path` is a real one: a configuration is often a link to where its owner keeps such files.
fn text(path: &Path) -> io::Result<String> {
    let (file, about) = open_regular(path)?;
    let mut bytes = vec![];
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if about.len() > MAX_BYTES || bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other("The file is too large."));
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

impl Reader {
    pub fn leave(&mut self, what: impl Into<String>) {
        let what = what.into();
        if self.left_out.len() < MAX_LEFT_OUT && !self.left_out.contains(&what) {
            self.left_out.push(what);
        }
    }

    /// The text of a file that was not read yet. It may be missing if it is `optional`. `named`
    /// is how it was written: what a variable holds is not shown.
    fn read(&mut self, path: &Path, named: &str, optional: bool) -> Option<String> {
        let file = short(named);
        let real = match path.canonicalize() {
            Ok(real) => real,
            Err(e) if optional && e.kind() == io::ErrorKind::NotFound => return None,
            Err(_) => {
                self.leave(format!("{file} (not found)"));
                return None;
            }
        };
        if self.seen.contains(&real) {
            return None;
        }
        if self.seen.len() >= MAX_FILES {
            self.leave(format!("Files after the first {MAX_FILES}"));
            return None;
        }
        let text = text(&real);
        self.seen.insert(real);
        if text.is_err() {
            self.leave(format!("{file} (cannot be read)"));
        }
        self.files.extend(text.is_ok().then(|| path.to_owned()));
        text.ok()
    }
}

/// Text of a configuration, as much of it as a line of a dialog can show.
pub(super) fn short(text: &str) -> String {
    let shown: String = text.chars().filter(|c| !c.is_control()).take(80).collect();
    shown.trim().to_owned()
}

fn named(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// The lines `key = value` of a Ghostty file.
pub(super) fn ghostty_values(text: &str) -> Values {
    let lines = text.lines().map(str::trim);
    let lines = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
    lines
        .map(|line| {
            let (key, value) = line.split_once('=').unwrap_or((line, "true"));
            (key.trim().to_owned(), unquoted(value.trim()).to_owned())
        })
        .collect()
}

fn unquoted(value: &str) -> &str {
    let inner = |sign: char| value.strip_prefix(sign)?.strip_suffix(sign);
    inner('"').or_else(|| inner('\'')).unwrap_or(value)
}

/// Ghostty's configuration: every file at its usual places, then those that `config-file` names.
pub(super) fn ghostty(places: &Places, reader: &mut Reader) -> Values {
    let mut folders = vec![places.config().join("ghostty")];
    if places.mac {
        let support = "Library/Application Support/com.mitchellh.ghostty";
        folders.push(places.home.join(support));
    }
    let usual =
        |folder: PathBuf| ["config", "config.ghostty"].map(|name| (folder.join(name), true));
    let mut files: VecDeque<_> = folders.into_iter().flat_map(usual).collect();
    let mut values = vec![];
    while let Some((path, optional)) = files.pop_front() {
        let folder = path.parent().unwrap_or(Path::new(""));
        let text = reader.read(&path, &named(&path), optional);
        for (key, value) in ghostty_values(&text.unwrap_or_default()) {
            if key != "config-file" {
                if value.is_empty() {
                    // Back to what Ghostty has without the lines before.
                    values.retain(|(known, _)| *known != key);
                } else {
                    values.push((key, value));
                }
                continue;
            }
            let file = value.strip_prefix('?');
            let path = unquoted(file.unwrap_or(&value));
            if !path.is_empty() {
                files.push_back((folder.join(places.expanded(path)), file.is_some()));
            }
        }
    }
    values
}

/// The colors of a Ghostty theme, or None if there is no file of that name in a theme folder.
pub(super) fn ghostty_theme(places: &Places, name: &str) -> Option<Values> {
    if !plain(name) {
        return None;
    }
    let mut folders = vec![places.config().join("ghostty")];
    let resources = places.paths("GHOSTTY_RESOURCES_DIR");
    if !resources.is_empty() {
        folders.extend(resources);
    } else if places.mac {
        let bundled = "Applications/Ghostty.app/Contents/Resources/ghostty";
        folders.extend([Path::new("/").join(bundled), places.home.join(bundled)]);
    } else {
        let mut shared = places.paths("XDG_DATA_DIRS");
        if shared.is_empty() {
            shared = ["/usr/local/share", "/usr/share"].map(PathBuf::from).into();
        }
        shared.push(places.home.join(".local/share"));
        shared.push("/snap/ghostty/current/share".into());
        folders.extend(shared.into_iter().map(|folder| folder.join("ghostty")));
    }
    let mut files = folders.into_iter().map(|f| f.join("themes").join(name));
    let read = |file: PathBuf| text(&file.canonicalize().ok()?).ok();
    Some(ghostty_values(&files.find_map(read)?))
}

/// Whether `name` is that of a file, and not a way to another folder.
fn plain(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    let one = matches!(parts.next(), Some(std::path::Component::Normal(_)));
    one && parts.next().is_none() && !name.contains(['/', '\\', ':', '\0'])
}

/// kitty's configuration in the first folder that has one.
pub(super) fn kitty(places: &Places, reader: &mut Reader) -> Values {
    let mut folders = places.paths("KITTY_CONFIG_DIRECTORY");
    if folders.is_empty() {
        folders = vec![
            places.config().join("kitty"),
            places.home.join(".config/kitty"),
        ];
        if places.mac {
            folders.push(places.home.join("Library/Preferences/kitty"));
        }
        let shared = places.paths("XDG_CONFIG_DIRS").into_iter();
        folders.extend(shared.map(|folder| folder.join("kitty")));
    }
    let mut values = vec![];
    let mut files = folders.into_iter().map(|folder| folder.join("kitty.conf"));
    if let Some(file) = files.find(|file| file.is_file()) {
        kitty_file(places, reader, &file, "kitty.conf", &mut values);
    }
    values
}

/// kitty reads an included file where its name stands.
fn kitty_file(
    places: &Places,
    reader: &mut Reader,
    path: &Path,
    written: &str,
    values: &mut Values,
) {
    let Some(text) = reader.read(path, written, false) else {
        return;
    };
    let folder = path.parent().unwrap_or(Path::new(""));
    let mut lines: Vec<String> = vec![];
    for line in text.lines().map(str::trim) {
        match (line.strip_prefix('\\'), lines.last_mut()) {
            // A line that goes on.
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => lines.push(line.to_owned()),
        }
    }
    for line in lines {
        let (key, value) = line.split_once(char::is_whitespace).unwrap_or((&line, ""));
        let value = value.trim();
        match key {
            _ if key.is_empty() || key.starts_with('#') => {}
            "include" => {
                let path = folder.join(places.expanded(&variables(places, value)));
                kitty_file(places, reader, &path, value, values);
            }
            "globinclude" => {
                let path = folder.join(places.expanded(&variables(places, value)));
                match matching(&path) {
                    Some(files) => {
                        for file in files {
                            kitty_file(places, reader, &file, &named(&file), values);
                        }
                    }
                    None => reader.leave("globinclude (only * and ? in a file name are known)"),
                }
            }
            _ => values.push((key.to_owned(), value.to_owned())),
        }
    }
}

/// `$NAME` and `${NAME}` replaced, those that are not set left as they are.
fn variables(places: &Places, text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('$') {
        out.push_str(before);
        let braced = after.strip_prefix('{').and_then(|t| t.split_once('}'));
        let end = after.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        let (name, next) = braced.unwrap_or_else(|| after.split_at(end.unwrap_or(after.len())));
        let value = match name {
            "KITTY_OS" => Some(if places.mac { "macos" } else { "linux" }.into()),
            "" => None,
            _ => (places.variable)(name).and_then(|value| value.into_string().ok()),
        };
        match value {
            Some(value) => {
                out.push_str(&value);
                rest = next;
            }
            None => {
                out.push('$');
                rest = after;
            }
        }
    }
    out + rest
}

/// The files for a path with `*` or `?` in its name, sorted. None for any other pattern.
fn matching(path: &Path) -> Option<Vec<PathBuf>> {
    let (folder, name) = (path.parent()?, path.file_name()?.to_str()?);
    let signs = |text: &str, signs: &[char]| text.contains(signs);
    if signs(&folder.to_string_lossy(), &['*', '?', '[']) || signs(name, &['[']) {
        return None;
    }
    let pattern = regex::escape(name).replace(r"\*", ".*").replace(r"\?", ".");
    let pattern = regex::Regex::new(&format!("(?s)^{pattern}$")).ok()?;
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let entries = entries.take(MAX_ENTRIES).map(|entry| entry.path());
    let mut files: Vec<_> = entries
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            pattern.is_match(&name) && path.is_file()
        })
        .collect();
    files.sort_unstable();
    Some(files)
}
