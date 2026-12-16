// This file is part of Edgehog.
//
// Copyright 2026 SECO Mind Srl
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
//
// SPDX-License-Identifier: Apache-2.0

use std::io::{self, IsTerminal};
use std::path::PathBuf;

use clap::Parser;
use edgehog_config::ConfigFile;
use eyre::{OptionExt, eyre};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use self::astarte::Astarte;
use self::config::EdgehogConfig;
use self::containers::Containers;
use self::file_transfer::FileTransfer;
use self::jobs::Jobs;
use self::ota::Ota;
use self::service::Service;

mod astarte;
mod client;
mod config;
mod containers;
mod file_transfer;
mod jobs;
mod ota;
mod service;

/// Local CLI tool to interact with the Edgehog Device Runtime.
#[derive(Debug, clap::Parser)]
#[command(version)]
struct Cli {
    /// Path to the Edgehog device runtime configuration file
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,

    #[clap(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, clap::Subcommand)]
enum Command {
    /// Interact with Astarte AppEngine APIs
    Astarte {
        #[clap(subcommand)]
        command: Astarte,
    },
    /// Manage container deployments and resources
    Containers {
        #[clap(subcommand)]
        command: Containers,
    },
    /// Send and inspect file transfer operations
    #[clap(alias = "ft")]
    FileTransfer {
        #[clap(subcommand)]
        command: Box<FileTransfer>,
    },
    /// Inspect persistent runtime jobs in the device database
    #[clap(alias = "j")]
    Jobs {
        #[clap(subcommand)]
        command: Jobs,
    },
    #[clap(alias = "svc")]
    Service {
        /// Service commands
        #[clap(subcommand)]
        command: Service,
    },
    /// Trigger or cancel OTA updates on the device
    Ota {
        /// OTA commands
        #[clap(subcommand)]
        command: Box<Ota>,
    },
}

#[tokio::main]
async fn main() -> eyre::Result<()> {
    color_eyre::install()?;

    let cli = Cli::parse();

    let fmt = tracing_subscriber::fmt::layer()
        .with_ansi(cfg!(not(windows)) && std::io::stderr().is_terminal())
        .with_writer(io::stderr);

    tracing_subscriber::registry()
        .with(fmt)
        .with(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing::Level::DEBUG.into())
                .from_env_lossy(),
        )
        .with(tracing_error::ErrorLayer::default())
        .try_init()?;

    // Set default crypto provider
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| eyre!("failed to install default crypto provider"))?;

    let config = match cli.config {
        Some(path) => ConfigFile::read(&path)
            .await?
            .ok_or_eyre("missing configuration file")?,
        None => ConfigFile::default(),
    };

    match cli.command {
        Command::Astarte { command } => command.run(&config).await?,
        Command::Containers { command } => command.run(&config).await?,
        Command::FileTransfer { command } => {
            command.transfer(&config).await?;
        }
        Command::Jobs { command } => command.run(&config).await?,
        Command::Service { command } => command.run(&config).await?,
        Command::Ota { command } => command.run(&config).await?,
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_astarte_send_data_cli() {
        let cli = Cli::try_parse_from([
            "edgehogctl",
            "astarte",
            "send-data",
            "--config",
            "config.toml",
            "data.json",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Astarte {
                command: Astarte::SendData(_)
            }
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "-c",
            "config.toml",
            "astarte",
            "send-data",
            "--astarte-url",
            "http://localhost:4003",
            "--realm",
            "prod",
            "--device-id",
            "dev-1",
            "--token",
            "jwt-token",
            "--curl",
            "data.json",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Astarte {
                command: Astarte::SendData(_)
            }
        ));
    }

    #[test]
    fn parse_service_reload_cli() {
        let cli = Cli::try_parse_from(["edgehogctl", "service", "reload"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Service {
                command: Service::Reload
            }
        ));

        let cli = Cli::try_parse_from(["edgehogctl", "svc", "--config", "config.toml", "reload"])
            .unwrap();
        assert!(matches!(
            cli.command,
            Command::Service {
                command: Service::Reload
            }
        ));

        let cli = Cli::try_parse_from(["edgehogctl", "astarte", "send-data", "data.json"]).unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::Astarte {
                command: Astarte::SendData(_)
            }
        ));
    }

    #[test]
    fn parse_ota_update_cli() {
        let cli = Cli::try_parse_from([
            "edgehogctl",
            "ota",
            "update",
            "--config",
            "config.toml",
            "http://example.com/ota.raucb",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Ota { command } if matches!(*command, Ota::Update(_))
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "ota",
            "update",
            "--config",
            "config.toml",
            "--device-id",
            "dev-1",
            "--astarte-url",
            "http://localhost:4003",
            "--realm",
            "prod",
            "--token",
            "jwt",
            "--request-id",
            "04bf491c-af94-4e9d-813f-ebeebfb856a6",
            "http://example.com/ota.raucb",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Ota { command } if matches!(*command, Ota::Update(_))
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "ota",
            "update",
            "--device-id",
            "dev-1",
            "http://example.com/ota.raucb",
        ])
        .unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::Ota { command } if matches!(*command, Ota::Update(_))
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "ota",
            "update",
            "http://example.com/ota.raucb",
        ])
        .unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::Ota { command } if matches!(*command, Ota::Update(_))
        ));
    }

    #[test]
    fn parse_ota_cancel_cli() {
        let cli = Cli::try_parse_from([
            "edgehogctl",
            "ota",
            "cancel",
            "--config",
            "config.toml",
            "04bf491c-af94-4e9d-813f-ebeebfb856a6",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Ota { command } if matches!(*command, Ota::Cancel(_))
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "ota",
            "cancel",
            "--config",
            "config.toml",
            "--device-id",
            "dev-1",
            "04bf491c-af94-4e9d-813f-ebeebfb856a6",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Ota { command } if matches!(*command, Ota::Cancel(_))
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "ota",
            "cancel",
            "04bf491c-af94-4e9d-813f-ebeebfb856a6",
        ])
        .unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::Ota { command } if matches!(*command, Ota::Cancel(_))
        ));
    }

    #[test]
    fn parse_jobs_cli() {
        let cli = Cli::try_parse_from(["edgehogctl", "jobs", "list"]).unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::Jobs {
                command: Jobs::List
            }
        ));

        let cli = Cli::try_parse_from(["edgehogctl", "-c", "config.toml", "jobs", "list"]).unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Jobs {
                command: Jobs::List
            }
        ));

        assert!(
            Cli::try_parse_from(["edgehogctl", "jobs", "--storage-dir", "/tmp", "list"]).is_err()
        );
    }

    #[test]
    fn parse_file_transfer_cli() {
        let cli = Cli::try_parse_from(["edgehogctl", "file-transfer", "storage"]).unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::FileTransfer { command } if matches!(*command, FileTransfer::Storage)
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "--config",
            "config.toml",
            "file-transfer",
            "storage",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::FileTransfer { command } if matches!(*command, FileTransfer::Storage)
        ));

        assert!(
            Cli::try_parse_from(["edgehogctl", "file-transfer", "storage", "/tmp/storage"])
                .is_err()
        );

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "file-transfer",
            "download",
            "--astarte-url",
            "http://localhost:4003",
            "--realm",
            "prod",
            "--device-id",
            "dev-1",
            "--token",
            "jwt",
            "http://example.com/file.bin",
            "local.bin",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::FileTransfer { command } if matches!(*command, FileTransfer::Download(_))
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "-c",
            "config.toml",
            "file-transfer",
            "upload",
            "http://example.com/upload",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::FileTransfer { command } if matches!(*command, FileTransfer::Upload(_))
        ));

        let cli = Cli::try_parse_from(["edgehogctl", "file-transfer", "format-stream", "file.bin"])
            .unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::FileTransfer { command } if matches!(*command, FileTransfer::FormatStream { .. })
        ));
    }

    #[test]
    fn parse_containers_deployment_cli() {
        use self::containers::deployment::Deployment;

        let cli = Cli::try_parse_from(["edgehogctl", "containers", "deployment", "list"]).unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::Containers {
                command: Containers::Deployment {
                    command: Deployment::List
                }
            }
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "-c",
            "config.toml",
            "containers",
            "deployment",
            "list",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Containers {
                command: Containers::Deployment {
                    command: Deployment::List
                }
            }
        ));

        let cli = Cli::try_parse_from(["edgehogctl", "containers", "deployment", "purge"]).unwrap();
        assert_eq!(cli.config, None);
        assert!(matches!(
            cli.command,
            Command::Containers {
                command: Containers::Deployment {
                    command: Deployment::Purge(_)
                }
            }
        ));

        let cli = Cli::try_parse_from([
            "edgehogctl",
            "--config",
            "config.toml",
            "containers",
            "deployment",
            "purge",
            "--astarte-url",
            "http://localhost:4003",
            "--realm",
            "prod",
            "--device-id",
            "dev-1",
            "--token",
            "jwt",
        ])
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("config.toml")));
        assert!(matches!(
            cli.command,
            Command::Containers {
                command: Containers::Deployment {
                    command: Deployment::Purge(_)
                }
            }
        ));
    }

    #[test]
    fn all_commands_and_args_have_help_messages() {
        use clap::CommandFactory;

        fn assert_documented(cmd: &clap::Command, path: &str) {
            assert!(
                cmd.get_about()
                    .is_some_and(|s| !s.to_string().trim().is_empty()),
                "missing about/help description on command `{path}`"
            );

            for arg in cmd.get_arguments() {
                if arg.is_hide_set() || matches!(arg.get_id().as_str(), "help" | "version") {
                    continue;
                }
                assert!(
                    arg.get_help()
                        .is_some_and(|s| !s.to_string().trim().is_empty()),
                    "missing help description on arg `{}` of command `{path}`",
                    arg.get_id()
                );
            }

            for sub in cmd.get_subcommands() {
                if sub.get_name() == "help" {
                    continue;
                }
                let sub_path = format!("{path} {}", sub.get_name());
                assert_documented(sub, &sub_path);
            }
        }

        let cmd = Cli::command();
        assert_documented(&cmd, "edgehogctl");
        cmd.debug_assert();
    }
}
