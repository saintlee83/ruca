//! What a step really did. Its row has room for one line, so all of a command, a file's path from
//! the workspace and where a search looked show under the pointer and once the step is unfolded.
use super::{FileAction, appearance, controls, edit_cards, egui, hidden, steps::Step, timing};
use egui::{Color32, FontId, Label, RichText, TextStyle, Ui, text::LayoutJob};
use std::path::Path;

/// The most rows of it under the pointer, where nothing scrolls.
const ROWS: usize = 24;

/// What a step's row tells back.
#[derive(Default)]
pub(super) struct Row {
    pub asked: Option<FileAction>,
    /// It has no room for all that is known of the step.
    pub short: bool,
}

/// What the step was given, as the provider wrote it.
pub(super) fn raw(step: &Step) -> &str {
    step.file().unwrap_or(step.told().0)
}

/// The same for the user to read and copy: a path from the workspace `folder` it is in.
pub(super) fn text(step: &Step, folder: &Path) -> String {
    match step.file() {
        Some(path) => edit_cards::shown((path, step.line), folder),
        None => hidden::reveal(step.told().0),
    }
}

/// What to call that.
pub(super) fn noun(step: &Step) -> &'static str {
    match step.action.as_str() {
        _ if step.file().is_some() => "path",
        "Ran" | "Monitor" => "command",
        "Searched" => "search",
        "Fetched" => "address",
        _ => "text",
    }
}

/// That only its start was kept.
pub(super) fn lost(step: &Step) -> Option<String> {
    let cut = step.file().is_none() && step.told().1;
    cut.then(|| format!("The rest of the {} was not kept.", noun(step)))
}

/// The words of an approval card for a tool of an MCP server.
pub(super) fn tool(step: &Step) -> Option<String> {
    let (server, tool) = step.mcp()?;
    let said = format!("{tool} of the MCP server {server}");
    Some(hidden::reveal(&said))
}

/// Where it searched or ran, unless that is the workspace itself.
pub(super) fn place(step: &Step, folder: &Path) -> Option<String> {
    let place = step.place()?;
    let elsewhere = !edit_cards::within(place, folder).is_empty();
    elsewhere.then(|| edit_cards::shown((place, None), folder))
}

/// Whether `target` is what the tool was given: of an MCP server's, Codex keeps the name there.
pub(super) fn given(step: &Step) -> bool {
    !step.target.is_empty() && (step.action != "Called" || step.mcp().is_none())
}

/// The start of it, for a line. A first line that looks harmless must not pass for the whole
/// command.
fn start(step: &Step) -> String {
    let lines = step.told().0.contains('\n') && !step.target.ends_with('…');
    let more = if lines { " …" } else { "" };
    hidden::reveal(&step.target) + more
}

/// The step in one line of words, as its row has it.
pub(super) fn line(step: &Step, live: bool, cwd: &Path) -> String {
    let mut words = vec![hidden::reveal(timing::verb(step, live))];
    if let Some((server, tool)) = step.mcp() {
        let server = hidden::reveal(server);
        words.push(format!(
            "{} of the MCP server {server}",
            hidden::reveal(tool)
        ));
    }
    words.extend(given(step).then(|| start(step)));
    words.extend(place(step, cwd).map(|place| format!("in {place}")));
    words.join(" ")
}

/// All of it, under the pointer.
fn whole(ui: &mut Ui, step: &Step, cwd: &Path) {
    let p = appearance::palette(ui);
    let mut words: Vec<_> = tool(step).into_iter().collect();
    words.extend(given(step).then(|| text(step, cwd)));
    words.extend(place(step, cwd).map(|place| format!("in {place}")));
    let font = TextStyle::Monospace.resolve(ui.style());
    let width = ui.spacing().tooltip_width;
    let mut job = LayoutJob::simple(words.join("\n"), font, p.foreground, width);
    job.wrap.max_rows = ROWS;
    let all = ui.fonts(|fonts| fonts.layout_job(job));
    let note = match all.elided {
        true => Some("Unfold the step to see more.".to_owned()),
        false => lost(step),
    };
    ui.add(Label::new(all).show_tooltip_when_elided(false));
    if let Some(note) = note {
        ui.label(RichText::new(note).color(p.muted_foreground));
    }
}

/// The part of a step's row after its verb, in `room`: what it was for, a link if that is a file
/// that can be opened.
pub(super) fn target(ui: &mut Ui, step: &Step, room: f32, cwd: &Path, row: &mut Row) {
    let opens = ["Read", "Edited", "Wrote", "Created", "Deleted"].contains(&&*step.action);
    if let Some(path) = step.file() {
        row.short = edit_cards::shown((path, step.line), cwd) != step.target;
        if opens && given(step) {
            let gone = step.action == "Deleted" && !step.failed;
            row.asked = edit_cards::file_name(ui, (path, step.line), gone, room, cwd);
            return;
        }
    }
    let p = appearance::palette(ui);
    let code = TextStyle::Monospace.resolve(ui.style());
    let plain = appearance::activity_font(ui);
    let mut pieces: Vec<(String, &FontId, Color32)> = vec![];
    if let Some((server, tool)) = step.mcp() {
        pieces.push((hidden::reveal(tool), &code, p.foreground));
        let server = format!("of the MCP server {}", hidden::reveal(server));
        pieces.push((server, &plain, p.muted_foreground));
    }
    let named = pieces.len();
    if given(step) {
        pieces.push((start(step), &code, p.foreground));
    }
    if let Some(place) = place(step, cwd) {
        pieces.push(("in".into(), &plain, p.muted_foreground));
        pieces.push((place, &code, p.foreground));
    }
    if pieces.is_empty() {
        return;
    }
    row.short |= step.full.is_some() || step.told().1;
    let more = row.short && given(step);
    // Each gets its share of the room, and what those after it leave of theirs.
    let gap = ui.spacing().item_spacing.x;
    let share = room / pieces.len() as f32;
    let laid = |ui: &Ui, (text, font, ink): &(String, &FontId, Color32), room: f32| {
        controls::truncated(ui, text, (*font).clone(), *ink, room)
    };
    let wide = |piece| laid(ui, piece, f32::INFINITY).size().x;
    let wide: Vec<f32> = pieces.iter().map(wide).collect();
    let mut left = room;
    let mut shown: Option<egui::Response> = None;
    for (index, piece) in pieces.iter().enumerate() {
        let after = wide[index + 1..].iter();
        let after: f32 = after.map(|wide| wide.min(share) + gap).sum();
        let galley = laid(ui, piece, (left - after).max(20.0));
        left -= galley.size().x + gap;
        row.short |= galley.elided;
        let label = ui.add(Label::new(galley).show_tooltip_when_elided(false));
        if index == named && more && ui.is_rect_visible(label.rect) {
            // A screen reader reads all of it, not the row's one line.
            ui.ctx().accesskit_node_builder(label.id, |node| {
                let all = [Some(text(step, cwd)), lost(step)];
                node.set_value(all.into_iter().flatten().collect::<Vec<_>>().join("\n"));
            });
        }
        shown = Some(match shown {
            Some(before) => before.union(label),
            None => label,
        });
    }
    if let Some(shown) = shown.filter(|_| row.short) {
        shown.on_hover_ui(|ui| whole(ui, step, cwd));
    }
}

#[cfg(test)]
mod tests;
