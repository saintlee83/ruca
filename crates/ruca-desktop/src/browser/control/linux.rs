//! The Linux window uses WebKitGTK’s private context and native dialogs.
use crate::browser::{address, media_origin};
use gtk::{ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType, Window, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use webkit2gtk::{
    AuthenticationRequestExt, AuthenticationScheme, LoadEvent, PermissionRequestExt,
    ScriptDialogType, SettingsExt, UserMediaPermissionRequest, UserMediaPermissionRequestExt,
    WebViewExt,
};
use wry::WebViewExtUnix;

pub(in crate::browser) fn install(
    view: &wry::WebView,
    local: bool,
    scripts: &std::sync::atomic::AtomicBool,
) {
    let web = view.webview();
    if let Some(settings) = WebViewExt::settings(&web) {
        settings.set_enable_media_stream(!local);
        settings.set_enable_webrtc(!local);
        scripts.store(
            local && !settings.enables_webrtc(),
            std::sync::atomic::Ordering::Release,
        );
    }
    web.connect_authenticate(move |_, request| {
        request.set_can_save_credentials(false);
        let http = matches!(
            request.scheme(),
            AuthenticationScheme::HttpBasic | AuthenticationScheme::HttpDigest
        );
        let secure = request
            .security_origin()
            .and_then(|origin| origin.protocol())
            .is_some_and(|scheme| scheme.as_str() == "https");
        if local || http && (request.is_for_proxy() || !secure) {
            request.cancel();
            true
        } else {
            // WebKit’s sign-in sheet supplies the response to the challenge.
            false
        }
    });
    web.connect_script_dialog(|_, dialog| {
        if dialog.dialog_type() == ScriptDialogType::BeforeUnloadConfirm {
            dialog.confirm_set_confirmed(true);
            true
        } else {
            // The system displays alert, confirm and prompt.
            false
        }
    });
    let asking = Rc::new(RefCell::new(None::<MessageDialog>));
    let active = asking.clone();
    web.connect_load_changed(move |_, event| {
        if event == LoadEvent::Started {
            let dialog = active.take();
            if let Some(dialog) = dialog {
                dialog.response(ResponseType::Cancel);
            }
        }
    });
    web.connect_permission_request(move |web, request| permission(web, request, &asking, local));
}

fn permission(
    web: &webkit2gtk::WebView,
    request: &webkit2gtk::PermissionRequest,
    asking: &Rc<RefCell<Option<MessageDialog>>>,
    local: bool,
) -> bool {
    let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
        return false;
    };
    let display = media.find_property("is-for-display-device").is_some()
        && media.property::<bool>("is-for-display-device");
    let target = match (media.is_for_audio_device(), media.is_for_video_device()) {
        (true, true) => Some("camera and microphone"),
        (true, false) => Some("microphone"),
        (false, true) => Some("camera"),
        _ => None,
    };
    let origin = web
        .uri()
        .and_then(|uri| address(&uri).ok())
        .filter(media_origin);
    let parent = web
        .toplevel()
        .and_then(|widget| widget.downcast::<Window>().ok());
    let Some(((site, device), window)) = origin.zip(target).zip(parent).filter(|(_, window)| {
        !local && !display && asking.borrow().is_none() && web.is_visible() && window.is_active()
    }) else {
        request.deny();
        return true;
    };
    // WebKitGTK does not identify the requesting frame here. Name only the
    // containing page, so it cannot be mistaken for the caller.
    let message = format!(
        "Allow the {device}?\n\nThe page at {} or an embedded frame wants to use your {device}. \
             Only continue if you expected this request.",
        site.origin().ascii_serialization()
    );
    let dialog = MessageDialog::new(
        Some(&window),
        DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
        MessageType::Question,
        ButtonsType::None,
        &message,
    );
    dialog.add_button("Deny", ResponseType::Cancel);
    dialog.add_button("Allow once", ResponseType::Accept);
    dialog.set_default_response(ResponseType::Cancel);
    let request = request.clone();
    let web = web.downgrade();
    let active = Rc::downgrade(asking);
    let answered = Cell::new(false);
    dialog.connect_response(move |dialog, answer| {
        if answered.replace(true) {
            return;
        }
        let pending = active.upgrade().and_then(|a| a.take());
        let same = web
            .upgrade()
            .and_then(|web| web.uri())
            .and_then(|uri| address(&uri).ok())
            .as_ref()
            == Some(&site);
        if pending.is_some() && same && answer == ResponseType::Accept {
            request.allow();
        } else {
            request.deny();
        }
        dialog.hide();
        dialog.close();
    });
    asking.replace(Some(dialog.clone()));
    dialog.show_all();
    true
}
