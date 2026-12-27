//! Resolve a chat-only face without changing the interface, editor or
//! terminal family. Font lookup runs only after a name has been committed.
use crate::{fonts, job::Job, terminal, theme};
use eframe::egui::{Context, FontData, FontDefinitions, FontFamily, Id};
use std::{
    io,
    sync::{Arc, Mutex},
};

const CHAT: &str = "ruca-chat";
const PREFIX: &str = "ruca-chat/";

pub(super) enum Status {
    Ready,
    Loading,
    Missing,
}

#[derive(Clone)]
struct Lookup {
    name: String,
    started: u64,
    state: Arc<Mutex<Progress>>,
}

enum Progress {
    Pending(Job<FontData>),
    Failed,
    Applied(u64),
}

impl Lookup {
    fn start(ctx: &Context, name: &str) -> Self {
        let family = name.to_owned();
        let worker = ctx.clone();
        let job = Job::start(ctx, move || {
            let found = fonts::load(&worker, &family, "Regular");
            let found = found.map(|(font, _)| font);
            found.map_err(|_| io::Error::other("Chat font unavailable"))
        });
        Self {
            name: name.to_owned(),
            started: ctx.cumulative_frame_nr(),
            state: Arc::new(Mutex::new(Progress::Pending(job))),
        }
    }
}

fn family() -> FontFamily {
    FontFamily::Name(CHAT.into())
}

fn replace(fonts: &mut FontDefinitions, custom: Option<(String, FontData)>) {
    fonts.families.remove(&family());
    fonts.font_data.retain(|key, _| !key.starts_with(PREFIX));
    if let Some((name, data)) = custom {
        // Reuse the complete proportional chain, including the system CJK
        // and emoji fallbacks. Font bytes already registered are shared.
        let mut chain = fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        chain.insert(0, name.clone());
        fonts.font_data.insert(name, data.into());
        fonts.families.insert(family(), chain);
    }
}

fn release(ctx: &Context) {
    if theme::workspace_fonts_pending(ctx) {
        return;
    }
    let mut defs = ctx.fonts(|fonts| fonts.lock().fonts.definitions().clone());
    if defs.families.contains_key(&family()) {
        replace(&mut defs, None);
        ctx.set_fonts(defs);
    }
}

pub(super) fn resolve(ctx: &Context, name: &str) -> (FontFamily, Status) {
    let id = Id::new("chat-font-lookup");
    let name = terminal::primary_family(name);
    let invalid =
        name.len() > 256 || name.contains(['/', '\\']) || name.chars().any(char::is_control);
    let preset = if invalid {
        Some(FontFamily::Proportional)
    } else {
        match name.to_ascii_lowercase().as_str() {
            "" | "geist" | "same as interface font" => Some(FontFamily::Proportional),
            "monospace" => Some(FontFamily::Monospace),
            "terminal font" => Some(theme::terminal_font(ctx).family),
            "editor font" => Some(theme::editor_font(ctx, 13.).family),
            _ => None,
        }
    };
    if let Some(preset) = preset {
        if ctx.data_mut(|d| {
            let loaded = d.get_temp::<Lookup>(id).is_some();
            d.remove::<Lookup>(id);
            loaded
        }) {
            release(ctx);
        }
        return (
            preset,
            if invalid {
                Status::Missing
            } else {
                Status::Ready
            },
        );
    }
    let face = format!("{PREFIX}{name}");
    if ctx.fonts(|fonts| {
        fonts
            .lock()
            .fonts
            .definitions()
            .font_data
            .contains_key(&face)
    }) {
        return (family(), Status::Ready);
    }
    let frame = ctx.cumulative_frame_nr();
    let previous = ctx.data(|d| d.get_temp::<Lookup>(id));
    let request = match previous.filter(|l| l.name == name) {
        Some(l) if !matches!(*l.state.lock().unwrap(), Progress::Applied(at) if at < frame) => l,
        _ => {
            let lookup = Lookup::start(ctx, name);
            ctx.data_mut(|d| d.insert_temp(id, lookup.clone()));
            lookup
        }
    };
    // Workspace fonts are also installed for the following frame. Let
    // that first installation settle before cloning its fallback chains.
    if request.started == frame || theme::workspace_fonts_pending(ctx) {
        ctx.request_repaint();
        return (FontFamily::Proportional, Status::Loading);
    }
    let mut progress = request.state.lock().unwrap();
    match &*progress {
        Progress::Pending(job) => match job.poll() {
            Some(Ok(font)) => {
                let mut defs = ctx.fonts(|fonts| fonts.lock().fonts.definitions().clone());
                replace(&mut defs, Some((face, font)));
                ctx.set_fonts(defs);
                *progress = Progress::Applied(frame);
                ctx.request_repaint();
            }
            Some(Err(_)) => {
                *progress = Progress::Failed;
                release(ctx);
                return (FontFamily::Proportional, Status::Missing);
            }
            None => {}
        },
        Progress::Failed => return (FontFamily::Proportional, Status::Missing),
        Progress::Applied(_) => {}
    }
    (FontFamily::Proportional, Status::Loading)
}

#[test]
fn replacing_chat_fonts_keeps_fallbacks_and_does_not_accumulate_old_files() {
    let mut fonts = FontDefinitions::default();
    terminal::register_fonts(&mut fonts, None);
    let original = fonts.clone();
    for face in ["ruca-chat/One", "ruca-chat/Two"] {
        let data = FontData::from_static(include_bytes!("../../../assets/Geist.ttf"));
        replace(&mut fonts, Some((face.into(), data)));
        assert_eq!(fonts.font_data.len(), original.font_data.len() + 1);
        assert_eq!(fonts.families[&family()][0], face);
        assert_eq!(
            &fonts.families[&family()][1..],
            &original.families[&FontFamily::Proportional]
        );
    }
    replace(&mut fonts, None);
    assert!(original == fonts);
    let ctx = Context::default();
    let _ = ctx.run(Default::default(), |ctx| {
        assert!(matches!(
            resolve(ctx, "../invalid.ttf"),
            (FontFamily::Proportional, Status::Missing)
        ));
    });
}

#[test]
fn removing_a_chat_face_cannot_revert_a_pending_workspace_font_change() {
    let ctx = Context::default();
    let mut old = FontDefinitions::default();
    let bytes = include_bytes!("../../../assets/Geist.ttf");
    replace(
        &mut old,
        Some(("ruca-chat/One".into(), FontData::from_static(bytes))),
    );
    ctx.set_fonts(old);
    let _ = ctx.run(Default::default(), |ctx| {
        let applied = Lookup {
            name: "One".into(),
            started: 0,
            state: Arc::new(Mutex::new(Progress::Applied(0))),
        };
        ctx.data_mut(|d| d.insert_temp(Id::new("chat-font-lookup"), applied));
        assert_eq!(resolve(ctx, "One").0, family());
        let mut workspace = FontDefinitions::default();
        terminal::register_fonts(&mut workspace, None);
        theme::set_editor_family(ctx, false);
        ctx.set_fonts(workspace);
        assert_eq!(resolve(ctx, "").0, FontFamily::Proportional);
    });
    let _ = ctx.run(Default::default(), |ctx| {
        assert_eq!(
            theme::terminal_font(ctx).family,
            FontFamily::Name(theme::TERMINAL_FAMILY.into())
        );
        assert!(!ctx.fonts(|fonts| {
            fonts
                .lock()
                .fonts
                .definitions()
                .families
                .contains_key(&family())
        }));
    });
}
