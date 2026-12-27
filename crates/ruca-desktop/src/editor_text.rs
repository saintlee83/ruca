//! Orca's editor typography: the size of the text in file editors and diffs, the height of its
//! lines and its ligatures, as the settings have them.
use crate::{
    controls, fonts,
    settings::{end_row_before_combo, named, quiet, row},
    state::Settings,
    terminal::{self, Ligatures},
    theme,
};
use eframe::egui::{
    Context, FontId, Galley, Id, Slider, Ui, emath::GuiRounding as _, text::LayoutJob,
};
use std::{ops::RangeInclusive, sync::Arc};

pub(crate) const SIZE: f32 = 13.;
const SIZES: RangeInclusive<f32> = 8.0..=32.0;
const LINE_HEIGHTS: RangeInclusive<f32> = 1.0..=2.0;

#[derive(Clone, Copy)]
struct Typography {
    size: f32,
    /// A share of the font's own.
    line_height: f32,
    ligatures: bool,
}

impl Default for Typography {
    fn default() -> Self {
        Self {
            size: SIZE,
            line_height: 1.,
            ligatures: false,
        }
    }
}

fn typography(ctx: &Context) -> Typography {
    ctx.data(|d| d.get_temp(Id::new("editor-typography")))
        .unwrap_or_default()
}

/// A file may hold any number.
fn within(value: f32, range: RangeInclusive<f32>, default: f32) -> f32 {
    if value.is_finite() {
        value.clamp(*range.start(), *range.end())
    } else {
        default
    }
}

pub(crate) fn share(ctx: &Context, settings: &Settings) {
    let own = settings.editor_font_family.trim();
    let family = if own.is_empty() {
        &settings.terminal_font_family
    } else {
        own
    };
    let named = theme::editor_family_found(ctx) || theme::terminal_family_found(ctx);
    let shared = Typography {
        size: within(settings.editor_font_size, SIZES, SIZE),
        line_height: within(settings.editor_line_height, LINE_HEIGHTS, 1.),
        ligatures: settings.editor_ligatures.enabled(family, named),
    };
    ctx.data_mut(|d| d.insert_temp(Id::new("editor-typography"), shared));
}

/// The size after a zoom key: one more, one less, or the one Ruca comes with.
pub(crate) fn step(size: f32, step: f32) -> f32 {
    if step == 0. {
        SIZE
    } else {
        within(within(size, SIZES, SIZE) + step, SIZES, SIZE)
    }
}

pub(crate) fn font(ctx: &Context) -> FontId {
    theme::editor_font(ctx, typography(ctx).size)
}

/// Like Orca, a little smaller in diffs.
pub(crate) fn diff_font(ctx: &Context) -> FontId {
    theme::editor_font(ctx, typography(ctx).size - 0.5)
}

pub(crate) fn ligatures(ctx: &Context) -> bool {
    typography(ctx).ligatures
}

/// How high a line of the text is.
#[derive(Clone, Copy)]
pub(crate) struct Line {
    pub height: f32,
    /// What the font itself takes of it.
    pub own: f32,
}

impl Line {
    pub fn of(ctx: &Context, font: &FontId) -> Self {
        let own = ctx.fonts(|fonts| fonts.row_height(font));
        let share = typography(ctx).line_height;
        let height = if share == 1. {
            own
        } else {
            (own * share).round_to_pixels(ctx.pixels_per_point())
        };
        Self { height, own }
    }

    /// For egui: nothing if it is the font's own.
    pub fn set(self) -> Option<f32> {
        (self.height != self.own).then_some(self.height)
    }

    /// How far down to paint the text for it to be in the middle: egui puts it at the top.
    pub fn lift(self, ctx: &Context) -> f32 {
        ((self.height - self.own) / 2.).round_to_pixels(ctx.pixels_per_point())
    }
}

/// Lays out lines in `font` with the settings' height.
pub(crate) fn laid(ctx: &Context, mut job: LayoutJob, font: &FontId) -> Arc<Galley> {
    let line = Line::of(ctx, font);
    let height = line.set();
    if height.is_some() {
        for section in &mut job.sections {
            section.format.line_height = section.format.line_height.or(height);
        }
    }
    let mut galley = ctx.fonts(|fonts| fonts.layout_job(job));
    if height.is_some() {
        let lift = line.lift(ctx);
        for placed in &mut Arc::make_mut(&mut galley).rows {
            let visuals = &mut Arc::make_mut(&mut placed.row).visuals;
            let glyphs = visuals.glyph_vertex_range.clone();
            for vertex in &mut visuals.mesh.vertices[glyphs] {
                vertex.pos.y += lift;
            }
            visuals.mesh_bounds = visuals.mesh.calc_bounds();
        }
    }
    galley
}

/// `font`, but no larger than `chars` digits fit in `room` with.
pub(crate) fn fitting(ctx: &Context, font: &FontId, chars: usize, room: f32) -> FontId {
    let wide = chars as f32 * ctx.fonts(|fonts| fonts.glyph_width(font, '0'));
    let size = if wide > room {
        (font.size * room / wide).max(1.)
    } else {
        font.size
    };
    FontId::new(size, font.family.clone())
}

/// The rows of Orca's Editor group about its text.
pub(crate) fn settings(ui: &mut Ui, settings: &mut Settings) {
    row(
        ui,
        "Editor font size",
        "Used by file editors, and half a point less by diffs. Command or Ctrl with plus, minus or zero changes it while an editor has the keyboard.",
        |ui| {
            let slider = Slider::new(&mut settings.editor_font_size, SIZES).step_by(1.);
            named(ui.add(slider), "Editor font size");
        },
    );
    let terminal = terminal::primary_family(&settings.terminal_font_family).to_owned();
    row(
        ui,
        "Editor font family",
        "Font used by file editors and diff views. Leave empty to follow the terminal font.",
        |ui| {
            let family = &mut settings.editor_font_family;
            fonts::field(
                ui,
                "Editor font family",
                "Same as terminal font",
                220.,
                family,
            );
        },
    );
    let own = !settings.editor_font_family.trim().is_empty();
    let (family, unset) = if own {
        (settings.editor_font_family.clone(), "Regular")
    } else {
        (terminal, "Same as terminal")
    };
    row(
        ui,
        "Editor font weight",
        "Only the weights that the font comes in can be chosen.",
        |ui| {
            end_row_before_combo(ui);
            let weight = &mut settings.editor_font_weight;
            fonts::weight(ui, "Editor font weight", &family, unset, weight);
        },
    );
    let outcomes = fonts::outcomes(ui.ctx());
    let instead = if own && theme::terminal_family_found(ui.ctx()) {
        "The terminal font"
    } else {
        "The built-in font"
    };
    let note = fonts::note(
        &family,
        &settings.editor_font_weight,
        outcomes.editor,
        instead,
    );
    if let Some(note) = note.filter(|_| !outcomes.loading) {
        ui.colored_label(ui.visuals().warn_fg_color, note);
    }
    row(
        ui,
        "Editor line height",
        "The height of a line in file editors and diffs, as a share of the font's own.",
        |ui| {
            let slider = Slider::new(&mut settings.editor_line_height, LINE_HEIGHTS).step_by(0.05);
            named(ui.add(slider), "Editor line height");
        },
    );
    let modes = [
        (Ligatures::Off, "Off"),
        (Ligatures::Auto, "Auto"),
        (Ligatures::On, "On"),
    ];
    let mode = row(
        ui,
        "Editor font ligatures",
        "Draw operators such as => and !== as one sign in file editors. Diffs keep the single signs. Auto does so for known coding fonts.",
        |ui| controls::segmented(ui, settings.editor_ligatures, &modes),
    );
    settings.editor_ligatures = mode.unwrap_or(settings.editor_ligatures);
    let wanted = settings.editor_ligatures != Ligatures::Off && !outcomes.loading;
    if wanted && !terminal::has_ligatures(ui.ctx(), &font(ui.ctx())) {
        quiet(ui, "The font in use has no such signs.");
    }
}
