use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use roost_ipc::{
    Client,
    mutations::ReceiptParams,
    setup::{Discover, Draft, Finish, Inspect, METHODS, Reviewed, Root},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

use crate::{config::config_error, discovery::utf8};

pub enum Command {
    Inspect(Inspect),
    Discover(Discover),
    Review(Draft),
    Finish(Finish),
    Receipt(ReceiptParams),
}

impl Command {
    pub fn parse(args: &[OsString]) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let [project, setup, rest @ ..] = args else {
            return Ok(None);
        };
        if project != "project" || setup != "setup" {
            return Ok(None);
        }
        let command = match rest {
            [verb, path] if verb == "inspect" => Self::Inspect(Inspect {
                path: std::path::absolute(PathBuf::from(path))?,
            }),
            [verb, root, option, provider, consent]
                if verb == "discover"
                    && option == "--provider"
                    && consent == "--allow-bootstrap" =>
            {
                let provider = match utf8(provider)? {
                    "herd" => roost_core::PhpProvider::Herd,
                    "system" => roost_core::PhpProvider::System,
                    _ => return Err(io::Error::other("PHP provider must be herd or system").into()),
                };
                let root: Root = read_json(Path::new(root))?;
                Self::Discover(Discover {
                    root,
                    provider,
                    allow_bootstrap: true,
                })
            }
            [verb, draft] if verb == "review" => Self::Review(read_json(Path::new(draft))?),
            [verb, reviewed, option, uuid]
                if verb == "finish"
                    && (option == "--operation-id" || option == "--check-receipt") =>
            {
                let params = Finish {
                    reviewed: read_json::<Reviewed>(Path::new(reviewed))?,
                    idempotency_key: Uuid::parse_str(utf8(uuid)?)?,
                };
                if option == "--check-receipt" {
                    Self::Receipt(ReceiptParams {
                        method: METHODS[3].into(),
                        operation_id: params.idempotency_key,
                        params: serde_json::to_value(params)?,
                    })
                } else {
                    Self::Finish(params)
                }
            }
            _ => {
                return Err(
                    io::Error::other("invalid project setup command. See roost --help").into(),
                );
            }
        };
        Ok(Some(command))
    }

    pub async fn execute(self, client: &mut Client) -> Result<Value, Box<dyn std::error::Error>> {
        match self {
            Self::Inspect(params) => {
                encode(client.inspect_setup(&params).await.map_err(config_error)?)
            }
            Self::Discover(params) => {
                encode(client.discover_setup(&params).await.map_err(config_error)?)
            }
            Self::Review(params) => {
                encode(client.review_setup(&params).await.map_err(config_error)?)
            }
            Self::Finish(params) => {
                encode(client.finish_setup(&params).await.map_err(config_error)?)
            }
            Self::Receipt(params) => encode(
                client
                    .mutation_receipt(&params)
                    .await
                    .map_err(config_error)?,
            ),
        }
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((roost_ipc::MAX_REQUEST + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > roost_ipc::MAX_REQUEST {
        return Err(io::Error::other("project setup JSON file exceeds the request limit").into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn encode(value: impl Serialize) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::to_value(value)?)
}
