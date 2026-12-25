//! The models the installed agents said they offer, kept once for every model picker. Until an
//! agent has answered, and when it cannot, its picker shows the built-in list.
use super::{Job, Provider, Store, Uuid, egui, models};
use ruca_sessions::chat::{
    claude,
    model_list::{Listed, Program, lists_models},
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// As long as Orca keeps a list. An agent that could not answer is asked again sooner, as the
/// owner may have signed in since.
const FRESH: Duration = Duration::from_secs(15 * 60);
const FAILED: Duration = Duration::from_secs(60);
const KEPT: usize = 64;

/// Whose models: each is asked for itself, so an answer never reaches another's picker.
#[derive(Clone, PartialEq)]
pub(crate) struct Source {
    pub provider: Provider,
    /// The program a terminal would run, or none for the one chats run.
    pub program: Option<Program>,
    /// The conversation, when it has a provider account of its own.
    pub bound: Option<Uuid>,
    /// Asks for what this Copilot or Claude model can be given instead: its reasoning efforts, and
    /// whether it has Claude's fast mode.
    pub effort_of: Option<String>,
}

struct List {
    source: Source,
    asked: Option<Job<Vec<Listed>>>,
    models: Option<Arc<[Listed]>>,
    at: Instant,
}

type Lists = Arc<Mutex<Vec<List>>>;

pub(crate) struct Offer {
    pub models: Arc<[Listed]>,
    pub asking: bool,
    /// Whether the agent named these, and not the built-in list.
    pub told: bool,
}

impl Offer {
    /// What a picker says instead of rows.
    pub(crate) fn nothing(&self, search: &str) -> &'static str {
        match (self.models.is_empty() && search.is_empty(), self.asking) {
            (false, _) => "No models match your search.",
            (true, true) => "Asking the agent for its models…",
            (true, false) => "The agent named no models. Type a model's name to use it.",
        }
    }
}

impl Source {
    /// The models to show now.
    pub(crate) fn offer(&self, ctx: &egui::Context) -> Offer {
        let lists = lists(ctx);
        let mut lists = lists.lock().unwrap();
        let list = lists.iter_mut().find(|list| list.source == *self);
        let (mut known, mut asking) = (None, false);
        if let Some(list) = list {
            if let Some(answer) = list.asked.as_ref().and_then(Job::poll) {
                list.asked = None;
                list.at = Instant::now();
                // A model without efforts is an answer, an agent without models is not.
                let told = |m: &Vec<Listed>| !m.is_empty() || self.effort_of.is_some();
                if let Some(models) = answer.ok().filter(told) {
                    list.models = Some(models.into());
                }
            }
            known = list.models.clone();
            asking = list.asked.is_some();
        }
        let built_in = || {
            let rows = match (self.provider, &self.effort_of) {
                (Provider::Claude, Some(_)) => claude::EFFORTS,
                _ => models(self.provider),
            };
            rows.iter().map(|(id, l)| (id.to_string(), l.to_string()))
        };
        Offer {
            told: known.is_some(),
            models: known.unwrap_or_else(|| built_in().collect()),
            asking,
        }
    }

    /// Asks the agent, unless it is being asked or has answered lately. For an open picker.
    pub(crate) fn ask(&self, ctx: &egui::Context, sessions: &Store) {
        if !lists_models(self.provider) {
            return;
        }
        let program = self.program.clone();
        // A test starts only the stand-in it names, never the owner's agents.
        #[cfg(test)]
        let Some(program) = ctx
            .data(|d| d.get_temp::<Program>(stand_in()))
            .map(|stand_in| Some(program.unwrap_or(stand_in)))
        else {
            return;
        };
        let lists = lists(ctx);
        let mut lists = lists.lock().unwrap();
        let at = lists.iter().position(|list| list.source == *self);
        if let Some(list) = at.map(|at| &lists[at]) {
            let keep = if list.models.is_some() { FRESH } else { FAILED };
            if list.asked.is_some() || list.at.elapsed() < keep {
                return;
            }
        }
        let (sessions, source) = (sessions.clone(), self.clone());
        let asked = Some(Job::start(ctx, move || {
            let chats = sessions.chats()?;
            match &source.effort_of {
                Some(model) if source.provider == Provider::Claude => {
                    chats.claude_efforts(program.as_ref(), source.bound, model)
                }
                Some(model) => chats.copilot_efforts(program.as_ref(), model),
                None => chats.agent_models(source.provider, program.as_ref(), source.bound),
            }
        }));
        if let Some(at) = at {
            lists[at].asked = asked;
            return;
        }
        if lists.len() >= KEPT {
            lists.remove(0);
        }
        lists.push(List {
            source: self.clone(),
            asked,
            models: None,
            at: Instant::now(),
        });
    }
}

fn lists(ctx: &egui::Context) -> Lists {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Lists>(egui::Id::new("agent-model-lists"))
            .clone()
    })
}

#[cfg(test)]
pub(crate) fn stand_in() -> egui::Id {
    egui::Id::new("stand-in-agent")
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
