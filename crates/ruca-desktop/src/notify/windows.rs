//! The registered protocol opens the exact window even if no Ruca process
//! is left. No file name, session ID or provider text goes into its URL.
use ruca_sessions::Uuid;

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

fn xml(title: &str, body: &str, ticket: Uuid) -> String {
    // The desktop already played the user's notification sound.
    format!(
        r#"<toast activationType="protocol" launch="ruca://notification/{ticket}"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual><audio silent="true"/></toast>"#,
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
    static NOTIFIER: OnceLock<mpsc::SyncSender<String>> = OnceLock::new();
    let queue = NOTIFIER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<String>(32);
        let _ = std::thread::Builder::new()
            .name("windows-notifications".into())
            .spawn(move || {
                use ::windows::Win32::System::WinRT::{
                    RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
                };
                // SAFETY: this thread is new, used only for WinRT, and releases all
                // objects before the matching uninitialization on the same thread.
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                    for markup in rx {
                        let _ = show(&markup);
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
    let _ = queue.try_send(xml(title, body, ticket));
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
        let notice = xml("A & B", "</text><audio silent=\"false\"/>\0", id);
        assert!(notice.contains(&format!("launch=\"ruca://notification/{id}\"")));
        assert!(notice.contains("A &amp; B"));
        assert!(notice.contains("&lt;/text&gt;"));
        assert_eq!(notice.matches("<audio ").count(), 1);
        assert!(!notice.contains('\0'));
        assert_eq!(text(&"한".repeat(600)).chars().count(), 500);
    }
}
