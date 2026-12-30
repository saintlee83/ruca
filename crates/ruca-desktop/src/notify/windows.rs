//! The registered protocol opens the exact window even if no Ruca process
//! is left. No file name, session ID or provider text goes into its URL.
mod activation;

use crate::egui;
use ruca_sessions::Uuid;
use std::path::{Path, PathBuf};

fn profile_key() -> egui::Id {
    egui::Id::new("notification-profile")
}

/// Keep the actual store's directory even if default profile discovery changes later.
pub(crate) fn install_profile(ctx: &egui::Context, profile: &Path) {
    ctx.data_mut(|data| data.insert_temp(profile_key(), profile.to_owned()));
}

fn active_profile(ctx: &egui::Context) -> Option<PathBuf> {
    ctx.data(|data| data.get_temp(profile_key()))
}

#[cfg(windows)]
pub(crate) fn select_profile(open: Option<&crate::open_files::Open>) -> bool {
    match activation::destination(open, dirs::data_local_dir) {
        Ok(None) => true,
        Ok(Some(profile)) => {
            // SAFETY: Windows only, in main before starting any threads. Workers and
            // subsequent default-profile lookups must inherit the same choice.
            unsafe { std::env::set_var("RUCA_HOME", profile) };
            true
        }
        // A stale or unrecognized notification should never open a different profile.
        Err(_) => false,
    }
}

fn text(value: &str) -> String {
    let mut escaped = String::new();
    for c in value
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        .take(500)
    {
        match c {
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '&' => escaped.push_str("&amp;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

fn xml(title: &str, body: &str, ticket: Option<Uuid>) -> String {
    let launch = ticket.map_or_else(String::new, |id| {
        format!(r#" activationType="protocol" launch="ruca://notification/{id}""#)
    });
    // The desktop already played the user's notification sound.
    format!(
        r#"<toast{launch}><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual><audio silent="true"/></toast>"#,
        text(title),
        text(body)
    )
}

#[cfg(all(windows, not(test)))]
pub(super) fn send(
    ctx: &crate::egui::Context,
    title: &str,
    body: &str,
    target: Option<super::Target>,
) {
    use std::sync::{OnceLock, mpsc};
    type Notice = (Uuid, String, String);
    static NOTIFIER: OnceLock<mpsc::SyncSender<Notice>> = OnceLock::new();
    let queue = NOTIFIER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Notice>(32);
        let profile = active_profile(ctx);
        let _ = std::thread::Builder::new()
            .name("windows-notifications".into())
            .spawn(move || {
                use ::windows::Win32::System::WinRT::{
                    RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
                };
                // SAFETY: this thread is new, used only for WinRT, and releases all
                // objects before the matching uninitialization on the same thread.
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                    let location = dirs::data_local_dir().zip(profile);
                    for (ticket, title, body) in rx {
                        // Publish the binding before the toast can be clicked. If we cannot
                        // prove ownership, still display the notice without a protocol link.
                        let clickable = location.as_ref().and_then(|(local, profile)| {
                            activation::publish(local, profile, ticket)
                                .ok()
                                .map(|()| ticket)
                        });
                        let _ = show(&xml(&title, &body, clickable));
                    }
                    unsafe { RoUninitialize() };
                }
            });
        tx
    });
    let ticket = Uuid::new_v4();
    if let Some(target) = target {
        super::routes::remember(ctx, ticket, &target);
    }
    let bounded = |value: &str| value.chars().take(500).collect();
    let _ = queue.try_send((ticket, bounded(title), bounded(body)));
}

#[cfg(all(windows, not(test)))]
fn show(markup: &str) -> ::windows::core::Result<()> {
    use ::windows::{
        Data::Xml::Dom::XmlDocument,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
        core::HSTRING,
    };
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(markup))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    let app = HSTRING::from("app.ruca.desktop");
    ToastNotificationManager::CreateToastNotifierWithId(&app)?.Show(&toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_and_body_cannot_change_the_activation_or_sound() {
        let id = Uuid::new_v4();
        let notice = xml("A & B", "</text><audio silent=\"false\"/>\0", Some(id));
        assert!(notice.contains(&format!("launch=\"ruca://notification/{id}\"")));
        assert!(!xml("Title", "Body", None).contains("launch="));
        assert!(notice.contains("A &amp; B"));
        assert!(notice.contains("&lt;/text&gt;"));
        assert_eq!(notice.matches("<audio ").count(), 1);
        assert!(!notice.contains('\0'));
        assert_eq!(text(&"한".repeat(600)).chars().count(), 500);
    }
}
