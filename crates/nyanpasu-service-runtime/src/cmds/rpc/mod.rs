use std::{borrow::Cow, net::IpAddr};

use clap::{
    Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use nyanpasu_ipc::{api::network::set_dns::NetworkSetDnsReq, client::shortcuts::Client};
use nyanpasu_utils::core::CoreType;

fn core_type_parser() -> impl TypedValueParser<Value = CoreType> {
    let cores = CoreType::get_supported_cores();
    PossibleValuesParser::new(cores.iter().map(CoreType::as_ref)).map(move |name| {
        cores
            .iter()
            .find(|core| core.as_ref() == name)
            .expect("clap validated the supported core name")
            .clone()
    })
}

#[derive(Debug, Subcommand)]
pub enum RpcCommand {
    /// Start specific core with the given config file
    StartCore {
        /// The core type to start
        #[arg(long, value_parser = core_type_parser())]
        core_type: CoreType,

        /// The path to the core config fileW
        #[clap(long)]
        config_file: std::path::PathBuf,
    },
    /// Stop the running core
    StopCore,
    /// Dry-run a config against a core binary without touching the running core
    CheckConfig {
        /// The core type to check the config against
        #[arg(long, value_parser = core_type_parser())]
        core_type: CoreType,

        /// The path to the core config file
        #[clap(long)]
        config_file: std::path::PathBuf,
    },
    /// Get the logs of the service
    InspectLogs,
    /// Set the dns servers
    SetDns { dns_servers: Option<Vec<IpAddr>> },
}

pub async fn rpc(commands: RpcCommand) -> Result<(), crate::cmds::CommandError> {
    // let client = Client::new().await?;
    match commands {
        RpcCommand::StartCore {
            core_type,
            config_file,
        } => {
            let client = Client::service_default();

            let payload = nyanpasu_ipc::api::core::start::CoreStartReq {
                core_type: Cow::Borrowed(&core_type),
                config_file: Cow::Borrowed(&config_file),
            };
            client
                .start_core(&payload)
                .await
                .map_err(|e| crate::cmds::CommandError::Other(e.into()))?;
        }
        RpcCommand::StopCore => {
            let client = Client::service_default();
            client
                .stop_core()
                .await
                .map_err(|e| crate::cmds::CommandError::Other(e.into()))?;
        }
        RpcCommand::CheckConfig {
            core_type,
            config_file,
        } => {
            let client = Client::service_default();
            let payload = nyanpasu_ipc::api::core::check::CoreCheckReq {
                core_type: Cow::Borrowed(&core_type),
                config_file: Cow::Borrowed(&config_file),
            };
            client
                .check_config(&payload)
                .await
                .map_err(|e| crate::cmds::CommandError::Other(e.into()))?;
        }
        RpcCommand::InspectLogs => {
            let client = Client::service_default();
            let logs = client
                .inspect_logs()
                .await
                .map_err(|e| crate::cmds::CommandError::Other(e.into()))?;
            for log in logs.logs {
                println!("{}", log.trim_matches('\n'));
            }
        }
        RpcCommand::SetDns { dns_servers } => {
            let client = Client::service_default();
            client
                .set_dns(&NetworkSetDnsReq {
                    dns_servers: dns_servers
                        .as_ref()
                        .map(|v| v.iter().map(Cow::Borrowed).collect()),
                })
                .await
                .map_err(|e| crate::cmds::CommandError::Other(e.into()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn accepts_only_supported_core_names() {
        let parser = core_type_parser();
        let cmd = clap::Command::new("test");
        let parse = |name: &str| parser.parse_ref(&cmd, None, OsStr::new(name));
        for core in CoreType::get_supported_cores() {
            assert_eq!(parse(core.as_ref()).unwrap(), *core);
        }
        for name in [
            "not-a-core",
            "singbox",
            r#""singbox""#,
            r#"{"clash":"mihomo"}"#,
        ] {
            assert_eq!(
                parse(name).unwrap_err().kind(),
                clap::error::ErrorKind::InvalidValue
            );
        }
    }
}
