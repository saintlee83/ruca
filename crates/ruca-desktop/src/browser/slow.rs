//! Orca's word about a page that has not come after a few seconds. It stands in the strip below
//! the page, which is always there: nothing moves, is covered or loses the keyboard for it.
use std::time::Duration;

/// Orca's time, which a development server may need to build its first page.
pub(super) const AFTER: Duration = Duration::from_secs(5);

#[cfg(target_os = "macos")]
mod embedded {
    use super::{
        super::{Action, Browser, Url, egui, link_status},
        AFTER,
    };
    use crate::theme;
    use egui::{Align, Button, Label, Layout, Rect, RichText, Ui, accesskit, vec2};
    use std::time::Instant;
    use url::Position;

    /// A page on its way, until it comes, fails, is stopped or turns out to be a download.
    pub(crate) struct Pending {
        pub url: Url,
        /// It answers a form, which only the user sends again.
        form: bool,
        pub(super) since: Instant,
    }

    impl Pending {
        pub fn new(url: Url, form: bool) -> Self {
            Self {
                url,
                form,
                since: Instant::now(),
            }
        }

        pub fn redirected(&mut self, url: Url, form: bool) {
            (self.url, self.form) = (url, form);
        }
    }

    impl Browser {
        /// Says in `strip` whom the tab still waits for, and tells whether it had to.
        pub(crate) fn slow_notice(&mut self, ui: &mut Ui, strip: Rect) -> bool {
            let Some(pending) = self.pending.as_mut().filter(|_| self.loading) else {
                return false;
            };
            if self.page.dialogs.waiting() {
                // The page in view holds the next one up until the user has answered it.
                pending.since = Instant::now();
            }
            // A page of the workspace comes from Ruca itself.
            if !matches!(pending.url.scheme(), "http" | "https") {
                return false;
            }
            let wait = AFTER.saturating_sub(pending.since.elapsed());
            if !wait.is_zero() {
                // The loading line draws no frames when it stands still.
                ui.ctx().request_repaint_after(wait);
                return false;
            }
            let form = pending.form;
            let host = &pending.url[Position::BeforeHost..Position::AfterPort];
            let what = if form { " to answer the form" } else { "" };
            let text = format!("Still waiting for {host}{what}…");
            link_status::ground(ui, strip);
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(strip.shrink2(vec2(8.0, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            row.spacing_mut().button_padding = vec2(6.0, 0.0);
            // In a narrow pane the text gives way to the buttons.
            let buttons = if form { 52.0 } else { 104.0 };
            let room = (row.available_width() - buttons).max(0.0);
            row.scope(|ui| {
                ui.set_max_width(room);
                let words = RichText::new(&text).font(theme::mono(11.0));
                let status = ui.add(Label::new(words).truncate());
                ui.ctx().accesskit_node_builder(status.id, |node| {
                    node.set_role(accesskit::Role::Status);
                    node.set_live(accesskit::Live::Polite);
                    node.set_label(text);
                    node.clear_value();
                });
            });
            let mut chosen = |label: &str| {
                let label = RichText::new(label).size(11.5);
                row.add(Button::new(label).small()).clicked()
            };
            let stop = chosen("Stop");
            let retry = !form && chosen("Retry");
            if stop {
                self.apply(ui.ctx(), Action::Stop);
            } else if retry {
                // shortcut: on the way back or forward this is a new step and drops the pages
                // ahead; go to the history's own entry if that gets in the way.
                let url = pending.url.clone();
                self.navigate(url);
                ui.ctx().request_repaint();
            }
            true
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) use embedded::Pending;

#[cfg(all(test, target_os = "macos"))]
mod tests;
