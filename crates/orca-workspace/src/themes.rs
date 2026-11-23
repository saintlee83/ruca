use crate::{Store, invalid};
use cap_std::{ambient_authority, fs::Dir};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::{Component, Path},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Theme {
    pub title: String,
    pub dark: bool,
    pub colors: BTreeMap<String, [u8; 3]>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ThemePack {
    pub name: String,
    pub version: String,
    pub themes: BTreeMap<String, Theme>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Appearance {
    pub packs: BTreeMap<String, ThemePack>,
    pub selected: Option<String>,
}

impl Appearance {
    pub(crate) fn is_empty(&self) -> bool {
        self.packs.is_empty() && self.selected.is_none()
    }
    pub fn selected_theme(&self) -> Option<&Theme> {
        let (pack, id) = self.selected.as_deref()?.split_once('/')?;
        self.packs.get(pack)?.themes.get(id)
    }
}

fn json(dir: &Dir, path: &str) -> io::Result<Value> {
    if path.is_empty()
        || path.len() > 1024
        || path.contains(['\\', ':'])
        || Path::new(path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid("Invalid plugin artifact path"));
    }
    // The capability root also confines symlink targets while opening the file.
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NONBLOCK);
    let file = dir.open_with(path, &opts)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Expected a regular plugin file"));
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 1024 * 1024 {
        return Err(invalid("Plugin artifact exceeds 1 MiB"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn id(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !s.starts_with('-')
                && !s.ends_with('-')
        })
        .ok_or_else(|| invalid("Invalid plugin identifier"))
}

fn label(value: &Value) -> io::Result<String> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| invalid("Invalid plugin name or version"))
}

fn color(val: &Value) -> Option<[u8; 3]> {
    let hex = val.as_str()?.strip_prefix('#')?;
    if !hex.is_ascii() || hex.len() != 6 {
        return None;
    }
    Some([
        u8::from_str_radix(&hex[..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..], 16).ok()?,
    ])
}

impl Store {
    pub fn appearance(&self) -> io::Result<Appearance> {
        Ok(self.catalog()?.appearance)
    }

    pub fn install_theme_pack(&self, dir: &Path) -> io::Result<String> {
        let root = Dir::open_ambient_dir(dir, ambient_authority())?;
        let manifest = json(&root, "orca-plugin.json")?;
        if manifest["manifestVersion"] != 2
            || manifest["execution"] != "data"
            || manifest.get("main").is_some()
            || manifest
                .get("capabilities")
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        {
            return Err(invalid("Expected an Orca v2 data-only theme pack"));
        }
        let key = match manifest.get("publisher") {
            None => id(&manifest["id"])?.to_owned(),
            Some(publisher) => format!("{}.{}", id(publisher)?, id(&manifest["id"])?),
        };
        let items = manifest["contributes"]["themes"]
            .as_array()
            .filter(|a| (1..=64).contains(&a.len()))
            .ok_or_else(|| invalid("A pack must contribute 1 to 64 themes"))?;
        let mut pack = ThemePack {
            name: label(&manifest["name"])?,
            version: label(&manifest["version"])?,
            themes: BTreeMap::new(),
        };
        for item in items {
            let key = id(&item["id"])?;
            let palette = json(
                &root,
                item["path"]
                    .as_str()
                    .ok_or_else(|| invalid("Missing theme path"))?,
            )?;
            if palette["schemaVersion"] != 1
                || !matches!(palette["base"].as_str(), Some("dark" | "light"))
            {
                return Err(invalid("Invalid theme schema or base"));
            }
            let tokens = palette["tokens"]
                .as_object()
                .ok_or_else(|| invalid("Missing theme tokens"))?;
            let mut colors = BTreeMap::new();
            for name in [
                "--background",
                "--editor-surface",
                "--popover",
                "--sidebar",
                "--border",
                "--foreground",
                "--accent",
                "--primary",
            ] {
                if let Some(rgb) = tokens.get(name).and_then(color) {
                    colors.insert(name.to_owned(), rgb);
                }
            }
            if colors.is_empty() {
                return Err(invalid("Theme has no supported RGB colors"));
            }
            let theme = Theme {
                title: label(&item["title"])?,
                dark: palette["base"] == "dark",
                colors,
            };
            if pack.themes.insert(key.to_owned(), theme).is_some() {
                return Err(invalid("Duplicate theme ID"));
            }
        }
        self.change_catalog(|c| {
            c.appearance.packs.insert(key.clone(), pack);
            if c.appearance.selected_theme().is_none() {
                c.appearance.selected = None;
            }
            Ok(key)
        })
    }

    pub fn remove_theme_pack(&self, key: &str) -> io::Result<()> {
        self.change_catalog(|c| {
            c.appearance
                .packs
                .remove(key)
                .ok_or_else(|| invalid("Unknown theme pack"))?;
            if c.appearance.selected_theme().is_none() {
                c.appearance.selected = None;
            }
            Ok(())
        })
    }

    pub fn select_theme(&self, theme: Option<&str>) -> io::Result<Appearance> {
        self.change_catalog(|c| {
            c.appearance.selected = theme.map(str::to_owned);
            if theme.is_some() && c.appearance.selected_theme().is_none() {
                return Err(invalid("Unknown theme"));
            }
            Ok(c.appearance.clone())
        })
    }
}
