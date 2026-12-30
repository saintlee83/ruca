//! Export the preview, including unsaved text, from a self-contained snapshot.
//! WebKit prints it on macOS. Elsewhere the same page goes to the local PDF writer.
mod code;
mod destination;
use destination::Target;
#[cfg(any(test, not(target_os = "macos")))]
mod portable;
#[cfg(target_os = "macos")]
mod print;
#[cfg(test)]
mod tests;

use super::{Event, Parser, Path, PathBuf, Tag, html, notes, options, resolve, split_front_matter};
use crate::{Desktop, egui, job::Job, toast};
use base64::{Engine, prelude::BASE64_STANDARD};
use cap_std::{ambient_authority, fs::Dir};
use pulldown_cmark::{Options, html::push_html};

/// A document as it stood when its export was asked for.
#[derive(Clone)]
pub(crate) struct Source {
    pub root: PathBuf,
    pub path: PathBuf,
    pub text: String,
    pub front: bool,
}

/// One export under way.
pub(crate) struct Export {
    to: PathBuf,
    stage: Stage,
}

enum Stage {
    #[cfg(target_os = "macos")]
    Writing(Job<(String, Target)>),
    #[cfg(target_os = "macos")]
    Printing(Box<print::Print>),
    #[cfg(not(target_os = "macos"))]
    Writing(Job<()>),
}

impl Source {
    pub(crate) fn name(&self) -> String {
        let name = self.path.file_stem().unwrap_or(self.path.as_os_str());
        name.to_string_lossy().into_owned()
    }

    /// Some native pickers let the user type any suffix. Never overwrite
    /// the Markdown document, even through a second name for the same file.
    fn check_target(&self, to: &Path) -> std::io::Result<Target> {
        let source = self.root.join(&self.path);
        if source == to
            || !to
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            return Err(std::io::Error::other(
                "Choose a separate .pdf file for this export.",
            ));
        }
        Target::capture(to, &source)
    }

    /// The whole page. It holds the pictures itself and its policy lets nothing else load. No
    /// HTML of the document reaches it but as in the preview, with every section open.
    fn html(&self, picture: impl Fn(&Path) -> Option<Vec<u8>>) -> String {
        let (front, body) = split_front_matter(&self.text);
        let dir = self.path.parent().unwrap_or(Path::new(""));
        let parser = Parser::new_ext(body, options() | Options::ENABLE_GFM);
        let events = html::shape(body, &mut parser.into_offset_iter());
        // A page on its own has no other notes to go to.
        let events = notes::shape(body, events, false);
        let events = events.into_iter().map(|(event, _)| {
            let (link_type, dest_url, title, id) = match event {
                event if html::section(&event).is_some() => {
                    return Event::Html("<details open>".into());
                }
                Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    title,
                    id,
                }) => (link_type, dest_url, title, id),
                // The PDF keeps its links, and one that is not for a page or mail could be a script.
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }) if url::Url::parse(&dest_url)
                    .is_ok_and(|url| !matches!(url.scheme(), "http" | "https" | "mailto")) =>
                {
                    return Event::Start(Tag::Link {
                        link_type,
                        dest_url: "".into(),
                        title,
                        id,
                    });
                }
                event => return event,
            };
            let held = resolve(dir, &dest_url).and_then(|path| data_url(&path, &picture(&path)?));
            Event::Start(Tag::Image {
                link_type,
                dest_url: held.map_or(dest_url, Into::into),
                title,
                id,
            })
        });
        let mut page = String::from(
            r#"<!DOCTYPE html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'"><title>"#,
        );
        push_html(&mut page, [Event::Text(self.name().into())].into_iter());
        page.push_str("</title><style>");
        page.push_str(include_str!("pdf/page.css"));
        page.push_str("</style></head><body>");
        if let Some(front) = front.filter(|_| self.front) {
            page.push_str("<pre>");
            push_html(&mut page, [Event::Text(front.trim().into())].into_iter());
            page.push_str("</pre>");
        }
        push_html(&mut page, code::colored(events));
        page.push_str("</body></html>");
        // WebKit decodes pictures after the page has loaded, and one printed before that is
        // left blank. Text is escaped, so only pictures match.
        page.replace("<img ", r#"<img decoding="sync" "#)
    }
}

fn data_url(path: &Path, bytes: &[u8]) -> Option<String> {
    let svg = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    let kind = if svg {
        "image/svg+xml"
    } else {
        image::guess_format(bytes).ok()?.to_mime_type()
    };
    Some(format!(
        "data:{kind};base64,{}",
        BASE64_STANDARD.encode(bytes)
    ))
}

impl Desktop {
    pub(crate) fn export_pdf(&mut self, ctx: &egui::Context, source: Source, to: PathBuf) {
        let file = to.clone();
        let page = Job::start(ctx, move || {
            let target = source.check_target(&file)?;
            let root = Dir::open_ambient_dir(&source.root, ambient_authority())?;
            // In all, so a document that shows one large picture many times stays bounded too.
            let left = std::cell::Cell::new(64 * 1024 * 1024);
            let html = source.html(|path| {
                let limit = left.get().min(16 * 1024 * 1024);
                let bytes = crate::document::read_file(&root, path, limit).ok()?;
                left.set(left.get() - bytes.len());
                Some(bytes)
            });
            #[cfg(target_os = "macos")]
            return Ok((html, target));
            #[cfg(not(target_os = "macos"))]
            portable::write(&html, target)
        });
        self.pdf_export = Some(Export {
            to,
            stage: Stage::Writing(page),
        });
    }

    pub(crate) fn poll_pdf_export(&mut self, ctx: &egui::Context) {
        let Some(export) = &mut self.pdf_export else {
            return;
        };
        let done = match &mut export.stage {
            #[cfg(not(target_os = "macos"))]
            Stage::Writing(page) => page.poll(),
            #[cfg(target_os = "macos")]
            Stage::Writing(page) => match page.poll() {
                None => return,
                Some(page) => {
                    match page.and_then(|(page, target)| print::Print::start(&page, target)) {
                        Ok(print) => {
                            export.stage = Stage::Printing(Box::new(print));
                            None
                        }
                        Err(e) => Some(Err(e)),
                    }
                }
            },
            #[cfg(target_os = "macos")]
            Stage::Printing(print) => print.poll(),
        };
        let Some(done) = done else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        let to = self.pdf_export.take().unwrap().to;
        match done {
            Ok(()) => toast::info(ctx, format!("Exported to {}", to.display())),
            Err(e) => self.error = Some(format!("Could not export the PDF. {e}")),
        }
    }
}
