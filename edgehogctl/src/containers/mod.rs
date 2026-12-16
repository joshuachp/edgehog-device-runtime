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

use clap::Subcommand;

use crate::config::EdgehogConfig;

use self::deployment::Deployment;

pub(crate) mod deployment;

#[derive(Debug, Clone, Subcommand)]
pub(crate) enum Containers {
    /// Container deployment commands
    Deployment {
        /// Deployment commands
        #[clap(subcommand)]
        command: Deployment,
    },
}

impl Containers {
    pub(crate) async fn run(self, config: &EdgehogConfig) -> eyre::Result<()> {
        match self {
            Containers::Deployment { command } => command.run(config).await,
        }
    }
}
