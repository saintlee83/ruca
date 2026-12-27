//! What happened to an issue or pull request, between its comments: one quiet line for each thing,
//! or for several of the same kind that one person did on one day.

use super::comments;
use crate::{
    chat::hidden,
    controls,
    icons::{self, Icon},
    theme,
};
use eframe::egui::{self, Align, Layout, RichText, Ui, vec2};
use ruca_workspace::github::timeline::{Event, Kind, Subject, Timeline};

/// Every line is as high, so one out of sight costs nothing.
const HEIGHT: f32 = 22.0;

/// The events that are still to be drawn as the comments go by.
pub(crate) struct Between<'a> {
    rest: &'a [Event],
    cut: bool,
}

impl<'a> Between<'a> {
    /// Those from `from` on and before `to`, of a page that has only some of the comments.
    pub fn new(timeline: &'a Timeline, from: &str, to: Option<&str>) -> Self {
        let events = &timeline.events;
        let end = to.map_or(events.len(), |to| events.partition_point(|e| *e.at < *to));
        let start = events.partition_point(|e| *e.at < *from).min(end);
        Self {
            rest: &events[start..end],
            // The missing ones are the earliest.
            cut: timeline.cut && start == 0,
        }
    }

    /// Those that happened before a comment written at `time`, which stands below them. One from
    /// the same second stands below the comment, as when it closed the issue.
    pub fn until(&mut self, ui: &mut Ui, time: &str, shows: impl Fn(&Event) -> bool) {
        let count = self.rest.partition_point(|event| *event.at < *time);
        let (now, rest) = self.rest.split_at(count);
        self.rest = rest;
        self.draw(ui, now, shows);
    }

    pub fn finish(mut self, ui: &mut Ui, shows: impl Fn(&Event) -> bool) {
        let rest = std::mem::take(&mut self.rest);
        self.draw(ui, rest, shows);
        if self.cut {
            ui.weak("Some of what happened here is missing. It is on GitHub.");
        }
    }

    fn draw(&self, ui: &mut Ui, events: &[Event], shows: impl Fn(&Event) -> bool) {
        let events: Vec<_> = events.iter().filter(|event| shows(event)).collect();
        // They take one ID in any case. More would give what is below them another one, which
        // loses the keyboard and an open menu there.
        if events.is_empty() {
            ui.skip_ahead_auto_ids(1);
            return;
        }
        ui.scope(|ui| {
            for run in events.chunk_by(|a, b| {
                a.kind == b.kind && a.actor == b.actor && a.at.get(..10) == b.at.get(..10)
            }) {
                line(ui, run);
            }
        });
    }
}

/// What someone did, before its subjects. `about` tells whether there are any, and `many` whether
/// there is more than one.
fn verb(kind: Kind, about: bool, many: bool) -> &'static str {
    match kind {
        Kind::Assigned => "assigned",
        Kind::Unassigned => "unassigned",
        Kind::Labeled if many => "added the labels",
        Kind::Labeled => "added the label",
        Kind::Unlabeled if many => "removed the labels",
        Kind::Unlabeled => "removed the label",
        Kind::ReviewRequested => "requested a review from",
        Kind::ReviewUnrequested => "withdrew the review request for",
        Kind::Linked => "linked",
        Kind::Unlinked => "unlinked",
        Kind::Mentioned => "mentioned this in",
        Kind::Referenced => "referenced this in",
        Kind::Renamed => "changed the title from",
        Kind::Closed if about => "closed this in",
        Kind::Closed => "closed this",
        Kind::Completed if about => "closed this as completed in",
        Kind::Completed => "closed this as completed",
        Kind::NotPlanned => "closed this as not planned",
        Kind::Duplicate if about => "closed this as a duplicate of",
        Kind::Duplicate => "closed this as a duplicate",
        Kind::Reopened => "reopened this",
        Kind::Merged if about => "merged this in",
        Kind::Merged => "merged this",
    }
}

fn icon(kind: Kind) -> Icon {
    match kind {
        Kind::Assigned | Kind::Unassigned => Icon::named("UserRound"),
        Kind::Labeled | Kind::Unlabeled => Icon::named("Tag"),
        Kind::ReviewRequested | Kind::ReviewUnrequested => Icon::named("Eye"),
        Kind::Linked | Kind::Unlinked | Kind::Mentioned => Icon::named("Link2"),
        Kind::Referenced => Icon::GitCommit,
        Kind::Renamed => Icon::Pencil,
        Kind::Closed | Kind::Completed => Icon::CircleCheck,
        Kind::NotPlanned | Kind::Duplicate => Icon::named("CircleSlash"),
        Kind::Reopened => Icon::CircleDot,
        Kind::Merged => Icon::named("GitMerge"),
    }
}

fn whole(subject: &Subject) -> String {
    let name = if subject.title.is_empty() {
        subject.name.clone()
    } else {
        format!("{} {}", subject.name, subject.title)
    };
    hidden::reveal(&name)
}

fn link(ui: &mut Ui, subject: &Subject, name: &str) {
    if let Some(url) = &subject.url {
        ui.hyperlink_to(RichText::new(name).size(12.0), url)
            .on_hover_text(format!("{}\n{url}", whole(subject)));
    }
}

fn line(ui: &mut Ui, run: &[&Event]) {
    let (id, rect) = ui.allocate_space(vec2(ui.available_width(), HEIGHT));
    if !ui.is_rect_visible(rect) && !controls::all_needed(ui.ctx()) {
        // As many as one that is drawn takes.
        ui.skip_ahead_auto_ids(1);
        return;
    }
    let Some(last) = run.last() else { return };
    let row = egui::UiBuilder::new()
        .id_salt(id)
        .max_rect(rect)
        .layout(Layout::right_to_left(Align::Center));
    let mut ui = ui.new_child(row);
    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    ui.style_mut().override_font_id = Some(theme::sans(12.0));
    ui.spacing_mut().item_spacing.x = 5.0;
    comments::when(&mut ui, &last.at);
    let left = Layout::left_to_right(Align::Center);
    ui.with_layout(left, |ui| {
        let muted = theme::palette(ui.ctx()).muted_foreground;
        ui.add(icons::widget(icon(last.kind), 13.0, muted));
        let subjects = || run.iter().filter_map(|event| event.subject.as_ref());
        let linked: Vec<_> = subjects().filter(|subject| subject.url.is_some()).collect();
        let count = subjects().count();
        let verb = verb(last.kind, count > 0, count > 1);
        let mut said = format!("@{} {verb}", hidden::reveal(&last.actor));
        if linked.is_empty() && count > 0 {
            let names: Vec<_> = subjects().map(whole).collect();
            said = format!("{said} {}", names.join(", "));
        }
        ui.weak(said);
        if let [only] = linked[..] {
            link(ui, only, &whole(only));
            return;
        }
        // Room for the number that leads to the others, too.
        let fits = ((ui.available_width() - 60.0) / 70.0).clamp(1.0, 8.0) as usize;
        let shown = if linked.len() <= fits { fits } else { fits - 1 };
        for subject in linked.iter().take(shown) {
            link(ui, subject, &hidden::reveal(&subject.name));
        }
        if linked.len() > shown {
            let more = ui.small_button(format!("{} more", linked.len() - shown));
            egui::Popup::menu(&more).show(|ui| {
                ui.set_width(320.0);
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for subject in &linked[shown..] {
                            link(ui, subject, &whole(subject));
                        }
                    });
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn event(kind: Kind, at: &str, name: &str) -> Event {
        let linked = name.starts_with('#');
        Event {
            at: at.into(),
            actor: "ada".into(),
            bot: false,
            kind,
            subject: (!name.is_empty()).then(|| Subject {
                name: name.into(),
                title: if linked { "Fix it".into() } else { "".into() },
                url: linked.then(|| format!("https://github.com/owner/repo/issues/{}", &name[1..])),
            }),
        }
    }

    fn timeline(events: Vec<Event>) -> Timeline {
        Timeline { events, cut: false }
    }

    fn window(
        timeline: Timeline,
        comments: &'static [&'static str],
        from: &'static str,
        to: Option<&'static str>,
    ) -> Harness<'static> {
        let mut ui = Harness::builder()
            .with_size(vec2(700.0, 500.0))
            .build_ui(move |ui| {
                let mut between = Between::new(&timeline, from, to);
                for time in comments {
                    between.until(ui, time, |_| true);
                    ui.label(format!("comment {time}"));
                }
                between.finish(ui, |_| true);
            });
        ui.run_steps(3);
        ui
    }

    fn top(ui: &Harness<'_>, label: &str) -> f32 {
        ui.get_by_label(label).rect().top()
    }

    #[test]
    fn runs_of_one_kind_are_joined_and_stand_in_order_with_the_comments() {
        let day = "2026-01-01T08:00";
        let events = timeline(vec![
            event(Kind::Labeled, &format!("{day}:01Z"), "bug"),
            event(Kind::Labeled, &format!("{day}:02Z"), "help wanted"),
            event(Kind::Labeled, &format!("{day}:04Z"), "ui"),
            event(Kind::NotPlanned, &format!("{day}:05Z"), ""),
            event(Kind::Labeled, "2026-01-02T08:00:00Z", "late"),
            event(Kind::Labeled, "2026-01-03T08:00:00Z", "later"),
        ]);
        let ui = window(
            events,
            &["2026-01-01T08:00:03Z", "2026-01-01T08:00:05Z"],
            "",
            None,
        );
        let order = [
            "@ada added the labels bug, help wanted",
            "comment 2026-01-01T08:00:03Z",
            "@ada added the label ui",
            "comment 2026-01-01T08:00:05Z",
            "@ada closed this as not planned",
            "@ada added the label late",
            "@ada added the label later",
        ]
        .map(|label| top(&ui, label));
        assert!(order.is_sorted_by(|a, b| a < b), "{order:?}");
    }

    #[test]
    fn a_page_of_comments_has_only_the_events_of_its_time() {
        let events = timeline(vec![
            event(Kind::Reopened, "2026-01-01T08:00:00Z", ""),
            event(Kind::Closed, "2026-01-02T08:00:00Z", ""),
            event(Kind::Completed, "2026-01-03T08:00:00Z", ""),
        ]);
        let ui = window(
            events,
            &[],
            "2026-01-02T08:00:00Z",
            Some("2026-01-03T08:00:00Z"),
        );
        ui.get_by_label("@ada closed this");
        assert!(ui.query_by_label("@ada reopened this").is_none());
        assert!(ui.query_by_label("@ada closed this as completed").is_none());
    }

    #[test]
    fn many_references_stay_on_one_line_and_can_all_be_reached() {
        let events =
            (1..=40).map(|n| event(Kind::Mentioned, "2026-01-01T08:00:00Z", &format!("#{n}")));
        let mut ui = window(timeline(events.collect()), &[], "", None);
        ui.get_by_label("#1");
        assert!(ui.query_by_label("#30 Fix it").is_none());
        let more = ui.get_by_label_contains(" more");
        assert!(more.rect().right() < 700.0);
        more.click();
        ui.run_steps(3);
        ui.get_by_label("#30 Fix it");
        ui.get_by_label("#40 Fix it");
        // One reference says its title too.
        let one = timeline(vec![event(Kind::Linked, "2026-01-01T08:00:00Z", "#12")]);
        window(one, &[], "", None).get_by_label("#12 Fix it");
    }

    #[test]
    fn what_is_below_keeps_its_id_whichever_events_there_are_and_are_drawn() {
        let below = |count: u8, scrolled: f32, tab: bool| {
            let day = |n| format!("2026-01-{n:02}T08:00:00Z");
            let events = (1..=count).map(|n| event(Kind::Reopened, &day(n), ""));
            let events = timeline(events.collect());
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Default::default(),
                    vec2(400., 200.),
                )),
                ..Default::default()
            };
            input.events.extend(tab.then_some(egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }));
            let mut id = None;
            // No screen reader, which would have every line drawn.
            let _ = egui::Context::default().run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let area = egui::ScrollArea::vertical().vertical_scroll_offset(scrolled);
                    area.show(ui, |ui| {
                        let mut between = Between::new(&events, "", None);
                        between.until(ui, "2026-02-01T08:00:00Z", |_| true);
                        id = Some(ui.button("Reply").id);
                    });
                });
            });
            id.unwrap()
        };
        let before = below(0, 0.0, false);
        for (count, scrolled, tab) in [
            (20, 0.0, false),
            (20, 300.0, false),
            (20, 0.0, true),
            (1, 0.0, false),
        ] {
            assert_eq!(
                below(count, scrolled, tab),
                before,
                "{count} {scrolled} {tab}"
            );
        }
    }

    #[test]
    fn a_line_out_of_sight_takes_as_many_ids_as_one_that_is_drawn() {
        let after = |clip| {
            let mut id = None;
            let _ = egui::Context::default().run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_clip_rect(clip);
                    line(ui, &[&event(Kind::Linked, "2026-01-01T08:00:00Z", "#12")]);
                    id = Some(ui.next_auto_id());
                });
            });
            id.unwrap()
        };
        assert_eq!(after(egui::Rect::NOTHING), after(egui::Rect::EVERYTHING));
    }

    #[test]
    fn a_name_with_hidden_characters_shows_them() {
        let events = timeline(vec![event(
            Kind::Labeled,
            "2026-01-01T08:00:00Z",
            "a\u{202e}b",
        )]);
        window(events, &[], "", None).get_by_label("@ada added the label a⟨U+202E⟩b");
    }
}
