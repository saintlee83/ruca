//! Orca's page zoom and Fit to Width per site. Kept in memory for the app session and shared by
//! every tab, as nothing of a private page is stored.
use super::{Action, Browser, annotate::page, egui};
use objc2::sel;
use objc2_foundation::NSObjectProtocol;
use std::collections::{HashMap, HashSet};
use wry::WebViewExtMacOS;

pub(crate) const LABEL: &str = "Default zoom";
const FIT: &str = include_str!("fit_width.js");

type Sites = HashMap<String, f64>;
type Fitted = HashSet<String>;

/// Chrome's zoom steps, as in Orca.
const STEPS: [f64; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];

fn id() -> egui::Id {
    egui::Id::new("browser-site-zoom")
}

fn fitted() -> egui::Id {
    egui::Id::new("browser-site-fit-width")
}

fn percent(zoom: f64) -> u16 {
    (zoom * 100.0).round() as u16
}

/// The step nearest to `now`, by ratio as Orca measures it.
fn nearest(now: f64) -> usize {
    let off = |at: &usize| (STEPS[*at] / now).ln().abs();
    (0..STEPS.len())
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .unwrap_or_default()
}

/// The step before or after the one nearest to `now`.
fn step(now: f64, larger: bool) -> f64 {
    let nearest = nearest(now);
    STEPS[if larger {
        (nearest + 1).min(STEPS.len() - 1)
    } else {
        nearest.saturating_sub(1)
    }]
}

/// Orca's Default zoom, in percent, for the sites that have none of their own.
pub(crate) fn set_default(ctx: &egui::Context, percent: u16) {
    let zoom = STEPS[nearest(f64::from(percent) / 100.0)];
    ctx.data_mut(|d| d.insert_temp(id(), zoom));
}

fn default(ctx: &egui::Context) -> f64 {
    ctx.data(|d| d.get_temp(id())).unwrap_or(1.0)
}

pub(crate) fn settings(ui: &mut egui::Ui, chosen: &mut u16) {
    let about = "Zoom for sites you haven't zoomed.";
    crate::settings::row(ui, LABEL, about, |ui| {
        crate::settings::end_row_before_combo(ui);
        let now = percent(STEPS[nearest(f64::from(*chosen) / 100.0)]);
        let chooser = egui::ComboBox::from_id_salt("browser-default-zoom")
            .selected_text(format!("{now}%"))
            .show_ui(ui, |ui| {
                for step in STEPS.map(percent) {
                    if ui
                        .selectable_label(step == now, format!("{step}%"))
                        .clicked()
                    {
                        *chosen = step;
                    }
                }
            });
        ui.ctx()
            .accesskit_node_builder(chooser.response.id, |node| node.set_label(LABEL));
    });
}

impl Browser {
    /// The site's own zoom, if it was given one.
    pub(super) fn own_zoom(&self, ctx: &egui::Context) -> Option<f64> {
        let site = self.site()?;
        ctx.data(|d| d.get_temp::<Sites>(id())?.get(site).copied())
    }

    pub(super) fn zoom(&self, ctx: &egui::Context) -> f64 {
        self.own_zoom(ctx).unwrap_or_else(|| default(ctx))
    }

    /// Zooms the site; every tab that shows it follows in `apply_zoom`. A step is a scale the
    /// user chose, so it ends Fit to Width as in Orca.
    pub(super) fn zoom_site(&self, ctx: &egui::Context, action: Action) {
        let Some(site) = self.site() else { return };
        let default = default(ctx);
        let next = match action {
            Action::ZoomIn => step(self.zoom(ctx), true),
            Action::ZoomOut => step(self.zoom(ctx), false),
            _ => default,
        };
        ctx.data_mut(|d| {
            let sites = d.get_temp_mut_or_default::<Sites>(id());
            if next == default {
                sites.remove(site);
            } else {
                sites.insert(site.to_owned(), next);
            }
        });
        self.fit_site(ctx, false);
    }

    pub(super) fn fits(&self, ctx: &egui::Context) -> bool {
        self.site().is_some_and(|site| {
            ctx.data(|d| {
                d.get_temp::<Fitted>(fitted())
                    .is_some_and(|sites| sites.contains(site))
            })
        })
    }

    /// Scales the site's pages down to the width of their tabs, on top of its zoom, or stops.
    pub(super) fn fit_site(&self, ctx: &egui::Context, on: bool) {
        let Some(site) = self.site() else { return };
        ctx.data_mut(|d| {
            let sites = d.get_temp_mut_or_default::<Fitted>(fitted());
            if on {
                sites.insert(site.to_owned());
            } else {
                sites.remove(site);
            }
        });
    }

    /// Gives the view its site's zoom and fit, when that is not what it has.
    pub(super) fn apply_zoom(&mut self, ctx: &egui::Context) {
        let zoom = self.zoom(ctx);
        let fit = self.fits(ctx).then(|| self.site().map(str::to_owned));
        let fit = fit.flatten();
        let Some(view) = &self.page.view else { return };
        if self.page.zoom.replace(zoom) != Some(zoom)
            && let Err(error) = view.zoom(zoom)
        {
            self.error = Some(error.to_string());
        }
        if let Some(call) = self.page.fit.turn(fit) {
            let web = view.webview();
            if web.respondsToSelector(sel!(
                callAsyncJavaScript:arguments:inFrame:inContentWorld:completionHandler:
            )) {
                page::run(&web, &format!("{FIT}\n{call}"), 0, |_| ());
            }
        }
    }
}

/// What the view was last told of Fit to Width.
#[derive(Default)]
pub(super) struct Fit {
    /// The site its document was fitted for.
    site: Option<String>,
    /// Whether the document has yet to be told.
    fresh: bool,
    /// Whether any of its documents was fitted: a step back can bring one up again as it was.
    used: bool,
}

impl Fit {
    /// Another document is in the view, or the same one is done loading.
    pub fn loaded(&mut self) {
        self.fresh = true;
    }

    /// The call that brings the document to `site`, unless it is there.
    fn turn(&mut self, site: Option<String>) -> Option<String> {
        if !std::mem::take(&mut self.fresh) && self.site == site {
            return None;
        }
        self.used |= site.is_some();
        self.site = site;
        // A page that never was fitted gets no script.
        self.used
            .then(|| format!("fitWidth({});", serde_json::json!(self.site)))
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

    #[test]
    fn a_site_without_a_zoom_follows_the_default_and_reset_returns_to_it() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let path = h.state().workspace.clone().unwrap();
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let [first, other] = ["https://one.example/", "https://two.example/"]
            .map(|url| tabs.browser_pages.restore(Uuid::new_v4(), Some(url)));
        tabs.reveal(Tab::BrowserPage(first));
        let default = |h: &mut egui_kittest::Harness<'_, crate::Desktop>, percent| {
            h.state_mut().settings.browser_default_zoom = percent;
            h.run_steps(3);
        };
        let act = |h: &egui_kittest::Harness<'_, crate::Desktop>, action| {
            h.state().benches[&path].browser_pages.open[&first].zoom_site(&h.ctx, action);
        };
        let zoom = |h: &egui_kittest::Harness<'_, crate::Desktop>| {
            let pages = &h.state().benches[&path].browser_pages.open;
            [first, other].map(|id| pages[&id].zoom(&h.ctx))
        };
        default(&mut h, 125);
        assert_eq!(zoom(&h), [1.25; 2]);
        // The default is no zoom of the site's own.
        assert!(h.query_by_label("125%").is_none());
        act(&h, Action::ZoomOut);
        act(&h, Action::ZoomOut);
        h.run_steps(3);
        assert_eq!(zoom(&h), [1.0, 1.25]);
        default(&mut h, 150);
        assert_eq!(zoom(&h), [1.0, 1.5]);
        h.get_by_label("100%").click();
        h.run_steps(3);
        assert_eq!(zoom(&h), [1.5; 2]);
        // A saved value that is no step counts as the nearest one.
        for (saved, used) in [(0, 0.25), (104, 1.0), (u16::MAX, 5.0)] {
            default(&mut h, saved);
            assert_eq!(zoom(&h), [used; 2]);
        }
        Ok(())
    }

    #[test]
    fn a_site_is_fitted_in_every_tab_until_its_chip_or_a_zoom_step_ends_it() -> std::io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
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
        let fits = |h: &egui_kittest::Harness<'_, crate::Desktop>| {
            let pages = &h.state().benches[&path].browser_pages.open;
            [first, same, other].map(|id| pages[&id].fits(&h.ctx))
        };
        let act = |h: &egui_kittest::Harness<'_, crate::Desktop>, action| {
            h.state().benches[&path].browser_pages.open[&first].zoom_site(&h.ctx, action);
        };
        let fit = |h: &mut egui_kittest::Harness<'_, crate::Desktop>| {
            h.get_by_label("Browser menu").click();
            h.run_steps(3);
            h.get_by_label("Fit to Width").click();
            h.run_steps(5);
        };
        act(&h, Action::ZoomIn);
        fit(&mut h);
        assert_eq!(fits(&h), [true, true, false]);
        // It adds to the zoom, and the chips of both are there.
        h.get_by_label("110%");
        let saved = serde_json::to_string(&h.state().snapshot(&h.ctx))?;
        assert!(!saved.contains("fit-width") && !saved.contains("Fitted"));
        h.get_by_label("Fit to Width").click();
        h.run_steps(3);
        assert_eq!(fits(&h), [false; 3]);
        h.get_by_label("110%");
        fit(&mut h);
        act(&h, Action::ZoomReset);
        assert_eq!(fits(&h), [false; 3]);
        Ok(())
    }

    #[test]
    fn a_document_is_told_of_its_fit_once_and_one_never_fitted_gets_no_script() {
        let mut fit = Fit::default();
        fit.loaded();
        assert_eq!(fit.turn(None), None);
        let site = || Some("one.example".to_owned());
        let on = Some("fitWidth(\"one.example\");".to_owned());
        assert_eq!(fit.turn(site()), on);
        assert_eq!(fit.turn(site()), None);
        fit.loaded();
        assert_eq!(fit.turn(site()), on);
        let off = Some("fitWidth(null);".to_owned());
        assert_eq!(fit.turn(None), off);
        assert_eq!(fit.turn(None), None);
        // A step back can show a document that is still fitted.
        fit.loaded();
        assert_eq!(fit.turn(None), off);
    }
}
