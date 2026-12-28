//! The conflicts of a pull request. GitHub only says that there are some, so Git looks up the files
//! here, with the base branch as far as this repository knows it.

use super::Pull;
use crate::{
    blame::ago,
    controls,
    job::Job,
    pulls::{Conflict, actions::Request},
    recipes, theme,
};
use eframe::egui::{Label, RichText, Ui};
use ruca_workspace::{
    comparison::conflicts::{self, Conflicts as Found},
    github::pull_details::Revision,
};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The most names on screen and in a prompt.
const NAMES: usize = 50;
const FETCH: Duration = Duration::from_secs(120);

/// The checkout, the commit of the pull request, the remote and name of its base branch and where
/// GitHub has that.
type Question = (PathBuf, String, (&'static str, String), Option<String>);

#[derive(Default)]
pub(super) struct Conflicts {
    asked: Option<Question>,
    /// Nothing new when the base branch is where it was.
    reading: Option<Job<Option<Found>>>,
    found: Option<io::Result<Found>>,
    stale: bool,
    /// The pull request whose base branch was asked for, for the window to fetch.
    wanted: Option<(Revision, String)>,
    fetching: Option<Job<()>>,
    unfetched: Option<String>,
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl Conflicts {
    /// The panel read GitHub again. A fetch elsewhere may have brought the base branch meanwhile.
    pub(super) fn again(&mut self) {
        self.stale = true;
    }

    pub(super) fn fetch_wanted(&mut self, ctx: &eframe::egui::Context, profile: &Path) {
        if let Some((revision, base)) = self.wanted.take()
            && let Some((root, ..)) = &self.asked
        {
            let (profile, root) = (profile.to_owned(), root.clone());
            self.unfetched = None;
            self.fetching = Some(Job::start(ctx, move || {
                revision.fetch_base(&profile, &root, &base, FETCH)
            }));
        }
    }

    /// Whether the found base branch is the one GitHub merges with.
    fn current(&self) -> bool {
        let latest = self.asked.as_ref().and_then(|asked| asked.3.as_ref());
        matches!(&self.found, Some(Ok(found)) if Some(&found.base) == latest)
    }

    /// True when a fetch ended, after which GitHub is worth asking again.
    fn collect(&mut self, ctx: &eframe::egui::Context, question: Question) -> bool {
        let fetched = self.fetching.as_ref().and_then(Job::poll);
        if let Some(result) = &fetched {
            self.fetching = None;
            self.unfetched = result.as_ref().err().map(ToString::to_string);
            self.found = self.found.take().filter(Result::is_ok);
            self.stale = true;
        }
        if self.asked.as_ref() != Some(&question) {
            // What was found for another commit says nothing about this one.
            let same = |old: &Question| {
                (&old.0, &old.1, &old.2) == (&question.0, &question.1, &question.2)
            };
            if !self.asked.as_ref().is_some_and(same) {
                self.found = None;
                self.unfetched = None;
            }
            self.found = self.found.take().filter(Result::is_ok);
            self.reading = None;
            self.stale = true;
            self.asked = Some(question.clone());
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.found = result.transpose().or(self.found.take());
        }
        // The same merge would take as long again, and the panel comes by every half minute.
        let slow = matches!(&self.found, Some(Err(e)) if e.kind() == io::ErrorKind::TimedOut);
        let settled = slow || self.current();
        if self.reading.is_none() && std::mem::take(&mut self.stale) && !settled {
            let (root, head, (remote, name), latest) = question;
            let known = self.found.as_ref().and_then(|found| found.as_ref().ok());
            let known = known.map(|found| found.base.clone());
            self.reading = Some(Job::start(ctx, move || {
                let base = conflicts::base(&root, remote, &name, latest.as_deref())?;
                let moved = known.as_ref() != Some(&base);
                moved
                    .then(|| conflicts::read(&root, &head, &base))
                    .transpose()
            }));
        }
        fetched.is_some()
    }

    /// Returns what an agent is to be asked, and whether GitHub is to be read again. `local` is
    /// the commit of the checkout.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        root: &Path,
        local: Option<&str>,
        pull: &Pull,
        conflict: &Conflict<'_>,
    ) -> (Option<Request>, bool) {
        let (remote, name) = (pull.remote, conflict.base);
        // A fork has a branch of that name too.
        let base = &match remote {
            "origin" => name.to_owned(),
            _ => format!("{remote}/{name}"),
        };
        let head = &conflict.revision.head;
        let latest = conflict.latest.map(str::to_owned);
        let asked = (remote, name.to_owned());
        let question = (root.to_owned(), head.clone(), asked, latest);
        let fetched = self.collect(ui.ctx(), question);
        let p = theme::palette(ui.ctx());
        let small = |text: String| RichText::new(text).size(12.0).color(p.muted_foreground);
        ui.add_space(3.0);
        let title = RichText::new("Conflicts block this PR").size(12.5).strong();
        ui.label(title.color(p.destructive));
        let current = self.current();
        let mut files: &[String] = &[];
        match &self.found {
            None => {
                ui.label(small(format!("Looking up the conflicts with {base}…")));
            }
            Some(Err(error)) => {
                ui.label(small(error.to_string()));
            }
            Some(Ok(found)) => {
                files = &found.files;
                let behind = usize::try_from(found.behind).unwrap_or(usize::MAX);
                ui.label(small(format!(
                    "{} behind {base} (base commit {})",
                    counted(behind, "commit", "commits"),
                    &found.base[..7]
                )));
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let now = now.map_or(0, |now| now.as_secs() as i64);
                let age = if current {
                    let read = ago(conflict.read.elapsed().as_secs() as i64);
                    format!("This is {base} as GitHub had it {read}.")
                } else {
                    let is = if conflict.latest.is_some() {
                        "is"
                    } else {
                        "may be"
                    };
                    let made = ago(now - found.committed);
                    format!(
                        "The copy of {base} here {is} out of date. Its last commit was made {made}."
                    )
                };
                ui.label(small(age));
                if files.is_empty() {
                    let why = if current {
                        "GitHub reports conflicts, but Git finds none here. Refresh the checks to ask GitHub again."
                    } else {
                        "GitHub reports conflicts, but this copy of the base branch causes none."
                    };
                    ui.label(small(why.into()));
                } else {
                    let count = counted(files.len(), "conflicting file", "conflicting files");
                    ui.label(RichText::new(count).size(12.0));
                    for file in files.iter().take(NAMES) {
                        let name = RichText::new(file).monospace().size(11.5);
                        ui.add(Label::new(name).truncate()).on_hover_text(file);
                    }
                    if files.len() > NAMES {
                        ui.label(small(format!("and {} more", files.len() - NAMES)));
                    }
                }
            }
        }
        if let Some(why) = &self.unfetched {
            ui.colored_label(p.destructive, format!("{base} was not fetched. {why}"));
        }
        let mut request = None;
        // Where the checkout has other commits, merging into it would answer another question.
        let same = local.is_some_and(|local| local.eq_ignore_ascii_case(head));
        if !same {
            ui.label(small(
                "Push or pull first: this checkout and the pull request are at different commits."
                    .into(),
            ));
        }
        ui.horizontal_wrapped(|ui| {
            if controls::ghost_button(ui, same, "Resolve with AI")
                .on_hover_text("Review the prompt before launching an agent.")
                .clicked()
            {
                let named = &files[..files.len().min(NAMES)];
                let more = files.len() - named.len();
                let prompt = recipes::resolve_pull_conflicts(remote, name, named, more);
                request = pull.url.as_deref().and_then(|url| {
                    let (number, title) = (pull.number, &pull.title);
                    Request::conflicts(url, number, head, &pull.head, title, prompt)
                });
                if request.is_none() {
                    crate::toast::info(
                        ui.ctx(),
                        "Refresh the pull request to verify its GitHub link.",
                    );
                }
            }
            let outdated = match &self.found {
                Some(Ok(_)) => !current,
                Some(Err(error)) => error.kind() == io::ErrorKind::NotFound,
                None => false,
            };
            if self.fetching.is_some() {
                crate::motion::spinner(ui);
            } else if outdated
                && controls::ghost_button(ui, true, &format!("Fetch {base}")).clicked()
            {
                self.wanted = Some((conflict.revision.clone(), name.to_owned()));
            }
        });
        (request, fetched)
    }
}

#[cfg(test)]
mod tests;
