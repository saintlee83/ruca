//! What goes on in a workspace: on its card a mark with a shape of its own, and for a screen
//! reader the same in a few words, always in one order. A folded header says it of what it hides.
use super::*;
use crate::checks_panel::Status;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum State {
    Waiting,
    Working,
    Asleep,
    Running,
}

impl State {
    pub(super) fn of(card: &Card) -> Option<Self> {
        [
            (card.waiting, Self::Waiting),
            (card.working, Self::Working),
            (card.asleep, Self::Asleep),
            (card.live, Self::Running),
        ]
        .into_iter()
        .find_map(|(is, state)| is.then_some(state))
    }

    fn word(self) -> &'static str {
        match self {
            Self::Waiting => "waiting for you",
            Self::Working => "working",
            Self::Asleep => "asleep",
            Self::Running => "running",
        }
    }
}

/// Paints the mark of a card, or a ring when nothing goes on. The colours only repeat what the
/// shapes say.
pub(super) fn paint(painter: &egui::Painter, at: egui::Pos2, state: Option<State>, p: &Palette) {
    let icon = |icon, ink| {
        icons::paint(
            painter,
            Rect::from_center_size(at, vec2(14., 14.)),
            icon,
            ink,
        );
    };
    match state {
        Some(State::Waiting) => icon(Icon::Bell, p.status_warning),
        // Half full: an arc that stands still looks like a spinner that hangs.
        Some(State::Working) => {
            let half = (0..=12).map(|step| {
                let angle = (step as f32 / 12. - 0.5) * std::f32::consts::PI;
                at + vec2(angle.cos(), angle.sin()) * 4.
            });
            painter.add(egui::Shape::convex_polygon(
                half.collect(),
                p.status_warning,
                egui::Stroke::NONE,
            ));
            painter.circle_stroke(at, 4., (1.4, p.status_warning));
        }
        Some(State::Asleep) => icon(Icon::Coffee, p.muted_foreground),
        Some(State::Running) => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    at + vec2(-3., -4.5),
                    at + vec2(4.5, 0.),
                    at + vec2(-3., 4.5),
                ],
                p.status_success,
                egui::Stroke::NONE,
            ));
        }
        None => {
            painter.circle_stroke(at, 3., (1.2, p.wash(0.35)));
        }
    }
}

/// Paints how the checks of a pull request stand, each with its own shape.
pub(super) fn paint_checks(painter: &egui::Painter, at: egui::Pos2, checks: Status, p: &Palette) {
    let ink = checks.color(p);
    let line = |points: &[(f32, f32)]| {
        let points = points.iter().map(|(x, y)| at + vec2(*x, *y)).collect();
        painter.add(egui::Shape::line(points, (1.6, ink)));
    };
    match checks {
        Status::Failing => {
            line(&[(-2.8, -2.8), (2.8, 2.8)]);
            line(&[(-2.8, 2.8), (2.8, -2.8)]);
        }
        Status::Action => {
            line(&[(0., -4.), (0., 1.)]);
            painter.circle_filled(at + vec2(0., 3.4), 1., ink);
        }
        Status::Pending => {
            painter.circle_stroke(at, 3., (1.4, ink));
        }
        Status::Cancelled => line(&[(-3.2, 0.), (3.2, 0.)]),
        Status::Passing => line(&[(-3.4, 0.2), (-1., 2.6), (3.4, -2.6)]),
    }
}

/// Orca's icon and colour of a pull request, by how it stands if that is known.
pub(super) fn pull_look(standing: Option<Standing>, p: &Palette) -> (Icon, Color32) {
    match standing {
        Some(Standing::Merged) => (Icon::named("GitMerge"), p.link),
        Some(Standing::Closed) => (Icon::named("GitPullRequestClosed"), p.destructive),
        Some(Standing::Draft) => (Icon::named("GitPullRequestDraft"), p.muted_foreground),
        Some(Standing::Open) => (Icon::GitPullRequest, p.status_success),
        // Not the shape of an open one: all that is known is that the user linked it.
        None => (Icon::named("Link"), p.muted_foreground),
    }
}

/// A card for a screen reader. What is not said is not so, or not known. What waits for the user
/// comes first: many listen to the first words only and go on.
pub(super) fn words(card: &Card, checks: Option<Status>) -> String {
    let mut words = card.title.to_owned();
    let mut say = |word: &str| {
        words.push_str(", ");
        words.push_str(word);
    };
    let mut marks = [
        card.unread.then_some("unread"),
        State::of(card).map(State::word),
    ];
    if card.waiting {
        marks.reverse();
    }
    marks.into_iter().flatten().for_each(&mut say);
    if card.pinned {
        say("pinned");
    }
    if let Some((number, standing)) = card.pull {
        let stands = match standing {
            Some(Standing::Merged) => " merged",
            Some(Standing::Closed) => " closed",
            Some(Standing::Draft) => " draft",
            Some(Standing::Open) => " open",
            None => "",
        };
        say(&format!("pull request #{number}{stands}"));
        match checks {
            Some(Status::Failing) => say("checks failing"),
            Some(Status::Action) => say("checks need action"),
            _ => {}
        }
    }
    if card.notice.is_some() {
        say("delete failed");
    }
    if card.unnamed.is_some_and(|(_, again)| !again) {
        say("naming failed");
    }
    words
}

impl Desktop {
    /// A header for a screen reader: its name, then of the workspaces that it hides while it is
    /// folded what waits, is unread and works, then a failure.
    pub(super) fn header_words<'a>(
        &self,
        name: &str,
        hidden: impl IntoIterator<Item = (&'a Project, &'a Workspace)>,
        failed: Option<&str>,
    ) -> String {
        let (mut unread, mut waiting, mut working) = (false, false, false);
        for (project, w) in hidden {
            let key = self.sort_key(project, w, self.listed(project).1.get(&w.path));
            unread |= key.unread;
            working |= key.working;
            let agents = self.card_agents(&w.path);
            waiting |= agents.iter().any(|a| a.status == "Needs attention");
        }
        let said = [
            waiting.then_some(State::Waiting.word()),
            unread.then_some("unread"),
            working.then_some(State::Working.word()),
            failed,
        ];
        let words: Vec<_> = std::iter::once(name)
            .chain(said.into_iter().flatten())
            .collect();
        words.join(", ")
    }

    /// The workspaces under a group's header: those of its projects and of the groups in it.
    pub(super) fn grouped<'a>(
        &'a self,
        group: &'a ruca_workspace::groups::Group,
        excluded: &'a [String],
    ) -> impl Iterator<Item = (&'a Project, &'a Workspace)> {
        let inside = |project: &Project| {
            let holds = |g: &&ruca_workspace::groups::Group| g.projects.contains(&project.path);
            let mut at = self.groups.iter().find(holds);
            for _ in 0..=self.groups.len() {
                let Some(g) = at else { break };
                if g.id == group.id {
                    return true;
                }
                let parent = g.parent_group_id.as_ref();
                at = parent.and_then(|id| self.groups.iter().find(|g| &g.id == id));
            }
            false
        };
        self.projects
            .iter()
            .filter(|project| !excluded.iter().any(|path| Path::new(path) == project.path))
            .filter(move |project| inside(project))
            .flat_map(|project| self.unpinned(project).map(move |w| (project, w)))
    }
}

#[cfg(test)]
mod tests;
