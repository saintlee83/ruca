//! Orca's line icons: Lucide's SVGs, rasterized at the size asked for and tinted.

use crate::agent_marks::{BRANDS, SVGS};
use crate::lucide::ICONS;
use eframe::egui::load::{SizeHint, TexturePoll};
use eframe::egui::{Color32, Painter, Rect, TextureOptions, pos2};

/// A Lucide icon by the component name Orca imports it under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon(&'static str);

impl Icon {
    /// The icon by its Lucide component name, as tables of names give it.
    pub(crate) const fn named(name: &'static str) -> Self {
        Self(name)
    }
}

macro_rules! icons {
    ($($name:ident = $lucide:literal),* $(,)?) => {
        #[allow(non_upper_case_globals, dead_code)]
        impl Icon {
            $(pub const $name: Icon = Icon($lucide);)*
        }
        #[cfg(test)]
        const ALL: &[Icon] = &[$(Icon::$name),*];
    };
}

icons! {
    PanelLeft = "PanelLeft",
    PanelRight = "PanelRight",
    SplitRight = "Columns2",
    SplitDown = "Rows2",
    Plus = "Plus",
    Minus = "Minus",
    Undo = "Undo2",
    Reply = "Reply",
    Quote = "Quote",
    Close = "X",
    ChevronRight = "ChevronRight",
    ChevronLeft = "ChevronLeft",
    ChevronDown = "ChevronDown",
    ChevronUp = "ChevronUp",
    ChevronsUpDown = "ChevronsUpDown",
    ChevronsDownUp = "ChevronsDownUp",
    ArrowUp = "ArrowUp",
    ArrowDown = "ArrowDown",
    Folder = "Folder",
    FolderPlus = "FolderPlus",
    File = "File",
    FilePlus = "FilePlus",
    FileText = "FileText",
    Files = "Files",
    GitBranch = "GitBranch",
    GitCommit = "GitCommitHorizontal",
    GitPullRequest = "GitPullRequest",
    Terminal = "SquareTerminal",
    Chat = "MessageSquare",
    Globe = "Globe",
    Search = "Search",
    Diff = "Diff",
    Refresh = "RefreshCw",
    Settings = "Settings",
    Server = "Server",
    Pin = "Pin",
    Sort = "ArrowUpDown",
    List = "List",
    ListTree = "ListTree",
    Kanban = "Kanban",
    Crosshair = "Crosshair",
    Help = "CircleHelp",
    Sliders = "SlidersHorizontal",
    EyeOff = "EyeOff",
    Automations = "CalendarClock",
    Bell = "Bell",
    Github = "Github",
    Gitlab = "Gitlab",
    Phone = "Smartphone",
    Book = "BookOpen",
    Download = "Download",
    OctagonX = "OctagonX",
    Check = "Check",
    CircleCheck = "CircleCheck",
    Square = "Square",
    ListChecks = "ListChecks",
    Plug = "Plug",
    ArrowLeft = "ArrowLeft",
    Bot = "Bot",
    Play = "Play",
    Copy = "Copy",
    Pencil = "Pencil",
    GripVertical = "GripVertical",
    Palette = "Palette",
    TextCursorInput = "TextCursorInput",
    Keyboard = "Keyboard",
    BarChart = "BarChart3",
    Wrench = "Wrench",
    History = "History",
    CircleDot = "CircleDot",
    ArrowRight = "ArrowRight",
    Shield = "Shield",
    FolderTree = "FolderTree",
    Coffee = "Coffee",
    Layers = "Layers",
    BellOff = "BellOff",
    Trash2 = "Trash2",
    FolderOpen = "FolderOpen",
    ExternalLink = "ExternalLink",
    Smile = "Smile",
    Minimize2 = "Minimize2",
    AlertTriangle = "TriangleAlert",
    ChevronsUp = "ChevronsUp",
    Ellipsis = "Ellipsis",
    Skills = "Sparkles",
    CaseSensitive = "CaseSensitive",
    WholeWord = "WholeWord",
    Regex = "Regex",
    ListFilter = "ListFilter",
    House = "House",
    Chats = "MessagesSquare",
    CircleAlert = "CircleAlert",
    Info = "Info",
    Hash = "Hash",
    RotateCcw = "RotateCcw",
}

/// Paints `icon` to fill `rect`, which should be square.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    if let Some(svg) = svg(icon) {
        image(painter, rect, uri(icon), svg.into_bytes(), color);
    }
}

/// The icon as a widget's picture, `side` points square and tinted `color`.
pub fn widget(icon: Icon, side: f32, color: Color32) -> eframe::egui::Image<'static> {
    eframe::egui::Image::from_bytes(uri(icon), svg(icon).unwrap_or_default().into_bytes())
        .tint(color)
        .fit_to_exact_size(eframe::egui::vec2(side, side))
}

fn uri(icon: Icon) -> String {
    format!("bytes://lucide/{}.svg", icon.0)
}

/// The icon's SVG with white strokes, so that the tint gives the color.
fn svg(icon: Icon) -> Option<String> {
    let at = ICONS.binary_search_by(|(name, _)| name.cmp(&icon.0)).ok()?;
    Some(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{}</svg>"#,
        ICONS[at].1
    ))
}

/// The agents drawn from a bundled 64-pixel picture, as Orca bundles them.
static AGENT_PICTURES: &[(&str, &[u8])] = &[
    ("amp", include_bytes!("../assets/agents/amp.png")),
    ("ante", include_bytes!("../assets/agents/ante.png")),
    (
        "antigravity",
        include_bytes!("../assets/agents/antigravity.png"),
    ),
    ("aug", include_bytes!("../assets/agents/aug.png")),
    ("autohand", include_bytes!("../assets/agents/autohand.png")),
    ("cline", include_bytes!("../assets/agents/cline.png")),
    (
        "codebuddy",
        include_bytes!("../assets/agents/codebuddy.png"),
    ),
    ("codebuff", include_bytes!("../assets/agents/codebuff.png")),
    (
        "command-code",
        include_bytes!("../assets/agents/command-code.png"),
    ),
    ("continue", include_bytes!("../assets/agents/continue.png")),
    ("copilot", include_bytes!("../assets/agents/copilot.png")),
    ("crush", include_bytes!("../assets/agents/crush.png")),
    ("cursor", include_bytes!("../assets/agents/cursor.png")),
    ("devin", include_bytes!("../assets/agents/devin.png")),
    ("droid", include_bytes!("../assets/agents/droid.png")),
    ("dsh", include_bytes!("../assets/agents/dsh.png")),
    ("freebuff", include_bytes!("../assets/agents/freebuff.png")),
    ("gemini", include_bytes!("../assets/agents/gemini.png")),
    ("goose", include_bytes!("../assets/agents/goose.png")),
    ("grok", include_bytes!("../assets/agents/grok.png")),
    ("hermes", include_bytes!("../assets/agents/hermes.png")),
    ("jcode", include_bytes!("../assets/agents/jcode.png")),
    ("kilo", include_bytes!("../assets/agents/kilo.png")),
    ("kimi", include_bytes!("../assets/agents/kimi.png")),
    ("kiro", include_bytes!("../assets/agents/kiro.png")),
    (
        "mimo-code",
        include_bytes!("../assets/agents/mimo-code.png"),
    ),
    (
        "minimax-code",
        include_bytes!("../assets/agents/minimax-code.png"),
    ),
    (
        "mistral-vibe",
        include_bytes!("../assets/agents/mistral-vibe.png"),
    ),
    ("muse", include_bytes!("../assets/agents/muse.png")),
    (
        "openclaude",
        include_bytes!("../assets/agents/openclaude.png"),
    ),
    ("openclaw", include_bytes!("../assets/agents/openclaw.png")),
    ("opencode", include_bytes!("../assets/agents/opencode.png")),
    (
        "prime-agent",
        include_bytes!("../assets/agents/prime-agent.png"),
    ),
    ("qoder", include_bytes!("../assets/agents/qoder.png")),
    ("qoder-cn", include_bytes!("../assets/agents/qoder-cn.png")),
    (
        "qwen-code",
        include_bytes!("../assets/agents/qwen-code.png"),
    ),
    ("reasonix", include_bytes!("../assets/agents/reasonix.png")),
    ("rovo", include_bytes!("../assets/agents/rovo.png")),
    ("trae", include_bytes!("../assets/agents/trae.png")),
    ("zcode", include_bytes!("../assets/agents/zcode.png")),
];

/// Orca's E′ amber, for a tab with something waiting to be seen.
pub const AMBER: Color32 = Color32::from_rgb(0xf5, 0x9e, 0x0b);

/// Orca's working glyph: an open ring that turns.
pub fn spinner(painter: &Painter, center: eframe::egui::Pos2, color: Color32, time: f64) {
    let start = (time * std::f64::consts::TAU) as f32;
    let points = (0..=18)
        .map(|i| {
            let angle = start + i as f32 / 18.0 * 1.5 * std::f32::consts::PI;
            center + 3.0 * eframe::egui::vec2(angle.cos(), angle.sin())
        })
        .collect();
    painter.add(eframe::egui::Shape::line(
        points,
        eframe::egui::Stroke::new(2.0_f32, color),
    ));
}

/// Paints the mark of the agent with Orca's id `agent`, such as `claude`, to fill `rect`.
/// An agent without one gets its initial on a tile in `color`.
pub fn paint_agent(painter: &Painter, rect: Rect, agent: &str, color: Color32) {
    let agent = if agent == "dsb" { "dsh" } else { agent };
    if let Ok(at) = SVGS.binary_search_by(|(id, _)| id.cmp(&agent)) {
        // Claude's and Droid's marks keep their brand colors; the rest follow the text.
        let tint = if matches!(agent, "claude" | "droid") {
            Color32::WHITE
        } else {
            color
        };
        let uri = format!("bytes://agent/{agent}.svg");
        image(painter, rect, uri, SVGS[at].1.as_bytes(), tint);
    } else if let Ok(at) = AGENT_PICTURES.binary_search_by(|(id, _)| id.cmp(&agent)) {
        let uri = format!("bytes://agent/{agent}.png");
        image(painter, rect, uri, AGENT_PICTURES[at].1, Color32::WHITE);
    } else {
        painter.rect_filled(rect, 3, color.gamma_multiply(0.2));
        let initial = agent
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        painter.text(
            rect.center(),
            eframe::egui::Align2::CENTER_CENTER,
            initial,
            crate::theme::sans(rect.height() * 0.65),
            color,
        );
    }
}

/// An agent's mark as a widget's picture, as [`paint_agent`] draws it; none for an agent
/// without one, which a caller gives another icon.
pub fn agent_widget(
    agent: &str,
    side: f32,
    color: Color32,
) -> Option<eframe::egui::Image<'static>> {
    let agent = if agent == "dsb" { "dsh" } else { agent };
    let size = eframe::egui::vec2(side, side);
    if let Ok(at) = SVGS.binary_search_by(|(id, _)| id.cmp(&agent)) {
        let tint = if matches!(agent, "claude" | "droid") {
            Color32::WHITE
        } else {
            color
        };
        let uri = format!("bytes://agent/{agent}.svg");
        let image = eframe::egui::Image::from_bytes(uri, SVGS[at].1.as_bytes());
        return Some(image.tint(tint).fit_to_exact_size(size));
    }
    let at = AGENT_PICTURES
        .binary_search_by(|(id, _)| id.cmp(&agent))
        .ok()?;
    let uri = format!("bytes://agent/{agent}.png");
    Some(eframe::egui::Image::from_bytes(uri, AGENT_PICTURES[at].1).fit_to_exact_size(size))
}

/// Paints Orca's filled mark of a service, such as `github` or `linear`, tinted `color`.
pub fn paint_brand(painter: &Painter, rect: Rect, brand: &str, color: Color32) {
    if let Ok(at) = BRANDS.binary_search_by(|(name, _)| name.cmp(&brand)) {
        let uri = format!("bytes://brand/{brand}.svg");
        image(painter, rect, uri, BRANDS[at].1.as_bytes(), color);
    }
}

/// Paints the picture registered under `uri`, rasterized for `rect`'s size in pixels.
fn image(
    painter: &Painter,
    rect: Rect,
    uri: String,
    bytes: impl Into<eframe::egui::load::Bytes>,
    tint: Color32,
) {
    let ctx = painter.ctx();
    // Kept once per address: later calls change nothing.
    ctx.include_bytes(uri.clone(), bytes);
    let side = (rect.width() * ctx.pixels_per_point()).round().max(1.0) as u32;
    let size = SizeHint::Size {
        width: side,
        height: side,
        maintain_aspect_ratio: true,
    };
    if let Ok(TexturePoll::Ready { texture }) =
        ctx.try_load_texture(&uri, TextureOptions::LINEAR, size)
    {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(texture.id, rect, whole, tint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_icon_is_in_the_table_and_the_tables_are_sorted() {
        assert!(ICONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(SVGS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(BRANDS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(AGENT_PICTURES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for icon in ALL {
            assert!(
                ICONS
                    .binary_search_by(|(name, _)| name.cmp(&icon.0))
                    .is_ok(),
                "{icon:?}"
            );
        }
    }
}
