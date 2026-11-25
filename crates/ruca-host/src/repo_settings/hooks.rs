use super::{Grant, Root, State};
use crate::shares::{DENIED, Fault, INVALID};
use ruca_workspace::{Store, hook_inspection};
use serde_json::Value;

pub(super) fn query(
    grant: &Grant,
    store: &Store,
    check: bool,
    params: &Value,
    allow_source: bool,
) -> Result<Value, Fault> {
    let source = validate(check, params, allow_source)?;
    let stopped =
        |d: ruca_remote::wsl::BlockedDistro| hook_inspection::unavailable(check, &d.name, d.reason);
    let state = grant.active(store)?;
    let response = match state {
        State::Stopped(distro) => return Ok(stopped(distro)),
        State::Ready(repo) => {
            if let Some(source) = source
                && (!check || params["wakeWslDistro"] == true && params["background"] != true)
            {
                let Root::Git(pin) = &grant.root else {
                    return Err(DENIED);
                };
                hook_inspection::source::inspect(
                    store,
                    &grant.project,
                    &grant.share().root,
                    pin.hook_source(&repo.ok_or(DENIED)?)?,
                    source.refs(),
                    check,
                )
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::InvalidInput => INVALID,
                    std::io::ErrorKind::AlreadyExists => {
                        ("ref_ambiguous", "Choose a fully qualified local branch")
                    }
                    std::io::ErrorKind::NotFound => {
                        ("hook_source_not_found", "No such local hook source")
                    }
                    _ => (
                        "hook_source_unavailable",
                        "The local hook source is unreadable, linked, invalid or too large",
                    ),
                })?
            } else {
                hook_inspection::at(&grant.share().root, grant.project.kind, check).map_err(
                    |_| {
                        (
                            "hook_configuration_unavailable",
                            "The shared hook configuration is unreadable, linked or oversized",
                        )
                    },
                )?
            }
        }
    };
    if let State::Stopped(distro) = grant.active(store)? {
        return Ok(stopped(distro));
    }
    let size = serde_json::to_vec(&response).map_err(|_| DENIED)?.len();
    if size > 4 * 1024 * 1024 {
        return Err((
            "result_too_large",
            "Shared hook data exceeds the remote response limit",
        ));
    }
    Ok(response)
}

fn validate(
    check: bool,
    params: &Value,
    allow_source: bool,
) -> Result<Option<ruca_remote::HookSource>, Fault> {
    let mut source = None;
    for (key, value) in params.as_object().ok_or(INVALID)? {
        match key.as_str() {
            "repo" => (),
            "background" | "wakeWslDistro" if check && value.is_boolean() => (),
            "createSource" if allow_source => {
                if value.get("baseBranch").is_some_and(|v| !v.is_string()) {
                    return Err(INVALID);
                }
                let request: ruca_remote::HookSource =
                    serde_json::from_value(value.clone()).map_err(|_| INVALID)?;
                let (branch, base) = request.refs();
                if [branch, base]
                    .into_iter()
                    .flatten()
                    .any(|name| name.is_empty() || name.len() > 1024 || name.contains('\0'))
                {
                    return Err(INVALID);
                }
                source = Some(request);
            }
            "createSource" => {
                return Err((
                    "hook_source_unavailable",
                    "Only the installed checkout's hook configuration is shared",
                ));
            }
            _ => return Err(INVALID),
        }
    }
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn validates_source_and_never_offers_a_wsl_launch() {
        assert!(
            validate(
                true,
                &json!({"repo":"r","background":false,"wakeWslDistro":true}),
                false
            )
            .is_ok()
        );
        for check in [false, true] {
            assert_eq!(
                validate(
                    check,
                    &json!({"repo":"r","createSource":{"kind":"branch","ref":"private"}}),
                    false
                )
                .unwrap_err()
                .0,
                "hook_source_unavailable"
            );
            assert_eq!(
                validate(check, &json!({"repo":"r","path":"/other"}), false).unwrap_err(),
                INVALID
            );
        }
        assert_eq!(
            validate(false, &json!({"repo":"r","wakeWslDistro":true}), false).unwrap_err(),
            INVALID
        );
        assert_eq!(
            validate(true, &json!({"repo":"r","background":"true"}), false).unwrap_err(),
            INVALID
        );
        for why in ["wsl-distro-stopped", "wsl-distro-unverifiable"] {
            for check in [true, false] {
                let row = hook_inspection::unavailable(check, "Test", why);
                assert_eq!(row["status"], "error");
                assert_eq!(row["unavailable"], why);
                assert_eq!(row["refusedWslDistro"], "Test");
                assert!(row["hooks"].is_null() && row["setupTrust"].is_null());
            }
        }
    }
}
