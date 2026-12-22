mod bundled;
use crate::plugin::{PluginFolder, contributed, id, plugin_key};
use crate::{Store, invalid};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Theme {
    pub title: String,
    pub dark: bool,
    pub colors: BTreeMap<String, [u8; 3]>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ThemePack {
    // Legacy catalog snapshots predate per-pack lifecycle and all represented active packs.
    #[serde(default = "enabled_by_default", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    pub name: String,
    pub version: String,
    pub themes: BTreeMap<String, Theme>,
    /// What else its manifest contributes, which Ruca has no use for: names by kind.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unsupported: BTreeMap<String, Vec<String>>,
    /// It comes with Ruca: it can be turned off but not removed.
    #[serde(skip)]
    pub bundled: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Appearance {
    pub packs: BTreeMap<String, ThemePack>,
    pub selected: Option<String>,
}

fn enabled_by_default() -> bool {
    true
}
fn is_enabled(value: &bool) -> bool {
    *value
}

impl Appearance {
    fn available(mut self, plugins_disabled: bool) -> Self {
        if plugins_disabled {
            return Self::default();
        }
        self = self.with_bundled();
        self.packs.retain(|_, pack| pack.enabled);
        self
    }
    /// The packs installed and those that come with Ruca. The catalog holds a bundled pack
    /// only while it is off, and nothing but that is read from it.
    fn with_bundled(mut self) -> Self {
        for (key, pack) in &*bundled::PACKS {
            let mut pack = pack.clone();
            pack.enabled = self.packs.get(key).is_none_or(|saved| saved.enabled);
            self.packs.insert(key.clone(), pack);
        }
        self
    }
    /// Drops a selection whose theme is gone or turned off.
    fn settle(&mut self) {
        if self.clone().with_bundled().selected_theme().is_none() {
            self.selected = None;
        }
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.packs.is_empty() && self.selected.is_none()
    }
    pub fn selected_theme(&self) -> Option<&Theme> {
        let (pack, id) = self.selected.as_deref()?.split_once('/')?;
        self.packs.get(pack).filter(|p| p.enabled)?.themes.get(id)
    }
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

/// The pack `read` gives the manifest and theme files of.
fn parse(read: impl Fn(&str) -> io::Result<Value>) -> io::Result<(String, ThemePack)> {
    let manifest = read("orca-plugin.json")?;
    if manifest["manifestVersion"] != 2
        || manifest["execution"] != "data"
        || manifest.get("main").is_some()
        || manifest
            .get("capabilities")
            .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(invalid("Expected an Orca v2 data-only theme pack"));
    }
    let key = plugin_key(&manifest)?;
    let items = manifest["contributes"]["themes"]
        .as_array()
        .filter(|a| (1..=64).contains(&a.len()))
        .ok_or_else(|| invalid("A pack must contribute 1 to 64 themes"))?;
    let mut pack = ThemePack {
        enabled: true,
        name: label(&manifest["name"])?,
        version: label(&manifest["version"])?,
        themes: BTreeMap::new(),
        unsupported: contributed(&manifest, &["themes"]),
        bundled: false,
    };
    for item in items {
        let key = id(&item["id"])?;
        let palette = read(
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
    Ok((key, pack))
}

impl Store {
    pub fn appearance(&self) -> io::Result<Appearance> {
        let catalog = self.catalog()?;
        Ok(catalog.appearance.available(catalog.plugins_disabled))
    }

    pub fn installed_theme_packs(&self) -> io::Result<BTreeMap<String, ThemePack>> {
        Ok(self.catalog()?.appearance.with_bundled().packs)
    }

    pub fn set_theme_pack_enabled(&self, key: &str, enabled: bool) -> io::Result<ThemePack> {
        self.change_catalog(|c| {
            let mut pack = c
                .appearance
                .clone()
                .with_bundled()
                .packs
                .remove(key)
                .ok_or_else(|| invalid("Unknown theme pack"))?;
            pack.enabled = enabled;
            if pack.bundled && enabled {
                c.appearance.packs.remove(key);
            } else {
                c.appearance.packs.insert(key.to_owned(), pack.clone());
            }
            c.appearance.settle();
            Ok(pack)
        })
    }

    /// Validate an unpacked theme and read its contributed palettes without installing it.
    pub fn inspect_theme_pack(root: &PluginFolder) -> io::Result<(String, ThemePack)> {
        parse(|path| root.json(path))
    }

    pub fn install_theme_pack(&self, dir: &Path) -> io::Result<String> {
        let (key, mut pack) = Self::inspect_theme_pack(&PluginFolder::open(dir)?)?;
        if bundled::PACKS.contains_key(&key) {
            return Err(invalid(
                "A theme pack with this ID comes with Ruca. Give yours another ID.",
            ));
        }
        self.change_catalog(|c| {
            pack.enabled = c.appearance.packs.get(&key).is_none_or(|p| p.enabled);
            c.appearance.packs.insert(key.clone(), pack);
            c.appearance.settle();
            Ok(key)
        })
    }

    pub fn remove_theme_pack(&self, key: &str) -> io::Result<()> {
        if bundled::PACKS.contains_key(key) {
            return Err(invalid(
                "This theme pack comes with Ruca. Turn it off instead.",
            ));
        }
        self.change_catalog(|c| {
            c.appearance
                .packs
                .remove(key)
                .ok_or_else(|| invalid("Unknown theme pack"))?;
            c.appearance.settle();
            Ok(())
        })
    }

    pub fn select_theme(&self, theme: Option<&str>) -> io::Result<Appearance> {
        self.change_catalog(|c| {
            if theme.is_some() && c.plugins_disabled {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Plugin system is disabled",
                ));
            }
            c.appearance.selected = theme.map(str::to_owned);
            c.appearance.settle();
            if theme.is_some() && c.appearance.selected.is_none() {
                return Err(invalid("Unknown theme"));
            }
            Ok(c.appearance.clone().available(c.plugins_disabled))
        })
    }
}
