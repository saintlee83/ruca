use super::super::{active_profile, install_profile};
use super::*;
use crate::{
    activity::ThreadKey,
    egui,
    notify::routes,
    single_instance::{self, Claim},
    state::Saved,
};
use std::time::Duration;

fn click(root: &Path, ticket: Uuid) -> io::Result<PathBuf> {
    let open = Open::argument(format!("ruca://notification/{ticket}").as_ref());
    destination(Some(&open), || Some(root.to_owned()))?
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

#[test]
fn a_shell_click_selects_the_original_profile_before_claim_and_restores_its_route() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let local = root.path();
    let other = local.join("ruca");
    let custom = local.join("팀 profile");
    fs::create_dir(&custom)?;
    let ticket = Uuid::new_v4();
    let target = (custom.join("topic"), ThreadKey::Chat(Uuid::new_v4()));
    let ctx = egui::Context::default();
    install_profile(&ctx, &custom);
    routes::remember(&ctx, ticket, &target);
    Saved {
        notification_links: routes::saved(&ctx, &[]),
        ..Default::default()
    }
    .store(&custom)?;
    publish(local, &active_profile(&ctx).unwrap(), ticket)?;

    // A protocol launch receives only the URL and the user-local data root.
    let profile = click(local, ticket)?;
    assert_eq!(profile, ruca_workspace::canonical_path(&custom)?);
    let open = Open::Link(Link::Notification(ticket));
    let Claim::Owner(owner) = single_instance::claim(&profile, Some(&open), Duration::ZERO, false)?
    else {
        panic!("expected a fresh window for the private test profile");
    };
    assert!(same_file::is_same_file(
        owner.requests,
        custom.join(ruca_sessions::desktop::REQUESTS)
    )?);
    assert!(!other.exists());
    let restored = egui::Context::default();
    routes::load(&restored, &Saved::load(&profile).0.notification_links);
    assert_eq!(routes::take(&restored, ticket), Some(target));
    assert!(click(local, ticket).is_err());
    Ok(())
}

#[test]
fn ordinary_launches_and_paths_in_links_cannot_select_a_profile() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let plain = || -> Option<PathBuf> { panic!("ordinary launches must not consult the index") };
    assert!(destination(None, plain)?.is_none());
    let ticket = Uuid::new_v4();
    for open in [
        Open::Path(root.path().to_owned()),
        Open::Link(Link::Bot {
            bot: ticket,
            chat: None,
        }),
        Open::argument(format!("ruca://notification/{ticket}?profile=other").as_ref()),
        Open::argument("ruca://notification/../../folder".as_ref()),
    ] {
        assert!(destination(Some(&open), plain)?.is_none());
    }
    assert!(click(root.path(), ticket).is_err());
    assert!(!root.path().join(INDEX).exists());
    Ok(())
}

#[test]
fn one_profile_cannot_claim_another_profiles_ticket_or_reuse_a_removed_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let local = root.path();
    let (a, b) = (local.join("one"), local.join("two"));
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    publish(local, &a, first)?;
    publish(local, &b, second)?;

    let first_file = entry(&local.join(INDEX), first);
    let original = fs::read(&first_file)?;
    let mut forged: Binding = serde_json::from_slice(&original)?;
    forged.profile = ruca_workspace::canonical_path(&b)?;
    fs::write(&first_file, serde_json::to_vec(&forged)?)?;
    assert!(click(local, first).is_err());
    assert_eq!(click(local, second)?, ruca_workspace::canonical_path(&b)?);

    fs::write(&first_file, original)?;
    fs::rename(&a, local.join("moved"))?;
    assert!(click(local, first).is_err());
    assert!(!a.exists());
    fs::create_dir(&a)?;
    assert!(click(local, first).is_err());
    assert!(!a.join(RECEIPTS).exists());
    Ok(())
}

#[test]
fn a_binding_must_be_recent_consistent_and_small() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let local = root.path();
    let profile = local.join("one");
    fs::create_dir(&profile)?;
    let ticket = Uuid::new_v4();
    publish(local, &profile, ticket)?;
    let file = entry(&local.join(INDEX), ticket);
    let receipt = entry(&profile.join(RECEIPTS), ticket);
    let mut binding: Binding = serde_json::from_slice(&fs::read(&file)?)?;
    fs::write(&receipt, b"invalid")?;
    assert!(click(local, ticket).is_err());
    for (id, at) in [
        (ticket, now() - WEEK),
        (ticket, now() + WEEK),
        (Uuid::new_v4(), now()),
    ] {
        binding.ticket = id;
        binding.at = at;
        let bytes = serde_json::to_vec(&binding)?;
        fs::write(&file, &bytes)?;
        fs::write(&receipt, &bytes)?;
        assert!(click(local, ticket).is_err());
    }
    fs::write(&file, vec![b' '; MAX_BYTES as usize + 1])?;
    assert_eq!(read(&file).unwrap_err().kind(), io::ErrorKind::InvalidData);
    Ok(())
}

#[test]
fn trimming_preserves_unrelated_files_and_reserves_space_for_the_next_ticket() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::write(dir.join("notes.toast"), b"kept")?;
    for _ in 0..4 {
        write(dir, Uuid::new_v4(), b"binding")?;
    }
    trim(dir, 2)?;
    assert_eq!(fs::read_dir(dir)?.count(), 2);
    assert_eq!(fs::read(dir.join("notes.toast"))?, b"kept");
    Ok(())
}

#[test]
fn two_running_profiles_hand_the_click_to_the_sending_window_only() -> io::Result<()> {
    use ruca_sessions::desktop::{ANSWER_LIMIT, waiting};
    let root = tempfile::tempdir()?;
    let local = root.path();
    let custom = local.join("custom");
    let Claim::Owner(ordinary) =
        single_instance::claim(&local.join("ruca"), None, Duration::ZERO, false)?
    else {
        panic!("expected the ordinary profile lock");
    };
    let Claim::Owner(mut sender) = single_instance::claim(&custom, None, Duration::ZERO, false)?
    else {
        panic!("expected the custom profile lock");
    };
    let ticket = Uuid::new_v4();
    publish(local, &custom, ticket)?;
    std::thread::scope(|scope| -> io::Result<()> {
        let protocol = scope.spawn(|| {
            let selected = click(local, ticket)?;
            let open = Open::Link(Link::Notification(ticket));
            single_instance::claim(&selected, Some(&open), ANSWER_LIMIT, false)
        });
        while !protocol.is_finished() && !waiting(&sender.requests) && !waiting(&ordinary.requests)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(waiting(&sender.requests));
        assert!(!waiting(&ordinary.requests));
        sender.listen(&egui::Context::default());
        assert!(matches!(protocol.join().unwrap()?, Claim::HandedOver));
        Ok(())
    })
}

#[cfg(unix)]
#[test]
fn a_linked_index_entry_or_a_nonprivate_receipt_directory_is_rejected() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir()?;
    let local = root.path();
    let custom = local.join("custom");
    fs::create_dir(&custom)?;
    let ticket = Uuid::new_v4();
    publish(local, &custom, ticket)?;
    let index = entry(&local.join(INDEX), ticket);
    let receipts = custom.join(RECEIPTS);
    let original = local.join("copy");
    fs::rename(&index, &original)?;
    symlink(&original, &index)?;
    assert!(click(local, ticket).is_err());
    fs::remove_file(&index)?;
    fs::rename(original, index)?;
    fs::set_permissions(&receipts, fs::Permissions::from_mode(0o755))?;
    assert!(click(local, ticket).is_err());
    assert!(entry(&receipts, ticket).is_file());
    Ok(())
}
