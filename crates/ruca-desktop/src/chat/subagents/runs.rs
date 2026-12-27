//! The steps of a turn whose place among its words is known. Tools that ran one after the other
//! are one line that says what they did, as in Orca. It is there from the first of them on, so that
//! nothing moves when more come, and unfolds to the steps.
use super::{super::order::Part, *};
use ruca_sessions::chat::timing::THOUGHT;

/// Behind the first step of a run in the place of its fold. No step stands there.
const RUN: usize = usize::MAX;

/// The words for what was done, and while it goes on; for one, and for each of several.
const KINDS: [(&str, &str, &str, &str); 7] = [
    ("Read", "Reading", "1 file", "files"),
    ("Edited", "Editing", "1 file", "files"),
    ("Ran", "Running", "1 command", "commands"),
    ("Searched", "Searching", "once", "times"),
    ("Fetched", "Fetching", "1 page", "pages"),
    ("Updated the tasks", "Updating the tasks", "", "times"),
    ("Used", "Using", "1 tool", "tools"),
];

fn kind(step: &Step) -> usize {
    match step.action.as_str() {
        "Read" | "Viewed image" => 0,
        "Edited" | "Wrote" | "Created" | "Deleted" => 1,
        "Ran" => 2,
        "Searched" => 3,
        "Fetched" => 4,
        "Updated todos" => 5,
        _ => 6,
    }
}

/// Whether the step is a tool call that a line can sum up with others. What waits for the user, goes
/// on beside the turn, is told across the transcript or was no call stands by itself.
fn tool(step: &Step) -> bool {
    let makes_picture = step.action.contains("image") && step.viewed.is_none();
    let apart = step.agent.is_some() || step.background.is_some() || makes_picture;
    let apart = apart || step.notice.is_some();
    !(apart || step.asks() || step.compacts() || step.given_up() || step.action == THOUGHT)
}

/// What the tools of a run did, how that went, and what it is at: while the turn is `live`, the
/// `last` run goes on, and one with a call that has not ended.
fn said(steps: &[Step], live: bool, last: bool, cwd: &Path) -> (String, String, State) {
    let calls: Vec<_> = steps.iter().filter(|step| tool(step)).collect();
    let open = calls.iter().filter(|step| step.open()).count();
    let works = live && (last || open > 0);
    let mut counts: Vec<(usize, usize)> = vec![];
    let mut files = HashSet::new();
    for step in &calls {
        let kind = kind(step);
        // A file counts once, however often it was read.
        let file = step.file().unwrap_or(&step.target);
        if kind < 2 && !files.insert((kind, file)) {
            continue;
        }
        match counts.iter_mut().find(|(of, _)| *of == kind) {
            Some((_, count)) => *count += 1,
            None => counts.push((kind, 1)),
        }
    }
    let clauses = counts.iter().enumerate().map(|(index, (kind, count))| {
        let (past, now, one, many) = KINDS[*kind];
        let verb = if works { now } else { past };
        let verb = match index {
            0 => verb.to_owned(),
            _ => verb.to_lowercase(),
        };
        match count {
            1 => format!("{verb} {one}").trim_end().to_owned(),
            count => format!("{verb} {count} {many}"),
        }
    });
    let clauses: Vec<_> = clauses.collect();
    let name = match (&clauses[..], &calls[..]) {
        (_, [one]) if !works && one.todos.is_empty() => steps_whole::line(one, live, cwd),
        ([one, two], _) => format!("{one} and {two}"),
        ([all @ .., last], _) if !all.is_empty() => format!("{}, and {last}", all.join(", ")),
        _ => clauses.concat(),
    };
    let count = |what: &str, of: usize| match (of, calls.len()) {
        (0, _) => None,
        (_, 1) => Some(what.to_owned()),
        _ => Some(format!("{of} {what}")),
    };
    let failed = calls.iter().filter(|step| step.failed).count();
    let gone = steps.iter().filter(|step| step.given_up()).count();
    let facts = [
        count("failed", failed),
        count("interrupted", if live { 0 } else { open }),
        (gone > 0).then(|| format!("{gone} earlier not kept")),
        steps.last().filter(|_| works).map(|last| match tool(last) {
            true => steps_whole::line(last, live, cwd),
            false => timing::thought(last, live),
        }),
    ];
    let facts = facts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let state = match (failed, works) {
        (0, true) => State::Working,
        (0, false) => State::Completed,
        _ => State::Failed,
    };
    (name, facts, state)
}

impl Steps<'_> {
    /// The turn's own steps that stand between two of its passages. With `whole`, those out of
    /// sight are drawn too.
    pub(in crate::chat) fn between(
        &mut self,
        ui: &mut Ui,
        shown: Range<usize>,
        live: bool,
        whole: bool,
    ) {
        let turn = self.turn;
        let steps = &turn.steps;
        if !steps::placed(steps) {
            return self.part(ui, steps, shown, &mut vec![], live);
        }
        let mut from = shown.start;
        while from < shown.end {
            let step = &steps[from];
            let until = |is: &dyn Fn(&Step) -> bool| {
                let ends = (from + 1..shown.end).find(|index| !is(&steps[*index]));
                ends.unwrap_or(shown.end)
            };
            // Those that were given up stay in their run, whose place does not change then.
            let runs = tool(step) || step.given_up();
            let several = if step.agent.is_some() {
                until(&|step| step.agent.is_some())
            } else if runs {
                until(&|step| tool(step) || step.given_up() || step.action == THOUGHT)
            } else {
                from + 1
            };
            let run = from..several;
            from = several;
            let key = (turn.number, vec![run.start, RUN]);
            if let Some((of, place)) = &self.folds.reveal
                && *of == turn.number
                && place.first().is_some_and(|index| run.contains(index))
            {
                self.folds.groups.insert(key.clone());
            }
            if runs {
                self.run(ui, run, key, live, whole);
            } else if run.len() > 1 {
                self.group(ui, steps, run, key, &mut vec![], live);
            } else {
                self.one(ui, run.start, live);
            }
        }
    }

    /// One of the turn's own steps, if there is something to show of it.
    fn one(&mut self, ui: &mut Ui, index: usize, live: bool) {
        let turn = self.turn;
        let step = &turn.steps[index];
        if !step.given_up() && listed(step, turn) && timing::listed(step, live) {
            self.step(ui, index, step, &mut vec![], live);
        }
    }

    fn run(&mut self, ui: &mut Ui, run: Range<usize>, key: Key, live: bool, whole: bool) {
        let steps = &self.turn.steps[run.clone()];
        let Some(first) = steps.iter().find(|step| tool(step)) else {
            let (count, are) = match steps.iter().filter(|step| step.given_up()).count() {
                1 => ("1 earlier step".to_owned(), "was"),
                count => (format!("{count} earlier steps"), "were"),
            };
            note(ui, &format!("{count} {are} not kept."));
            run.for_each(|index| self.one(ui, index, live));
            return;
        };
        // Words that came after it are the next piece.
        let after = steps.last().and_then(Step::after);
        let more = after.and_then(|after| self.turn.answer.get(after..));
        let last = run.end == self.turn.steps.len() && more.is_none_or(|m| m.trim().is_empty());
        let (name, facts, state) = said(steps, live, last, self.cwd);
        let open = self.folds.groups.contains(&key);
        ui.push_id(("run", run.start), |ui| {
            let icon = super::super::icon(first);
            if row(ui, icon, &name, &facts, state, open).clicked() {
                flip(&mut self.folds.groups, key);
            }
            if open {
                ui.indent("run", |ui| {
                    for index in run {
                        let id = ui.id().with(index);
                        if let Some(mut part) = Part::new(ui, id, whole) {
                            self.one(&mut part, index, live);
                        }
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests;
