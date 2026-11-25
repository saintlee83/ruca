use crate::webhook::{self, BAD, UNSIGNED, one};
use clap::Subcommand;
use hyper::StatusCode;
use orca_sessions::{Store, Uuid, chat::webhooks::Admission};
use serde_json::json;
use std::{io, net::SocketAddr};

#[derive(Subcommand)]
pub enum Action {
    /// Generate a private Standard Webhooks signing key and show its file location.
    Keygen,
    /// Bind a generated key to one previously saved webhook.call trigger.
    Register {
        #[arg(long)]
        trigger: Uuid,
        #[arg(long)]
        key: Uuid,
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
        Keygen => store.generate_webhook_key()?,
        Register { trigger, key } => store.chats()?.register_webhook(trigger, key)?,
        List { bot } => store.chats()?.webhook_list(bot)?,
        Card { hook } => store.chats()?.webhook_card(&hook)?,
        Calls { hook, limit } => store.chats()?.webhook_calls(&hook, limit)?,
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
            return webhook::serve_local(
                listen,
                format!("/webhooks/{hook}"),
                65536,
                move |headers, body| {
                    let id = one(headers, "webhook-id").ok_or(UNSIGNED)?;
                    let ts = one(headers, "webhook-timestamp").ok_or(UNSIGNED)?;
                    let signature = one(headers, "webhook-signature").ok_or(UNSIGNED)?;
                    match store
                        .chats()
                        .and_then(|c| c.receive_webhook(&hook, id, ts, signature, body))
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
