//! The sidebar and Jump read the same local snapshot. A refresh never
//! blocks the frame loop or contacts an agent.
use super::{AUTOMATIONS, HOME, Preferences};
use crate::{job::Job, sidebar::held_order::HeldOrder, state::Settings};
use eframe::egui;
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats,
        bots::{Bot, inbox::Entry},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io,
    path::Path,
    time::{Duration, Instant},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub(super) const POLL: Duration = Duration::from_secs(5);
const PREVIEW_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Sort {
    Manual,
    Activity,
    Name,
    Created,
    #[default]
    #[serde(other)]
    Recent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Show {
    Awake,
    Working,
    Unread,
    Attention,
    #[default]
    #[serde(other)]
    All,
}

impl Show {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::All => "All bots",
            Self::Awake => "Hide sleeping bots",
            Self::Working => "Working",
            Self::Unread => "Unread",
            Self::Attention => "Needs attention",
        }
    }
}

pub(super) fn working(row: &Entry) -> bool {
    matches!(row.state.as_str(), "running" | "queued")
}

/// Whether its latest turn is over. A newly created, empty thread is not a new result.
pub(super) fn ended(row: &Entry) -> bool {
    !matches!(
        row.state.as_str(),
        "idle" | "pending" | "queued" | "running"
    )
}

pub(super) fn unread(row: &Entry) -> bool {
    row.unseen && ended(row)
}

pub(super) fn requires_attention(row: &Entry) -> bool {
    unread(row)
        && matches!(
            row.state.as_str(),
            "failed" | "interrupted" | "cancelled" | "canceled"
        )
}

fn activity(entry: &Entry) -> u64 {
    entry.finished_ms.unwrap_or(entry.created_ms)
}

// Keep flags only for omitted rows: a visible revision can be marked seen
// immediately without leaving a stale badge until the next background poll.
#[derive(Default)]
struct Older {
    working: bool,
    unread: bool,
    attention: bool,
    open: Vec<Uuid>,
    asking: Vec<Entry>,
}

fn preview(chats: &Chats, bot: Uuid) -> io::Result<(Vec<Entry>, bool, Older)> {
    let mut recent = BTreeMap::new();
    let mut home = None;
    let mut older = Older::default();
    let mut more = false;
    chats.visit_bot_activity(bot, |mut row, latest| {
        let key = (latest, row.created_ms, row.session_id);
        // This local preview displays the age of a live turn. The creation
        // cursor remains unchanged in the separately paged history.
        if row.finished_ms.is_none() {
            row.created_ms = latest;
        }
        // Home is also opened directly. Keep its observed revision for the
        // read acknowledgement even if it falls outside the recent window.
        if row.kind == "thread" && row.title == HOME {
            home = Some((key, row));
        } else {
            recent.insert(key, row);
        }
        if recent.len() + usize::from(home.is_some()) > PREVIEW_LIMIT
            && let Some((_, hidden)) = recent.pop_first()
        {
            more = true;
            older.working |= working(&hidden);
            older.unread |= unread(&hidden);
            older.attention |= requires_attention(&hidden);
            if !ended(&hidden) {
                older.open.push(hidden.session_id);
            }
            if hidden.asks.is_some() {
                older.asking.push(hidden);
            }
        }
    })?;
    if let Some((key, row)) = home {
        recent.insert(key, row);
    }
    Ok((recent.into_values().rev().collect(), more, older))
}

pub(crate) struct Listed {
    pub bot: Bot,
    pub(super) entries: Vec<Entry>,
    pub(super) error: Option<String>,
    pub(super) more: bool,
    older: Older,
    /// What the search looks through, its name first. Folded once, when it is read.
    words: Vec<String>,
    /// The items and the chats that wait for the owner.
    pub(super) needs: u64,
    /// Look around suggestions the owner has not seen.
    pub(super) suggested: u64,
}

impl Listed {
    pub(super) fn latest(&self) -> Option<u64> {
        self.entries.first().map(activity)
    }

    fn place(&self) -> Place {
        (
            self.matches(Show::Attention),
            self.matches(Show::Unread),
            self.matches(Show::Working),
            self.latest(),
        )
    }

    pub(super) fn matches(&self, show: Show) -> bool {
        match show {
            Show::All => true,
            Show::Awake => {
                self.needs > 0 || self.matches(Show::Working) || self.matches(Show::Unread)
            }
            Show::Working => self.older.working || self.entries.iter().any(working),
            Show::Unread => self.older.unread || self.entries.iter().any(unread),
            Show::Attention => {
                self.needs > 0
                    || self.older.attention
                    || self.entries.iter().any(requires_attention)
            }
        }
    }

    pub(crate) fn status(&self) -> Option<&'static str> {
        if self.error.is_some() {
            Some("Unavailable")
        } else {
            let first = |shows: &[Show]| {
                let show = shows.iter().find(|show| self.matches(**show))?;
                Some(show.label())
            };
            // As in Orca, a pause hides neither a running turn nor what waits for the owner.
            first(&[Show::Attention, Show::Working])
                .or(self.bot.paused.then_some("Paused"))
                .or_else(|| first(&[Show::Unread]))
        }
    }

    /// The chats whose running turn asks the owner something.
    pub(super) fn asking(&self) -> impl Iterator<Item = &Entry> {
        let shown = self.entries.iter().filter(|row| row.asks.is_some());
        shown.chain(&self.older.asking)
    }

    /// Whether a chat of it can be marked as unread.
    pub(super) fn has_ended(&self) -> bool {
        self.entries.iter().any(ended)
    }

    /// The chats that had not ended when it was read. What comes of them has not been seen.
    pub(super) fn open(&self) -> Vec<Uuid> {
        let open = self.entries.iter().filter(|row| !ended(row));
        let open = open.map(|row| row.session_id);
        open.chain(self.older.open.iter().copied()).collect()
    }

    pub(super) fn recent(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.kind != "thread" || entry.title != HOME || entry.turn.is_some())
    }

    pub(crate) fn new_suggestions(&self) -> Option<String> {
        match self.suggested {
            0 => None,
            1 => Some("1 new suggestion".into()),
            count => Some(format!("{count} new suggestions")),
        }
    }

    pub(crate) fn description(&self) -> String {
        format!("{:?} · {}", self.bot.provider, self.bot.cwd.display())
    }

    pub(super) fn fold(&mut self) {
        let (role, description) = (&self.bot.role, self.description());
        let own = [role.name.as_str(), role.purpose.as_str(), &description];
        let titles = self.recent().map(|entry| entry.title.as_str());
        self.words = own.into_iter().chain(titles).map(folded).collect();
    }

    pub(super) fn text_matches(&self, query: &Query) -> bool {
        self.words.iter().any(|text| query.within(text))
    }

    pub(super) fn name_matches(&self, query: &Query) -> bool {
        self.words.first().is_some_and(|name| query.within(name))
    }
}

/// What is typed in the search, matched as in Orca: the phrase anywhere, or each of its words at
/// the start of one, in any order. Case and accents do not count.
pub(super) struct Query(String);

impl Query {
    pub(super) fn new(typed: Option<&str>) -> Self {
        Self(folded(typed.unwrap_or_default()).trim().to_owned())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn finds(&self, text: &str) -> bool {
        self.within(&folded(text))
    }

    /// The same for a text that is folded already.
    fn within(&self, text: &str) -> bool {
        let starts = |word: &str| {
            text.match_indices(word)
                .any(|(at, _)| !text[..at].ends_with(char::is_alphanumeric))
        };
        text.contains(&self.0)
            || self.0.contains(char::is_whitespace) && self.0.split_whitespace().all(starts)
    }
}

fn folded(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    // The compatibility form also makes the first consonant of a syllable that is still being
    // typed the one a Hangul syllable starts with.
    text.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        // The one letter that is written differently at the end of a word.
        .map(|c| if c == 'ς' { 'σ' } else { c })
        .collect()
}

pub(super) fn read(store: &Store) -> io::Result<Vec<Listed>> {
    let chats = store.chats()?;
    let mut rows = Vec::new();
    for bot in chats.bots()? {
        if bot.role.name == AUTOMATIONS {
            continue;
        }
        let (entries, more, older, mut error) = match preview(&chats, bot.id) {
            Ok((entries, more, older)) => (entries, more, older, None),
            Err(error) => (Vec::new(), false, Older::default(), Some(error.to_string())),
        };
        // The aggregate excludes snoozed items and keeps their descriptions out
        // of a UI snapshot containing every bot in the profile.
        let needs = match chats.owner_board(bot.id, &[], false, None, 1) {
            Ok(board) => board["counts"]["needsYou"].as_u64().unwrap_or_default(),
            Err(failure) => {
                error.get_or_insert_with(|| failure.to_string());
                0
            }
        };
        let suggested = chats
            .unseen_look_suggestions(bot.id)
            .unwrap_or_else(|failure| {
                error.get_or_insert_with(|| failure.to_string());
                0
            });
        let mut row = Listed {
            bot,
            needs,
            suggested,
            entries,
            more,
            older,
            words: vec![],
            error,
        };
        row.needs += row.asking().count() as u64;
        row.fold();
        rows.push(row);
    }
    Ok(rows)
}

/// The bots, and the groups, whose failure must not hide the bots.
type Loaded = (Vec<Listed>, io::Result<Vec<super::groups::Row>>);

#[derive(Default)]
pub(crate) struct Catalog {
    pub(super) rows: Vec<Listed>,
    observed: Option<Instant>,
    pending: Option<Job<Loaded>>,
    pub(super) error: Option<String>,
    pub(super) search: Option<String>,
    /// Whether an input method is at a syllable or word in the search.
    pub(super) composing: bool,
    pub(super) expanded: HashSet<Uuid>,
    pub(crate) pictures: RefCell<super::picture::Pictures>,
    pub(super) history: Option<super::history::History>,
    pub(super) hand_over: Option<super::hand_over::HandOver>,
    pub(super) needs: Option<super::needs::Needs>,
    pub(super) import: Option<super::editor::Find>,
    pub(super) deleting: Option<super::delete::Deleting>,
    pub(super) several: super::several::Several,
    /// The changes of one or several bots under way.
    pub(super) change: Option<super::several::Changing>,
    pub(super) panel: super::panel::Panel,
    pub(super) groups: super::groups::Groups,
    /// The nightly tidy-up under way in this window.
    pub(super) nightly: super::memory::nightly::Nightly,
    /// The group rooms opened in this window, with their unsent text.
    pub(crate) rooms: HashMap<Uuid, crate::chat::room::Room>,
    order: HeldOrder<HashMap<Uuid, Place>>,
}

/// Whether a bot needs attention, is unread and is at work, and its latest activity.
type Place = (bool, bool, bool, Option<u64>);

impl Catalog {
    pub(crate) fn restore_panels(&mut self, closed: BTreeSet<Uuid>) {
        self.panel.closed = closed;
    }

    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        if let Some(needs) = &self.needs {
            needs.unsent(places);
        }
        if let Some(hand_over) = &self.hand_over {
            hand_over.unsent(places);
        }
        self.panel.unsent(places);
    }

    pub(crate) fn panels_closed(&self) -> &BTreeSet<Uuid> {
        &self.panel.closed
    }

    pub(crate) fn invalidate(&mut self) {
        self.observed = None;
        self.pending = None;
    }

    pub(super) fn loading(&self) -> bool {
        self.pending.is_some() && self.rows.is_empty()
    }

    pub(crate) fn refresh(&mut self, ctx: &egui::Context, sessions: &Store) {
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.observed = Some(Instant::now());
            self.pending = None;
            match reply {
                Ok((rows, groups)) => {
                    self.groups.loaded(groups);
                    self.pictures.get_mut().retain(&rows);
                    self.expanded
                        .retain(|id| rows.iter().any(|row| row.bot.id == *id));
                    self.rows = rows;
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if self.pending.is_some() {
            return;
        }
        let wait = self
            .observed
            .map_or(Duration::ZERO, |at| POLL.saturating_sub(at.elapsed()));
        if wait.is_zero() {
            let store = sessions.clone();
            self.pending = Some(Job::start(ctx, move || {
                Ok((read(&store)?, super::groups::read(&store)))
            }));
        } else {
            ctx.request_repaint_after(wait);
        }
    }

    pub(crate) fn visible<'a>(
        &'a self,
        settings: &'a Settings,
    ) -> impl Iterator<Item = &'a Listed> {
        self.rows.iter().filter(|row| {
            settings.bots.enabled && !settings.hidden_bots.contains(&row.bot.id.to_string())
        })
    }

    /// Keeps the bots where they are while the user is at the list in `ui`.
    pub(super) fn hold_order(&mut self, ui: &egui::Ui, sort: Sort) {
        let moves = matches!(sort, Sort::Recent | Sort::Activity);
        if self.order.holds(ui, egui::Id::new(sort as u8), false) && moves {
            for row in &self.rows {
                let place = || row.place();
                self.order.keys.entry(row.bot.id).or_insert_with(place);
            }
        }
    }

    pub(super) fn filtered(
        &self,
        prefs: &Preferences,
        hidden: &[String],
        workspace: Option<&Path>,
    ) -> Vec<usize> {
        let query = Query::new(self.search.as_deref());
        let mut shown: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                !hidden.contains(&row.bot.id.to_string())
                    && row.matches(prefs.show)
                    && !(prefs.hide_paused && row.bot.paused)
                    && (!prefs.workspace_only
                        || workspace.is_some_and(|p| {
                            ruca_workspace::simplified_path(p)
                                == ruca_workspace::simplified_path(&row.bot.cwd)
                        }))
                    && row.text_matches(&query)
            })
            .map(|(index, _)| index)
            .collect();
        let place = |i: &usize| {
            let row = &self.rows[*i];
            let held = self.order.keys.get(&row.bot.id).copied();
            held.unwrap_or_else(|| row.place())
        };
        // The store returns newest registrations first. Stable sorting keeps
        // that order for bots whose activity is tied or not yet available.
        match prefs.sort {
            Sort::Name => shown.sort_by_cached_key(|i| self.rows[*i].bot.role.name.to_lowercase()),
            Sort::Recent => shown.sort_by_cached_key(|i| std::cmp::Reverse(place(i).3)),
            Sort::Activity => shown.sort_by_cached_key(|i| std::cmp::Reverse(place(i))),
            Sort::Manual => prefs.manual_sort(&self.rows, &mut shown),
            Sort::Created => {}
        }
        if !query.is_empty() {
            // Orca's results: first those whose name says it.
            shown.sort_by_cached_key(|i| !self.rows[*i].name_matches(&query));
        }
        shown
    }
}
