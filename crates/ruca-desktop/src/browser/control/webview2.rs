//! WebView2 already supplies the native sign-in, permission and script
//! dialogs. Keep credentials and media choices out of the profile.
use crate::browser::{address, media_origin};
use webview2_com::{
    BasicAuthenticationRequestedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, COREWEBVIEW2_PERMISSION_STATE_DENY,
        ICoreWebView2_10, ICoreWebView2_13, ICoreWebView2PermissionRequestedEventArgs3,
        ICoreWebView2Settings4,
    },
    PermissionRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::Foundation::E_FAIL,
    core::{BOOL, Error, Interface, PWSTR, Result},
};
use wry::WebViewExtWindows;

pub(in crate::browser) fn install(view: &wry::WebView, local: bool) -> Result<()> {
    let web = view.webview();
    let mut token = 0;
    // SAFETY: This private controller lives on the window's UI thread. It
    // owns the handlers, which retain no references to it or to their args.
    // Each successful Uri call returns exactly one CoTaskMem allocation.
    unsafe {
        // Older runtimes can silently fall back to a regular controller.
        // Verify the actual profile before the first navigation.
        let mut private = BOOL::default();
        web.cast::<ICoreWebView2_13>()?
            .Profile()?
            .IsInPrivateModeEnabled(&mut private)?;
        if !private.as_bool() {
            return Err(Error::new(
                E_FAIL,
                "WebView2 did not open a private profile.",
            ));
        }
        let settings = web.Settings()?.cast::<ICoreWebView2Settings4>()?;
        settings.SetIsPasswordAutosaveEnabled(false)?;
        settings.SetIsGeneralAutofillEnabled(false)?;
        let auth = web.cast::<ICoreWebView2_10>()?;
        auth.add_BasicAuthenticationRequested(
            &BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(request) = args {
                    let mut uri = PWSTR::null();
                    let secure = !local
                        && request.Uri(&mut uri).is_ok()
                        && address(&take_pwstr(uri))
                            .is_ok_and(|url| url.scheme() == "https" && media_origin(&url));
                    // A non-cancelled response with no supplied credentials
                    // is a request for WebView2's own challenge dialog.
                    request.SetCancel(!secure)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(request) = args else { return Ok(()) };
                let once = request
                    .cast::<ICoreWebView2PermissionRequestedEventArgs3>()
                    .and_then(|private| private.SetSavesInProfile(false))
                    .is_ok();
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                request.PermissionKind(&mut kind)?;
                if matches!(
                    kind,
                    COREWEBVIEW2_PERMISSION_KIND_CAMERA | COREWEBVIEW2_PERMISSION_KIND_MICROPHONE
                ) {
                    let mut uri = PWSTR::null();
                    if local
                        || !once
                        || request.Uri(&mut uri).is_err()
                        || !address(&take_pwstr(uri)).is_ok_and(|url| media_origin(&url))
                    {
                        request.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}
