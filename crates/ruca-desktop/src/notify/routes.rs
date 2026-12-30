//! A toast carries an opaque random ID. The profile remembers a bounded
//! list of destinations, never the notification text or a launch command.
use super::Target;
use crate::{Desktop, activity::ThreadKey, egui, single_instance, toast};
use ruca_sessions::Uuid;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) const LIMIT: usize = 256;
pub(super) const WEEK: u64 = 7 * 24 * 60 * 60;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Route {
    id: Uuid,
    at: u64,
    workspace: String,
    chat: bool,
    thread: Uuid,
}

impl Route {
    fn target(&self) -> Target {
        let key = if self.chat {
            ThreadKey::Chat(self.thread)
        } else {
            ThreadKey::Terminal(self.thread)
        };
        (self.workspace.clone().into(), key)
    }

    fn current(&self, now: u64) -> bool {
        self.at <= now && now - self.at < WEEK
    }
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn routes() -> egui::Id {
    egui::Id::new("desktop-notification-routes")
}
fn pending() -> egui::Id {
    egui::Id::new("open-notification")
}

pub(crate) fn load(ctx: &egui::Context, saved: &[Route]) {
    let at = now();
    let mut kept: Vec<_> = saved
        .iter()
        .rev()
        .filter(|r| r.current(at))
        .take(LIMIT)
        .cloned()
        .collect();
    kept.reverse();
    ctx.data_mut(|d| d.insert_temp(routes(), kept));
}

pub(crate) fn saved(ctx: &egui::Context, before: &[Route]) -> Vec<Route> {
    ctx.data(|d| d.get_temp(routes()))
        .unwrap_or_else(|| before.to_vec())
}

#[cfg(any(target_os = "macos", windows, test))]
pub(super) fn remember(ctx: &egui::Context, id: Uuid, target: &Target) {
    let Some(workspace) = target.0.to_str() else {
        return;
    };
    let (chat, thread) = match target.1 {
        ThreadKey::Chat(t) => (true, t),
        ThreadKey::Terminal(t) => (false, t),
    };
    let route = Route {
        id,
        at: now(),
        workspace: workspace.to_owned(),
        chat,
        thread,
    };
    ctx.data_mut(|d| {
        let saved = d.get_temp_mut_or_default::<Vec<Route>>(routes());
        saved.retain(|r| r.current(route.at) && r.id != id);
        saved.push(route);
        if saved.len() > LIMIT {
            saved.remove(0);
        }
    });
}

pub(super) fn take(ctx: &egui::Context, id: Uuid) -> Option<Target> {
    ctx.data_mut(|d| {
        let saved = d.get_temp_mut_or_default::<Vec<Route>>(routes());
        let at = saved.iter().position(|r| r.id == id)?;
        let route = saved.remove(at);
        route.current(now()).then(|| route.target())
    })
}

#[derive(Clone)]
struct Pending(Target, Instant);

impl Desktop {
    pub(crate) fn follow_notification(&mut self, ctx: &egui::Context, id: Uuid) {
        single_instance::bring_forward(ctx);
        if let Some(target) = take(ctx, id) {
            self.queue_notification(ctx, target);
        }
    }

    pub(crate) fn queue_notification(&self, ctx: &egui::Context, target: Target) {
        ctx.data_mut(|d| d.insert_temp(pending(), Pending(target, Instant::now())));
        ctx.request_repaint();
    }

    pub(crate) fn follow_clicked(&mut self, ctx: &egui::Context) {
        // A notification may have started the window. Wait for its workspace
        // list, and never replace an edit prompt with a navigation.
        let Some(Pending(target, at)) = ctx.data(|d| d.get_temp(pending())) else {
            return;
        };
        if self.asking()
            || self.file_launched.is_some()
            || self.chat_recovery.covers()
            || ctx.memory(|m| m.top_modal_layer().is_some())
        {
            return;
        }
        if self.listed_owner(&target.0).is_none()
            && self.workspace.as_ref() != Some(&target.0)
            && (self.listings_stale
                || self.projects.iter().any(|p| self.readings.reads(&p.path))
                || self.rows_job.is_some())
            && at.elapsed() < Duration::from_secs(30)
        {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        ctx.data_mut(|d| d.remove::<Pending>(pending()));
        if !self.open_notified(target) {
            toast::info(ctx, "The workspace of this notification is no longer here.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_saved_click_names_only_its_own_thread_once() {
        let ctx = egui::Context::default();
        let chat = Uuid::new_v4();
        let target: Target = ("topic".into(), ThreadKey::Chat(chat));
        let id = Uuid::new_v4();
        remember(&ctx, id, &target);
        let copy = serde_json::to_vec(&saved(&ctx, &[])).unwrap();
        let entries: Vec<Route> = serde_json::from_slice(&copy).unwrap();
        let next = egui::Context::default();
        load(&next, &entries);
        assert!(take(&next, chat).is_none());
        assert_eq!(take(&next, id), Some(target));
        assert_eq!(take(&next, id), None);
    }
    #[test]
    fn the_list_is_bounded_and_old_links_expire() {
        let ctx = egui::Context::default();
        let target: Target = ("topic".into(), ThreadKey::Terminal(Uuid::new_v4()));
        let mut first = None;
        for _ in 0..=LIMIT {
            let id = Uuid::new_v4();
            first.get_or_insert(id);
            remember(&ctx, id, &target);
        }
        assert_eq!(saved(&ctx, &[]).len(), LIMIT);
        assert!(take(&ctx, first.unwrap()).is_none());
        let mut old = saved(&ctx, &[]).pop().unwrap();
        old.at = now() - WEEK;
        load(&ctx, &[old]);
        assert!(saved(&ctx, &[]).is_empty());
    }
}
