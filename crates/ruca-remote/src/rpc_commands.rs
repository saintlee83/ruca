// Use one route per command. The host supplies the tag from the envelope, so
// fields inside params cannot substitute another operation after authorization.
macro_rules! rpc_commands {
    ($($(#[$meta:meta])* $name:ident => $method:literal { $($fields:tt)* })*) => {
        #[derive(clap::Subcommand, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all_fields="camelCase", deny_unknown_fields)]
        pub enum Command {
            $(
                $(#[$meta])*
                #[serde(rename=$method)]
                $name { $($fields)* },
            )*
        }

        impl Command {
            pub fn rpc(self) -> (&'static str, Option<serde_json::Value>) {
                let method = match &self {
                    $(Self::$name { .. } => $method,)*
                };
                (method, Some(serde_json::json!(self)[method].take()))
            }
        }
    };
}

pub(crate) use rpc_commands;
