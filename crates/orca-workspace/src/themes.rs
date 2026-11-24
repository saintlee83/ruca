use crate::plugin::{PluginFolder, id, plugin_key};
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
        self.packs.retain(|_, pack| pack.enabled);
        self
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

impl Store {
    pub fn appearance(&self) -> io::Result<Appearance> {
        let catalog = self.catalog()?;
        Ok(catalog.appearance.available(catalog.plugins_disabled))
    }

    pub fn installed_theme_packs(&self) -> io::Result<BTreeMap<String, ThemePack>> {
        Ok(self.catalog()?.appearance.packs)
    }

    pub fn set_theme_pack_enabled(&self, key: &str, enabled: bool) -> io::Result<ThemePack> {
        self.change_catalog(|c| {
            c.appearance
                .packs
                .get_mut(key)
                .ok_or_else(|| invalid("Unknown theme pack"))?
                .enabled = enabled;
            if c.appearance.selected_theme().is_none() {
                c.appearance.selected = None;
            }
            Ok(c.appearance.packs[key].clone())
        })
    }

    /// Validate an unpacked theme and read its contributed palettes without installing it.
    pub fn inspect_theme_pack(root: &PluginFolder) -> io::Result<(String, ThemePack)> {
        let manifest = root.json("orca-plugin.json")?;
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
        };
        for item in items {
            let key = id(&item["id"])?;
            let palette = root.json(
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

    pub fn install_theme_pack(&self, dir: &Path) -> io::Result<String> {
        let (key, mut pack) = Self::inspect_theme_pack(&PluginFolder::open(dir)?)?;
        self.change_catalog(|c| {
            pack.enabled = c.appearance.packs.get(&key).is_none_or(|p| p.enabled);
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
            if theme.is_some() && c.plugins_disabled {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Plugin system is disabled",
                ));
            }
            c.appearance.selected = theme.map(str::to_owned);
            if theme.is_some() && c.appearance.selected_theme().is_none() {
                return Err(invalid("Unknown theme"));
            }
            Ok(c.appearance.clone().available(c.plugins_disabled))
        })
    }
}
