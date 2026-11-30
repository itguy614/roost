use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::PathBuf,
};

use roost_ipc::{
    Client, ClientError,
    config::{Apply, Detach, Review, Target},
    mutations::ReceiptParams,
};
use serde_json::Value;
use uuid::Uuid;

use crate::discovery::{parse_id, utf8};

pub enum Command {
    Get(roost_core::ProjectId),
    Validate(Target),
    Apply(Apply),
    Detach(Detach),
    Export(roost_core::ProjectId),
    Receipt(ReceiptParams),
}

impl Command {
    pub fn parse(args: &[OsString]) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let [noun, verb, rest @ ..] = args else {
            return Ok(None);
        };
        if noun != "config" {
            return Ok(None);
        }
        let command = match (utf8(verb)?, rest) {
            ("get", [id]) => Self::Get(parse_id(id)?),
            ("export", [id]) => Self::Export(parse_id(id)?),
            ("validate", [id]) => Self::Validate(Target::Project { id: parse_id(id)? }),
            ("validate", [flag, root]) if flag == "--root" => Self::Validate(Target::Root {
                path: std::path::absolute(PathBuf::from(root))?,
            }),
            ("apply", [id, review_flag, review_path, op_flag, op])
                if review_flag == "--review"
                    && (op_flag == "--operation-id" || op_flag == "--check-receipt") =>
            {
                let mut review_bytes = Vec::new();
                File::open(review_path)?
                    .take(8193)
                    .read_to_end(&mut review_bytes)?;
                if review_bytes.len() > 8192 {
                    return Err(io::Error::other("portable review file exceeds 8 KiB").into());
                }
                let review: Review = serde_json::from_slice(&review_bytes)?;
                let params = Apply {
                    id: parse_id(id)?,
                    review,
                    idempotency_key: Uuid::parse_str(utf8(op)?)?,
                };
                if op_flag == "--check-receipt" {
                    Self::Receipt(ReceiptParams {
                        method: "config.apply".into(),
                        operation_id: params.idempotency_key,
                        params: serde_json::to_value(params)?,
                    })
                } else {
                    Self::Apply(params)
                }
            }
            ("detach", [id, hash_flag, hash, op_flag, op])
                if hash_flag == "--configuration-hash"
                    && (op_flag == "--operation-id" || op_flag == "--check-receipt") =>
            {
                let params = Detach {
                    id: parse_id(id)?,
                    configuration_hash: utf8(hash)?.to_owned(),
                    idempotency_key: Uuid::parse_str(utf8(op)?)?,
                };
                if op_flag == "--check-receipt" {
                    Self::Receipt(ReceiptParams {
                        method: "config.detach".into(),
                        operation_id: params.idempotency_key,
                        params: serde_json::to_value(params)?,
                    })
                } else {
                    Self::Detach(params)
                }
            }
            _ => return Err(io::Error::other("invalid config command. See roost --help").into()),
        };
        Ok(Some(command))
    }

    pub async fn execute(self, client: &mut Client) -> Result<Value, Box<dyn std::error::Error>> {
        Ok(match self {
            Self::Get(id) => {
                serde_json::to_value(client.portable_config(id).await.map_err(config_error)?)?
            }
            Self::Validate(target) => serde_json::to_value(
                client
                    .validate_portable(&target)
                    .await
                    .map_err(config_error)?,
            )?,
            Self::Apply(params) => {
                serde_json::to_value(client.apply_portable(&params).await.map_err(config_error)?)?
            }
            Self::Detach(params) => serde_json::to_value(
                client
                    .detach_portable(&params)
                    .await
                    .map_err(config_error)?,
            )?,
            Self::Export(id) => {
                serde_json::to_value(client.export_portable(id).await.map_err(config_error)?)?
            }
            Self::Receipt(params) => serde_json::to_value(
                client
                    .mutation_receipt(&params)
                    .await
                    .map_err(config_error)?,
            )?,
        })
    }
}

pub(crate) fn config_error(error: ClientError) -> Box<dyn std::error::Error> {
    if let ClientError::Rpc(rpc) = &error
        && let Some(reason) = rpc.data.as_ref().and_then(|data| data["reason"].as_str())
    {
        return io::Error::other(format!("{rpc}: {reason}")).into();
    }
    error.into()
}
