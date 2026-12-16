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

use std::collections::HashMap;
use std::io::{self, Write};

use clap::Subcommand;
use edgehog_store::conversions::SqlUuid;
use edgehog_store::db::Handle;
use edgehog_store::diesel::dsl::count;
use edgehog_store::diesel::{ExpressionMethods, QueryDsl, RunQueryDsl, SelectableHelper};
use edgehog_store::models::containers::deployment::Deployment as DeploymentModel;
use edgehog_store::schema::containers::{
    deployment_containers, deployment_missing_containers, deployments,
};
use tracing::{info, instrument};

use crate::client::{ApiData, AstarteArgs, append_interface_path, check_response, http_client};
use crate::config::EdgehogConfig;

const DEPLOYMENT_COMMAND_INTERFACE: &str = "io.edgehog.devicemanager.apps.DeploymentCommand";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
enum DeploymentCommandValue {
    Delete,
}

#[derive(Debug, Clone, Subcommand)]
pub(crate) enum Deployment {
    /// List all container deployments stored in the device database
    List,
    /// Send a Delete command through the Astarte API for every deployment in the database
    Purge(Purge),
}

impl Deployment {
    #[instrument(skip_all)]
    pub(crate) async fn run(self, config: &EdgehogConfig) -> eyre::Result<()> {
        match self {
            Deployment::List => {
                let deployments = load_deployment_summaries(config).await?;
                let stdout = io::stdout().lock();
                write_deployments(&deployments, stdout)
            }
            Deployment::Purge(cmd) => cmd.run(config).await,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeploymentSummary {
    deployment: DeploymentModel,
    containers: i64,
}

#[derive(Debug, Clone, clap::Args)]
pub(crate) struct Purge {
    #[command(flatten)]
    astarte: AstarteArgs,
}

impl Purge {
    #[instrument(skip_all)]
    async fn run(self, config: &EdgehogConfig) -> eyre::Result<()> {
        let deployments = load_deployments(config).await?;
        if deployments.is_empty() {
            info!("no deployments found in database");
            return Ok(());
        }

        let base_url = self.astarte.interfaces_base_url(config)?;
        let client = http_client()?;
        let token = self.astarte.token().await?;

        for deployment in deployments {
            let url = append_interface_path(
                base_url.clone(),
                DEPLOYMENT_COMMAND_INTERFACE,
                &format!("{}/command", deployment.id),
            )?;

            let resp = client
                .post(url)
                .bearer_auth(&token)
                .json(&ApiData {
                    data: DeploymentCommandValue::Delete,
                })
                .send()
                .await?;

            check_response(resp).await?;

            info!(
                deployment_id = %deployment.id,
                status = %deployment.status,
                "deployment delete command sent to device"
            );
        }

        Ok(())
    }
}

async fn load_deployments(config: &EdgehogConfig) -> eyre::Result<Vec<DeploymentModel>> {
    let dir = config.store_directory()?;
    let handle = Handle::open(dir.join("state.db")).await?;

    let deployments = handle
        .for_read(|reader| {
            let deployments = deployments::table
                .select(DeploymentModel::as_select())
                .order(deployments::id.asc())
                .load(reader)?;

            Ok(deployments)
        })
        .await?;

    Ok(deployments)
}

async fn load_deployment_summaries(config: &EdgehogConfig) -> eyre::Result<Vec<DeploymentSummary>> {
    let dir = config.store_directory()?;
    let handle = Handle::open(dir.join("state.db")).await?;

    let summaries = handle
        .for_read(|reader| {
            let deployments: Vec<DeploymentModel> = deployments::table
                .select(DeploymentModel::as_select())
                .order(deployments::id.asc())
                .load(reader)?;

            let present_counts: Vec<(SqlUuid, i64)> = deployment_containers::table
                .group_by(deployment_containers::deployment_id)
                .select((
                    deployment_containers::deployment_id,
                    count(deployment_containers::container_id),
                ))
                .load(reader)?;

            let missing_counts: Vec<(SqlUuid, i64)> = deployment_missing_containers::table
                .group_by(deployment_missing_containers::deployment_id)
                .select((
                    deployment_missing_containers::deployment_id,
                    count(deployment_missing_containers::container_id),
                ))
                .load(reader)?;

            let mut counts: HashMap<SqlUuid, i64> = HashMap::new();
            for (id, n) in present_counts.into_iter().chain(missing_counts) {
                *counts.entry(id).or_default() += n;
            }

            let summaries = deployments
                .into_iter()
                .map(|deployment| DeploymentSummary {
                    containers: counts.get(&deployment.id).copied().unwrap_or(0),
                    deployment,
                })
                .collect();

            Ok(summaries)
        })
        .await?;

    Ok(summaries)
}

fn write_deployments(
    deployments: &[DeploymentSummary],
    mut writer: impl Write,
) -> eyre::Result<()> {
    writeln!(writer, "ID\tSTATUS\tCONTAINERS")?;
    for entry in deployments {
        writeln!(
            writer,
            "{}\t{}\t{}",
            entry.deployment.id, entry.deployment.status, entry.containers
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use edgehog_config::ConfigFile;
    use edgehog_config::sdk::DeviceSdkConfig;
    use edgehog_store::diesel::insert_into;
    use edgehog_store::models::containers::container::ContainerStatus;
    use edgehog_store::models::containers::deployment::{
        DeploymentContainer, DeploymentMissingContainer, DeploymentStatus,
    };
    use edgehog_store::schema::containers::containers;
    use httpmock::prelude::*;
    use tempfile::TempDir;
    use url::Url;
    use uuid::Uuid;

    use super::*;

    fn install_crypto_provider() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }

    fn config_with_store(dir: &TempDir) -> EdgehogConfig {
        EdgehogConfig::from_file(ConfigFile {
            store_directory: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
    }

    fn config_with_store_and_astarte(
        dir: &TempDir,
        server: &MockServer,
        realm: &str,
        device_id: &str,
    ) -> EdgehogConfig {
        EdgehogConfig::from_file(ConfigFile {
            store_directory: Some(dir.path().to_path_buf()),
            astarte_device_sdk: Some(DeviceSdkConfig {
                realm: Some(realm.to_string()),
                device_id: Some(device_id.to_string()),
                pairing_url: Some(Url::parse(&format!("{}/pairing", server.base_url())).unwrap()),
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    async fn seed_deployments(dir: &TempDir, rows: Vec<DeploymentModel>) {
        let handle = Handle::open(dir.path().join("state.db")).await.unwrap();
        handle
            .for_write(move |writer| {
                insert_into(deployments::table)
                    .values(&rows)
                    .execute(writer)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn serialize_delete_command() {
        let payload = ApiData {
            data: DeploymentCommandValue::Delete,
        };

        assert_eq!(
            serde_json::to_value(payload).unwrap(),
            serde_json::json!({ "data": "Delete" })
        );
    }

    #[test]
    fn write_deployments_formats_empty_and_populated_lists() {
        let mut empty_out = Vec::new();
        write_deployments(&[], &mut empty_out).unwrap();
        assert_eq!(
            String::from_utf8(empty_out).unwrap(),
            "ID\tSTATUS\tCONTAINERS\n"
        );

        let id1 = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let id2 = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
        let id3 = Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap();
        let id4 = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();

        let rows = vec![
            DeploymentSummary {
                deployment: DeploymentModel {
                    id: SqlUuid::new(id1),
                    status: DeploymentStatus::Received,
                },
                containers: 0,
            },
            DeploymentSummary {
                deployment: DeploymentModel {
                    id: SqlUuid::new(id2),
                    status: DeploymentStatus::Stopped,
                },
                containers: 2,
            },
            DeploymentSummary {
                deployment: DeploymentModel {
                    id: SqlUuid::new(id3),
                    status: DeploymentStatus::Started,
                },
                containers: 1,
            },
            DeploymentSummary {
                deployment: DeploymentModel {
                    id: SqlUuid::new(id4),
                    status: DeploymentStatus::Deleted,
                },
                containers: 3,
            },
        ];

        let mut out = Vec::new();
        write_deployments(&rows, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!(
                "ID\tSTATUS\tCONTAINERS\n{id1}\tReceived\t0\n{id2}\tStopped\t2\n{id3}\tStarted\t1\n{id4}\tDeleted\t3\n"
            )
        );
    }

    #[tokio::test]
    async fn load_deployment_summaries_counts_present_and_missing_containers() {
        let dir = TempDir::new().unwrap();
        let config = config_with_store(&dir);

        let id1 = Uuid::parse_str("10000000-0000-0000-0000-000000000001").unwrap();
        let id2 = Uuid::parse_str("20000000-0000-0000-0000-000000000002").unwrap();
        let id3 = Uuid::parse_str("30000000-0000-0000-0000-000000000003").unwrap();
        let id4 = Uuid::parse_str("40000000-0000-0000-0000-000000000004").unwrap();

        let d1 = DeploymentModel {
            id: SqlUuid::new(id1),
            status: DeploymentStatus::Received,
        };
        let d2 = DeploymentModel {
            id: SqlUuid::new(id2),
            status: DeploymentStatus::Stopped,
        };
        let d3 = DeploymentModel {
            id: SqlUuid::new(id3),
            status: DeploymentStatus::Started,
        };
        let d4 = DeploymentModel {
            id: SqlUuid::new(id4),
            status: DeploymentStatus::Deleted,
        };

        seed_deployments(&dir, vec![d1, d2, d3, d4]).await;

        let c1 = SqlUuid::new(Uuid::new_v4());
        let c2 = SqlUuid::new(Uuid::new_v4());
        let c3 = SqlUuid::new(Uuid::new_v4());
        let m1 = SqlUuid::new(Uuid::new_v4());
        let m2 = SqlUuid::new(Uuid::new_v4());
        let m3 = SqlUuid::new(Uuid::new_v4());

        let handle = Handle::open(dir.path().join("state.db")).await.unwrap();
        handle
            .for_write(move |writer| {
                for container_id in [c1, c2, c3] {
                    insert_into(containers::table)
                        .values((
                            containers::id.eq(container_id),
                            containers::status.eq(ContainerStatus::Received),
                        ))
                        .execute(writer)?;
                }

                insert_into(deployment_containers::table)
                    .values(&[
                        DeploymentContainer {
                            deployment_id: SqlUuid::new(id2),
                            container_id: c1,
                            idx: 0,
                        },
                        DeploymentContainer {
                            deployment_id: SqlUuid::new(id2),
                            container_id: c2,
                            idx: 1,
                        },
                        DeploymentContainer {
                            deployment_id: SqlUuid::new(id4),
                            container_id: c3,
                            idx: 0,
                        },
                    ])
                    .execute(writer)?;

                insert_into(deployment_missing_containers::table)
                    .values(&[
                        DeploymentMissingContainer {
                            deployment_id: SqlUuid::new(id3),
                            container_id: m1,
                            idx: 0,
                        },
                        DeploymentMissingContainer {
                            deployment_id: SqlUuid::new(id4),
                            container_id: m2,
                            idx: 1,
                        },
                        DeploymentMissingContainer {
                            deployment_id: SqlUuid::new(id4),
                            container_id: m3,
                            idx: 2,
                        },
                    ])
                    .execute(writer)?;

                Ok(())
            })
            .await
            .unwrap();

        let summaries = load_deployment_summaries(&config).await.unwrap();
        assert_eq!(
            summaries,
            vec![
                DeploymentSummary {
                    deployment: d1,
                    containers: 0,
                },
                DeploymentSummary {
                    deployment: d2,
                    containers: 2,
                },
                DeploymentSummary {
                    deployment: d3,
                    containers: 1,
                },
                DeploymentSummary {
                    deployment: d4,
                    containers: 3,
                },
            ]
        );
    }

    #[tokio::test]
    async fn load_deployments_reads_all_statuses_from_db() {
        let dir = TempDir::new().unwrap();
        let config = config_with_store(&dir);

        let id1 = Uuid::parse_str("10000000-0000-0000-0000-000000000001").unwrap();
        let id2 = Uuid::parse_str("20000000-0000-0000-0000-000000000002").unwrap();
        let id3 = Uuid::parse_str("30000000-0000-0000-0000-000000000003").unwrap();
        let id4 = Uuid::parse_str("40000000-0000-0000-0000-000000000004").unwrap();

        let expected = vec![
            DeploymentModel {
                id: SqlUuid::new(id1),
                status: DeploymentStatus::Received,
            },
            DeploymentModel {
                id: SqlUuid::new(id2),
                status: DeploymentStatus::Stopped,
            },
            DeploymentModel {
                id: SqlUuid::new(id3),
                status: DeploymentStatus::Started,
            },
            DeploymentModel {
                id: SqlUuid::new(id4),
                status: DeploymentStatus::Deleted,
            },
        ];

        // Insert out of order to verify ordering by id ascending
        seed_deployments(
            &dir,
            vec![expected[2], expected[0], expected[3], expected[1]],
        )
        .await;

        let loaded = load_deployments(&config).await.unwrap();
        assert_eq!(loaded, expected);
    }

    #[tokio::test]
    async fn purge_empty_db_skips_requests_and_token() {
        let dir = TempDir::new().unwrap();
        let config = config_with_store(&dir);
        seed_deployments(&dir, Vec::new()).await;

        let cmd = Purge {
            astarte: AstarteArgs {
                astarte_url: None,
                realm: None,
                device_id: None,
                token: None,
            },
        };

        cmd.run(&config).await.unwrap();
    }

    #[tokio::test]
    async fn purge_sends_delete_command_for_each_deployment() {
        install_crypto_provider();
        let dir = TempDir::new().unwrap();
        let server = MockServer::start_async().await;

        let id1 = Uuid::parse_str("04bf491c-af94-4e9d-813f-ebeebfb856a6").unwrap();
        let id2 = Uuid::parse_str("6a9b6d3c-4894-4fd0-af1d-44b326282c19").unwrap();
        let id3 = Uuid::parse_str("8b9c1a2d-5123-4abc-9def-1234567890ab").unwrap();
        let id4 = Uuid::parse_str("c1d2e3f4-1111-2222-3333-444455556666").unwrap();

        seed_deployments(
            &dir,
            vec![
                DeploymentModel {
                    id: SqlUuid::new(id1),
                    status: DeploymentStatus::Received,
                },
                DeploymentModel {
                    id: SqlUuid::new(id2),
                    status: DeploymentStatus::Stopped,
                },
                DeploymentModel {
                    id: SqlUuid::new(id3),
                    status: DeploymentStatus::Started,
                },
                DeploymentModel {
                    id: SqlUuid::new(id4),
                    status: DeploymentStatus::Deleted,
                },
            ],
        )
        .await;

        let config = config_with_store_and_astarte(&dir, &server, "cfg-realm", "cfg-dev");

        let mut mocks = Vec::new();
        for id in [id1, id2, id3, id4] {
            let expected_path = format!(
                "/appengine/v1/cfg-realm/devices/cfg-dev/interfaces/{DEPLOYMENT_COMMAND_INTERFACE}/{id}/command"
            );
            let mock = server
                .mock_async(|when, then| {
                    when.method(POST)
                        .path(expected_path)
                        .header("authorization", "Bearer cfg-token")
                        .json_body(serde_json::json!({ "data": "Delete" }));
                    then.status(200)
                        .json_body(serde_json::json!({ "data": {} }));
                })
                .await;
            mocks.push(mock);
        }

        let cmd = Purge {
            astarte: AstarteArgs {
                astarte_url: None,
                realm: None,
                device_id: None,
                token: Some("cfg-token".to_string()),
            },
        };

        cmd.run(&config).await.unwrap();
        for mock in mocks {
            mock.assert_async().await;
        }

        // Verify CLI overrides take precedence over config values
        let override_server = MockServer::start_async().await;
        let mut override_mocks = Vec::new();
        for id in [id1, id2, id3, id4] {
            let expected_path = format!(
                "/appengine/v1/override-realm/devices/override-dev/interfaces/{DEPLOYMENT_COMMAND_INTERFACE}/{id}/command"
            );
            let mock = override_server
                .mock_async(|when, then| {
                    when.method(POST)
                        .path(expected_path)
                        .header("authorization", "Bearer override-token")
                        .json_body(serde_json::json!({ "data": "Delete" }));
                    then.status(200)
                        .json_body(serde_json::json!({ "data": {} }));
                })
                .await;
            override_mocks.push(mock);
        }

        let override_cmd = Purge {
            astarte: AstarteArgs {
                astarte_url: Some(Url::parse(&override_server.base_url()).unwrap()),
                realm: Some("override-realm".to_string()),
                device_id: Some("override-dev".to_string()),
                token: Some("override-token".to_string()),
            },
        };

        override_cmd.run(&config).await.unwrap();
        for mock in override_mocks {
            mock.assert_async().await;
        }
    }

    #[tokio::test]
    async fn purge_returns_error_on_http_failure() {
        install_crypto_provider();
        let dir = TempDir::new().unwrap();
        let server = MockServer::start_async().await;
        let id = Uuid::parse_str("04bf491c-af94-4e9d-813f-ebeebfb856a6").unwrap();

        seed_deployments(
            &dir,
            vec![DeploymentModel {
                id: SqlUuid::new(id),
                status: DeploymentStatus::Started,
            }],
        )
        .await;

        let config = config_with_store_and_astarte(&dir, &server, "test", "dev-123");

        let mock = server
            .mock_async(|when, then| {
                when.method(POST).path(format!(
                    "/appengine/v1/test/devices/dev-123/interfaces/{DEPLOYMENT_COMMAND_INTERFACE}/{id}/command"
                ));
                then.status(400)
                    .json_body(serde_json::json!({ "errors": { "detail": "Bad request" } }));
            })
            .await;

        let cmd = Purge {
            astarte: AstarteArgs {
                astarte_url: None,
                realm: None,
                device_id: None,
                token: Some("test-token".to_string()),
            },
        };

        let err = cmd.run(&config).await.unwrap_err();
        assert!(err.to_string().contains("400 Bad Request"));
        mock.assert_async().await;
    }
}
