use crate::webhook::{self, BAD, UNSIGNED, one};
use clap::Subcommand;
use hyper::StatusCode;
use orca_sessions::chat::webhooks::SharedAction;
use orca_sessions::{Store, Uuid, chat::webhooks::Admission};
use serde_json::json;
use std::{io, net::SocketAddr};

#[derive(Subcommand)]
pub enum Action {
    /// Start one real saved task for a live hook. Reuse the operation ID when retrying.
    Sample {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        operation_id: String,
    },
    /// Generate a private Standard Webhooks signing key and show its file location.
    Keygen,
    /// Bind a generated key to one previously saved webhook.call trigger.
    Register {
        #[arg(long)]
        trigger: Uuid,
        #[arg(long)]
        key: Uuid,
    },
    /// Preserve future signed JSON envelopes within these limits on this one local hook.
    Retain {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        seconds: u64,
        #[arg(long)]
        max_bytes: usize,
    },
    /// Stop preservation and discard the active collection.
    ForgetBodies {
        #[arg(long)]
        hook: String,
    },
    /// Show one retained envelope as quoted caller data.
    Call {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        call: String,
    },
    /// Preview the supplied filter over the latest fifty admissions.
    Check {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        text_contains: Option<String>,
        /// Original filter object, including where clauses and subject selection.
        #[arg(long, conflicts_with="text_contains",value_parser=|s:&str|serde_json::from_str::<serde_json::Value>(s))]
        filters: Option<serde_json::Value>,
    },
    List {
        #[arg(long)]
        bot: Uuid,
    },
    Card {
        #[arg(long)]
        hook: String,
    },
    Calls {
        #[arg(long)]
        hook: String,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    /// Remove one webhook and its event trigger and cancel its undispatched work.
    Delete {
        #[arg(long)]
        hook: String,
    },
    /// Pause the underlying event trigger and cancel its undispatched local work.
    Pause {
        #[arg(long)]
        hook: String,
    },
    Resume {
        #[arg(long)]
        hook: String,
    },
    /// Immediately retire the former signing key while preserving already admitted work.
    Rotate {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        key: Uuid,
        #[arg(long)]
        expect_generation: u64,
    },
    /// Serve only this one hook on a loopback HTTP address.
    Serve {
        #[arg(long)]
        hook: String,
        #[arg(long, default_value = "127.0.0.1:8790")]
        listen: SocketAddr,
    },
}

pub fn run(store: Store, action: Action) -> io::Result<()> {
    use Action::*;
    let result = match action {
        Sample { hook, operation_id } => {
            let chats = store.chats()?;
            chats.shared_webhook(
                &chats.webhook_registration(&hook)?,
                SharedAction::Sample(operation_id),
            )?
        }
        Retain {
            hook,
            seconds,
            max_bytes,
        } => store
            .chats()?
            .configure_webhook_retention(&hook, Some((seconds, max_bytes)))?,
        ForgetBodies { hook } => store.chats()?.configure_webhook_retention(&hook, None)?,
        Call { hook, call } => {
            let chats = store.chats()?;
            let epoch = chats.webhook_retention_epoch(&hook)?;
            chats.shared_webhook(
                &chats.webhook_registration(&hook)?,
                SharedAction::Call { epoch, call },
            )?
        }
        Check {
            hook,
            text_contains,
            filters,
        } => {
            let chats = store.chats()?;
            let epoch = chats.webhook_retention_epoch(&hook)?;
            chats.shared_webhook(
                &chats.webhook_registration(&hook)?,
                SharedAction::Check {
                    epoch,
                    filters: orca_sessions::chat::webhooks::inspection::Check::from_cli(
                        text_contains,
                        filters,
                    )?,
                },
            )?
        }
        Keygen => store.generate_webhook_key()?,
        Register { trigger, key } => store.chats()?.register_webhook(trigger, key)?,
        List { bot } => store.chats()?.webhook_list(bot)?,
        Card { hook } => store.chats()?.webhook_card(&hook)?,
        Calls { hook, limit } => store.chats()?.webhook_calls(&hook, limit)?,
        Delete { hook } => store.chats()?.delete_webhook(&hook, None)?,
        Pause { hook } => store.chats()?.pause_webhook(&hook, true)?,
        Resume { hook } => store.chats()?.pause_webhook(&hook, false)?,
        Rotate {
            hook,
            key,
            expect_generation,
        } => store
            .chats()?
            .rotate_webhook(&hook, key, expect_generation)?,
        Serve { hook, listen } => {
            store.chats()?.webhook_card(&hook)?;
            let maintenance = store.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    let _ = maintenance
                        .chats()
                        .and_then(|c| c.purge_expired_webhook_bodies());
                }
            });
            return webhook::serve_local(
                listen,
                format!("/webhooks/{hook}"),
                65536,
                move |headers, body| {
                    let signature = (
                        one(headers, "webhook-id"),
                        one(headers, "webhook-timestamp"),
                        one(headers, "webhook-signature"),
                    );
                    match store
                        .chats()
                        .and_then(|c| match signature {
                            (Some(id), Some(ts), Some(sig)) => {
                                c.receive_webhook(&hook, id, ts, sig, body)
                            }
                            _ => c.unsigned_webhook(&hook),
                        })
                        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "webhook_unavailable"))?
                    {
                        Admission::Accepted { call, state } => {
                            Ok(json!({"callId":call,"status":state}))
                        }
                        Admission::InvalidSignature => Err(UNSIGNED),
                        Admission::InvalidPayload => Err(BAD),
                        Admission::Paused => Err((StatusCode::CONFLICT, "paused")),
                        Admission::DuplicateConflict => {
                            Err((StatusCode::CONFLICT, "delivery_id_conflict"))
                        }
                        Admission::OverBudget => {
                            Err((StatusCode::TOO_MANY_REQUESTS, "over_budget"))
                        }
                    }
                },
            );
        }
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
