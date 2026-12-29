//! Refresh visible GitHub reads once when the window comes back. Sample the
//! window even on other pages so panes don't need timers or background polls.
use eframe::egui::{Context, Id};
use ruca_workspace::github::pull_details::{Revision, lifecycle::Standing};
use std::path::{Path, PathBuf};

const ID: &str = "github-window-presence";
const MERGED: &str = "github-merged-project";
const SIGN_IN: &str = "github-sign-in-chosen";
const MIN_AGE: f64 = 15.;

#[derive(Clone, Copy, Default)]
struct Presence {
    visible: Option<bool>,
    generation: u64,
}

pub(crate) fn observe(ctx: &Context) -> bool {
    let visible = ctx.input(|i| i.focused && i.viewport().minimized != Some(true));
    ctx.data_mut(|d| {
        let window = d.get_temp_mut_or_default::<Presence>(Id::new(ID));
        let returned = window.visible.replace(visible) == Some(false) && visible;
        if returned {
            window.generation = window.generation.wrapping_add(1);
        }
        returned
    })
}

/// How a pull request stands since a change that GitHub confirmed.
pub(crate) type Confirmed = Option<(Revision, Standing)>;

/// The project a merge was just sent from, for the sidebar and the
/// Checks panel, which read GitHub on their own. Safe to call from a worker.
pub(crate) fn merged(ctx: &Context, project: &Path, confirmed: Confirmed) {
    ctx.data_mut(|d| d.insert_temp(Id::new(MERGED), (project.to_owned(), confirmed)));
}

pub(crate) fn take_merged(ctx: &Context) -> Option<(PathBuf, Confirmed)> {
    ctx.data_mut(|d| d.remove_temp(Id::new(MERGED)))
}

/// Another sign-in was chosen, for one project or for all. Safe to call from a worker.
pub(crate) fn signed_in(ctx: &Context, project: Option<&Path>) {
    ctx.data_mut(|d| d.insert_temp(Id::new(SIGN_IN), project.map(Path::to_owned)));
}

pub(crate) fn take_signed_in(ctx: &Context) -> Option<Option<PathBuf>> {
    ctx.data_mut(|d| d.remove_temp(Id::new(SIGN_IN)))
}

#[derive(Default)]
pub(crate) struct OnReturn {
    last_read: Option<f64>,
    seen: u64,
}

impl OnReturn {
    fn presence(ctx: &Context) -> Presence {
        ctx.data(|d| d.get_temp(Id::new(ID))).unwrap_or_default()
    }

    pub fn started(&mut self, ctx: &Context) {
        self.last_read = Some(ctx.input(|i| i.time));
        self.seen = Self::presence(ctx).generation;
    }

    /// Consume an activation even when the caller is editing or submitting.
    /// Ending an edit should never trigger a delayed automatic request.
    pub fn due(&mut self, ctx: &Context) -> bool {
        let window = Self::presence(ctx);
        if window.visible != Some(true) || self.seen == window.generation {
            return false;
        }
        self.seen = window.generation;
        self.last_read
            .is_some_and(|last| ctx.input(|i| i.time) - last >= MIN_AGE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn visible_views_refresh_once_per_return_and_share_no_request_state() {
        let ctx = Context::default();
        let mut issues = OnReturn::default();
        let mut prs = OnReturn::default();
        let frame = |time, focused, minimized| {
            let mut input = egui::RawInput {
                time: Some(time),
                focused,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .minimized = Some(minimized);
            let _ = ctx.run(input, |ctx| {
                observe(ctx);
            });
        };
        frame(0., true, false);
        issues.started(&ctx);
        prs.started(&ctx);
        frame(10., false, false);
        frame(11., true, false);
        assert!(!issues.due(&ctx));
        frame(50., true, false);
        assert!(!issues.due(&ctx));
        frame(51., false, false);
        assert!(!issues.due(&ctx));
        frame(52., true, false);
        assert!(issues.due(&ctx));
        assert!(!issues.due(&ctx));
        issues.started(&ctx);
        assert!(prs.due(&ctx));
        frame(60., true, true);
        frame(61., true, false);
        assert!(!issues.due(&ctx));
        prs.started(&ctx);
        assert!(!prs.due(&ctx));
        frame(99., true, true);
        frame(100., true, false);
        assert!(issues.due(&ctx));
        assert!(prs.due(&ctx));
        assert!(!OnReturn::default().due(&ctx));
    }
}
