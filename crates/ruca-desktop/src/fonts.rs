//! The fonts installed on this computer, known by the names inside their files, and those
//! that the settings choose for terminals and editors.
mod field;

use crate::{Desktop, app_fonts, job::Job, terminal, theme};
use ab_glyph::{Font as _, FontRef};
use eframe::egui::{Context, FontData, FontDefinitions, Id};
pub(crate) use field::{field, note, weight};
use rustybuzz::ttf_parser::{self, name_id};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};
use unicode_normalization::UnicodeNormalization;

/// More than any collection of fonts has, so that a strange folder ends, too.
const MAX_FILES: usize = 20_000;
const MAX_DEPTH: u8 = 4;
const MAX_FACES: u32 = 512;
const MAX_TABLES: u16 = 256;
const MAX_NAMES: u32 = 256 * 1024;
/// egui keeps a font in memory as long as it is in use.
const MAX_FONT: u64 = 128 * 1024 * 1024;
/// How long the first frame waits for fonts by name, so as not to change a moment later.
const FIRST_FRAME: Duration = Duration::from_millis(400);

pub(crate) const WEIGHTS: [(u16, &str); 9] = [
    (100, "Thin"),
    (200, "ExtraLight"),
    (300, "Light"),
    (400, "Regular"),
    (500, "Medium"),
    (600, "SemiBold"),
    (700, "Bold"),
    (800, "ExtraBold"),
    (900, "Black"),
];

/// What names have in common however they are written: `JetBrains Mono` and `JetBrainsMono`.
/// A Hangul syllable begins with the letters that are typed first.
pub(crate) fn fold(name: &str) -> String {
    name.nfkd()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn weight_of(name: &str) -> u16 {
    let name = fold(name);
    let known = WEIGHTS.iter().find(|(_, known)| fold(known) == name);
    known.map_or(400, |(weight, _)| *weight)
}

pub(crate) fn weight_name(weight: u16) -> &'static str {
    let near = WEIGHTS.iter().min_by_key(|(w, _)| w.abs_diff(weight));
    near.map_or("Regular", |(_, name)| name)
}

#[derive(Debug)]
struct Face {
    path: PathBuf,
    /// Its place in a collection.
    index: u32,
    weight: u16,
    /// Italic, or how far it is from the normal width: a text is set in neither if it can be helped.
    odd: (bool, u16),
    /// What only this face is called, folded: its full and PostScript names, and its file's.
    names: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Family {
    pub name: String,
    /// The Korean name of a Hangul font.
    pub hangul: Option<String>,
    /// Every name it has, folded.
    names: Vec<String>,
    faces: Vec<Face>,
}

fn closest<'a>(faces: impl Iterator<Item = &'a Face>, weight: u16) -> Option<&'a Face> {
    faces.min_by_key(|face| (face.odd, face.weight.abs_diff(weight)))
}

impl Family {
    /// The weights that it comes in, as the settings name them.
    pub fn weights(&self) -> Vec<&'static str> {
        let odd = self.faces.iter().map(|face| face.odd).min();
        let faces = self.faces.iter().filter(|face| Some(face.odd) == odd);
        let mut weights: Vec<_> = faces.map(|face| face.weight).collect();
        weights.sort_unstable();
        let mut names: Vec<_> = weights.into_iter().map(weight_name).collect();
        names.dedup();
        names
    }

    /// Whether to suggest it for a folded text, and how far down.
    fn rank(&self, wanted: &str) -> Option<bool> {
        let found = self.names.iter().filter(|name| name.contains(wanted));
        found.map(|name| !name.starts_with(wanted)).min()
    }
}

/// The families in the order of their names, those that the system hides at the end.
#[derive(Debug, Default)]
pub(crate) struct Installed(Vec<Family>);

impl Installed {
    /// Reads the names in `files`, of which the first ones win.
    fn read(files: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut families: Vec<Family> = vec![];
        let mut known = HashMap::new();
        for path in files {
            for (name, hangul, names, mut face) in faces(&path).unwrap_or_default() {
                if let Some(stem) = path.file_stem() {
                    face.names.push(fold(&stem.to_string_lossy()));
                }
                let at = *known
                    .entry((name.starts_with('.'), fold(&name)))
                    .or_insert_with(|| {
                        families.push(Family {
                            name,
                            hangul: None,
                            names: vec![],
                            faces: vec![],
                        });
                        families.len() - 1
                    });
                let family = &mut families[at];
                family.hangul = family.hangul.take().or(hangul);
                family.names.extend(names);
                family.names.sort_unstable();
                family.names.dedup();
                family.faces.push(face);
            }
        }
        families.sort_by_cached_key(|family| {
            let name = &family.name;
            (name.starts_with('.'), name.to_lowercase(), name.clone())
        });
        Self(families)
    }

    /// A family by any of its names.
    pub fn family(&self, name: &str) -> Option<&Family> {
        let name = fold(name);
        let families = || self.0.iter();
        let own = families().find(|family| fold(&family.name) == name);
        own.or_else(|| families().find(|family| family.names.contains(&name)))
    }

    /// The face closest to `weight` in a family, or among those with a name of their own: up to
    /// four can share one.
    fn face(&self, name: &str, weight: u16) -> Option<&Face> {
        if let Some(family) = self.family(name) {
            return closest(family.faces.iter(), weight);
        }
        let name = fold(name);
        let own = |name: String| {
            let faces = self.0.iter().flat_map(|family| &family.faces);
            closest(faces.filter(|face| face.names.contains(&name)), weight)
        };
        // Older settings have the beginning of a file's name, before the weight.
        let of_file = |weight| own(name.clone() + &fold(weight_name(weight)));
        let whole = own(name.clone());
        whole.or_else(|| of_file(weight)).or_else(|| of_file(400))
    }

    /// The families for a typed text, those that begin with it first, and all without one.
    /// macOS hides the fonts of its own interface by a dot.
    pub fn suggest(&self, typed: &str) -> Vec<&Family> {
        let typed = fold(typed);
        let families = self.0.iter().filter(|family| !family.name.starts_with('.'));
        let ranked = families.filter_map(|family| Some((family.rank(&typed)?, family)));
        let mut found: Vec<_> = ranked.collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.into_iter().map(|(_, family)| family).collect()
    }
}

/// A face's family, its Korean name, all names of the family, folded, and the face.
type Named = (String, Option<String>, Vec<String>, Face);

/// The faces of a font file. Only their names and weights are read, however large it is.
fn faces(path: &Path) -> Option<Vec<Named>> {
    // A pipe would hold the reader.
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let head = part(&mut file, 0, 12)?;
    let starts = if head.starts_with(b"ttcf") {
        let count = long(&head, 8)?.min(MAX_FACES);
        let starts = part(&mut file, 12, count * 4)?;
        (0..count as usize)
            .filter_map(|at| long(&starts, at * 4))
            .collect()
    } else {
        vec![0]
    };
    let faces = starts.iter().enumerate();
    Some(
        faces
            .filter_map(|(index, start)| face(&mut file, path, index as u32, *start))
            .collect(),
    )
}

fn part(file: &mut File, at: u32, length: u32) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at.into())).ok()?;
    let mut bytes = vec![0; length as usize];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn short(bytes: &[u8], at: usize) -> Option<u16> {
    let bytes = bytes.get(at..at + 2)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

fn long(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

fn face(file: &mut File, path: &Path, index: u32, start: u32) -> Option<Named> {
    let head = part(file, start, 12)?;
    if ![&[0, 1, 0, 0], b"OTTO", b"true"].contains(&head.first_chunk::<4>()?) {
        return None;
    }
    let count = short(&head, 4)?.min(MAX_TABLES);
    let tables = part(file, start.checked_add(12)?, u32::from(count) * 16)?;
    let table = |tag: &[u8]| {
        let entry = tables.chunks(16).find(|entry| entry.starts_with(tag))?;
        Some((long(entry, 8)?, long(entry, 12)?))
    };
    let (at, length) = table(b"name").filter(|(_, length)| *length <= MAX_NAMES)?;
    let names = part(file, at, length)?;
    let names = ttf_parser::name::Table::parse(&names)?.names;
    let named = |id: u16| {
        let names = names.into_iter().filter(move |name| name.name_id == id);
        names.filter_map(|name| {
            let text = name.to_string().or_else(|| {
                // Older fonts of macOS have only names in its former encoding, whose letters
                // and digits are those of ASCII.
                // shortcut: a Hangul name in it alone is not read, decode Mac Korean for one.
                let old = name.platform_id == ttf_parser::PlatformId::Macintosh;
                let plain = old && name.encoding_id == 0 && name.name.is_ascii();
                plain.then(|| String::from_utf8_lossy(name.name).into_owned())
            })?;
            let text = text.trim_matches(|c: char| c.is_whitespace() || c.is_control());
            let english = matches!(name.language_id, 0x409 | 0);
            (!fold(text).is_empty()).then(|| (english, name.language_id, text.to_owned()))
        })
    };
    // The first is for programs that know no more than four faces of a family.
    let mut family: Vec<_> = named(name_id::TYPOGRAPHIC_FAMILY).collect();
    if family.is_empty() {
        family = named(name_id::FAMILY).collect();
    }
    let hangul = |text: &str| text.chars().any(|c| matches!(c, '가'..='힣'));
    let korean = family.iter().filter(|(_, _, text)| hangul(text));
    let korean = korean.max_by_key(|(_, language, _)| *language == 0x412);
    let first = family.iter().find(|(english, ..)| *english);
    let name = first.or(family.first())?.2.clone();
    let korean = korean.map(|(_, _, text)| text.clone());
    let korean = korean.filter(|text| *text != name);
    let own = [
        name_id::FAMILY,
        name_id::FULL_NAME,
        name_id::POST_SCRIPT_NAME,
    ];
    let own = own.into_iter().flat_map(named);
    // Some fonts have no table that tells the weight.
    let styles = [name_id::SUBFAMILY, name_id::TYPOGRAPHIC_SUBFAMILY];
    let style: String = styles.into_iter().flat_map(named).map(|n| n.2).collect();
    let style = style.to_lowercase();
    let mut weight = if style.contains("bold") { 700 } else { 400 };
    let mut odd = (style.contains("italic") || style.contains("oblique"), 0);
    let metrics = table(b"OS/2").filter(|(_, length)| *length >= 64);
    if let Some(metrics) = metrics.and_then(|(at, _)| part(file, at, 64)) {
        weight = match short(&metrics, 4)? {
            0 => 400,
            old @ 1..=9 => old * 100,
            weight => weight.min(1000),
        };
        // Bit 0 is for italic, bit 9 for oblique.
        odd = (
            short(&metrics, 62)? & 0x201 != 0,
            short(&metrics, 6)?.abs_diff(5),
        );
    }
    let face = Face {
        path: path.to_owned(),
        index,
        weight,
        odd,
        names: own.map(|(_, _, text)| fold(&text)).collect(),
    };
    let names = family.iter().map(|(_, _, text)| fold(text)).collect();
    Some((name, korean, names, face))
}

/// The font files below `folder`. A link to a folder is not followed: it can lead anywhere.
fn files(folder: &Path, depth: u8, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().take(MAX_FILES).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if depth > 0 {
                files(&path, depth - 1, found);
            }
        } else if found.len() < MAX_FILES && is_font(&path) {
            found.push(path);
        }
    }
}

fn is_font(path: &Path) -> bool {
    let kinds = ["ttf", "otf", "ttc", "otc"];
    let kind = path.extension().and_then(|kind| kind.to_str());
    kind.is_some_and(|kind| kinds.iter().any(|known| kind.eq_ignore_ascii_case(known)))
}

/// Where the system and the user keep fonts, the user's own first.
fn folders() -> Vec<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let home = std::env::home_dir();
    let own = |folder: &str| home.as_ref().map(|home| home.join(folder));
    let mut folders = vec![];
    if cfg!(target_os = "macos") {
        folders.extend(own("Library/Fonts"));
        folders.extend(["/Library/Fonts", "/System/Library/Fonts"].map(PathBuf::from));
        // The fonts that macOS loads by itself, such as Nanum Gothic.
        let loaded = std::fs::read_dir("/System/Library/AssetsV2");
        let loaded = loaded.into_iter().flatten().flatten();
        folders.extend(loaded.map(|entry| entry.path()).filter(|path| {
            let name = path.file_name().unwrap_or_default().as_encoded_bytes();
            name.starts_with(b"com_apple_MobileAsset_Font")
        }));
    } else if cfg!(windows) {
        let user = variable("LOCALAPPDATA");
        folders.extend(user.map(|data| data.join(r"Microsoft\Windows\Fonts")));
        let system = variable("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        folders.push(system.join("Fonts"));
    } else {
        let data = variable("XDG_DATA_HOME").or_else(|| own(".local/share"));
        folders.extend(data.map(|data| data.join("fonts")));
        folders.extend(own(".fonts"));
        folders.extend(["/usr/local/share/fonts", "/usr/share/fonts"].map(PathBuf::from));
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The files that fontconfig names: on Linux it knows best where fonts are.
#[cfg(target_os = "linux")]
fn listed() -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut list = std::process::Command::new("fc-list");
    list.args(["--format", "%{file}\\n"])
        .stdin(std::process::Stdio::null());
    let said = ruca_workspace::output_within(&mut list, Duration::from_secs(5));
    let said = said.ok().filter(|said| said.status.success());
    let said = said.map(|said| said.stdout).unwrap_or_default();
    let lines = said.split(|byte| *byte == b'\n');
    let paths = lines.map(|line| Path::new(std::ffi::OsStr::from_bytes(line)));
    let mut paths: Vec<_> = paths
        .filter(|path| path.is_absolute() && is_font(path))
        .map(Path::to_owned)
        .collect();
    // It names a collection once for each face.
    paths.sort_unstable();
    paths.dedup();
    paths.truncate(MAX_FILES);
    paths
}

fn scan() -> Installed {
    #[cfg(target_os = "linux")]
    let mut found = listed();
    #[cfg(not(target_os = "linux"))]
    let mut found = vec![];
    if found.is_empty() {
        for folder in folders() {
            files(&folder, MAX_DEPTH, &mut found);
        }
    }
    Installed::read(found)
}

fn installed_id() -> Id {
    Id::new("installed-fonts")
}

/// The installed fonts, read once in a session. This takes a while: not for the window's thread.
fn installed(ctx: &Context) -> Arc<Installed> {
    static ALL: OnceLock<Arc<Installed>> = OnceLock::new();
    if let Some(known) = ctx.data(|d| d.get_temp(installed_id())) {
        return known;
    }
    // A test brings its own: the fonts of the computer it runs on are not its business.
    let read = || {
        Arc::new(if cfg!(test) {
            Installed::default()
        } else {
            scan()
        })
    };
    let all = ALL.get_or_init(read).clone();
    ctx.data_mut(|d| d.insert_temp(installed_id(), all.clone()));
    all
}

/// The installed fonts once they are read, which begins with the first call.
pub(crate) fn known(ctx: &Context) -> Option<Arc<Installed>> {
    let known = ctx.data(|d| d.get_temp(installed_id()));
    let asked = installed_id().with("asked");
    if known.is_none()
        && !ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default(asked), true))
    {
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            installed(&ctx);
            ctx.request_repaint();
        });
    }
    known
}

/// What became of a font that the settings name.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Outcome {
    /// None is named.
    #[default]
    Unnamed,
    /// It is in use, in this weight.
    Used(u16),
    Missing,
    Unusable,
}

/// A font by its name in the closest weight there is, checked: egui panics on a broken one.
pub(crate) fn load(ctx: &Context, name: &str, weight: &str) -> Result<(FontData, u16), Outcome> {
    let installed = installed(ctx);
    let Some(face) = installed.face(name, weight_of(weight)) else {
        // Ruca brings this one along, as Ghostty does.
        let own = (fold(name) == "jetbrainsmono").then(|| FontData::from_static(terminal::MONO));
        return own.map(|own| (own, 400)).ok_or(Outcome::Missing);
    };
    let data = read(face).filter(usable).ok_or(Outcome::Unusable)?;
    // Who names a single face wants that one.
    let named = installed.family(name).is_none();
    Ok((
        data,
        if named {
            weight_of(weight)
        } else {
            face.weight
        },
    ))
}

fn read(face: &Face) -> Option<FontData> {
    let about = face.path.metadata().ok()?;
    if !about.is_file() || about.len() > MAX_FONT {
        return None;
    }
    let mut data = FontData::from_owned(std::fs::read(&face.path).ok()?);
    data.index = face.index;
    Some(data)
}

/// Whether egui opens a font without a panic.
pub(crate) fn opens(data: &FontData) -> bool {
    let font = FontRef::try_from_slice_and_index(&data.font, data.index);
    font.is_ok_and(|font| font.units_per_em().is_some() && font.height_unscaled() > 0.)
}

/// Whether egui can draw with a font: its measures are within reason, it has letters, and no
/// character is so large that it would not fit in egui's texture.
fn usable(data: &FontData) -> bool {
    let Ok(font) = FontRef::try_from_slice_and_index(&data.font, data.index) else {
        return false;
    };
    let Some(em) = font.units_per_em() else {
        return false;
    };
    let Ok(face) = ttf_parser::Face::parse(&data.font, data.index) else {
        return false;
    };
    let within = |size: f32| size > em * 0.05 && size < em * 10.;
    // What egui makes a row high.
    let row = font.height_unscaled() + font.line_gap_unscaled();
    let letter = face.glyph_index('M');
    let drawn = letter.is_some_and(|letter| face.glyph_bounding_box(letter).is_some());
    let wide = font.h_advance_unscaled(font.glyph_id('M'));
    if !drawn || !within(font.height_unscaled()) || !within(row) || !within(wide) {
        return false;
    }
    // At the largest text size on the largest scale, 40 em is about as wide as the texture. egui
    // starts again at a third of its height once it is full, without room for a higher one.
    let most = i32::from(face.units_per_em()) * 40;
    (0..face.number_of_glyphs()).all(|glyph| {
        let bounds = face.glyph_bounding_box(ttf_parser::GlyphId(glyph));
        bounds.is_none_or(|bounds| {
            i32::from(bounds.x_max) - i32::from(bounds.x_min) <= most
                && i32::from(bounds.y_max) - i32::from(bounds.y_min) <= most / 3
        })
    })
}

/// The fonts that the settings ask for: family and weight for terminals and for editors.
#[derive(Clone, Debug, Default, PartialEq)]
struct Wanted {
    terminal: (String, String),
    editor: (String, String),
}

impl Wanted {
    fn new(settings: &crate::state::Settings) -> Self {
        let terminal = terminal::primary_family(&settings.terminal_font_family).to_owned();
        let editor = terminal::primary_family(&settings.editor_font_family).to_owned();
        let weight = &settings.editor_font_weight;
        // Without a font of its own the editor has the terminal's, in a weight of its own if
        // one is chosen.
        let own = weight_of(weight) != weight_of(&settings.terminal_font_weight);
        let editor = if editor.is_empty() && !weight.is_empty() && own {
            terminal.clone()
        } else {
            editor
        };
        Self {
            terminal: (terminal, settings.terminal_font_weight.clone()),
            editor: (editor, weight.clone()),
        }
    }

    fn unnamed(&self) -> bool {
        self.terminal.0.is_empty() && self.editor.0.is_empty()
    }
}

/// What came of the settings' fonts.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Outcomes {
    pub terminal: Outcome,
    pub editor: Outcome,
    /// Another choice is being looked up.
    pub loading: bool,
}

pub(crate) fn outcomes(ctx: &Context) -> Outcomes {
    ctx.data(|d| d.get_temp(Id::new("font-outcomes")))
        .unwrap_or_default()
}

fn keep(ctx: &Context, outcomes: Outcomes) {
    ctx.data_mut(|d| d.insert_temp(Id::new("font-outcomes"), outcomes));
}

type Prepared = (FontDefinitions, Outcomes);

fn prepare(ctx: &Context, wanted: &Wanted) -> Prepared {
    let load = |(name, weight): &(String, String)| {
        if name.is_empty() {
            return (None, Outcome::Unnamed);
        }
        match load(ctx, name, weight) {
            Ok((data, weight)) => (Some(data), Outcome::Used(weight)),
            Err(outcome) => (None, outcome),
        }
    };
    let (terminal, one) = load(&wanted.terminal);
    let (editor, two) = load(&wanted.editor);
    let outcomes = Outcomes {
        terminal: one,
        editor: two,
        loading: false,
    };
    (app_fonts(terminal, editor), outcomes)
}

/// The settings' fonts as they were last asked for.
#[derive(Default)]
pub(crate) struct Workspace {
    asked: Option<Wanted>,
    loading: Option<Job<Prepared>>,
}

impl Desktop {
    /// Looks the fonts up when a setting changed, away from the window, which keeps those it
    /// has until then.
    pub(crate) fn apply_workspace_fonts(&mut self, ctx: &Context) {
        theme::set_terminal_font_size(ctx, self.settings.terminal_font_size);
        let wanted = Wanted::new(&self.settings);
        let fonts = &mut self.workspace_fonts;
        let first = fonts.asked.is_none();
        if fonts.asked.as_ref() != Some(&wanted) {
            fonts.asked = Some(wanted.clone());
            fonts.loading = None;
            if first && wanted.unnamed() {
                install(ctx, prepare(ctx, &wanted));
                return;
            }
            let mut outcomes = outcomes(ctx);
            outcomes.loading = true;
            keep(ctx, outcomes);
            let worker = ctx.clone();
            fonts.loading = Some(Job::start(ctx, move || Ok(prepare(&worker, &wanted))));
        }
        let Some(job) = &fonts.loading else {
            return;
        };
        let done = if first {
            job.settle(FIRST_FRAME)
        } else {
            job.poll()
        };
        match done {
            Some(done) => {
                fonts.loading = None;
                // A worker that failed leaves the built-in fonts.
                install(
                    ctx,
                    done.unwrap_or_else(|_| {
                        let unusable = Outcomes {
                            terminal: Outcome::Unusable,
                            editor: Outcome::Unusable,
                            loading: false,
                        };
                        (app_fonts(None, None), unusable)
                    }),
                );
            }
            None if first => {
                let (fonts, mut outcomes) = prepare(ctx, &Wanted::default());
                outcomes.loading = true;
                install(ctx, (fonts, outcomes));
            }
            None => {}
        }
    }
}

fn install(ctx: &Context, (fonts, outcomes): Prepared) {
    let used = |outcome| matches!(outcome, Outcome::Used(_));
    theme::set_terminal_family(ctx, used(outcomes.terminal));
    theme::set_editor_family(ctx, used(outcomes.editor));
    keep(ctx, outcomes);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
pub(crate) mod tests;
