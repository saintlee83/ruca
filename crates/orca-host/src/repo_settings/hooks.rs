use super::{Grant, State};
use crate::shares::{DENIED, Fault, INVALID};
use orca_workspace::{Store, hook_inspection};
use serde_json::Value;

pub(super) fn query(
    grant: &Grant,
    store: &Store,
    check: bool,
    params: &Value,
) -> Result<Value, Fault> {
    validate(check, params)?;
    let stopped =
        |d: orca_remote::wsl::BlockedDistro| hook_inspection::unavailable(check, &d.name, d.reason);
    if let State::Stopped(distro) = grant.active(store)? {
        return Ok(stopped(distro));
    }
    let response =
        hook_inspection::at(&grant.share().root, grant.project.kind, check).map_err(|_| {
            (
                "hook_configuration_unavailable",
                "The shared hook configuration is unreadable, linked or oversized",
            )
        })?;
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

fn validate(check: bool, params: &Value) -> Result<(), Fault> {
    for (key, value) in params.as_object().ok_or(INVALID)? {
        match key.as_str() {
            "repo" => (),
            "background" | "wakeWslDistro" if check && value.is_boolean() => (),
            "createSource" => {
                return Err((
                    "hook_source_unavailable",
                    "Only the installed checkout's hook configuration is shared",
                ));
            }
            _ => return Err(INVALID),
        }
    }
    Ok(())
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
                &json!({"repo":"r","background":false,"wakeWslDistro":true})
            )
            .is_ok()
        );
        for check in [false, true] {
            assert_eq!(
                validate(
                    check,
                    &json!({"repo":"r","createSource":{"kind":"branch","ref":"private"}})
                )
                .unwrap_err()
                .0,
                "hook_source_unavailable"
            );
            assert_eq!(
                validate(check, &json!({"repo":"r","path":"/other"})).unwrap_err(),
                INVALID
            );
        }
        assert_eq!(
            validate(false, &json!({"repo":"r","wakeWslDistro":true})).unwrap_err(),
            INVALID
        );
        assert_eq!(
            validate(true, &json!({"repo":"r","background":"true"})).unwrap_err(),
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
