use std::{ffi::OsString, io, path::PathBuf};

use roost_core::{PhpProvider, Revision};
use roost_ipc::{
    Client, GetParams,
    mutations::ReceiptParams,
    projects::{CheckPhpParams, PhpConfiguration, UpdateProjectParams},
};
use serde_json::Value;
use uuid::Uuid;

use crate::discovery::{parse_id, utf8};

pub enum Command {
    Get(GetParams),
    Edit(UpdateProjectParams),
    Receipt(UpdateProjectParams),
    Check(CheckPhpParams),
}

impl Command {
    pub fn parse(args: &[OsString]) -> io::Result<Option<Self>> {
        let [noun, verb, id, options @ ..] = args else {
            return Ok(None);
        };
        if noun == "project" && verb == "get" && options.is_empty() {
            return Ok(Some(Self::Get(GetParams { id: parse_id(id)? })));
        }
        let check = noun == "provider" && verb == "check-php";
        if !(check || noun == "project" && verb == "edit") {
            return Ok(None);
        }
        let (options, include_info) = match options {
            [options @ .., flag] if check && flag == "--info" => (options, true),
            options => (options, false),
        };
        let id = parse_id(id)?;
        let mut revision = None;
        let mut name = None;
        let mut provider = None;
        let mut php_override = None;
        let mut operation_id = None;
        let mut receipt = false;
        for option in options.chunks(2) {
            let [flag, value] = option else {
                return Err(io::Error::other("expected a value after every option"));
            };
            let value = utf8(value)?;
            match utf8(flag)? {
                "--revision" if revision.is_none() => {
                    revision = Some(Revision(
                        value
                            .parse()
                            .map_err(|_| io::Error::other("invalid project revision"))?,
                    ));
                }
                "--name" if !check && name.is_none() => name = Some(value.to_owned()),
                "--provider" if provider.is_none() => {
                    provider = Some(match value {
                        "herd" => PhpProvider::Herd,
                        "system" => PhpProvider::System,
                        _ => return Err(io::Error::other("provider must be herd or system")),
                    });
                }
                "--php" if php_override.is_none() => php_override = Some(PathBuf::from(value)),
                flag @ ("--operation-id" | "--check-receipt")
                    if !check && operation_id.is_none() =>
                {
                    operation_id = Some(
                        Uuid::parse_str(value)
                            .map_err(|_| io::Error::other("operation ID must be a UUID"))?,
                    );
                    receipt = flag == "--check-receipt";
                }
                _ => {
                    return Err(io::Error::other(
                        "unknown or repeated project setting option",
                    ));
                }
            }
        }
        let expected_revision =
            revision.ok_or_else(|| io::Error::other("--revision is required"))?;
        if provider.is_none() && php_override.is_some() {
            return Err(io::Error::other("--php requires --provider"));
        }
        let php = provider.map(|provider| PhpConfiguration {
            provider,
            php_override,
        });
        if check {
            return Ok(Some(Self::Check(CheckPhpParams {
                id,
                expected_revision,
                php,
                include_info,
            })));
        }
        if name.is_none() && php.is_none() {
            return Err(io::Error::other("specify --name, --provider, or both"));
        }
        let params = UpdateProjectParams {
            id,
            expected_revision,
            name,
            php,
            idempotency_key: Some(operation_id.unwrap_or_else(Uuid::new_v4)),
        };
        Ok(Some(if receipt {
            Self::Receipt(params)
        } else {
            Self::Edit(params)
        }))
    }

    pub async fn execute(self, client: &mut Client) -> Result<Value, Box<dyn std::error::Error>> {
        Ok(match self {
            Self::Get(params) => serde_json::to_value(client.get_project(&params).await?)?,
            Self::Edit(params) => serde_json::to_value(client.update_project(&params).await?)?,
            Self::Receipt(params) => serde_json::to_value(
                client
                    .mutation_receipt(&ReceiptParams {
                        operation_id: params.idempotency_key.expect("project edit UUID"),
                        method: "project.update".into(),
                        params: serde_json::to_value(&params)?,
                    })
                    .await?,
            )?,
            Self::Check(params) => serde_json::to_value(client.check_php(&params).await?)?,
        })
    }
}
