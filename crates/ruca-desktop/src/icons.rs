//! Orca's line icons: Lucide's SVGs, rasterized at the size asked for and tinted.

use crate::lucide::ICONS;
use eframe::egui::load::{SizeHint, TexturePoll};
use eframe::egui::{Color32, Painter, Rect, TextureOptions, pos2};

/// A Lucide icon by the component name Orca imports it under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon(&'static str);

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
    Close = "X",
    ChevronRight = "ChevronRight",
    ChevronDown = "ChevronDown",
    ChevronsUpDown = "ChevronsUpDown",
    ChevronsDownUp = "ChevronsDownUp",
    ArrowUp = "ArrowUp",
    Folder = "Folder",
    FolderPlus = "FolderPlus",
    File = "File",
    FilePlus = "FilePlus",
    Files = "Files",
    GitBranch = "GitBranch",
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
    Check = "Check",
    Skills = "Sparkles",
}

/// Paints `icon` to fill `rect`, which should be square.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let Ok(at) = ICONS.binary_search_by(|(name, _)| name.cmp(&icon.0)) else {
        return;
    };
    let ctx = painter.ctx();
    let uri = format!("bytes://lucide/{}.svg", icon.0);
    // White strokes, so that the tint gives the color.
    ctx.include_bytes(
        uri.clone(),
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{}</svg>"#,
            ICONS[at].1
        )
        .into_bytes(),
    );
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
        painter.image(texture.id, rect, whole, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_icon_is_in_the_table_and_the_table_is_sorted() {
        assert!(ICONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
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
