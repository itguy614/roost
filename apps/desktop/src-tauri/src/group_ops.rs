use std::{path::Path, time::Duration};

use roost_core::{GroupId, ProjectId, Revision};
use roost_ipc::{
    Client, ClientError, NOT_FOUND,
    groups::{
        CreateGroupParams, DeleteGroupParams, GroupDetails, GroupLaunchParams, GroupLifecycle,
        GroupMembershipParams, GroupOptions, GroupOutcome, GroupParams, GroupProjectLaunch,
        GroupStopParams, UpdateGroupParams,
    },
    mutations::ReceiptParams,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    BridgeError,
    project_ops::{self, ActionError},
};

const MAX_LAUNCH_MEMBERS: usize = 32;
const PREPARATION_DEADLINE: Duration = Duration::from_secs(35);

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    #[serde(rename = "group_create")]
    Create { name: String },
    #[serde(rename = "group_rename")]
    Rename {
        id: GroupId,
        revision: Revision,
        name: String,
    },
    #[serde(rename = "group_delete")]
    Delete { id: GroupId, revision: Revision },
    #[serde(rename = "group_membership")]
    Membership {
        id: GroupId,
        revision: Revision,
        project_id: ProjectId,
        attach: bool,
    },
    #[serde(rename = "group_lifecycle")]
    Lifecycle {
        id: GroupId,
        revision: Revision,
        operation: Operation,
        members: Vec<ProjectId>,
        horizon: Vec<ProjectId>,
    },
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Operation {
    Start,
    Restart,
    Stop,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    operation_id: Uuid,
    pub(crate) group_id: GroupId,
    outcomes: Vec<Outcome>,
}

#[derive(Serialize)]
struct Outcome {
    id: ProjectId,
    #[serde(flatten)]
    result: OutcomeState,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum OutcomeState {
    Accepted { workers: bool, scheduler: bool },
    Unchanged,
    Failed { reason: &'static str },
}

pub(crate) struct Request {
    wire: ReceiptParams,
    lifecycle: bool,
    unavailable_php: Vec<ProjectId>,
}

impl Request {
    pub(crate) fn key(&self) -> Uuid {
        self.wire.operation_id
    }

    pub(crate) async fn prepare(
        state: &Path,
        action: Action,
        key: Uuid,
    ) -> Result<Self, ActionError> {
        let idempotency_key = Some(key);
        let mut unavailable_php = Vec::new();
        let (method, params, lifecycle) = match action {
            Action::Create { name } => (
                "group.create",
                serde_json::to_value(CreateGroupParams {
                    name,
                    options: GroupOptions::default(),
                    idempotency_key,
                }),
                false,
            ),
            Action::Rename { id, revision, name } => {
                let group = checked_group(state, id, revision).await?.group;
                (
                    "group.update",
                    serde_json::to_value(UpdateGroupParams {
                        id,
                        expected_revision: revision,
                        name,
                        options: GroupOptions {
                            root_path: group.root_path,
                            watch_rules: group.watch_rules,
                            shared_paths: group.shared_paths,
                        },
                        idempotency_key,
                    }),
                    false,
                )
            }
            Action::Delete { id, revision } => (
                "group.delete",
                serde_json::to_value(DeleteGroupParams {
                    id,
                    expected_revision: revision,
                    idempotency_key,
                }),
                false,
            ),
            Action::Membership {
                id,
                revision,
                project_id,
                attach,
            } => (
                if attach {
                    "group.addProject"
                } else {
                    "group.removeProject"
                },
                serde_json::to_value(GroupMembershipParams {
                    id,
                    project_id,
                    expected_revision: revision,
                    idempotency_key,
                }),
                false,
            ),
            Action::Lifecycle {
                id,
                revision,
                operation,
                mut members,
                horizon,
            } => {
                let group = checked_group(state, id, revision).await?;
                let mut current: Vec<_> = group
                    .members
                    .iter()
                    .map(|member| member.project.id)
                    .collect();
                current.sort_unstable_by_key(|id| id.0);
                members.sort_unstable_by_key(|id| id.0);
                if members != current || members.is_empty() {
                    return Err(ActionError::Rejected { reason: "conflict" });
                }
                if matches!(operation, Operation::Stop) {
                    (
                        "group.stop",
                        serde_json::to_value(GroupStopParams {
                            id,
                            expected_revision: Some(revision),
                            idempotency_key,
                        }),
                        true,
                    )
                } else {
                    if members.len() > MAX_LAUNCH_MEMBERS
                        || horizon.iter().any(|id| !members.contains(id))
                    {
                        return Err(ActionError::Rejected {
                            reason: "group_limit",
                        });
                    }
                    // Resolve one provider at a time. The whole preparation stays shorter
                    // than the first ticket's lifetime. Recheck all executable identities
                    // together at the submission boundary.
                    let prepared = tokio::time::timeout(PREPARATION_DEADLINE, async {
                        let mut prepared = Vec::with_capacity(members.len());
                        for id in members {
                            match project_ops::prepare(state, id, None).await {
                                Ok(runtime) => prepared.push((id, runtime)),
                                Err(BridgeError::Unsupported | BridgeError::Incompatible) => {
                                    return Err(ActionError::Rejected {
                                        reason: "group_compatibility",
                                    });
                                }
                                Err(_) => unavailable_php.push(id),
                            }
                        }
                        Ok(prepared)
                    })
                    .await
                    .map_err(|_| ActionError::Rejected {
                        reason: "group_preparation_timeout",
                    })??;
                    let launches = prepared
                        .iter()
                        .map(|(id, runtime)| {
                            let (php, fence) = runtime.runtime(*id, runtime.ticket())?;
                            Ok(GroupProjectLaunch {
                                id: *id,
                                php: php.to_owned(),
                                fence: Some(fence.clone()),
                                allow_horizon: horizon.contains(id),
                            })
                        })
                        .collect::<Result<Vec<_>, ActionError>>()?;
                    (
                        if matches!(operation, Operation::Start) {
                            "group.start"
                        } else {
                            "group.restart"
                        },
                        serde_json::to_value(GroupLaunchParams {
                            id,
                            expected_revision: revision,
                            launches,
                            idempotency_key,
                        }),
                        true,
                    )
                }
            }
        };
        Ok(Self {
            wire: ReceiptParams {
                operation_id: key,
                method: method.into(),
                params: params.map_err(|_| ActionError::Rejected {
                    reason: "validation",
                })?,
            },
            lifecycle,
            unavailable_php,
        })
    }

    pub(crate) async fn submit(&self, state: &Path) -> Result<Receipt, ActionError> {
        let reply = project_ops::submit(state, &self.wire)
            .await
            .map_err(|error| {
                if self.lifecycle
                    && matches!(
                        error,
                        ActionError::Rejected {
                            reason: "incompatible_arguments"
                        } | ActionError::Connection {
                            fault: BridgeError::Unsupported
                        }
                    )
                {
                    // The bridge provides the typed arguments. A daemon without the newer
                    // fields can reject them. A desktop attempt always keeps its guards.
                    return ActionError::Rejected {
                        reason: "group_compatibility",
                    };
                }
                error
            })?;
        self.decode(reply)
    }

    pub(crate) async fn recover(&self, state: &Path) -> Result<Option<Receipt>, ActionError> {
        project_ops::recover(state, &self.wire)
            .await?
            .map(|reply| self.decode(reply))
            .transpose()
    }

    fn decode(&self, reply: roost_ipc::Mutation<Value>) -> Result<Receipt, ActionError> {
        if reply.operation_id != self.key() {
            return Err(ActionError::Uncertain);
        }
        let (group_id, outcomes) = if self.lifecycle {
            let result: GroupLifecycle =
                serde_json::from_value(reply.result).map_err(|_| ActionError::Uncertain)?;
            let outcomes = result
                .projects
                .into_iter()
                .map(|entry| {
                    let result = match entry.outcome {
                        GroupOutcome::Accepted { workers, scheduler } => {
                            OutcomeState::Accepted { workers, scheduler }
                        }
                        GroupOutcome::Unchanged => OutcomeState::Unchanged,
                        GroupOutcome::Failed { error } => {
                            let reason = if self.unavailable_php.contains(&entry.id) {
                                "php_unavailable"
                            } else {
                                match project_ops::action_error(ClientError::Rpc(error)) {
                                    ActionError::Rejected { reason } => reason,
                                    _ => "unavailable",
                                }
                            };
                            OutcomeState::Failed { reason }
                        }
                    };
                    Outcome {
                        id: entry.id,
                        result,
                    }
                })
                .collect();
            (result.id, outcomes)
        } else {
            let id = reply
                .result
                .get("id")
                .unwrap_or(&reply.result["group"]["id"]);
            (
                serde_json::from_value(id.clone()).map_err(|_| ActionError::Uncertain)?,
                Vec::new(),
            )
        };
        Ok(Receipt {
            operation_id: reply.operation_id,
            group_id,
            outcomes,
        })
    }
}

async fn checked_group(
    state: &Path,
    id: GroupId,
    revision: Revision,
) -> Result<GroupDetails, ActionError> {
    let mut client = Client::connect(state)
        .await
        .map_err(project_ops::connection_error)?;
    if !client.supports("group.get") {
        return Err(ActionError::Connection {
            fault: BridgeError::Unsupported,
        });
    }
    let details = client
        .get_group(&GroupParams { id })
        .await
        .map_err(|error| {
            if matches!(&error, ClientError::Rpc(rpc) if rpc.code == NOT_FOUND) {
                ActionError::Rejected {
                    reason: "not_found",
                }
            } else {
                // This lookup precedes any mutation, so an I/O error cannot be an uncertain commit.
                project_ops::connection_error(error)
            }
        })?;
    if details.group.revision != revision {
        return Err(ActionError::Rejected { reason: "conflict" });
    }
    Ok(details)
}
