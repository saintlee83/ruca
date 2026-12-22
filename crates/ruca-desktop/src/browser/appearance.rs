//! Orca's per-site Appearance: whether a site is told that light or dark is preferred. Kept in
//! memory for the app session and shared by every tab, as nothing of a private page is stored.
use super::{Browser, Page, egui};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
};
use std::collections::HashMap;
use wry::WebViewExtMacOS;

type Sites = HashMap<String, bool>;

fn id() -> egui::Id {
    egui::Id::new("browser-site-appearance")
}

/// Whether `site` was set to dark or to light, or neither.
fn chosen(ctx: &egui::Context, site: &str) -> Option<bool> {
    ctx.data(|d| d.get_temp::<Sites>(id())?.get(site).copied())
}

fn choose(ctx: &egui::Context, site: &str, dark: Option<bool>) {
    ctx.data_mut(|d| {
        let sites = d.get_temp_mut_or_default::<Sites>(id());
        match dark {
            Some(dark) => sites.insert(site.to_owned(), dark),
            None => sites.remove(site),
        }
    });
}

/// The submenu of the Browser menu.
pub(super) fn menu(ui: &mut egui::Ui, site: Option<&str>) {
    ui.add_enabled_ui(site.is_some(), |ui| {
        ui.menu_button("Appearance", |ui| {
            let Some(site) = site else { return };
            let now = chosen(ui.ctx(), site);
            for (label, dark) in [
                ("Match Ruca", None),
                ("Light", Some(false)),
                ("Dark", Some(true)),
            ] {
                if ui.radio(now == dark, label).clicked() {
                    choose(ui.ctx(), site, dark);
                    ui.close();
                }
                if dark.is_none() {
                    ui.separator();
                }
            }
        });
    });
}

impl Browser {
    pub(super) fn dark(&self, ctx: &egui::Context) -> bool {
        self.site()
            .and_then(|site| chosen(ctx, site))
            .unwrap_or(ctx.theme() == egui::Theme::Dark)
    }
}

impl Page {
    /// WebKit answers `prefers-color-scheme` from the view's own appearance.
    pub(super) fn dress(&mut self, dark: bool) {
        let Some(view) = &self.view else { return };
        if self.dark.replace(dark) != Some(dark) {
            // SAFETY: AppKit's constant names.
            let name = unsafe {
                if dark {
                    NSAppearanceNameDarkAqua
                } else {
                    NSAppearanceNameAqua
                }
            };
            view.webview()
                .setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tab, tests::window};
    use egui_kittest::kittest::Queryable;
    use ruca_sessions::Uuid;

    #[test]
    fn a_site_keeps_its_appearance_in_every_tab_until_it_matches_ruca_again() -> std::io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        h.ctx.set_theme(egui::ThemePreference::Light);
        h.state_mut().settings.appearance = "light".into();
        let path = h.state().workspace.clone().unwrap();
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let [first, same, other] = [
            "https://one.example/a",
            "https://one.example/b",
            "https://two.example/",
        ]
        .map(|url| tabs.browser_pages.restore(Uuid::new_v4(), Some(url)));
        tabs.reveal(Tab::BrowserPage(first));
        h.run_steps(3);
        let dark = |h: &egui_kittest::Harness<'_, crate::Desktop>| {
            let pages = &h.state().benches[&path].browser_pages.open;
            [first, same, other].map(|id| pages[&id].dark(&h.ctx))
        };
        let pick = |h: &mut egui_kittest::Harness<'_, crate::Desktop>, label| {
            h.get_by_label("Browser menu").click();
            h.run_steps(3);
            h.get_by_label_contains("Appearance").click();
            h.run_steps(3);
            h.get_by_label(label).click();
            h.run_steps(3);
        };
        assert_eq!(dark(&h), [false; 3]);
        pick(&mut h, "Dark");
        assert_eq!(dark(&h), [true, true, false]);
        let saved = serde_json::to_string(&h.state().snapshot(&h.ctx))?;
        assert!(!saved.contains("site-appearance"));
        h.state_mut().settings.appearance = "dark".into();
        h.run_steps(2);
        pick(&mut h, "Light");
        assert_eq!(dark(&h), [false, false, true]);
        pick(&mut h, "Match Ruca");
        assert_eq!(dark(&h), [true; 3]);
        Ok(())
    }
}
