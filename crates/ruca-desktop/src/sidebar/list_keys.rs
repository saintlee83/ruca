//! Orca's keyboard in the workspace list: arrows, Home and End move a mark from card to card,
//! Enter opens the marked one and Command+Backspace deletes it. The mark is no focus of egui's:
//! the list scrolls with it here, and a screen reader is told of it here.
use super::*;
use egui::accesskit::{Live, Role};
use egui::{Event, Modifiers};

/// A project's header, which is to be seen above its first card.
const HEADER: f32 = 30.0;

type Place = (Project, PathBuf);

/// The list as it was last drawn.
#[derive(Default)]
pub(crate) struct ListKeys {
    /// The cards whose title could be read.
    seen: Vec<Place>,
    marked: Option<Marked>,
    /// The mark was used on a card that is out of sight, which comes into view instead.
    pub(crate) reveal: bool,
    /// The list was told to scroll, which egui draws one frame late.
    asked: bool,
}

struct Marked {
    place: Place,
    /// Where it begins and ends in the list, and how much of the list shows.
    at: [f32; 3],
    /// It was in view, or is on its way there.
    kept: bool,
    /// What a screen reader is told of it: as it was when the mark came to it.
    words: String,
}

enum Press {
    Go(fn(usize, usize) -> usize),
    Open,
    Delete,
    Leave,
}

impl Press {
    fn of(key: Key, modifiers: Modifiers) -> Option<Self> {
        // With Shift they are Delete workspace's usual keys, which can be changed.
        if key == Key::Backspace {
            let delete = modifiers.matches_logically(Modifiers::COMMAND) && !modifiers.shift;
            return delete.then_some(Self::Delete);
        }
        let press = match key {
            Key::ArrowUp => Self::Go(|at, count| (at + count - 1) % count),
            Key::ArrowDown => Self::Go(|at, count| (at + 1) % count),
            Key::Home => Self::Go(|_, _| 0),
            Key::End => Self::Go(|_, count| count - 1),
            Key::Enter => Self::Open,
            Key::Delete => Self::Delete,
            Key::Escape => Self::Leave,
            _ => return None,
        };
        modifiers
            .matches_logically(Modifiers::NONE)
            .then_some(press)
    }
}

/// The keys of this frame that are the list's, in their order.
fn take(ctx: &egui::Context) -> Vec<Press> {
    let mut presses = vec![];
    ctx.input_mut(|i| {
        i.events.retain(|event| {
            let Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            let Some(press) = Press::of(*key, *modifiers) else {
                return true;
            };
            // A key that is held down was not pressed for the card that is marked by now.
            if !repeat || matches!(press, Press::Go(_)) {
                presses.push(press);
            }
            false
        });
    });
    presses
}

impl ListKeys {
    /// Takes in a card that is drawn at `rect`, with its `words` if it has the mark; `before` is
    /// the list as it was drawn last. A card that got the mark comes into view. So does a marked
    /// one that was in view and that a change of the list or the window put out of it, but not
    /// one that the user scrolled away.
    pub(super) fn card(
        &mut self,
        ui: &Ui,
        before: &Self,
        place: &Place,
        rect: Rect,
        words: Option<String>,
    ) {
        let view = ui.clip_rect().y_range();
        let seen = view.contains(rect.top() + 7.0) && view.contains(rect.top() + 25.0);
        if seen {
            self.seen.push(place.clone());
        }
        let Some(words) = words else {
            return;
        };
        // This moves with the scrolling, as the card does.
        let top = ui.max_rect().top();
        let at = [rect.top() - top, rect.bottom() - top, view.span()];
        let last = before.marked.as_ref();
        let same = last.filter(|last| last.place == *place);
        let pushed = same.is_some_and(|last| {
            let moved = last.at.iter().zip(at).any(|(a, b)| (a - b).abs() > 0.5);
            last.kept && moved && !seen
        });
        let come = same.is_none() || before.reveal || pushed;
        // Told again before that is drawn, the list would scroll twice as far.
        self.reveal = come && before.asked;
        self.asked = come && !before.asked;
        if self.reveal {
            ui.ctx().request_repaint();
        }
        if self.asked {
            let room = view.span();
            let margin = ((room - rect.height()) / 2.0).clamp(0.0, HEADER);
            let bottom = rect.bottom().min(rect.top() + room);
            let range = rect.top() - margin..=bottom + margin;
            let target = Rect::from_x_y_ranges(rect.x_range(), range);
            ui.scroll_to_rect_animation(target, None, egui::style::ScrollAnimation::none());
        }
        let words = match same {
            Some(last) => last.words.clone(),
            // Many projects have a card of the same name.
            None if last.is_none_or(|last| last.place.0 != place.0) => {
                format!("{words}, in {}", place.0.name)
            }
            None => words,
        };
        let id = egui::Id::new("workspace-list-mark").with(&place.1);
        ui.interact(
            Rect::from_min_size(rect.min, vec2(0.0, 0.0)),
            id,
            Sense::hover(),
        );
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(Role::Label);
            node.set_live(Live::Polite);
            node.set_value(&*words);
        });
        self.marked = Some(Marked {
            place: place.clone(),
            at,
            kept: seen || come || before.asked,
            words,
        });
    }
}

impl Desktop {
    /// Carries out the list's keys, before it is drawn. A click or another field ends them.
    pub(super) fn take_list_keys(&mut self, ctx: &egui::Context) {
        // The keys belong to a dialog over the list, such as the one that deletes a card.
        if self.list_cursor.is_none() || ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        if ctx.memory(|m| m.focused().is_some()) || ctx.input(|i| i.pointer.any_pressed()) {
            self.list_cursor = None;
            return;
        }
        let presses = take(ctx);
        if !presses.is_empty() {
            // It can have changed since it was drawn.
            self.card_order = self.listed_order();
        }
        for press in presses {
            // A row that left the list takes the cursor with it: the keys never act on the
            // workspace that took its place.
            let Some(at) = self.list_position() else {
                break;
            };
            match press {
                Press::Go(to) => {
                    let to = to(at, self.card_order.len());
                    self.list_cursor = Some(self.card_order[to].clone());
                    continue;
                }
                Press::Leave => self.list_cursor = None,
                Press::Delete => self.delete_listed(ctx),
                Press::Open => {
                    if let Some((project, path)) = self.marked_in_sight() {
                        self.list_cursor = None;
                        self.next = Some(if self.project.as_ref() == Some(&project) {
                            Navigation::Workspace(path)
                        } else {
                            Navigation::Open(project, path)
                        });
                    }
                }
            }
            // What was pressed after it was not meant for what it leads to.
            break;
        }
        if self.list_position().is_none() {
            self.list_cursor = None;
        }
    }

    /// The marked card, for what is done to it: only one that is still listed and that the user
    /// saw. One that is out of sight comes into view instead.
    pub(super) fn marked_in_sight(&mut self) -> Option<Place> {
        self.card_order = self.listed_order();
        let place = self.card_order[self.list_position()?].clone();
        self.list_keys.reveal = !self.list_keys.seen.contains(&place);
        (!self.list_keys.reveal).then_some(place)
    }

    /// Whether a key that moves the mark waits for the list in this frame: a command that comes
    /// before the list cannot tell which card was marked when it was asked for.
    pub(super) fn mark_moves(ctx: &egui::Context) -> bool {
        ctx.input(|i| {
            i.events.iter().any(|event| {
                matches!(event, Event::Key { key, pressed: true, modifiers, .. }
                    if matches!(Press::of(*key, *modifiers), Some(Press::Go(_))))
            })
        })
    }
}

#[cfg(test)]
mod tests;
