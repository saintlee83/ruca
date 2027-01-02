//! Restore a guarded unary terminal fit. A mux slot owns its own independent
//! key. Closing a unary connection never requests a resize.
use super::{DENIED, Fault, INVALID, State, UNAVAILABLE, control_fault};
use crate::Host;
use ruca_sessions::control::{Accepted, Fit};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct Connection {
    latest: BTreeMap<Uuid, Fit>,
    // A retry of a bare-handle restore must still name the original fit,
    // even if the same connection claimed a new size in the meantime.
    restores: BTreeMap<(Uuid, String), Option<Fit>>,
}

fn uuid(value: &str) -> Result<Uuid, Fault> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == value)
        .ok_or(INVALID)
}

impl Connection {
    pub(crate) async fn request(
        &mut self,
        host: Arc<Host>,
        request: String,
        method: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        let terminal = uuid(params["terminal"].as_str().ok_or(INVALID)?)?;
        if let Some(expected) = fields.get("expectedIncarnationId")
            && expected != &params["terminal"]
        {
            return Err(DENIED);
        }
        let unknown = |names: &[&str]| {
            fields.keys().any(|field| {
                !matches!(field.as_str(), "terminal" | "expectedIncarnationId")
                    && !names.contains(&field.as_str())
            })
        };
        let (fit, size) = if method == "terminal.resizeForClient" {
            if unknown(&["mode", "rows", "cols", "clientId", "rucaGuarded"])
                || params["mode"] != "mobile-fit"
                || params["rucaGuarded"] != true
            {
                return Err(INVALID);
            }
            let size = |field: &str| {
                params[field]
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or(INVALID)
            };
            let fit = Fit {
                owner: uuid(params["clientId"].as_str().ok_or(INVALID)?)?,
                generation: uuid(&request)?,
            };
            if !self.latest.contains_key(&terminal) && self.latest.len() >= 256 {
                return Err((
                    "terminal_busy",
                    "Open a new connection for more terminal fits",
                ));
            }
            (fit, Some((size("rows")?, size("cols")?)))
        } else {
            if method != "terminal.restoreFit" || unknown(&["owner", "generation"]) {
                return Err(INVALID);
            }
            let fit = match (fields.get("owner"), fields.get("generation")) {
                (Some(Value::String(owner)), Some(Value::String(generation))) => Fit {
                    owner: uuid(owner)?,
                    generation: uuid(generation)?,
                },
                (None, None) => {
                    let key = (terminal, request.clone());
                    if let Some(earlier) = self.restores.get(&key) {
                        *earlier
                    } else {
                        let fit = self.latest.get(&terminal).copied();
                        if self.restores.len() >= 1024 {
                            return Err((
                                "terminal_busy",
                                "Supply the fit owner and generation to restore this size",
                            ));
                        }
                        self.restores.insert(key, fit);
                        fit
                    }
                    .ok_or(DENIED)?
                }
                _ => return Err(INVALID),
            };
            (fit, None)
        };
        let (reply, current) = tokio::task::spawn_blocking(move || {
            let controls = &host.terminal_controls;
            host.active_terminals.with_session(&host.store, [controls, controls], &terminal.to_string(), |mut session, share| {
                if session.info().map_err(|_| UNAVAILABLE)?.state != State::Running {
                    return Err(("terminal_not_writable", "Terminal is not running"));
                }
                let outcome = session.guarded_fit(share.directory(), &request, fit, size).map_err(control_fault)?;
                match outcome {
                    Accepted::Size { rows, cols, previous: Some((prior_rows, prior_cols)) } => {
                        let current = session.owns_fit(fit).map_err(|_| UNAVAILABLE)?;
                        Ok((json!({"terminal":{
                            "handle":terminal,"rows":rows,"cols":cols,"previousRows":prior_rows,
                            "previousCols":prior_cols,"mode":"mobile-fit",
                            "owner":fit.owner,"generation":fit.generation
                        }}), current))
                    }
                    Accepted::Size { previous: None, .. } => Ok((json!({"restored":true}), false)),
                    Accepted::NotRestored => Ok((json!({"restored":false}), false)),
                    _ => Err(UNAVAILABLE),
                }
            })
        }).await.map_err(|_| UNAVAILABLE)??;
        if current {
            self.latest.insert(terminal, fit);
        }
        Ok(reply)
    }
}
