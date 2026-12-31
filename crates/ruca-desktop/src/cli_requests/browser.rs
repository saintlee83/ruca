//! A paired runtime may ask for a page, never open it without a local click.
//! Revalidate after that click, before creating a new, independent Ruca tab.
use super::{Desktop, Done, Job, Page, Tab, Uuid, contact, desktop, egui};
use crate::{controls, toast};
use desktop::browser::{Decision, Proposal, SUBMITTED};
use std::{
    collections::BTreeSet,
    fs::File,
    time::{Duration, Instant, SystemTime},
};
use url::Url;

const REFUSED: &str = "The browser request is no longer available in this window.";

pub(super) struct Inbox {
    started: SystemTime,
    seen: BTreeSet<Uuid>,
    review: Option<Review>,
}

impl Default for Inbox {
    fn default() -> Self {
        Self {
            started: SystemTime::now(),
            seen: BTreeSet::new(),
            review: None,
        }
    }
}

struct Review {
    proposal: Box<Proposal>,
    target: Option<Url>,
    until: Instant,
    shown: bool,
    check: Option<Job<File>>,
    probe: Instant,
}

impl Desktop {
    pub(super) fn reviewing_browser(&self) -> bool {
        self.instance
            .as_ref()
            .is_some_and(|i| i.commands.browser.review.is_some())
    }

    fn browser_workspace(&self, proposal: &Proposal) -> bool {
        let root = &proposal.worktree;
        self.page == Page::Workbench
            && self.workspace.as_ref() == Some(root)
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.path == proposal.project.path && p.kind == proposal.project.kind)
            && self.explorer.as_ref().is_some_and(|e| {
                e.path == *root
                    && e.root
                        .try_clone()
                        .is_ok_and(|dir| proposal.matches_directory(&dir.into_std_file()))
            })
            && !self.deletes(root)
            && !self.asking()
            && self.palette.is_none()
            && self.quick_open.is_none()
    }

    pub(super) fn request_browser(
        &mut self,
        ctx: &egui::Context,
        proposal: Box<Proposal>,
    ) -> desktop::Reply {
        if !self.browser_workspace(&proposal)
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || egui::Popup::is_any_open(ctx)
            || contact::incoming(ctx)
        {
            return Err(REFUSED.into());
        }
        let instance = self.instance.as_mut().ok_or(REFUSED)?;
        let inbox = &mut instance.commands.browser;
        let remaining = proposal.remaining(inbox.started).ok_or(REFUSED)?;
        let target = proposal.target().map_err(|_| REFUSED)?;
        if !proposal.connected(&instance.requests)
            || inbox.seen.len() >= 4096
            || !inbox.seen.insert(proposal.request_id)
        {
            return Err(REFUSED.into());
        }
        let now = Instant::now();
        inbox.review = Some(Review {
            proposal,
            target,
            until: now + remaining,
            shown: false,
            check: None,
            probe: now,
        });
        ctx.request_repaint();
        Ok(Done {
            message: SUBMITTED.into(),
            ..Done::default()
        })
    }

    /// A blank request must not open the user's configured home page.
    fn open_reviewed_tab(&mut self, ctx: &egui::Context, review: &Review) -> Decision {
        let tabs = self
            .benches
            .entry(review.proposal.worktree.clone())
            .or_default();
        let tab = if let Some(target) = &review.target {
            // On macOS the page loads in the tab when its view is drawn.
            // A test window never owns or launches a native web view.
            #[cfg(any(target_os = "macos", test))]
            let id = tabs
                .browser_pages
                .restore(Uuid::new_v4(), Some(target.as_str()));
            #[cfg(all(not(target_os = "macos"), not(test)))]
            let Ok(id) = tabs.browser_pages.create(target.as_str(), "", ctx) else {
                toast::warning(ctx, "Ruca could not start its private browser.");
                return Decision::Failed;
            };
            Tab::BrowserPage(id)
        } else {
            Tab::new_browser()
        };
        tabs.reveal(tab);
        ctx.request_repaint();
        Decision::Opened
    }

    pub(crate) fn review_browser(&mut self, ctx: &egui::Context) {
        let Some(instance) = &mut self.instance else {
            return;
        };
        let inbox = &mut instance.commands.browser;
        let Some(mut review) = inbox.review.take() else {
            return;
        };
        let requests = instance.requests.clone();
        let now = Instant::now();
        let last = review.until.saturating_duration_since(now);
        let id = egui::Id::new(("browser-review", review.proposal.request_id));
        let expired = last.is_zero() || review.proposal.remaining(inbox.started).is_none();
        let invalid = !self.browser_workspace(&review.proposal)
            || ctx.input(|i| i.viewport().close_requested())
            || ctx.memory(|m| m.top_modal_layer().is_some_and(|layer| layer.id != id));
        let result = if expired {
            Decision::Expired
        } else if invalid {
            Decision::Invalidated
        } else {
            if now >= review.probe {
                if !review.proposal.connected(&requests) {
                    toast::info(ctx, "The paired desktop disconnected. No tab was opened.");
                    return;
                }
                review.probe = now + Duration::from_millis(500);
            }
            let mut open = false;
            let mut decline = false;
            let modal = egui::Modal::new(id).frame(controls::dialog_frame(ctx)).show(ctx, |ui| {
                controls::dialog_width(ui, 520.);
                ui.heading("Review a browser request");
                let at_end = controls::dialog_body(ui, 148., |ui| {
                    ui.label("A paired desktop is asking to open a new Ruca browser tab. It cannot read the page.");
                    ui.separator();
                    let page = (ui.clip_rect().height() - 24.).max(24.);
                    for (key, delta) in [(egui::Key::PageDown, -page), (egui::Key::PageUp, page)] {
                        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                            ui.scroll_with_delta(egui::vec2(0., delta));
                        }
                    }
                    if let Some(url) = &review.target {
                        let origin = egui::RichText::new(url.origin().ascii_serialization()).strong().monospace();
                        ui.add(egui::Label::new(origin).wrap());
                    } else {
                        ui.strong("Blank tab");
                    }
                    ui.strong("Workspace");
                    let path = review.proposal.worktree.display().to_string().escape_debug().to_string();
                    ui.add(egui::Label::new(egui::RichText::new(path).monospace()).wrap());
                    if review.proposal.requested_path.as_os_str() != review.proposal.worktree.as_os_str() {
                        ui.strong("Requested workspace path");
                        let raw = review.proposal.requested_path.display().to_string().escape_debug().to_string();
                        ui.add(egui::Label::new(egui::RichText::new(raw).monospace()).wrap());
                    }
                    if let Some(url) = &review.target {
                        ui.strong("Exact address to open");
                        ui.add(egui::Label::new(egui::RichText::new(url.as_str()).monospace()).wrap());
                        if let Some(raw) = review.proposal.url.as_deref().filter(|s| *s != url.as_str()) {
                            ui.strong("As requested");
                            ui.add(egui::Label::new(egui::RichText::new(raw.escape_debug().to_string()).monospace()).wrap());
                        }
                    }
                    // On a short screen, the decision row can be visible while the
                    // address is still below the fold. Recheck on every resize.
                    let end = ui.weak(format!("Request {}", review.proposal.request_id));
                    ui.clip_rect().y_range().contains(end.rect.bottom())
                });
                if review.check.is_some() {
                    ui.weak("Checking that the workspace is still approved…");
                } else {
                    ui.weak(format!("Expires in {} seconds", last.as_secs() + 1));
                }
                ui.horizontal(|ui| {
                    let no = controls::ghost_button(ui, true, "Decline");
                    if !review.shown { no.request_focus(); }
                    decline = no.clicked() || review.check.is_some() && no.is_pointer_button_down_on();
                    if at_end {
                        // Never accept an Enter intended for the previous surface.
                        let label = if review.target.is_some() { "Open in new tab" } else { "Open blank tab" };
                        open = controls::primary_button(ui, review.shown && review.check.is_none(), label)
                            .clicked_by(egui::PointerButton::Primary);
                    } else if review.check.is_none() {
                        ui.weak("Scroll down to review");
                    }
                });
            });
            // A decline on the frame that finishes the check still wins.
            if decline || modal.should_close() {
                Decision::Declined
            } else if let Some(checked) = review.check.as_ref().and_then(Job::poll) {
                match checked {
                    Ok(_registration)
                        if review.proposal.current_checkout()
                            && review.proposal.connected(&requests) =>
                    {
                        self.open_reviewed_tab(ctx, &review)
                    }
                    _ => Decision::Invalidated,
                }
            } else {
                if open && !contact::incoming(ctx) {
                    let proposal = review.proposal.clone();
                    let store = self.store.clone();
                    review.check = Some(Job::on(ctx, &review.proposal.worktree, move || {
                        proposal.verify(&store)
                    }));
                }
                if !review.shown {
                    ctx.request_repaint();
                }
                review.shown = true;
                ctx.request_repaint_after(last.min(Duration::from_millis(500)));
                if let Some(instance) = self.instance.as_mut() {
                    instance.commands.browser.review = Some(review);
                }
                return;
            }
        };
        if result == Decision::Invalidated || result == Decision::Expired {
            toast::info(ctx, "Browser request closed. No tab was opened.");
        }
        let _ = review.proposal.finish(&requests, result);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
