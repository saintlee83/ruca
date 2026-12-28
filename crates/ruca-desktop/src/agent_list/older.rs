//! Chats older than the list holds, asked of the store by the title the user types.
use super::{Job, Row, search::DEBOUNCE};
use eframe::egui::Context;
use ruca_sessions::Store;
use serde_json::json;
use std::{collections::HashSet, time::Instant};

#[derive(Default)]
pub struct Older {
    title: String,
    /// When `title` was typed, or none once it was asked for.
    typed: Option<Instant>,
    job: Option<Job<Vec<Row>>>,
    /// What was found, without the chats the list has itself. What an earlier title found stays
    /// until the answer comes: the list shows only what fits the title typed now.
    pub rows: Vec<Row>,
    pub error: Option<String>,
}

impl Older {
    pub fn loading(&self) -> bool {
        self.job.is_some() || self.typed.is_some()
    }

    /// Asks again, as after the list was read anew.
    pub fn again(&mut self, listed: &[Row]) {
        if !self.title.is_empty() {
            self.without(listed);
            self.retry();
        }
    }

    pub fn retry(&mut self) {
        self.job = None;
        self.error = None;
        self.typed = Some(Instant::now());
    }

    fn without(&mut self, listed: &[Row]) {
        let listed: HashSet<_> = listed.iter().map(|row| row.chat).collect();
        self.rows.retain(|row| !listed.contains(&row.chat));
    }

    /// Asks for `title` once the typing pauses, and takes in the answer to it, never to an earlier
    /// one. Nothing is asked without a title.
    pub fn update(&mut self, ctx: &Context, store: &Store, title: &str, listed: &[Row]) {
        if title != self.title {
            self.title = title.into();
            self.retry();
        }
        if title.is_empty() {
            *self = Self::default();
            return;
        }
        if let Some(typed) = self.typed {
            let wait = DEBOUNCE.saturating_sub(typed.elapsed());
            if wait.is_zero() {
                self.typed = None;
                let (store, title) = (store.clone(), self.title.clone());
                self.job = Some(Job::start(ctx, move || {
                    let every = json!({"unlimited": true});
                    let (listing, _) = store.chats()?.vault_titled(every, Some(&title))?;
                    Ok(super::rows(&listing))
                }));
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        let Some(found) = self.job.as_ref().and_then(Job::poll) else {
            return;
        };
        self.job = None;
        match found {
            Ok(rows) => {
                self.rows = rows;
                self.without(listed);
            }
            Err(e) => self.error = Some(format!("Older chats could not be looked through: {e}")),
        }
    }
}

#[cfg(test)]
mod tests;
