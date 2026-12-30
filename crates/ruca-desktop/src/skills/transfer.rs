//! Sending a skill by link has no service behind it. Only the instructions
//! the sender reviewed are in the link. Opening it never installs anything.
use super::*;
use crate::{chat::hidden, right_sidebar::put_back::Bin, toast};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ruca_workspace::{
    canonical_path,
    skill_copy::{self, Contents},
};
use std::fs;

const LIMIT: usize = 16 * 1024;

fn invalid() -> io::Error {
    io::Error::other("This link does not contain a valid skill.")
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && !name.starts_with(['-', '_'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "con" | "prn" | "aux" | "nul" | "clock"
        )
        && !(name.len() == 4
            && matches!(&name[..3].to_ascii_lowercase()[..], "com" | "lpt")
            && name.ends_with(|c: char| c.is_ascii_digit()))
}

/// Open the instructions through their own directory capability. Neither a replaced link nor
/// a neighboring file can contribute bytes to a link shared from this preview.
fn share_text(folder: &Path) -> io::Result<String> {
    use cap_std::fs::Dir;
    if !folder.symlink_metadata()?.is_dir() {
        return Err(invalid());
    }
    let dir = Dir::open_ambient_dir(folder, cap_std::ambient_authority())?;
    if !dir.symlink_metadata("SKILL.md")?.is_file() {
        return Err(invalid());
    }
    let file = dir.open("SKILL.md")?;
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut data = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut data)?;
    if data.len() > LIMIT {
        return Err(invalid());
    }
    checked_text(std::str::from_utf8(&data).map_err(|_| invalid())?)
}

fn checked_text(raw: &str) -> io::Result<String> {
    let body = raw.replace("\r\n", "\n");
    if body.trim().is_empty() || body.len() > LIMIT {
        return Err(io::Error::other("Share a nonempty SKILL.md up to 16 KiB."));
    }
    let plain = body
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    if hidden::strip(&body, None, None).1.is_some()
        || ruca_workspace::redact::shown(&body) != plain.trim()
    {
        return Err(io::Error::other(
            "Remove hidden characters or possible credentials before sharing this skill.",
        ));
    }
    Ok(body)
}

fn read_link(data: &str) -> io::Result<(String, String)> {
    if data.len() > 23_000 {
        return Err(invalid());
    }
    let (name, encoded) = data.split_once('/').ok_or_else(invalid)?;
    if !valid_name(name) {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
    let text = String::from_utf8(bytes).map_err(|_| invalid())?;
    Ok((name.to_owned(), checked_text(&text)?))
}

fn link(name: &str, text: &str) -> String {
    format!(
        "ruca://skill/{name}/{}",
        URL_SAFE_NO_PAD.encode(text.as_bytes())
    )
}

struct Removal {
    folder: PathBuf,
    contents: Contents,
    identity: same_file::Handle,
}

impl Removal {
    fn review(folder: PathBuf, roots: &[Place]) -> io::Result<Self> {
        let refuse = || {
            io::Error::other(
                "Only a standalone skill directly in an agent’s skills folder can be moved. Reveal the file to review it.",
            )
        };
        if !folder.symlink_metadata()?.is_dir()
            || canonical_path(&folder)? != folder
            || !roots
                .iter()
                .any(|root| Some(root.path().as_path()) == folder.parent())
        {
            return Err(refuse());
        }
        let identity = same_file::Handle::from_path(&folder)?;
        let contents = skill_copy::read(&folder)?;
        fn check(dir: &Path, depth: u8) -> io::Result<()> {
            if depth > 12 {
                return Err(invalid());
            }
            for child in fs::read_dir(dir)? {
                let child = child?;
                let kind = child.file_type()?;
                if kind.is_symlink()
                    || child.file_name().eq_ignore_ascii_case(".git")
                    || (depth > 0 && child.file_name().eq_ignore_ascii_case("SKILL.md"))
                {
                    return Err(io::Error::other(
                        "This skill contains links, a repository or another skill. Review the folder in your file manager.",
                    ));
                }
                if kind.is_dir() {
                    check(&child.path(), depth + 1)?;
                }
            }
            Ok(())
        }
        check(&folder, 0)?;
        Ok(Self {
            folder,
            contents,
            identity,
        })
    }

    fn move_to_trash(self, roots: &[Place], bin: Bin) -> io::Result<()> {
        let now = Self::review(self.folder.clone(), roots)?;
        if self.identity != now.identity || self.contents != now.contents {
            return Err(io::Error::other("The skill changed. Review it again."));
        }
        let dir = cap_std::fs::Dir::open_ambient_dir(
            self.folder.parent().ok_or_else(invalid)?,
            cap_std::ambient_authority(),
        )?;
        drop(now);
        bin(&dir, &self.folder, Some(self.identity)).map(drop)
    }
}

enum Display {
    Send(String, String),
    Receive(String, String),
    Remove(Removal),
}

#[derive(Default)]
pub(super) struct Transfer {
    loading: Option<Job<Display>>,
    review: Option<Display>,
    chosen: Option<Place>,
    doing: Option<Job<String>>,
    error: Option<String>,
    checked: bool,
}

impl Transfer {
    pub(super) fn opened(&self) -> bool {
        self.review.is_some()
            || self.loading.is_some()
            || self.doing.is_some()
            || self.error.is_some()
    }

    pub(super) fn read_link(&mut self, data: &str) -> io::Result<()> {
        if self.opened() {
            return Err(io::Error::other("Finish the current skill review first."));
        }
        let (name, text) = read_link(data)?;
        self.review = Some(Display::Receive(name, text));
        Ok(())
    }

    pub(super) fn read(
        &mut self,
        ctx: &egui::Context,
        skill: &Skill,
        targets: &[(Place, Vec<Provider>)],
        remove: bool,
    ) {
        if self.opened() {
            return;
        }
        let file = skill.file.clone();
        let roots: Vec<_> = targets.iter().map(|(place, _)| place.clone()).collect();
        let plugin = skill.plugin.is_some();
        self.loading = Some(Job::start(ctx, move || {
            let folder = file.parent().ok_or_else(invalid)?;
            if remove {
                if plugin {
                    return Err(invalid());
                }
                return Removal::review(folder.to_owned(), &roots).map(Display::Remove);
            }
            let name = folder
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|s| valid_name(s))
                .ok_or_else(|| {
                    io::Error::other(
                        "Use a folder name with letters, numbers, dashes and underscores.",
                    )
                })?;
            if file.file_name() != Some(std::ffi::OsStr::new("SKILL.md")) {
                return Err(invalid());
            }
            Ok(Display::Send(name.to_owned(), share_text(folder)?))
        }));
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        targets: &[(Place, Vec<Provider>)],
        bin: &Bin,
    ) -> bool {
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            match result {
                Ok(display) => self.review = Some(display),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(result) = self.doing.as_ref().and_then(Job::poll) {
            self.doing = None;
            match result {
                Ok(text) => {
                    toast::info(ctx, text);
                    *self = Self::default();
                    return true;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if !self.opened() {
            return false;
        }
        let mut cancel = false;
        let mut submit = false;
        let busy = self.doing.is_some();
        let modal=egui::Modal::new("skill-transfer".into()).frame(controls::dialog_frame(ctx)).show(ctx,|ui|{
            controls::dialog_width(ui,530.);
            let mut button="Continue";
            if let Some(error)=&self.error {ui.colored_label(theme::palette(ctx).destructive,error);}
            match &self.review {
                Some(Display::Receive(name,text)) | Some(Display::Send(name,text))=>{
                    let receiving=matches!(self.review,Some(Display::Receive(..)));
                    let verb=if receiving {"Install"}else{"Share"};
                    ui.heading(format!("{verb} {name}?"));
                    button=if receiving{"Install skill"}else{"Copy skill link"};
                    ui.label(if receiving {"Anyone can write instructions for an agent. Read every line before installing."}else{"The link contains the full text of SKILL.md. Anyone with it can read that text. Other files are left out."});
                    controls::dialog_body(ui,250.,|ui|{ui.monospace(hidden::reveal(text));});
                    if receiving {
                        ui.label("Install a new copy for");
                        for (place,agents) in targets {
                            let path=place.path().join(name);
                            if ui.selectable_label(self.chosen.as_ref()==Some(place),format!("{} · {}",agent_names(agents),hidden::reveal(&path.display().to_string()))).clicked(){
                                self.chosen=Some(place.clone());self.checked=false;
                            }
                        }
                    }
                    ui.checkbox(&mut self.checked,"I reviewed the instructions");
                }
                Some(Display::Remove(removed))=>{
                    ui.heading("Move this skill folder to the trash?");
                    ui.monospace(hidden::reveal(&removed.folder.display().to_string()));
                    ui.label(format!("The entire folder, including {} skill files, will move. Other copies stay where they are.",removed.contents.files()));
                    ui.checkbox(&mut self.checked,"I want to remove this folder");
                    button="Move to trash";
                }
                None=>{}
            }
            let destination=!matches!(self.review,Some(Display::Receive(..))) || targets.iter().any(|(p,_)|Some(p)==self.chosen.as_ref());
            ui.horizontal_wrapped(|ui|{
                cancel=controls::ghost_button(ui,!busy,"Cancel").clicked();
                if busy || self.loading.is_some(){ui.spinner();}
                if self.review.is_some(){
                    submit=controls::primary_button(ui,!busy && self.checked && destination,button).clicked();
                }
            });
        });
        if !busy && (cancel || modal.should_close()) {
            *self = Self::default();
            return false;
        }
        if submit && let Some(task) = self.review.take() {
            match task {
                Display::Send(name, text) => {
                    toast::copy(ctx, link(&name, &text), "skill link");
                    *self = Self::default();
                }
                Display::Receive(name, text) => {
                    let Some(place) = self.chosen.take() else {
                        return false;
                    };
                    self.doing = Some(Job::start(ctx, move || {
                        let destination = place.destination(name.as_ref())?;
                        if destination != place.path().join(&name) {
                            return Err(io::Error::other(
                                "The destination is a link. Choose a different skills folder.",
                            ));
                        }
                        skill_copy::save(&Contents::of_doc(text.into_bytes()), &destination)?;
                        Ok(format!("Installed {name}."))
                    }));
                }
                Display::Remove(remove) => {
                    let roots: Vec<_> = targets.iter().map(|(p, _)| p.clone()).collect();
                    let bin = bin.clone();
                    self.doing = Some(Job::start(ctx, move || {
                        remove.move_to_trash(&roots, bin)?;
                        Ok("The skill moved to the trash.".to_owned())
                    }));
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sharing_carries_only_the_reviewed_text_and_a_portable_name() {
        let doc = "---\nname: test\n---\n# Instructions\nRead the notes.\n";
        let url = link("good-name", doc);
        let Some(crate::links::Link::SharedSkill(data)) = crate::links::Link::of(&url) else {
            panic!()
        };
        let (name, received) = read_link(&data).unwrap();
        assert_eq!(name, "good-name");
        assert_eq!(received, doc);
        for bad in ["../escape", "foo.bar", "COM1", "NUL", "-x", "c:\\path", ""] {
            assert!(!valid_name(bad));
        }
        assert!(checked_text("skip\u{202e}that").is_err());
        assert!(checked_text(&"x".repeat(LIMIT + 1)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn sharing_never_follows_a_skill_link_to_a_sibling() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("my-skill");
        fs::create_dir(&dir)?;
        let other = tmp.path().join("private.txt");
        fs::write(&other, "Not for sharing")?;
        std::os::unix::fs::symlink(&other, dir.join("SKILL.md"))?;
        assert!(share_text(&dir).is_err());
        Ok(())
    }

    #[test]
    fn a_changed_skill_stays_even_if_a_previous_copy_was_approved() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let place = Place {
            base: canonical_path(tmp.path())?,
            folder: "skills",
            confined: true,
        };
        let dir = place.path().join("note");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("SKILL.md"), "One")?;
        let roots = [place];
        let review = Removal::review(dir.clone(), &roots)?;
        fs::write(dir.join("SKILL.md"), "Two")?;
        assert!(
            review
                .move_to_trash(
                    &roots,
                    std::sync::Arc::new(|_, _, _| panic!("must not move"))
                )
                .is_err()
        );
        assert_eq!(fs::read_to_string(dir.join("SKILL.md"))?, "Two");
        Ok(())
    }
}
