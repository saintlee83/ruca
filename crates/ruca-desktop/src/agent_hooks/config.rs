//! Ruca's entries in the `hooks` of an agent's JSON config. Every other entry keeps its text
//! and its place.

use super::Event;
use ruca_sessions::agent_report;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::{
    fmt, fs,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// An object whose members keep their order and their text.
pub(super) struct Object<'a>(pub(super) Vec<(String, &'a str)>);

impl<'de: 'a, 'a> Deserialize<'de> for Object<'a> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Vec<(String, &'de str)>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut members: Self::Value = Vec::new();
                while let Some((name, value)) = map.next_entry::<String, &'de RawValue>()? {
                    if members.iter().any(|(other, _)| *other == name) {
                        return Err(serde::de::Error::custom(format!("{name} is there twice")));
                    }
                    members.push((name, value.get()));
                }
                Ok(members)
            }
        }
        from.deserialize_map(Members).map(Self)
    }
}

fn items(text: &str) -> serde_json::Result<Vec<&str>> {
    let items: Vec<&RawValue> = serde_json::from_str(text)?;
    Ok(items.into_iter().map(RawValue::get).collect())
}

/// The members or items between two brackets, each on its own line as agents write them.
fn lines(open: char, parts: Vec<String>, close: char, depth: usize) -> String {
    if parts.is_empty() {
        return format!("{open}{close}");
    }
    let indent = "  ".repeat(depth);
    let parts = parts.join(&format!(",\n{indent}  "));
    format!("{open}\n{indent}  {parts}\n{indent}{close}")
}

fn object<'a>(members: impl Iterator<Item = (&'a str, &'a str)>, depth: usize) -> String {
    let member = |(name, value)| format!("{}: {value}", serde_json::Value::from(name));
    lines('{', members.map(member).collect(), '}', depth)
}

fn array(items: impl IntoIterator<Item = String>, depth: usize) -> String {
    lines('[', items.into_iter().collect(), ']', depth)
}

fn is_ruca(hook: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Hook {
        command: String,
    }
    serde_json::from_str::<Hook>(hook).is_ok_and(|hook| agent_report::is_command(&hook.command))
}

/// The group without Ruca's hooks: `None` when it has none, and empty when it had no other.
fn without_ruca(group: &str) -> Option<Option<String>> {
    let Object(members) = serde_json::from_str(group).ok()?;
    let (_, hooks) = members.iter().find(|(name, _)| name == "hooks")?;
    let hooks = items(hooks).ok()?;
    if !hooks.iter().any(|hook| is_ruca(hook)) {
        return None;
    }
    let others: Vec<String> = hooks
        .into_iter()
        .filter(|hook| !is_ruca(hook))
        .map(str::to_owned)
        .collect();
    if others.is_empty() {
        return Some(None);
    }
    let others = array(others, 4);
    let members = members.iter().map(|(name, value)| match name.as_str() {
        "hooks" => (name.as_str(), others.as_str()),
        _ => (name.as_str(), *value),
    });
    Some(Some(object(members, 3)))
}

fn entry(event: &Event) -> String {
    let command = serde_json::Value::from(agent_report::command(event.agent, event.state));
    // Gemini counts milliseconds, and shows a hook without a name by its whole command.
    let (timeout, name) = match event.agent {
        super::GEMINI => ("5000", Some(("name", "\"ruca-status\""))),
        _ => ("5", None),
    };
    let hook = [
        ("type", "\"command\""),
        ("command", &command.to_string()),
        ("timeout", timeout),
    ];
    let hooks = array([object(hook.into_iter().chain(name), 5)], 4);
    let matcher = event
        .matcher
        .map(|m| serde_json::Value::from(m).to_string());
    let matcher = matcher.as_deref().map(|m| ("matcher", m));
    object(matcher.into_iter().chain([("hooks", hooks.as_str())]), 3)
}

/// The config with each event's entry there, gone, or for `None` as it was. `None` when that
/// is the config already.
pub(super) fn edit(
    text: &str,
    events: &[Event],
    wanted: impl Fn(&Event) -> Option<bool>,
) -> io::Result<Option<String>> {
    let blank = text.trim().is_empty();
    let Object(mut members) = serde_json::from_str(if blank { "{}" } else { text })?;
    let at = members.iter().position(|(name, _)| name == "hooks");
    let Object(before) = serde_json::from_str(at.map_or("{}", |at| members[at].1))?;
    let mut hooks: Vec<(String, String)> = before
        .into_iter()
        .map(|(name, groups)| (name, groups.to_owned()))
        .collect();
    let mut changed = false;
    for event in events {
        let Some(wanted) = wanted(event) else {
            continue;
        };
        let slot = hooks.iter().position(|(name, _)| name == event.name);
        let groups = items(slot.map_or("[]", |slot| &hooks[slot].1))?;
        let own = entry(event);
        let same = |group: &&str| {
            let value = |text| serde_json::from_str::<serde_json::Value>(text).ok();
            value(group) == value(&own)
        };
        let old = groups.iter().filter(|g| without_ruca(g).is_some()).count();
        if old == usize::from(wanted) && groups.iter().filter(|g| same(g)).count() == old {
            continue;
        }
        changed = true;
        // Last, so that the others keep their places.
        let groups: Vec<String> = groups
            .iter()
            .filter_map(|group| without_ruca(group).unwrap_or_else(|| Some((*group).to_owned())))
            .chain(wanted.then_some(own))
            .collect();
        match (slot, groups.is_empty()) {
            (Some(slot), true) => drop(hooks.remove(slot)),
            (Some(slot), false) => hooks[slot].1 = array(groups, 2),
            (None, _) => hooks.push((event.name.to_owned(), array(groups, 2))),
        }
    }
    if !changed {
        return Ok(None);
    }
    let hooks = object(hooks.iter().map(|(name, groups)| (&**name, &**groups)), 1);
    match at {
        Some(at) if hooks == "{}" => drop(members.remove(at)),
        Some(at) => members[at].1 = &hooks,
        None => members.push(("hooks".to_owned(), &hooks)),
    }
    let after = if blank {
        "\n"
    } else {
        &text[text.trim_end().len()..]
    };
    let whole = object(members.iter().map(|(name, value)| (&**name, *value)), 0);
    Ok(Some(whole + after))
}

/// The file itself, or the one a link leads to, as a new one takes its place.
fn target(path: &Path) -> io::Result<PathBuf> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => path.canonicalize(),
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(path.to_owned()),
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match path.metadata() {
        // SAFETY: geteuid has no preconditions and cannot fail.
        Ok(meta) if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } => {
            Err(io::Error::other("it is not a file of yours"))
        }
        Ok(_) => fs::read_to_string(path).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Edits `path` as a whole, keeping its permissions, and starts over when someone else saves
/// it meanwhile. One left empty is removed.
// shortcut: a save between the last look and the rename is lost, as agents take no lock Ruca
// could share; use one if they ever offer it.
pub(super) fn update(
    path: &Path,
    edit: impl Fn(&str) -> io::Result<Option<String>>,
) -> io::Result<()> {
    #[cfg(test)]
    super::refuse_real(path)?;
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    // Another Ruca can be at it: the folder is what both can lock and nobody else sees.
    let lock = match fs::File::open(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        folder => Some(folder?),
    };
    // Some network folders have no locks.
    let _ = lock.as_ref().map(fs::File::lock);
    for _ in 0..5 {
        let target = target(path)?;
        let before = read(&target)?;
        let Some(after) = edit(before.as_deref().unwrap_or_default())? else {
            return Ok(());
        };
        if after.is_empty() {
            return match fs::remove_file(&target) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        fs::create_dir_all(folder)?;
        let beside = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut partial = tempfile::NamedTempFile::new_in(beside)?;
        partial.write_all(after.as_bytes())?;
        if before.is_some() {
            partial
                .as_file()
                .set_permissions(target.metadata()?.permissions())?;
        }
        partial.as_file().sync_all()?;
        if read(&target)? != before {
            continue;
        }
        if before.is_some() {
            partial.persist(&target)?;
        } else if partial.persist_noclobber(&target).is_err() {
            continue;
        }
        return Ok(());
    }
    Err(io::Error::other("another program keeps changing it"))
}

#[cfg(test)]
mod tests;
