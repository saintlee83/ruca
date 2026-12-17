//! Project templates from .orca/templates. Keep directory traversal and reads
//! relative to the open workspace, including when a picker has been left open.
use crate::document;
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) struct Template {
    pub path: PathBuf,
    pub title: String,
}

fn title(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let words = stem.replace(['_', '-'], " ");
    let title = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = title.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => "Untitled".into(),
    }
}

fn directory(root: &Dir) -> io::Result<Dir> {
    root.open_dir_nofollow(".orca")?
        .open_dir_nofollow("templates")
}

pub(super) fn list(root: &Dir) -> io::Result<Vec<Template>> {
    fn visit(dir: &Dir, path: &Path, depth: usize, found: &mut Vec<Template>) -> io::Result<()> {
        for entry in dir.entries()? {
            if found.len() >= 100 {
                break;
            }
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            let relative = path.join(&name);
            if kind.is_dir() && depth < 8 && name != ".git" && name != "node_modules" {
                visit(&dir.open_dir_nofollow(name)?, &relative, depth + 1, found)?;
            } else if kind.is_file()
                && relative.extension().is_some_and(|ext| {
                    ["md", "mdx", "markdown"]
                        .iter()
                        .any(|s| ext.eq_ignore_ascii_case(s))
                })
            {
                found.push(Template {
                    title: title(&relative),
                    path: relative,
                });
            }
        }
        Ok(())
    }

    let dir = match directory(root) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut templates = vec![];
    visit(&dir, Path::new(""), 0, &mut templates)?;
    templates.sort_by_cached_key(|t| (t.title.to_lowercase(), t.path.clone()));
    Ok(templates)
}

pub(super) fn read(root: &Dir, path: &Path) -> io::Result<String> {
    let mut dir = directory(root)?;
    for component in path.parent().unwrap_or(Path::new("")).iter() {
        dir = dir.open_dir_nofollow(component)?;
    }
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Choose a Markdown template."))?;
    let text = document::read_file(&dir, Path::new(name), document::MAX_BYTES)?;
    String::from_utf8(text)
        .ok()
        .filter(|s| !s.contains('\0'))
        .ok_or_else(|| io::Error::other("Choose a UTF-8 text template."))
}

pub(super) fn render(text: &str, filename: &str, now: &jiff::Zoned) -> io::Result<String> {
    let title = title(Path::new(filename));
    let date = now.strftime("%Y-%m-%d").to_string();
    let time = now.strftime("%H:%M").to_string();
    let datetime = format!("{date} {time}");
    let pattern = regex::Regex::new(r"\{\{\s*(title|filename|date|time|datetime)\s*\}\}").unwrap();
    let mut output = String::new();
    let mut end = 0;
    for matched in pattern.captures_iter(text) {
        let token = matched.get(0).unwrap();
        output.push_str(&text[end..token.start()]);
        output.push_str(match &matched[1] {
            "title" => &title,
            "filename" => filename,
            "date" => &date,
            "time" => &time,
            _ => &datetime,
        });
        if output.len() > document::MAX_BYTES {
            break;
        }
        end = token.end();
    }
    if output.len() + (text.len() - end) > document::MAX_BYTES {
        return Err(io::Error::other(
            "The rendered template exceeds the 4 MiB editor limit.",
        ));
    }
    output.push_str(&text[end..]);
    Ok(output)
}
