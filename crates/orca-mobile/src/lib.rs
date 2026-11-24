//! Native containers provide the WebView and protected credential storage. All
//! RPC, pairing state transitions and rendered views are shared Rust code.
use orca_remote::{MobileProfile, Query, Report, display_reply};
use serde::Serialize;
use std::ffi::{CStr, CString, c_char};
use std::fmt::Write as _;

#[cfg(target_os = "android")]
mod android;

pub const PAGE: &str = include_str!("../assets/page.html");

#[derive(Serialize)]
struct Response {
    view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    save: Option<String>,
    erase: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'static str>,
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn button(action: &str, label: &str) -> String {
    format!(r#"<button type="button" data-action="{action}">{label}</button>"#)
}

fn render(
    profile: Option<&MobileProfile>,
    query: &str,
    report: Option<Report>,
    error: Option<&str>,
) -> Response {
    let mut html = String::new();
    if let Some(error) = error {
        let _ = write!(
            html,
            "<p role=\"alert\" class=\"error\">{}</p>",
            escape(error)
        );
    }
    if query == "confirm-forget" {
        html.push_str("<h1>Forget this host?</h1><p>This removes this host’s access credential from this phone.</p><div class=\"actions\">");
        html += &button("home", "Keep host");
        html += &button("forget", "Forget host");
        html.push_str("</div>");
    } else if let Some(profile) = profile {
        let route = if profile.uses_relay() {
            "Via relay"
        } else {
            "Direct connection"
        };
        if profile.pending() {
            let _ = write!(html, "<h1>Finish pairing</h1><p>{route}</p>");
            html += &button("finish", "Finish pairing");
        } else {
            let _ = write!(
                html,
                "<h1>Remote host</h1><p>{route}</p><nav aria-label=\"Host information\">"
            );
            for (id, name) in [
                ("status", "Status"),
                ("projects", "Projects"),
                ("worktrees", "Worktrees"),
                ("activity", "Activity"),
            ] {
                let active = if query == id {
                    r#" aria-current="page""#
                } else {
                    ""
                };
                let _ = write!(
                    html,
                    r#"<button type="button" data-action="{id}"{active}>{name}</button>"#
                );
            }
            html.push_str("</nav>");
            match report {
                Some(Report::Status(rows)) => {
                    html.push_str("<h2>Runtime status</h2><dl>");
                    for (label, val) in rows {
                        let _ =
                            write!(html, "<div><dt>{label}</dt><dd>{}</dd></div>", escape(&val));
                    }
                    html.push_str("</dl>");
                }
                Some(Report::Rows {
                    title,
                    rows,
                    total,
                    partial,
                }) => {
                    let _ = write!(html, "<h2>{title}</h2>");
                    if partial && total > rows.len() {
                        let _ = write!(html, "<p>Showing {} of {total} entries.</p>", rows.len());
                    } else if partial {
                        html.push_str("<p>The host returned a partial list.</p>");
                    }
                    if rows.is_empty() {
                        html.push_str("<p>No entries returned by this host.</p>");
                    }
                    html.push_str("<ul>");
                    for (name, detail, path) in rows {
                        let _ = write!(
                            html,
                            "<li><strong>{}</strong><small>{}</small><code>{}</code></li>",
                            escape(&name),
                            escape(&detail),
                            escape(&path)
                        );
                    }
                    html.push_str("</ul>");
                }
                None => (),
            }
        }
        html.push_str("<footer>");
        html += &button("confirm-forget", "Forget host…");
        html.push_str("</footer>");
    } else {
        html.push_str(r#"<h1>Pair with a host</h1><form><label for="link">Mobile pairing link or code</label><input type="password" id="link" autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="132096" required><button class="primary" type="submit">Pair</button></form><p>Generate a mobile pairing link on your ruca host, then paste it here.</p>"#);
    }
    Response {
        view: html,
        save: None,
        erase: false,
        next: None,
    }
}

async fn dispatch(action: &str, value: &str, saved: &str) -> Response {
    let profile = (!saved.is_empty())
        .then(|| serde_json::from_str::<MobileProfile>(saved))
        .transpose();
    if action == "forget" {
        return Response {
            erase: true,
            ..render(None, "home", None, None)
        };
    }
    let profile = match profile {
        Ok(profile) => profile,
        Err(_) => {
            return render(
                None,
                "confirm-forget",
                None,
                Some("This phone’s saved connection could not be read."),
            );
        }
    };
    if action == "confirm-forget" {
        return render(profile.as_ref(), action, None, None);
    }
    if action == "storage-error" {
        return render(
            profile.as_ref(),
            "home",
            None,
            Some("Protected storage is unavailable. Unlock the phone and retry."),
        );
    }
    if action == "pair" && profile.is_none() {
        return match MobileProfile::prepare(value) {
            Ok(pending) => Response {
                save: Some(serde_json::to_string(&pending).expect("profile contains strings")),
                next: Some("finish"),
                ..render(Some(&pending), "home", None, None)
            },
            Err(_) => render(
                None,
                "home",
                None,
                Some("Use a mobile pairing link from the host."),
            ),
        };
    }
    let Some(profile) = profile.as_ref() else {
        return render(None, "home", None, None);
    };
    if action == "finish" && profile.pending() {
        return match profile.finish().await {
            Ok(ready) => Response {
                save: Some(serde_json::to_string(&ready).expect("profile contains strings")),
                next: Some("status"),
                ..render(Some(&ready), "home", None, None)
            },
            Err(_) => render(
                Some(profile),
                "home",
                None,
                Some("Pairing did not finish. Check the network and host, then retry."),
            ),
        };
    }
    let query = match action {
        "status" => Query::Status,
        "projects" => Query::Repositories,
        "worktrees" => Query::Worktrees,
        "activity" => Query::Activity,
        _ => return render(Some(profile), "home", None, None),
    };
    if profile.pending() {
        return render(Some(profile), "home", None, None);
    }
    match profile.inspect(query).await {
        Ok(value) => match display_reply(query, &value) {
            Ok(report) => render(Some(profile), action, Some(report), None),
            Err(message) => render(Some(profile), action, None, Some(message)),
        },
        Err(_) => render(
            Some(profile),
            action,
            None,
            Some("Could not reach or authenticate the paired host."),
        ),
    }
}

fn request(action: &str, value: &str, saved: &str) -> String {
    let response = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(dispatch(action, value, saved)),
        Err(_) => render(
            None,
            "home",
            None,
            Some("Could not initialize the network runtime."),
        ),
    };
    serde_json::to_string(&response).expect("mobile response is serializable")
}

/// Returns a newly allocated UTF-8 document. Release it with `orca_mobile_release`.
#[unsafe(no_mangle)]
pub extern "C" fn orca_mobile_page() -> *mut c_char {
    CString::new(PAGE).unwrap().into_raw()
}

/// # Safety
/// Supply three valid NUL-terminated UTF-8 strings. Call from a worker thread.
/// The returned string is for native storage integration; only `view` goes to the WebView.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn orca_mobile_request(
    action: *const c_char,
    value: *const c_char,
    saved: *const c_char,
) -> *mut c_char {
    if action.is_null() || value.is_null() || saved.is_null() {
        return std::ptr::null_mut();
    }
    let (Ok(action), Ok(value), Ok(saved)) = (
        unsafe { CStr::from_ptr(action) }.to_str(),
        unsafe { CStr::from_ptr(value) }.to_str(),
        unsafe { CStr::from_ptr(saved) }.to_str(),
    ) else {
        return std::ptr::null_mut();
    };
    CString::new(request(action, value, saved))
        .expect("JSON escapes NUL")
        .into_raw()
}

/// # Safety
/// Pass a pointer returned by this library once, or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn orca_mobile_release(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renderer_escapes_remote_names_and_never_puts_saved_tokens_in_html() {
        let token = "secret-fixture";
        let profile: MobileProfile =
            serde_json::from_value(serde_json::json!({"code":token})).unwrap();
        let report = Report::Rows {
            title: "Projects",
            rows: vec![(
                "<script>alert(1)</script>".into(),
                "git".into(),
                "/한국어".into(),
            )],
            total: 1,
            partial: false,
        };
        let view = render(Some(&profile), "projects", Some(report), None).view;
        assert!(view.contains("&lt;script&gt;"));
        assert!(view.contains("/한국어"));
        assert!(!view.contains(token));
        assert!(!view.contains("<script>"));
    }
    #[test]
    fn damaged_state_does_not_silently_overwrite_profile() {
        let reply = request("pair", "invalid", "malformed");
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert!(
            reply["view"]
                .as_str()
                .unwrap()
                .contains("Forget this host?")
        );
        assert!(reply["save"].is_null());
        assert_eq!(reply["erase"], false);
    }
}
