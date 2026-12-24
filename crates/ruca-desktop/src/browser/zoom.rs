//! Orca's page zoom per site. Kept in memory for the app session and shared by every tab, as
//! nothing of a private page is stored.
use super::{Action, Browser, egui};
use std::collections::HashMap;

type Sites = HashMap<String, f64>;

/// Chrome's zoom steps, as in Orca.
const STEPS: [f64; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];

fn id() -> egui::Id {
    egui::Id::new("browser-site-zoom")
}

/// The step before or after the one nearest to `now`, by ratio as Orca measures it.
fn step(now: f64, larger: bool) -> f64 {
    let off = |at: &usize| (STEPS[*at] / now).ln().abs();
    let nearest = (0..STEPS.len())
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .unwrap_or_default();
    STEPS[if larger {
        (nearest + 1).min(STEPS.len() - 1)
    } else {
        nearest.saturating_sub(1)
    }]
}

impl Browser {
    pub(super) fn zoom(&self, ctx: &egui::Context) -> f64 {
        self.site()
            .and_then(|site| ctx.data(|d| d.get_temp::<Sites>(id())?.get(site).copied()))
            .unwrap_or(1.0)
    }

    /// Zooms the site; every tab that shows it follows in `apply_zoom`.
    pub(super) fn zoom_site(&self, ctx: &egui::Context, action: Action) {
        let Some(site) = self.site() else { return };
        let next = match action {
            Action::ZoomIn => step(self.zoom(ctx), true),
            Action::ZoomOut => step(self.zoom(ctx), false),
            _ => 1.0,
        };
        ctx.data_mut(|d| {
            let sites = d.get_temp_mut_or_default::<Sites>(id());
            if next == 1.0 {
                sites.remove(site);
            } else {
                sites.insert(site.to_owned(), next);
            }
        });
    }

    /// Gives the view its site's zoom, when that is not what it has.
    pub(super) fn apply_zoom(&mut self, ctx: &egui::Context) {
        let zoom = self.zoom(ctx);
        if let Some(view) = &self.page.view
            && self.page.zoom.replace(zoom) != Some(zoom)
            && let Err(error) = view.zoom(zoom)
        {
            self.error = Some(error.to_string());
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
    fn a_step_goes_to_orcas_next_preset_and_stops_at_both_ends() {
        for pair in STEPS.windows(2) {
            assert_eq!(step(pair[0], true), pair[1]);
            assert_eq!(step(pair[1], false), pair[0]);
        }
        assert_eq!((step(5.0, true), step(0.25, false)), (5.0, 0.25));
        // A value in between counts as its nearest preset, here 125 %.
        assert_eq!((step(1.2, true), step(1.2, false)), (1.5, 1.1));
        assert_eq!((step(9.0, true), step(0.1, false)), (5.0, 0.25));
    }

    #[test]
    fn tabs_of_a_site_share_its_zoom_until_it_is_reset() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let path = h.state().workspace.clone().unwrap();
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let [first, same, other] = [
            "https://one.example/a?secret",
            "https://one.example:8443/b",
            "https://two.example/",
        ]
        .map(|url| tabs.browser_pages.restore(Uuid::new_v4(), Some(url)));
        tabs.reveal(Tab::BrowserPage(first));
        h.run_steps(3);
        let zoom = |h: &egui_kittest::Harness<'_, crate::Desktop>, id| {
            h.state().benches[&path].browser_pages.open[&id].zoom(&h.ctx)
        };
        let pick = |h: &mut egui_kittest::Harness<'_, crate::Desktop>, label| {
            h.get_by_label("Browser menu").click();
            h.run_steps(3);
            h.get_by_label(label).click();
            h.run_steps(3);
            // The menu stays open for another step.
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
        };
        pick(&mut h, "Zoom in");
        pick(&mut h, "Zoom in");
        assert_eq!(
            [first, same, other].map(|id| zoom(&h, id)),
            [1.25, 1.25, 1.0]
        );
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let new = tabs
            .browser_pages
            .restore(Uuid::new_v4(), Some("https://one.example/new"));
        tabs.reveal(Tab::BrowserPage(new));
        h.run_steps(3);
        assert_eq!(zoom(&h, new), 1.25);
        let sites = |h: &egui_kittest::Harness<'_, crate::Desktop>| {
            h.ctx.data(|d| d.get_temp::<Sites>(id())).unwrap()
        };
        assert_eq!(sites(&h), Sites::from([("one.example".to_owned(), 1.25)]));
        // The chip of the new tab resets the others too.
        h.get_by_label("125%").click();
        h.run_steps(3);
        assert_eq!([first, same, new].map(|id| zoom(&h, id)), [1.0; 3]);
        assert!(sites(&h).is_empty());
        // Stepping back to 100 % forgets the site as well.
        pick(&mut h, "Zoom out");
        assert_eq!(zoom(&h, first), 0.9);
        pick(&mut h, "Zoom in");
        assert!(sites(&h).is_empty());
        Ok(())
    }
}
