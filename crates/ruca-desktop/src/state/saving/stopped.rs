//! What keeps the window from saving, the notice about it with the ways out, and the question
//! before the window ends with something unsaved.
use super::*;
use crate::{Navigation, controls, toast};

#[cfg(test)]
mod tests;

/// How long another Ruca may hold the lock before the notice says so. It is tried every second.
const BUSY: Duration = Duration::from_secs(5);
/// After this time saving is tried again, and the file looked at again.
const AGAIN: Duration = Duration::from_secs(10);

/// What somebody else left where the file was that this window knows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Disk {
    Changed,
    Unreadable,
    Gone,
    /// The file this window started from, with values it could not read.
    LeftOut,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Trouble {
    /// Another Ruca has the lock, since then.
    Busy(Instant),
    Failed(&'static str, Instant),
    /// Nothing is written before the user chose.
    Choice(Disk, Instant),
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Retry,
    Keep,
    Load,
    Restart,
}

/// How far ending this process has got.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Quit {
    #[default]
    No,
    /// Saving was tried once more, and what still stops it is asked about.
    Tried,
    Settled,
    /// The user gave up what is not saved.
    Discard,
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Self::failed(match error.kind() {
            io::ErrorKind::WouldBlock => return Self::Busy(Instant::now()),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                "Free disk space to save settings and tabs."
            }
            io::ErrorKind::PermissionDenied => {
                "Check profile permissions to save settings and tabs."
            }
            _ => "Ruca could not save settings and tabs. Check the profile folder and disk space.",
        })
    }
}

impl Trouble {
    pub(super) fn failed(why: &'static str) -> Self {
        Self::Failed(why, Instant::now())
    }

    /// Whether it is too early to try again.
    pub(super) fn waits(self) -> bool {
        matches!(self, Self::Failed(_, at) | Self::Choice(_, at) if at.elapsed() < AGAIN)
    }

    /// The lock is waited for since it was first found taken.
    pub(super) fn since(self, before: Option<Self>) -> Self {
        match (self, before) {
            (Self::Busy(_), Some(Self::Busy(since))) => Self::Busy(since),
            _ => self,
        }
    }

    /// A lock that is taken for a moment is no news.
    fn told(self) -> bool {
        !matches!(self, Self::Busy(since) if since.elapsed() < BUSY)
    }

    pub(super) fn says(self) -> &'static str {
        match self {
            Self::Busy(_) => "Another Ruca window is saving. Ruca tries again by itself.",
            Self::Failed(why, _) => why,
            Self::Choice(Disk::Changed, _) => {
                "Another program or another Ruca changed the file with your settings and tabs, desktop.json."
            }
            Self::Choice(Disk::Unreadable, _) => {
                "Another program changed the file with your settings and tabs, desktop.json, and Ruca cannot read it now."
            }
            Self::Choice(Disk::Gone, _) => {
                "The file with your settings and tabs, desktop.json, was moved or deleted."
            }
            Self::Choice(Disk::LeftOut, _) => {
                "Ruca cannot read some values in the file with your settings and tabs, desktop.json, and shows defaults in their place. Another version of Ruca may have written them."
            }
        }
    }

    fn asks(self) -> &'static str {
        match self {
            Self::Busy(_) => "",
            Self::Failed(..) => "Ruca also tries again every few seconds.",
            Self::Choice(Disk::Changed, _) => {
                "Which version do you want? The other one stays in the profile folder as desktop.replaced-<time>.json."
            }
            Self::Choice(Disk::Unreadable, _) => {
                "Correct the file, or keep this window's version. The file then stays in the profile folder as desktop.replaced-<time>.json."
            }
            Self::Choice(Disk::Gone, _) => {
                "Keep this window's version, or start again without one. This window's version then stays in the profile folder as desktop.replaced-<time>.json."
            }
            Self::Choice(Disk::LeftOut, _) => {
                "Nothing is saved until you choose. If you save, the file as it is now stays in the profile folder as desktop.replaced-<time>.json. To leave it in place, quit without saving."
            }
        }
    }

    fn ways(self) -> &'static [(Way, &'static str)] {
        const KEEP: (Way, &str) = (Way::Keep, "Keep this window's version");
        match self {
            Self::Busy(_) | Self::Failed(..) => &[(Way::Retry, "Retry saving")],
            Self::Choice(Disk::Changed, _) => &[KEEP, (Way::Load, "Load the version on disk")],
            Self::Choice(Disk::Unreadable, _) => &[KEEP],
            Self::Choice(Disk::Gone, _) => &[KEEP, (Way::Load, "Start with the defaults")],
            Self::Choice(Disk::LeftOut, _) => &[(Way::Keep, "Save without them")],
        }
    }
}

impl WindowWrites {
    /// Whether the file is still in the state the user was asked about. A new one is asked about
    /// first.
    fn as_told(&mut self, profile: &Path) -> Result<bool, Trouble> {
        let Some(Trouble::Choice(told, _)) = self.trouble else {
            return Ok(true);
        };
        let disk = self.look(self.on_disk(profile)?.as_deref());
        self.trouble = Some(Trouble::Choice(disk, Instant::now()));
        Ok(disk == told)
    }
}

impl Desktop {
    pub(crate) fn saving_notice(&mut self, ctx: &egui::Context) {
        let writes = &self.window_writes;
        // An idle window draws no frame to try again in.
        if let Some(trouble) = writes.trouble {
            let busy = matches!(trouble, Trouble::Busy(_));
            let wait = if busy { Duration::from_secs(1) } else { AGAIN };
            ctx.request_repaint_after(wait + Duration::from_millis(100));
        }
        let (title, text, ways) = if let Some(trouble) = writes.trouble.filter(|t| t.told()) {
            let text = format!("{} {}", trouble.says(), trouble.asks());
            ("Saving stopped", text, trouble.ways())
        } else if let Some(name) = &writes.aside {
            let copy = self.store.profile_dir().join(name);
            let text = format!(
                "The next start reads desktop.json as it is on disk, or starts with the defaults if it is gone. This window leaves that file alone and saves into {}",
                copy.display()
            );
            let ways: &[_] = &[
                (Way::Restart, "Restart now"),
                (Way::Keep, "Keep this window's version"),
            ];
            ("Restart Ruca", text, ways)
        } else {
            return;
        };
        let mut chosen = None;
        egui::TopBottomPanel::bottom("desktop-saving-stopped").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(title);
                ui.label(text.trim_end());
                if let Some(why) = writes.refused {
                    ui.colored_label(ui.visuals().error_fg_color, why);
                }
                for (way, label) in ways {
                    if ui.button(*label).clicked() {
                        chosen = Some(*way);
                    }
                }
            });
        });
        if let Some(way) = chosen {
            self.settle_saving(ctx, way);
        }
    }

    fn settle_saving(&mut self, ctx: &egui::Context, way: Way) {
        ctx.request_repaint();
        self.window_writes.refused = None;
        match way {
            Way::Retry => return self.persist_window(ctx, true),
            Way::Restart => {
                if self.next.is_none() {
                    self.next = Some(Navigation::Restart);
                }
                return;
            }
            Way::Keep | Way::Load => {}
        }
        let now = self.state_now(ctx);
        let profile = self.store.profile_dir();
        let writes = &mut self.window_writes;
        let done = match writes.as_told(profile) {
            Ok(true) if way == Way::Keep => writes.keep(profile, &now),
            Ok(true) => writes.step_aside(profile, &now).map(|()| None),
            Ok(false) => return,
            Err(trouble) => Err(trouble),
        };
        match done {
            Ok(kept) => {
                self.saved = now;
                if let Some(name) = kept {
                    let copy = profile.join(name);
                    let text = format!(
                        "Settings and tabs saved. The version that was on disk is now {}",
                        copy.display()
                    );
                    // It stays until it is closed.
                    toast::warning(ctx, text);
                } else if way == Way::Keep {
                    toast::info(ctx, "Desktop settings and tabs saved.");
                }
            }
            Err(Trouble::Busy(_)) => {
                writes.refused = Some("Another Ruca window is saving. Try again in a moment.");
            }
            Err(Trouble::Choice(..)) => {
                writes.refused = Some("The file changed again just now. Try again.");
            }
            Err(trouble) => writes.refused = Some(trouble.says()),
        }
    }

    /// Nothing asked to end this process, or the user stayed.
    pub(crate) fn stays_open(&mut self) {
        self.window_writes.quit = Quit::No;
        self.unsent_let_go = false;
        self.chat_text.goes_on();
        if self.form.is_none() {
            self.form = self.form_aside.take();
        }
    }

    /// The way to the end is free: its question was answered, or there was none.
    pub(crate) fn quit_settled(&mut self) {
        if self.window_writes.quit != Quit::Discard {
            self.window_writes.quit = Quit::Settled;
        }
    }

    /// Whether ending this process now loses settings and tabs that the user has not given up.
    /// What stopped saving is tried once more first.
    pub(crate) fn saving_holds(&mut self, ctx: &egui::Context) -> bool {
        let quit = self.window_writes.quit;
        if matches!(quit, Quit::Settled | Quit::Discard) {
            return false;
        }
        if self.save_locked {
            // Its notice offers the restart and says that nothing is saved.
            return !(self.window_writes.recovery.applied
                || matches!(self.next, Some(Navigation::Restart)));
        }
        if quit == Quit::No {
            self.window_writes.quit = Quit::Tried;
            self.window_writes.trouble = None;
            self.save_state(ctx);
        }
        let writes = &self.window_writes;
        writes.trouble.is_some() && writes.owes(&self.saved, &self.state_now(ctx))
    }

    /// Whether the system must not end this process at once.
    #[cfg(target_os = "macos")]
    pub(crate) fn asks_before_quit(&self, ctx: &egui::Context) -> bool {
        let writes = &self.window_writes;
        let stopped = self.save_locked && !writes.recovery.applied || writes.trouble.is_some();
        stopped
            || self.floating.dirty()
            || self.has_edits()
            || self.loses_unsent(ctx, &Navigation::Quit)
    }

    pub(crate) fn saving_dialog(&mut self, ctx: &egui::Context) {
        let writes = &mut self.window_writes;
        let trouble = writes.trouble;
        if trouble.is_some_and(|trouble| !trouble.told()) {
            return;
        }
        let (says, asks, ways) = trouble.map_or(
            (
                "Ruca could not read the file with your settings and tabs, desktop.json, when it started. What you changed in this window since then is not saved.",
                "To repair the file, choose Cancel and then Settings → General → Desktop recovery.",
                &[][..],
            ),
            |trouble| (trouble.says(), trouble.asks(), trouble.ways()),
        );
        let (mut chosen, mut discard) = (None, false);
        let modal = egui::Modal::new("saving-stopped".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 470.0);
                ui.heading("Settings and tabs are not saved");
                controls::dialog_body(ui, 150.0, |ui| {
                    ui.label(says);
                    ui.monospace(self.store.profile_dir().display().to_string());
                    ui.label(asks);
                });
                if let Some(why) = writes.refused {
                    controls::dialog_error(ui, why);
                }
                ui.add_space(8.);
                ui.horizontal_wrapped(|ui| {
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        ui.close();
                    }
                    for (way, label) in ways {
                        if ui.button(*label).clicked() {
                            chosen = Some(*way);
                        }
                    }
                    // Loading the other version keeps this one, unless its copy cannot be written.
                    if writes.refused.is_some() || ways.iter().all(|(way, _)| *way != Way::Load) {
                        let label = if matches!(self.next, Some(Navigation::Restart)) {
                            "Restart without saving"
                        } else {
                            "Quit without saving"
                        };
                        discard = controls::destructive_button(ui, true, label).clicked();
                    }
                });
            });
        if modal.should_close() {
            self.next = None;
        } else if discard {
            writes.quit = Quit::Discard;
        } else if let Some(way) = chosen {
            self.settle_saving(ctx, way);
        }
        ctx.request_repaint();
    }
}
