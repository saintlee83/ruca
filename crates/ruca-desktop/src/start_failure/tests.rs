use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::Store;
use std::fs;

fn said(profile: &Path) -> String {
    let error = Store::at(profile).map(drop).unwrap_err();
    StartFailure::of(Some(profile.to_owned()), &error).text()
}

#[test]
fn a_profile_that_cannot_be_opened_says_what_is_in_the_way() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let profile = root.join("profile");
    fs::write(&profile, "not a folder")?;
    let text = said(&profile);
    let path = profile.display();
    let why = format!("{path} is a file, where Ruca needs a folder. Move or rename the file.");
    assert!(text.starts_with(&why), "{text}");
    assert!(
        text.ends_with(&format!("start Ruca again. Profile: {path}")),
        "{text}"
    );
    fs::remove_file(&profile)?;

    fs::create_dir(&profile)?;
    fs::write(profile.join("sessions"), "")?;
    let text = said(&profile);
    let why = format!(
        "{} is not a folder. Move it away.",
        profile.join("sessions").display()
    );
    assert!(text.starts_with(&why), "{text}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn folders_of_others_and_missing_disks_have_their_own_remedy() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let mode = |path: &Path, mode| fs::set_permissions(path, PermissionsExt::from_mode(mode));

    let open = root.join("open");
    drop(Store::at(&open)?);
    mode(&open.join("sessions"), 0o755)?;
    assert!(said(&open).contains("chmod 700"));

    let gone = root.join("gone");
    symlink(root.join("disk/that/is/not/there"), &gone)?;
    let text = said(&gone);
    assert!(text.contains("connect that disk"), "{text}");

    let closed = root.join("closed");
    fs::create_dir(&closed)?;
    mode(&closed, 0o500)?;
    // The superuser may write anywhere.
    if fs::write(closed.join("probe"), "").is_err() {
        let text = said(&closed.join("profile"));
        assert!(text.contains("the right to write"), "{text}");
        assert!(
            text.contains(&format!("in {}:", closed.display())),
            "{text}"
        );
    }
    mode(&closed, 0o700)
}

#[test]
fn what_the_system_says_has_a_remedy() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let told = |code| explain(Some(root.path()), &io::Error::from_raw_os_error(code));
    #[cfg(unix)]
    {
        assert!(told(libc::ENOSPC).contains("Free some space"));
        assert!(told(libc::EROFS).contains("read-only"));
        assert!(told(libc::EIO).contains("RUCA_HOME"));
    }
    #[cfg(windows)]
    assert!(told(112).contains("Free some space"));
    // Ruca's own words are not commented on, and no path is guessed.
    let own = io::Error::other("Ruca is already running.");
    let said = explain(Some(root.path()), &own);
    assert_eq!(said, "Ruca is already running.");
    Ok(())
}

#[test]
fn the_window_says_it_and_quits() -> io::Result<()> {
    let error = io::Error::other("The profile is on fire");
    let failure = StartFailure::of(Some("/a/profile".into()), &error);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .build(move |ctx| failure.page(ctx));
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    h.get_by_label("Ruca could not start");
    h.get_by_label("The profile is on fire.");
    h.get_by_label("/a/profile");
    h.get_by_label("Quit").click();
    h.step();
    let commands = &h.output().viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::Close));
    Ok(())
}
