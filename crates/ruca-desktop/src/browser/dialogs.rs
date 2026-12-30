//! The page's `alert`, `confirm` and `prompt`, shown over that page only. The page stands still
//! until it has its answer, so a dialog gives one however it goes away. What a page may only do
//! with the user's word is asked the same way.
//!
//! WebKit has no public hook for `beforeunload` and lets the page go, as Orca does.
use super::{Url, egui};
use crate::controls;
use egui::{Align2, RichText};
use std::time::{Duration, Instant};

pub(super) mod native;

/// Characters of a page's words that are shown.
const TEXT: usize = 10_000;
/// Seconds before a dialog takes an answer, so that the key or double click that made the page
/// open it does not also close it.
// shortcut: a key held through a longer system repeat delay still answers, ask AppKit for the
// key's state if that ever matters.
const HELD: f64 = 0.5;
/// How long a page the user is leaving gets no more dialogs. Moving within a page ends without
/// a word from WebKit, so this ends by itself.
const LEAVING: Duration = Duration::from_secs(5);
const STOP: &str = "Don’t let this page open more dialogs";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Alert,
    Confirm,
    Prompt,
    Capture,
}

type Answer = Box<dyn FnOnce(Option<&str>)>;

pub(super) struct Asked {
    kind: Kind,
    title: String,
    message: String,
    text: String,
    /// The button that agrees.
    accept: String,
    /// It comes from what the user just chose, so it is asked even while the page is being left.
    chosen: bool,
    answer: Option<Answer>,
}

impl Asked {
    /// `answer` is called once: with the prompt's text for OK, and with none for anything else.
    pub fn new(
        kind: Kind,
        origin: Option<&Url>,
        message: &str,
        text: &str,
        answer: impl FnOnce(Option<&str>) + 'static,
    ) -> Self {
        let short = |text: &str| text.chars().take(TEXT).collect();
        Self {
            kind,
            title: origin.map_or("This page says".into(), |url| {
                format!("{} says", url.origin().ascii_serialization())
            }),
            message: short(message),
            text: short(text),
            accept: "OK".into(),
            chosen: false,
            answer: Some(Box::new(answer)),
        }
    }

    /// This decision belongs to a single native media request. The default is deny.
    pub fn media(origin: &Url, device: &str, answer: impl FnOnce(bool) + 'static) -> Self {
        let site = origin.origin().ascii_serialization();
        let message = format!(
            "{site} wants to use the {device}. Only allow this if you asked to use it on this page."
        );
        let mut request = Self::new(Kind::Capture, None, &message, "", move |yes| {
            answer(yes.is_some())
        });
        request.title = format!("Allow access to the {device}?");
        request.accept = "Allow once".into();
        request
    }

    /// A page asks to open `link`, which `app` opens, if this Mac has one that does.
    pub fn app(
        origin: Option<&Url>,
        link: &Url,
        app: Option<&str>,
        open: impl FnOnce() + 'static,
    ) -> Self {
        let Some(app) = app else {
            let scheme = link.scheme();
            let what = format!("wants to open this link. No app on this Mac opens {scheme} links.");
            let alert = (Kind::Alert, "No app for this link", "OK");
            return Self::wants(alert, origin, &what, link, || ());
        };
        let open_app = format!("Open {app}");
        let confirm = (Kind::Confirm, &*format!("{open_app}?"), &*open_app);
        let what = "wants to open another application.";
        Self::wants(confirm, origin, what, link, open)
    }

    /// A page in a window of its own, which has no tabs, asks for a new one for `link`.
    pub fn window(origin: Option<&Url>, link: &Url, open: impl FnOnce() + 'static) -> Self {
        let confirm = (Kind::Confirm, "Open this link here?", "Open Here");
        let what = "wants to open a new window. The link can replace this page instead.";
        Self::wants(confirm, origin, what, link, open)
    }

    /// Loading a page again that came from a form sends the form to `site` again.
    pub fn resend(site: &Url, answer: impl FnOnce(bool) + 'static) -> Self {
        let site = site.origin().ascii_serialization();
        let message = format!(
            "To show this page, Ruca has to send a form to {site} again. An order or a payment made with it could be made twice."
        );
        let mut asked = Self::new(Kind::Confirm, None, &message, "", move |yes| {
            answer(yes.is_some());
        });
        asked.title = "Send the form again?".into();
        asked.accept = "Send Again".into();
        asked.chosen = true;
        asked
    }

    /// Ruca's own words about what a page wants, which name the site and the link.
    fn wants(
        (kind, title, accept): (Kind, &str, &str),
        origin: Option<&Url>,
        what: &str,
        link: &Url,
        agreed: impl FnOnce() + 'static,
    ) -> Self {
        let who = origin.map_or("This page".into(), |url| url.origin().ascii_serialization());
        let message = format!("{who} {what}\n\n{link}");
        let mut asked = Self::new(kind, None, &message, "", move |answer| {
            if answer.is_some() {
                agreed();
            }
        });
        asked.title = title.into();
        asked.accept = accept.into();
        asked
    }

    pub fn reply(&mut self, accepted: bool) {
        if let Some(answer) = self.answer.take() {
            answer(accepted.then_some(self.text.as_str()));
        }
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.reply(false);
    }
}

struct Open {
    asked: Asked,
    since: Option<f64>,
    ready: bool,
    /// The keyboard was here, or nowhere, when the last frame ended.
    held: bool,
    composing: bool,
    stop: bool,
}

#[derive(Default)]
pub(super) struct Dialogs {
    open: Option<Open>,
    count: u32,
    quiet: bool,
    left: Option<Instant>,
}

impl Dialogs {
    /// One dialog at a time: a second frame's is dismissed, as in Orca.
    pub fn ask(&mut self, asked: Asked) {
        let leaving = self.left.is_some_and(|at| at.elapsed() < LEAVING);
        let unheard = if leaving { !asked.chosen } else { self.quiet };
        if unheard || self.open.is_some() {
            return;
        }
        self.count += 1;
        self.open = Some(Open {
            asked,
            since: None,
            ready: false,
            held: true,
            composing: false,
            stop: false,
        });
    }

    pub fn waiting(&self) -> bool {
        self.open.is_some()
    }

    /// The user leaves the page, which cannot go while it waits for an answer.
    pub fn leave(&mut self) {
        self.open = None;
        self.left = Some(Instant::now());
    }

    /// The user stays after all, and what the page asks is heard again.
    pub fn stay(&mut self) {
        self.left = None;
    }

    pub fn show(&mut self, ctx: &egui::Context, id: egui::Id, place: egui::Rect, focused: bool) {
        let Some(open) = &mut self.open else {
            return;
        };
        let now = ctx.input(|i| i.time);
        let wait = HELD - (now - *open.since.get_or_insert(now));
        let ready = wait <= 0.0;
        if !ready {
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        }
        let grab = ready
            && focused
            && !std::mem::replace(&mut open.ready, ready)
            && ctx.memory(|m| m.focused().is_none());
        let mut answer = None;
        egui::Area::new(id)
            .order(egui::Order::Middle)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(place.center())
            .constrain_to(place)
            .show(ctx, |ui| {
                controls::dialog_frame(ctx).show(ui, |ui| {
                    ui.set_width((place.width() - 64.0).clamp(160.0, 400.0));
                    let asked = &mut open.asked;
                    ui.label(RichText::new(&asked.title).size(16.0).strong());
                    egui::ScrollArea::vertical()
                        .max_height(place.height() * 0.5)
                        .show(ui, |ui| {
                            let text = RichText::new(&asked.message).size(13.0).weak();
                            ui.add(egui::Label::new(text).wrap());
                        });
                    let mut ours = Vec::new();
                    let mut composing = false;
                    if asked.kind == Kind::Prompt {
                        composing = controls::ime_navigation(ui, &mut open.composing, open.held);
                        let field = ui.add_enabled(
                            ready,
                            egui::TextEdit::singleline(&mut asked.text)
                                .id(id.with("answer"))
                                .desired_width(f32::INFINITY),
                        );
                        ctx.accesskit_node_builder(field.id, |node| node.set_label("Answer"));
                        controls::keep_ime_focus(&field, open.composing);
                        if grab {
                            super::select_all(ctx, &field, &asked.text);
                        }
                        if !composing
                            && field.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            answer = Some(true);
                        }
                        ours.push(field.id);
                    }
                    if self.count > 1 {
                        ours.push(ui.checkbox(&mut open.stop, STOP).id);
                    }
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        let ok = controls::primary_button(ui, ready, &asked.accept);
                        if ok.clicked() {
                            answer = Some(true);
                        }
                        if grab && !matches!(asked.kind, Kind::Prompt | Kind::Capture) {
                            ok.request_focus();
                        }
                        ours.push(ok.id);
                        if asked.kind != Kind::Alert {
                            let media = asked.kind == Kind::Capture;
                            let cancel = controls::ghost_button(
                                ui,
                                ready,
                                if media { "Deny" } else { "Cancel" },
                            );
                            if grab && media {
                                cancel.request_focus();
                            }
                            if cancel.clicked() {
                                answer = Some(false);
                            }
                            ours.push(cancel.id);
                        }
                    });
                    let free = ctx.memory(|m| m.top_modal_layer().is_none())
                        && !egui::Popup::is_any_open(ctx);
                    if ready
                        && focused
                        && open.held
                        && free
                        && !composing
                        && ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        answer = answer.or(Some(false));
                    }
                    open.held = ctx.memory(|m| m.focused().is_none_or(|id| ours.contains(&id)));
                });
            });
        if let Some(accepted) = answer {
            self.answer(accepted);
            ctx.request_repaint();
        }
    }

    fn answer(&mut self, accepted: bool) {
        if let Some(mut open) = self.open.take() {
            self.quiet |= open.stop;
            if !accepted {
                self.stay();
            }
            open.asked.reply(accepted);
        }
    }
}

#[cfg(test)]
mod tests;
