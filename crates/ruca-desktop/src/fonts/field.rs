//! The field for a font's name, which suggests those installed, and the weights a font has.
use super::{Outcome, fold, installed_id, known, weight_name, weight_of};
use crate::{controls, theme};
use eframe::egui::{
    self, Context, Key, Modifiers, Popup, PopupCloseBehavior, Rect, Response, Ui, vec2,
};

const ROW: f32 = 26.;
const ROWS: f32 = 8.;

/// What is typed, which counts once the field is left or Enter is pressed.
#[derive(Clone, Default)]
struct Draft {
    text: String,
    /// The list is that of the typed text, not of all fonts.
    typed: bool,
    marked: Option<usize>,
    /// The marked row may be out of view.
    moved: bool,
    /// The font in use was looked for in the list.
    placed: bool,
    list: Option<Rect>,
    /// When the field was last drawn.
    pass: u64,
}

/// A field for `family`, `label` to a screen reader. Any name can be typed, also one that is
/// not in the list.
pub(crate) fn field(
    ui: &mut Ui,
    label: &str,
    hint: &str,
    width: f32,
    family: &mut String,
) -> Response {
    let salt = egui::Id::new(("font-field", label));
    let id = ui.make_persistent_id(egui::Id::new(salt));
    let kept = id.with("draft");
    let pass = ui.ctx().cumulative_pass_nr();
    let before = ui.data_mut(|d| d.remove_temp::<Draft>(kept));
    // One that was left with its page is out of date.
    let before = before.filter(|draft| draft.pass + 2 >= pass);
    let had = before.is_some();
    let mut draft = before.unwrap_or_else(|| Draft {
        text: family.clone(),
        ..Default::default()
    });
    draft.pass = pass;
    let installed = had.then(|| known(ui.ctx())).flatten();
    let rows = installed.as_ref().map(|installed| {
        let typed = if draft.typed { draft.text.as_str() } else { "" };
        installed.suggest(typed)
    });
    let count = rows.as_ref().map_or(0, Vec::len);
    if rows.is_some() && !draft.placed {
        // The list opens at the font in use.
        draft.placed = true;
        let used = fold(&draft.text);
        let rows = rows.iter().flatten();
        let mut rows = rows.filter(|_| !draft.typed);
        draft.marked = rows.position(|family| family.names.contains(&used));
        draft.moved = true;
    }
    // Not those of an input method, which has its own list.
    let composing = ui
        .data(|d| d.get_temp(id.with("composing")))
        .unwrap_or(false);
    if count > 0 && !composing && ui.memory(|m| m.has_focus(id)) {
        let [down, up] = ui.input_mut(|i| {
            [Key::ArrowDown, Key::ArrowUp].map(|key| i.consume_key(Modifiers::NONE, key))
        });
        if down || up {
            draft.marked = Some(match draft.marked {
                Some(at) if down => (at + 1) % count,
                Some(at) => (at + count - 1) % count,
                None if down => 0,
                None => count - 1,
            });
            draft.moved = true;
        }
    }
    let marked = |at: Option<usize>| Some(rows.as_ref()?.get(at?)?.name.clone());
    // The field gives up the keyboard for Enter, and its text is taken over below.
    if ui.input(|i| i.key_pressed(Key::Enter))
        && let Some(name) = marked(draft.marked)
    {
        draft.text = name;
    }
    let edit = egui::TextEdit::singleline(&mut draft.text)
        .hint_text(hint)
        .char_limit(128)
        .desired_width(width);
    let field = ui.add(controls::name_edit(salt, edit));
    controls::name(&field, label);
    if field.changed() {
        draft.typed = true;
        draft.marked = None;
    }
    // A press on the list takes the keyboard from the field before the list hears of it.
    let on_list = draft.list.is_some_and(|list| {
        ui.input(|i| {
            let at = i.pointer.interact_pos().filter(|_| i.pointer.any_pressed());
            at.is_some_and(|at| list.contains(at))
        })
    });
    let open = field.has_focus() || on_list;
    let mut picked = None;
    let list = Popup::from_response(&field)
        .id(id.with("list"))
        .open_memory(Some(egui::SetOpenCommand::Bool(open && had)))
        .close_behavior(PopupCloseBehavior::IgnoreClicks)
        .show(|ui| {
            ui.set_width(field.rect.width().max(300.));
            let Some(rows) = &rows else {
                let wait = "Reading the installed fonts…";
                controls::say_label(&ui.weak(wait), ui, wait);
                return;
            };
            if rows.is_empty() {
                let none = "No installed font has this name.";
                controls::say_label(&ui.weak(none), ui, none);
                return;
            }
            if let Some((at, family)) = draft.marked.and_then(|at| Some((at, rows.get(at)?))) {
                controls::say_row(ui, id, &words(family), at, rows.len());
            }
            picked = list(ui, rows, &mut draft);
        });
    draft.list = list.map(|list| list.response.rect);
    if let Some(name) = marked(picked) {
        *family = name;
        ui.ctx().request_repaint();
    } else if open {
        if on_list {
            field.request_focus();
        }
        if !had {
            // The list needs the fonts in the next frame.
            known(ui.ctx());
            ui.ctx().request_repaint();
        }
        ui.data_mut(|d| d.insert_temp(kept, draft));
    } else if had && !ui.input(|i| i.key_pressed(Key::Escape)) {
        *family = draft.text.trim().to_owned();
    }
    field
}

/// A font as its row is read out.
fn words(family: &super::Family) -> String {
    match &family.hangul {
        Some(hangul) => format!("{}, {hangul}", family.name),
        None => family.name.clone(),
    }
}

/// Returns the row that was pressed.
fn list(ui: &mut Ui, rows: &[&super::Family], draft: &mut Draft) -> Option<usize> {
    let p = theme::palette(ui.ctx());
    let fill = controls::RowFill {
        hover: p.hover(p.popover),
        current: p.accent,
    };
    ui.spacing_mut().item_spacing.y = 0.;
    let mut area = egui::ScrollArea::vertical().max_height(ROWS * ROW);
    if std::mem::take(&mut draft.moved)
        && let Some(marked) = draft.marked
    {
        let top = (marked as f32 - ROWS / 2. + 0.5) * ROW;
        area = area.vertical_scroll_offset(top.max(0.));
    }
    let mut picked = None;
    area.show_rows(ui, ROW, rows.len(), |ui, shown| {
        for at in shown {
            let family = rows[at];
            let marked = draft.marked == Some(at);
            let (rect, row) = controls::row(ui, ROW, marked, true, fill, &words(family));
            if marked {
                controls::marked_edge(ui, rect);
            }
            let from = rect.left_center() + vec2(8., 0.);
            let most = rect.width() - 16.;
            let used = controls::text(ui, from, most, &family.name, theme::sans(13.), p.foreground);
            if let Some(hangul) = &family.hangul {
                let rest = (most - used - 10.).max(0.);
                let at = from + vec2(used + 10., 0.);
                controls::text(ui, at, rest, hangul, theme::sans(12.), p.muted_foreground);
            }
            let down = row.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
            if down || row.clicked() {
                picked = Some(at);
            }
        }
    });
    picked
}

/// The weights that `family` comes in, once the fonts are read. None for a font that is not
/// installed, or is named together with its weight.
fn weights(ctx: &Context, family: &str) -> Option<Vec<&'static str>> {
    let installed = known(ctx)?;
    Some(installed.family(family)?.weights())
}

/// The choice of a weight for `family`. An empty `weight` is called `unset`.
pub(crate) fn weight(ui: &mut Ui, label: &str, family: &str, unset: &str, weight: &mut String) {
    let family = crate::terminal::primary_family(family);
    let names = weights(ui.ctx(), family).unwrap_or_default();
    let shown = if weight.is_empty() {
        unset.to_owned()
    } else {
        weight.clone()
    };
    let known = !names.is_empty();
    let choice = ui.add_enabled_ui(known, |ui| {
        egui::ComboBox::from_id_salt(label)
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if unset != "Regular" {
                    ui.selectable_value(weight, String::new(), unset);
                }
                for name in names {
                    let regular = name == "Regular" && unset == "Regular" && weight.is_empty();
                    if ui
                        .selectable_label(regular || weight == name, name)
                        .clicked()
                    {
                        *weight = name.to_owned();
                    }
                }
            })
    });
    controls::name(&choice.inner.response, label);
    if !known {
        let why = if family.is_empty() {
            "The built-in font comes in one weight."
        } else if ui
            .data(|d| d.get_temp::<std::sync::Arc<super::Installed>>(installed_id()))
            .is_none()
        {
            "Reading the installed fonts…"
        } else {
            "This name stands for one weight, or for a font that is not installed."
        };
        choice.response.on_hover_text(why);
    }
}

/// What is wrong with the choice of a font, if anything is.
pub(crate) fn note(family: &str, weight: &str, outcome: Outcome, instead: &str) -> Option<String> {
    let family = crate::terminal::primary_family(family);
    match outcome {
        Outcome::Unnamed => None,
        Outcome::Used(used) => {
            let wanted = weight_of(weight);
            (weight_name(used) != weight_name(wanted)).then(|| {
                let [used, wanted] = [used, wanted].map(weight_name);
                format!("{family} has no {wanted}. {used} is used.")
            })
        }
        Outcome::Missing => Some(format!(
            "No installed font is named {family}. {instead} is used. Ruca finds a font that was \
             installed just now after a restart."
        )),
        Outcome::Unusable => Some(format!(
            "The file of {family} is missing or damaged, too large, or has no Latin letters. {instead} is used."
        )),
    }
}
