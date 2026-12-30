//! Owner-only copy for the existing local webhook registrations. A
//! registration, its generation and a click are all required. The normal
//! clipboard history, toasts, widget text and settings never see the key.
use super::{Ui, controls, egui, group, quiet};
use crate::job::Job;
use ruca_sessions::{Store, chat::webhooks::LocalSigningKey};
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[cfg(all(target_os = "linux", not(test)))]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(all(windows, not(test)))]
mod windows;

pub(super) const LABEL: &str = "Local webhooks";
const LIFETIME: Duration = Duration::from_secs(60);
const REFUSED: &str = "This webhook or the clipboard changed, or the key could not be copied. Check the list and try again.";

/// A copy owns its own deadline. It can end even when a minimized window
/// receives no frames, or early when Ruca exits.
struct Lease {
    stop: mpsc::Sender<()>,
    copied: mpsc::Receiver<()>,
    job: Job<()>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        self.job.settle(Duration::from_millis(300));
    }
}

struct Ticket {
    ctx: egui::Context,
    stop: mpsc::Receiver<()>,
    sent: mpsc::Sender<()>,
    began: Instant,
}
impl Ticket {
    fn still_wanted(&self) -> io::Result<()> {
        if self.began.elapsed() > Duration::from_secs(4)
            || !matches!(self.stop.try_recv(), Err(mpsc::TryRecvError::Empty))
        {
            return Err(io::Error::other(REFUSED));
        }
        Ok(())
    }
    fn published(&self) -> Instant {
        let _ = self.sent.send(());
        self.ctx.request_repaint();
        Instant::now() + LIFETIME
    }
    fn over(&self, until: Instant, pause: Duration) -> bool {
        let left = until.saturating_duration_since(Instant::now());
        left.is_zero()
            || !matches!(
                self.stop.recv_timeout(pause.min(left)),
                Err(mpsc::RecvTimeoutError::Timeout)
            )
    }
}

fn copy(ctx: &egui::Context, store: &Store, reviewed: LocalSigningKey) -> Lease {
    let (stop, cancelled) = mpsc::channel();
    let (sent, copied) = mpsc::channel();
    let ticket = Ticket {
        stop: cancelled,
        sent,
        ctx: ctx.clone(),
        began: Instant::now(),
    };
    #[cfg(all(windows, not(test)))]
    let before = clipboard_win::raw::seq_num();
    #[cfg(all(target_os = "macos", not(test)))]
    let before = mac::generation();
    let store = store.clone();
    let job = Job::start(ctx, move || {
        store
            .chats()?
            .copy_local_webhook_key(&reviewed, move |key: Zeroizing<String>| {
                ticket.still_wanted()?;
                #[cfg(test)]
                {
                    drop(key);
                    let until = ticket.published();
                    let _ = ticket.over(until, Duration::ZERO);
                    Ok(())
                }
                #[cfg(all(windows, not(test)))]
                {
                    windows::publish(key, &ticket, before)
                }
                #[cfg(all(target_os = "macos", not(test)))]
                {
                    mac::publish(key, &ticket, before)
                }
                #[cfg(all(target_os = "linux", not(test)))]
                {
                    linux::publish(key, &ticket)
                }
            })
    });
    Lease { stop, copied, job }
}

#[derive(Default)]
pub(super) struct Webhooks {
    loading: Option<Job<Vec<LocalSigningKey>>>,
    found: Option<Vec<LocalSigningKey>>,
    ask: Option<LocalSigningKey>,
    lease: Option<Lease>,
    message: Option<&'static str>,
}

fn label(hook: &LocalSigningKey) -> String {
    let plain = |s: &str| ruca_workspace::redact::shown(s).escape_debug().to_string();
    format!(
        "{} · {} · {} · key {}",
        plain(&hook.bot),
        plain(&hook.name),
        plain(&hook.hook),
        hook.generation
    )
}

impl Webhooks {
    pub(super) fn finish(&mut self) {
        self.lease = None;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, store: &Store) {
        if let Some(done) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            match done {
                Ok(found) => self.found = Some(found),
                Err(_) => self.message = Some("The local webhooks could not be listed."),
            }
        }
        if let Some(lease) = &self.lease {
            if lease.copied.try_recv().is_ok() {
                self.message = Some(
                    "Key copied. The clipboard clears in one minute unless you copy something else.",
                );
            }
            if let Some(done) = lease.job.poll() {
                self.message = Some(if done.is_ok() {
                    "This copy has ended."
                } else {
                    REFUSED
                });
                self.lease = None;
            }
        }
        group(ui, LABEL, |ui| {
            let ready = self.loading.is_none() && self.lease.is_none() && self.ask.is_none();
            let show = if self.found.is_none() {
                "Show local webhooks"
            } else {
                "Refresh local webhooks"
            };
            if ui.add_enabled(ready, egui::Button::new(show)).clicked() {
                let store = store.clone();
                self.message = None;
                self.found = None;
                self.loading = Some(Job::start(ui.ctx(), move || {
                    store.chats()?.local_webhook_keys()
                }));
            }
            if let Some(rows) = &self.found {
                if rows.is_empty() {
                    quiet(ui, "No local webhook is registered.");
                }
                for hook in rows {
                    ui.push_id(&hook.hook, |ui| {
                        controls::rule(ui);
                        ui.label(label(hook));
                        if ui
                            .add_enabled(ready, egui::Button::new("Copy signing key…"))
                            .clicked()
                        {
                            self.ask = Some(hook.clone());
                        }
                    });
                }
            }
            if let Some(text) = self.message {
                quiet(ui, text);
            }
        });
        if let Some(hook) = &self.ask {
            let body = format!(
                "{}\n\nAnyone with this key can sign calls to this webhook. Other apps can read or keep a copy. Ruca clears this copy after one minute unless the clipboard changes.",
                label(hook)
            );
            if let Some(answer) = controls::confirm_always(
                ui.ctx(),
                "copy-signing-key",
                "Copy this webhook’s signing key?",
                &body,
                "Copy key",
            ) {
                if matches!(answer, controls::Answer::Confirm { .. }) {
                    self.message = Some("Checking the selected webhook…");
                    self.lease = Some(copy(ui.ctx(), store, hook.clone()));
                }
                self.ask = None;
            }
        }
    }
}

#[cfg(test)]
mod tests;
