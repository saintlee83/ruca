//! Native containers provide the WebView and protected credential storage. All
//! RPC, pairing state transitions and rendered views are shared Rust code.
use ruca_remote::{MobileProfile, Query, Report, display_reply};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString, c_char};
use std::fmt::Write as _;

mod artifacts;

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
    render_page(profile, query, report, error, None)
}

fn render_page(
    profile: Option<&MobileProfile>,
    query: &str,
    report: Option<Report>,
    error: Option<&str>,
    document_view: Option<(&str, &str)>,
) -> Response {
    let mut html = String::new();
    if let Some(error) = error {
        let _ = write!(
            html,
            "<p role=\"alert\" class=\"error\">{}</p>",
            escape(error)
        );
    }
    if let Some(profile) = profile {
        let route = if profile.uses_relay() {
            "Via relay"
        } else {
            "Direct connection"
        };
        if profile.pending() {
            let _ = write!(html, "<h1>Finish pairing</h1><p>{route}</p>");
            html += &button("finish", "Finish pairing");
        } else {
            if let Some((name, _)) = document_view {
                let _ = write!(
                    html,
                    r#"<h1 class="selected"><bdi>{}</bdi><small>{route}</small></h1>"#,
                    escape(name)
                );
            } else {
                let _ = write!(html, "<h1>Remote host</h1><p>{route}</p>");
            }
            html.push_str(r#"<nav aria-label="Host information">"#);
            for (id, name) in [
                ("status", "Status"),
                ("projects", "Projects"),
                ("worktrees", "Worktrees"),
                ("activity", "Activity"),
                ("artifacts", "Artifacts"),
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
            if let Some((_, body)) = document_view {
                html.push_str(body);
            }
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
                            escape(if path.is_empty() {
                                "Full path unavailable"
                            } else {
                                &path
                            })
                        );
                    }
                    html.push_str("</ul>");
                }
                None => (),
            }
        }
        html.push_str("<footer>");
        html += &button("hosts", "Manage hosts");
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedHost {
    name: String,
    profile: MobileProfile,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hosts {
    version: u8,
    selected: usize,
    hosts: Vec<SavedHost>,
}

impl Hosts {
    fn read(saved: &str) -> Option<Self> {
        if saved.is_empty() {
            return Some(Self {
                version: 1,
                selected: 0,
                hosts: Vec::new(),
            });
        }
        if let Ok(catalog) = serde_json::from_str::<Self>(saved) {
            return (catalog.version == 1
                && catalog.hosts.len() <= 32
                && catalog.selected < catalog.hosts.len()
                && {
                    let mut pins = std::collections::HashSet::new();
                    catalog.hosts.iter().all(|h| {
                        !h.name.trim().is_empty()
                            && h.name.len() <= 1024
                            && !h.name.chars().any(char::is_control)
                            && h.profile.host_info().is_ok_and(|(pin, _)| pins.insert(pin))
                    })
                })
            .then_some(catalog);
        }
        let profile: MobileProfile = serde_json::from_str(saved).ok()?;
        let (_, name) = profile.host_info().ok()?;
        Some(Self {
            version: 1,
            selected: 0,
            hosts: vec![SavedHost { name, profile }],
        })
    }
    fn forget_selection(&self) -> Option<String> {
        let host = self.hosts.get(self.selected)?;
        host.profile.selection_id(&host.name).ok()
    }

    fn confirm_forget(&self) -> Response {
        let Some(host) = self.hosts.get(self.selected) else {
            return self.list(Some("Select a host first."));
        };
        let (Some(key), Ok((_, address))) = (self.forget_selection(), host.profile.host_info())
        else {
            return self.list(Some("Select the host again."));
        };
        let mut r = render(None, "home", None, None);
        r.view = format!(
            r#"<h1>Forget <bdi>{}</bdi>?</h1><p><bdi>{}</bdi></p><p>This removes the saved pairing from this phone. It leaves the host and its publications in place.</p><div class="actions">{}<button type="button" data-action="forget" data-value="{}">Forget host</button></div>"#,
            escape(&host.name),
            escape(&address),
            button("home", "Keep host"),
            escape(&key)
        );
        r
    }

    fn current(&self) -> Option<&MobileProfile> {
        self.hosts.get(self.selected).map(|h| &h.profile)
    }
    fn list(&self, error: Option<&str>) -> Response {
        let mut r = render(None, "home", None, None);
        r.view = "<h1>Saved hosts</h1>".into();
        if let Some(msg) = error {
            let _ = write!(r.view, "<p role='alert'>{}</p>", escape(msg));
        }
        r.view.push_str("<ul>");
        for (i, h) in self.hosts.iter().enumerate() {
            let active = if i == self.selected {
                " aria-current='true'"
            } else {
                ""
            };
            let _ = write!(
                r.view,
                "<li><button data-action='select-host' data-value='{i}'{active}>{}</button></li>",
                escape(&h.name)
            );
        }
        r.view.push_str("</ul>");
        r.view += &button("add-host", "Pair another host");
        if let Some(host) = self.hosts.get(self.selected) {
            let _ = write!(
                r.view,
                "<form data-action='rename-host'><label for='host-name'>Selected host name</label><input id='host-name' maxlength='80' value='{}' required><button type='submit'>Rename</button></form>",
                escape(&host.name)
            );
            r.view += &button("home", "Open selected host");
        }
        r
    }
    fn save(&self, mut response: Response) -> Response {
        response.save =
            Some(serde_json::to_string(self).expect("serializable protected host catalog"));
        response
    }
}

fn reset_prompt() -> Response {
    let mut r = render(None, "home", None, None);
    r.view="<h1>Clear all saved hosts?</h1><p>The protected host catalog could not be read. Clearing it removes every saved pairing from this phone.</p>".into();
    r.view += &button("home", "Retry");
    r.view += &button("reset-all", "Clear saved hosts");
    r
}

async fn dispatch(action: &str, value: &str, saved: &str) -> Response {
    if action == "reset-all" {
        return Response {
            erase: true,
            ..render(None, "home", None, None)
        };
    }
    if action == "confirm-reset" {
        return reset_prompt();
    }
    let Some(mut catalog) = Hosts::read(saved) else {
        return reset_prompt();
    };
    match action {
        "hosts" => return catalog.list(None),
        "add-host" => {
            let mut r = render(None, "home", None, None);
            r.view += &button("hosts", "Back to hosts");
            return r;
        }
        "select-host" => {
            let Some(i) = value
                .parse::<usize>()
                .ok()
                .filter(|&n| n < catalog.hosts.len())
            else {
                return catalog.list(Some("Unknown host."));
            };
            catalog.selected = i;
            return catalog.save(render(catalog.current(), "home", None, None));
        }
        "rename-host" => {
            let name = value.trim();
            if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
                return catalog.list(Some("Use a host name of 1 to 80 characters."));
            }
            if let Some(current) = catalog.hosts.get_mut(catalog.selected) {
                current.name = name.into();
                return catalog.save(catalog.list(None));
            }
            return catalog.list(Some("Select a host first."));
        }
        "confirm-forget" => return catalog.confirm_forget(),
        "forget" => {
            if catalog.forget_selection().as_deref() != Some(value) {
                return catalog.list(Some("Select and confirm the host to forget."));
            }
            catalog.hosts.remove(catalog.selected);
            if catalog.hosts.is_empty() {
                return Response {
                    erase: true,
                    ..render(None, "home", None, None)
                };
            }
            catalog.selected = catalog.selected.min(catalog.hosts.len() - 1);
            return catalog.save(catalog.list(None));
        }
        "pair" => {
            let Ok(profile) = MobileProfile::prepare(value) else {
                let mut result = render(
                    None,
                    "home",
                    None,
                    Some("Use a mobile pairing link from the host."),
                );
                if !catalog.hosts.is_empty() {
                    result.view += &button("hosts", "Back to hosts");
                }
                return result;
            };
            let Ok((id, name)) = profile.host_info() else {
                return catalog.list(Some("Invalid host identity."));
            };
            if catalog
                .hosts
                .iter()
                .any(|h| h.profile.host_info().is_ok_and(|(key, _)| key == id))
            {
                return catalog.list(Some("This host is already saved. Select it to continue, or forget it before pairing again."));
            }
            if catalog.hosts.len() >= 32 {
                return catalog.list(Some(
                    "Forget a host before adding another (32 hosts maximum).",
                ));
            }
            catalog.selected = catalog.hosts.len();
            catalog.hosts.push(SavedHost { name, profile });
            let r = Response {
                next: Some("finish"),
                ..render(catalog.current(), "home", None, None)
            };
            return catalog.save(r);
        }
        _ => (),
    }
    let Some(profile) = catalog.current() else {
        return render(None, "home", None, None);
    };
    if action == "storage-error" {
        return render(
            Some(profile),
            "home",
            None,
            Some("Protected storage is unavailable. Unlock the phone and retry."),
        );
    }
    if action == "finish" && profile.pending() {
        return match profile.finish().await {
            Ok(ready) => {
                catalog.hosts[catalog.selected].profile = ready;
                catalog.save(Response {
                    next: Some("status"),
                    ..render(catalog.current(), "home", None, None)
                })
            }
            Err(_) => render(
                Some(profile),
                "home",
                None,
                Some("Pairing did not finish. Check the network and host, then retry."),
            ),
        };
    }
    if !profile.pending() && matches!(action, "artifacts" | "artifact-page" | "artifact-preview") {
        return artifacts::read(action, value, &catalog.hosts[catalog.selected]).await;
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

fn network_runtime() -> std::io::Result<&'static tokio::runtime::Runtime> {
    static NETWORK: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    if let Some(runtime) = NETWORK.get() {
        return Ok(runtime);
    }
    // Debug WebSocket handshakes can exhaust the native mobile queue's stack.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_stack_size(4 * 1024 * 1024)
        .enable_all()
        .build()?;
    Ok(NETWORK.get_or_init(|| runtime))
}

fn request(action: &str, value: &str, saved: &str) -> String {
    let response = network_runtime().ok().and_then(|runtime| {
        let (action, value, saved) = (action.to_owned(), value.to_owned(), saved.to_owned());
        let task = runtime.spawn(async move { dispatch(&action, &value, &saved).await });
        runtime.block_on(task).ok()
    });
    let response = response.unwrap_or_else(|| {
        render(
            None,
            "home",
            None,
            Some("Could not initialize the network runtime."),
        )
    });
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
    fn worktree_rows_keep_the_full_directory_or_explain_its_absence() {
        let profile: MobileProfile =
            serde_json::from_value(serde_json::json!({"code":"fixture"})).unwrap();
        let long = format!("{}/chosen", "/abc".repeat(256));
        let reply = serde_json::json!({"ok":true,"result":{"worktrees":[
            {"path":long}, {"path":"/work\nspace"}
        ]}});
        let report = display_reply(Query::Worktrees, &reply).unwrap();
        let view = render(Some(&profile), "worktrees", Some(report), None).view;
        assert!(view.contains(&long));
        assert!(view.contains("Full path unavailable"));
        assert!(!view.contains("/workspace"));
    }

    #[test]
    fn existing_single_profile_can_add_switch_rename_and_forget_independent_hosts() {
        let first = "eyJ2IjoyLCJzY29wZSI6Im1vYmlsZSIsImVuZHBvaW50Ijoid3M6Ly8xMjcuMC4wLjE6NDEzMDEiLCJwdWJsaWNLZXlCNjQiOiJBUUVCQVFFQkFRRUJBUUVCQVFFQkFRRUJBUUVCQVFFQkFRRUJBUUVCQVFFPSIsImRldmljZVRva2VuIjoic2VjcmV0LWZpeHR1cmUtMSJ9";
        let second = "eyJ2IjoyLCJzY29wZSI6Im1vYmlsZSIsImVuZHBvaW50Ijoid3M6Ly8xMjcuMC4wLjE6NDEzMDIiLCJwdWJsaWNLZXlCNjQiOiJBZ0lDQWdJQ0FnSUNBZ0lDQWdJQ0FnSUNBZ0lDQWdJQ0FnSUNBZ0lDQWdJPSIsImRldmljZVRva2VuIjoic2VjcmV0LWZpeHR1cmUtMiJ9";
        let legacy = serde_json::json!({"code":first}).to_string();
        let invoke = |act: &str, value: &str, state: &str| {
            serde_json::from_str::<serde_json::Value>(&request(act, value, state)).unwrap()
        };
        let add = invoke("pair", second, &legacy);
        assert_eq!(add["next"], "finish");
        let saved = add["save"].as_str().unwrap();
        let entries = Hosts::read(saved).unwrap();
        assert_eq!(entries.selected, 1);
        assert_eq!(entries.hosts.len(), 2);
        let duplicate = invoke("pair", second, saved);
        assert!(duplicate["save"].is_null());
        let rename = invoke("rename-host", "Phone <test>", saved);
        assert!(
            rename["view"]
                .as_str()
                .unwrap()
                .contains("Phone &lt;test&gt;")
        );
        assert!(!rename["view"].as_str().unwrap().contains(second));
        let select = invoke("select-host", "0", rename["save"].as_str().unwrap());
        let selected = select["save"].as_str().unwrap();
        let key = Hosts::read(selected).unwrap().forget_selection().unwrap();
        let prompt = invoke("confirm-forget", "", selected);
        assert!(prompt["view"].as_str().unwrap().contains("127.0.0.1:41301"));
        assert!(prompt["view"].as_str().unwrap().contains(&key));
        assert!(!prompt["view"].as_str().unwrap().contains(first));
        assert!(invoke("forget", "", selected)["save"].is_null());
        let remove = invoke("forget", &key, selected);
        assert_eq!(remove["erase"], false);
        let remaining = Hosts::read(remove["save"].as_str().unwrap()).unwrap();
        assert_eq!(remaining.hosts.len(), 1);
        assert_eq!(remaining.hosts[0].name, "Phone <test>");
        let last = remove["save"].as_str().unwrap();
        let stale = invoke("forget", &key, last);
        assert!(stale["save"].is_null());
        assert_eq!(stale["erase"], false);
        let prompt = invoke("confirm-forget", "", last);
        assert!(
            prompt["view"]
                .as_str()
                .unwrap()
                .contains("Phone &lt;test&gt;")
        );
        assert_eq!(
            invoke("forget", &remaining.forget_selection().unwrap(), last)["erase"],
            true
        );
    }
    #[test]
    fn damaged_state_does_not_silently_overwrite_profile() {
        let reply = request("pair", "invalid", "malformed");
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert!(
            reply["view"]
                .as_str()
                .unwrap()
                .contains("Clear all saved hosts?")
        );
        assert!(reply["save"].is_null());
        assert_eq!(reply["erase"], false);
    }
}
