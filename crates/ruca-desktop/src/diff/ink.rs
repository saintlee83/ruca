//! Syntax colours and changed words for a small diff, as Orca's edit cards draw them.
use super::{Line, alignment, line_ink, tint};
use crate::theme::{self, Palette};
use eframe::egui::{Color32, FontId, TextFormat, Ui, text::LayoutJob};
use egui_extras::syntax_highlighting::{CodeTheme, highlight};
use std::{ops::Range, path::Path};

/// Longer changed lines get no word marks, as in Orca.
const MARKED_LINE: usize = 300;
/// A hunk with a longer line, such as minified code, keeps the plain diff colours.
const COLOURED_LINE: usize = 1000;
/// WCAG AA for text.
const CONTRAST: f32 = 4.5;

/// A line's text without its marker, which stands in the first byte of a changed line.
pub(super) fn body(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_prefix(['+', '-', ' ']).unwrap_or(line)
}

pub(super) fn job(
    ui: &Ui,
    p: &Palette,
    text: &str,
    kinds: &[Line],
    path: &str,
    font: FontId,
) -> LayoutJob {
    let lines: Vec<_> = text
        .split_inclusive('\n')
        .zip(kinds.iter().copied())
        .collect();
    let inks = inks(ui, &lines, path);
    let marks = marks(&lines);
    let mut job = LayoutJob::default();
    for (((line, kind), inks), marks) in lines.iter().zip(&inks).zip(&marks) {
        append(&mut job, p, &font, (line, *kind), inks, marks);
    }
    job
}

/// Adds one line, with the syntax colours and the changed words its body has.
pub(super) fn append(
    job: &mut LayoutJob,
    p: &Palette,
    font: &FontId,
    (line, kind): (&str, Line),
    inks: &[(Range<usize>, Color32)],
    marks: &[Range<usize>],
) {
    let mut add = |text: &str, color, background| {
        let format = TextFormat {
            font_id: font.clone(),
            color,
            background,
            ..Default::default()
        };
        job.append(text, 0.0, format);
    };
    let plain = line_ink(kind, p);
    if inks.is_empty() && marks.is_empty() {
        add(line, plain, Color32::TRANSPARENT);
        return;
    }
    let shown = body(line);
    let start = usize::from(line.starts_with(['+', '-', ' ']));
    add(&line[..start], plain, Color32::TRANSPARENT);
    // The same tint again, so a changed word stands out from its line.
    let mark = tint(Some(&kind), p).unwrap_or_default();
    let ranges = inks.iter().map(|(range, _)| range).chain(marks);
    let mut cuts: Vec<_> = ranges.flat_map(|r| [r.start, r.end]).collect();
    cuts.extend([0, shown.len()]);
    cuts.sort_unstable();
    cuts.dedup();
    for cut in cuts.windows(2) {
        let within = |range: &Range<usize>| range.contains(&cut[0]);
        let behind = if marks.iter().any(within) {
            mark
        } else {
            Color32::TRANSPARENT
        };
        let ink = inks.iter().find(|(range, _)| within(range));
        let ink = ink.map_or(plain, |(_, ink)| {
            readable(*ink, p.card.blend(mark).blend(behind), p.foreground)
        });
        add(&shown[cut[0]..cut[1]], ink, behind);
    }
    add(&line[start + shown.len()..], plain, Color32::TRANSPARENT);
}

/// The colour, moved toward the text's own only as far as it takes to read it.
pub(crate) fn readable(ink: Color32, on: Color32, foreground: Color32) -> Color32 {
    (0..4)
        .map(|step| theme::mix(foreground, step as f32 * 0.25, ink))
        .find(|ink| contrast(*ink, on) >= CONTRAST)
        .unwrap_or(foreground)
}

/// How far two opaque colours stand apart, from 1 to 21, as WCAG counts it.
pub(crate) fn contrast(a: Color32, b: Color32) -> f32 {
    let light = |color: Color32| {
        let [r, g, b, _] = eframe::egui::Rgba::from(color).to_array();
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

type Inks = Vec<(Range<usize>, Color32)>;

/// The syntax colours of each line's body. Each hunk is read as the old text and as the new, so
/// a removed line never changes how those after it are read.
fn inks(ui: &Ui, lines: &[(&str, Line)], path: &str) -> Vec<Inks> {
    let mut inks = vec![vec![]; lines.len()];
    let Some(language) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return inks;
    };
    let theme = CodeTheme::from_style(ui.style());
    let mut at = 0;
    for hunk in lines.split(|(_, kind)| *kind == Line::Hunk) {
        let short = hunk.iter().all(|(line, _)| line.len() <= COLOURED_LINE);
        for (side, other) in [(Line::Removed, Line::Added), (Line::Added, Line::Removed)] {
            if !short || !hunk.iter().any(|(_, kind)| *kind == side) {
                continue;
            }
            let mut text = String::new();
            // Where each line's body starts in the text, and which line it is.
            let mut starts = vec![];
            for (index, (line, kind)) in hunk.iter().enumerate() {
                if *kind != other && *kind != Line::Meta {
                    starts.push((text.len(), at + index));
                    text.push_str(body(line));
                    text.push('\n');
                }
            }
            let coloured = highlight(ui.ctx(), ui.style(), &theme, &text, language);
            // A language that is not known comes back as one piece.
            if coloured.sections.len() < 2 {
                continue;
            }
            for &(_, line) in &starts {
                inks[line].clear();
            }
            for section in &coloured.sections {
                let range = &section.byte_range;
                let owner = starts.partition_point(|(start, _)| *start <= range.start) - 1;
                let (start, line) = starts[owner];
                let end = (range.end - start).min(body(lines[line].0).len());
                if range.start - start < end {
                    inks[line].push((range.start - start..end, section.format.color));
                }
            }
        }
        at += hunk.len() + 1;
    }
    inks
}

/// The changed words of each line's body: removed lines against the added ones after them.
pub(super) fn marks(lines: &[(&str, Line)]) -> Vec<Vec<Range<usize>>> {
    let mut marks = vec![vec![]; lines.len()];
    let mut at = 0;
    while at < lines.len() {
        let run = |from: usize, kind| {
            let run = lines[from..].iter().take_while(|(_, k)| *k == kind);
            from + run.count()
        };
        let middle = run(at, Line::Removed);
        // The note that the removed text ended without a new line may stand between.
        let next = run(middle, Line::Meta).min(middle + 1);
        let end = run(next, Line::Added);
        for (old, new) in (at..middle).zip(next..end) {
            (marks[old], marks[new]) = changed_words(body(lines[old].0), body(lines[new].0));
        }
        at = end.max(at + 1);
    }
    marks
}

/// Where words differ in a pair of replaced lines. Nothing for lines that share no word: the
/// line's own tint already says all of it changed.
fn changed_words(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old.len().max(new.len()) > MARKED_LINE {
        return Default::default();
    }
    let (left, right) = (words(old), words(new));
    fn texts<'a>(ranges: &[Range<usize>], text: &'a str) -> Vec<&'a str> {
        ranges.iter().map(|range| &text[range.clone()]).collect()
    }
    let (a, b) = (texts(&left, old), texts(&right, new));
    let same = alignment::matches(&a, &b);
    if !same
        .iter()
        .any(|&(i, _)| a[i].contains(char::is_alphanumeric))
    {
        return Default::default();
    }
    let rest = |ranges: Vec<Range<usize>>, text: &str, kept: Vec<usize>| {
        let mut out: Vec<Range<usize>> = vec![];
        for (index, range) in ranges.into_iter().enumerate() {
            if kept.binary_search(&index).is_ok() {
                continue;
            }
            match out.last_mut() {
                // Words with only blanks between them are one change.
                Some(last) if text[last.end..range.start].trim().is_empty() => last.end = range.end,
                _ => out.push(range),
            }
        }
        out
    };
    let (kept_old, kept_new) = same.into_iter().unzip();
    (rest(left, old, kept_old), rest(right, new, kept_new))
}

/// Runs of word characters, runs of blanks, and every other character by itself.
fn words(text: &str) -> Vec<Range<usize>> {
    let class = |c: char| match c {
        _ if c.is_alphanumeric() || c == '_' => 1,
        _ if c.is_whitespace() => 2,
        _ => 0,
    };
    let mut out: Vec<Range<usize>> = vec![];
    let mut last = 0;
    for (at, c) in text.char_indices() {
        let (kind, end) = (class(c), at + c.len_utf8());
        match out.last_mut() {
            Some(word) if kind != 0 && kind == last => word.end = end,
            _ => out.push(at..end),
        }
        last = kind;
    }
    out
}

#[cfg(test)]
mod tests;
