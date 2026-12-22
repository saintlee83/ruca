//! The theme packs that come with Ruca, as Orca bundles them. `README.md` and the LICENSE
//! beside each say where they are from.

use super::{ThemePack, parse};
use crate::invalid;
use std::{collections::BTreeMap, sync::LazyLock};

type Files = &'static [(&'static str, &'static str)];

macro_rules! files {
    ($dir:literal: $($name:literal),+ $(,)?) => {
        &[$(($name, include_str!(concat!($dir, "/", $name)))),+]
    };
}

const FILES: [Files; 2] = [
    files!("vscode": "orca-plugin.json", "vs-code-dark.json", "vs-code-dark-modern.json",
        "vs-code-light.json", "vs-code-light-modern.json"),
    files!("github": "orca-plugin.json", "github-light-default.json",
        "github-light-high-contrast.json", "github-dark-default.json",
        "github-dark-high-contrast.json", "github-dark-dimmed.json"),
];

/// By key, read as an installed pack's folder is.
pub(super) static PACKS: LazyLock<BTreeMap<String, ThemePack>> = LazyLock::new(|| {
    FILES
        .iter()
        .map(|files| {
            let (key, mut pack) = parse(|path| {
                let file = files.iter().find(|(name, _)| *name == path);
                let (_, text) = file.ok_or_else(|| invalid("Missing theme file"))?;
                Ok(serde_json::from_str(text)?)
            })
            .expect("the bundled theme packs are valid");
            pack.bundled = true;
            (key, pack)
        })
        .collect()
});

#[cfg(test)]
mod tests {
    use crate::Store;
    use std::io;

    const DIMMED: &str = "ruca.github-themes/github-dark-dimmed";

    #[test]
    fn bundled_packs_are_offered_and_can_be_turned_off_but_not_removed() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let store = Store::new(profile.path().to_owned());
        let titles = |store: &Store| -> io::Result<Vec<String>> {
            let packs = store.appearance()?.packs;
            let themes = packs.values().flat_map(|pack| pack.themes.values());
            Ok(themes.map(|theme| theme.title.clone()).collect())
        };
        assert_eq!(
            titles(&store)?,
            [
                "GitHub Dark Default",
                "GitHub Dark Dimmed",
                "GitHub Dark High Contrast",
                "GitHub Light Default",
                "GitHub Light High Contrast",
                "VS Code Dark+",
                "VS Code Dark Modern",
                "VS Code Light+",
                "VS Code Light Modern"
            ]
        );
        let chosen = store.select_theme(Some(DIMMED))?;
        assert_eq!(chosen.selected_theme().unwrap().title, "GitHub Dark Dimmed");
        assert!(store.remove_theme_pack("ruca.github-themes").is_err());
        assert!(store.appearance()?.selected_theme().is_some());
        store.set_theme_pack_enabled("ruca.github-themes", false)?;
        // Kept across a restart, and its selection went with it.
        let store = Store::new(profile.path().to_owned());
        assert!(!store.installed_theme_packs()?["ruca.github-themes"].enabled);
        assert_eq!(titles(&store)?.len(), 4);
        assert!(store.appearance()?.selected.is_none());
        assert!(store.select_theme(Some(DIMMED)).is_err());
        store.set_theme_pack_enabled("ruca.github-themes", true)?;
        assert_eq!(titles(&store)?.len(), 9);
        store.set_plugin_system_enabled(false)?;
        assert!(titles(&store)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_pack_names_what_it_contributes_beyond_themes() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("profile"));
        let pack = temp.path().join("pack");
        let write = |id: &str, publisher: &str| {
            std::fs::create_dir_all(&pack)?;
            let manifest = serde_json::json!({"manifestVersion":2,"execution":"data","id":id,
                "publisher":publisher,"name":"Mine","version":"1","contributes":{
                    "themes":[{"id":"dawn","title":"Dawn","path":"theme.json"}],
                    "fonts":[{"family":"Mono","path":"mono.woff2"}],"panels":[],
                    "languagePacks":["ko"]}});
            std::fs::write(pack.join("orca-plugin.json"), manifest.to_string())?;
            let theme =
                r##"{"schemaVersion":1,"base":"light","tokens":{"--foreground":"#123456"}}"##;
            std::fs::write(pack.join("theme.json"), theme)
        };
        write("mine", "acme")?;
        store.install_theme_pack(&pack)?;
        let saved = &store.installed_theme_packs()?["acme.mine"];
        assert!(!saved.bundled);
        let unsupported: Vec<_> = saved.unsupported.iter().collect();
        assert_eq!(
            unsupported,
            [
                (&"fonts".to_owned(), &vec!["Mono".to_owned()]),
                (&"languagePacks".to_owned(), &vec!["ko".to_owned()])
            ]
        );
        // A folder cannot take the place of a pack that comes with Ruca.
        write("github-themes", "ruca")?;
        assert!(store.install_theme_pack(&pack).is_err());
        Ok(())
    }
}
