//! Explain Claude's built-in diff sidebar only when the running UI reports a
//! capable release. Never launch a provider to check it or send a /diff command.
use crate::{job::Job, theme};
use eframe::egui::{self, Context, Id, Ui};
use ruca_terminal::Screen;
use serde::Deserialize;
use std::{
    ffi::OsString,
    fs, io,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

const FIRST_OPEN: u16 = 144;
const REOPEN: u16 = 110;
const RESIZE_SETTLE: Duration = Duration::from_millis(300);
const SEEN: &str = "claude-diff-panel-seen";

pub(crate) fn begin_frame(ctx: &Context, acknowledged: bool) {
    ctx.data_mut(|d| d.insert_temp(Id::new(SEEN), acknowledged));
}

pub(crate) fn seen(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(Id::new(SEEN)).unwrap_or(false))
}

#[derive(Default)]
pub(super) struct Notice {
    inspected: Option<u64>,
    capable: Option<bool>,
    width: Option<(u16, Instant)>,
    checking: Option<(Instant, Job<Option<u16>>)>,
    checked: bool,
    threshold: Option<u16>,
}

impl Notice {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        screen: &Screen,
        revision: u64,
        cols: u16,
        argv: Option<&[OsString]>,
    ) {
        if !screen.alternate_screen() {
            *self = Self::default();
            return;
        }
        // Remember the welcome header even if the session starts narrow and
        // scrolls it away before the pane is expanded.
        // A PTY update can split the patch digits (2.1.26 followed by 0).
        // Only cache confirmation. Recheck a negative result on new output.
        if self.capable != Some(true) && self.inspected != Some(revision) {
            self.inspected = Some(revision);
            self.capable = screen
                .rows(0, screen.size().1.get())
                .take(10)
                .find_map(|row| supported(&row));
        }
        if self.capable != Some(true) {
            return;
        }
        if self.width.is_none_or(|(last, _)| last != cols) {
            self.width = Some((cols, Instant::now()));
            self.threshold = None;
            self.checked = false;
        }
        if cols < REOPEN || ui.available_height() < 110.0 {
            return;
        }
        let (_, resized) = self.width.unwrap();
        let age = resized.elapsed();
        if age < RESIZE_SETTLE {
            ui.ctx().request_repaint_after(RESIZE_SETTLE - age);
            return;
        }
        if let Some((requested, job)) = &self.checking {
            let Some(result) = job.poll() else {
                return;
            };
            if *requested == resized {
                self.threshold = result.ok().flatten();
                self.checked = true;
            }
            self.checking = None;
        }
        if !self.checked {
            let Some(paths) = Paths::for_session(argv) else {
                self.checked = true;
                return;
            };
            self.checking = Some((resized, Job::start(ui.ctx(), move || paths.min_columns())));
            return;
        }
        if self.threshold.is_some_and(|min| cols >= min) {
            banner(ui);
        }
    }
}

fn supported(row: &str) -> Option<bool> {
    let (prefix, rest) = row.split_once("Claude Code ")?;
    // The logo and border may precede the heading. Never take a user message
    // containing an unrelated version number as a version report.
    if prefix.chars().any(char::is_alphanumeric) {
        return None;
    }
    let version = rest
        .trim_start()
        .strip_prefix('v')?
        .split_whitespace()
        .next()?;
    let mut parts = version.split('.');
    let [major, minor, patch] = [parts.next()?, parts.next()?, parts.next()?];
    let version = (
        major.parse::<u32>().ok()?,
        minor.parse::<u32>().ok()?,
        patch.parse::<u32>().ok()?,
    );
    parts.next().is_none().then_some(version >= (2, 1, 260))
}

fn banner(ui: &mut Ui) {
    let p = theme::palette(ui.ctx());
    egui::Frame::new()
        .fill(p.card)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .stroke((1.0, p.status_warning))
        .corner_radius(5)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let size = egui::vec2((ui.available_width() - 74.0).max(1.0), 0.0);
                ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.strong("Claude Code can open its own diff panel in wide terminals.");
                    ui.label("Type /diff in Claude Code to hide it. Claude remembers your choice.");
                });
                if ui.button("Got it").clicked() {
                    begin_frame(ui.ctx(), true);
                    ui.ctx().request_repaint();
                }
            });
        });
    ui.add_space(5.0);
}

struct Paths {
    dir: PathBuf,
    global: PathBuf,
}

impl Paths {
    fn for_session(argv: Option<&[OsString]>) -> Option<Self> {
        // Don't guess the account of a restored worker or follow launch-specific
        // overrides into a different config root.
        let args = argv?;
        if args.iter().any(|arg| {
            arg.to_str().is_some_and(|s| {
                s.starts_with("CLAUDE_CONFIG_DIR=")
                    || s.starts_with("CLAUDE_CODE_CUSTOM_OAUTH_URL=")
                    || s.starts_with("HOME=")
            })
        }) {
            return None;
        }
        let home = std::env::home_dir()?;
        let config = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
        let dir = config.clone().unwrap_or_else(|| home.join(".claude"));
        let name =
            if std::env::var_os("CLAUDE_CODE_CUSTOM_OAUTH_URL").is_some_and(|x| !x.is_empty()) {
                ".claude-custom-oauth.json"
            } else {
                ".claude.json"
            };
        dir.is_absolute().then(|| Self {
            dir,
            global: config.unwrap_or(home).join(name),
        })
    }

    fn min_columns(&self) -> io::Result<Option<u16>> {
        if read(&self.dir.join("settings.json"))?.tui.as_deref() == Some("default") {
            return Ok(None);
        }
        // First 12 hex digits of SHA-256("cc-plugin-diff@builtin").
        let store = self
            .dir
            .join("plugins/store/cc-plugin-diff_builtin-3903e77c01b1.json");
        let open = match read(&store)?.open {
            Some(on) => Some(on),
            None => {
                let legacy = self.dir.join(".config.json");
                let source = if legacy.try_exists()? {
                    &legacy
                } else {
                    &self.global
                };
                read(source)?.diff_sidebar_open
            }
        };
        Ok(match open {
            None => Some(FIRST_OPEN),
            Some(true) => Some(REOPEN),
            Some(false) => None,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Preference {
    tui: Option<String>,
    open: Option<bool>,
    diff_sidebar_open: Option<bool>,
}

/// Opens a regular local file, never a link, a pipe or a device.
pub(super) fn open_regular(path: &Path) -> io::Result<(fs::File, fs::Metadata)> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, meta))
}

// Read only regular local files, ignore unrelated fields and don't retain or
// log raw JSON. Unreadable preferences suppress the optional hint.
fn read(path: &Path) -> io::Result<Preference> {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let file = match open_regular(path) {
        Ok((file, _)) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Preference::default()),
        Err(err) => return Err(err),
    };
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
    )?)
}
