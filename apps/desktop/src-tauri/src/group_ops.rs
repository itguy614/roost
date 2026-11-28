use std::{path::Path, time::Duration};

use roost_core::{GroupId, ProjectId, Revision};
use roost_ipc::{
    Client, ClientError, NOT_FOUND,
    groups::{
        CreateGroupParams, DeleteGroupParams, GroupDetails, GroupLaunchParams, GroupLifecycle,
        GroupMember, GroupMembershipParams, GroupOptions, GroupOutcome, GroupParams,
        GroupProjectLaunch, GroupStopParams, UpdateGroupParams,
    },
    mutations::ReceiptParams,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    BridgeError,
    project_ops::{self, ActionError, PreparationError},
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

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PreparationOutcome {
    id: ProjectId,
    reason: &'static str,
}

pub(crate) struct Request {
    wire: ReceiptParams,
    lifecycle: bool,
    preparation: Vec<PreparationOutcome>,
    launch_client: Option<Client>,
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
        let mut preparation = Vec::new();
        let mut launch_client = None;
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
                let mut client = Client::connect(state)
                    .await
                    .map_err(project_ops::connection_error)?;
                let group = checked_group(&mut client, id, revision).await?.group;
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
                let mut client = Client::connect(state)
                    .await
                    .map_err(project_ops::connection_error)?;
                let group = checked_group(&mut client, id, revision).await?;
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
                    let method = if matches!(operation, Operation::Start) {
                        "group.start"
                    } else {
                        "group.restart"
                    };
                    let launches = prepare_launches(
                        &mut client,
                        method,
                        &group.members,
                        &horizon,
                        &mut preparation,
                    )
                    .await?;
                    // This connection cannot silently reconnect to a different daemon
                    // between the preparation reads and the guarded write.
                    launch_client = Some(client);
                    (
                        method,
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
            preparation,
            launch_client,
        })
    }

    pub(crate) async fn submit(&mut self, state: &Path) -> Result<Receipt, ActionError> {
        let reply = if matches!(self.wire.method.as_str(), "group.start" | "group.restart") {
            let mut client = self.launch_client.take().ok_or(ActionError::Uncertain)?;
            project_ops::submit_on(&mut client, &self.wire).await
        } else {
            project_ops::submit(state, &self.wire).await
        }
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
                            let failure = self.preparation.iter().find(|item| {
                                item.id == entry.id && item.reason.starts_with("php_")
                            });
                            let reason = if let Some(failure) = failure {
                                failure.reason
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

async fn prepare_launches(
    client: &mut Client,
    method: &str,
    members: &[GroupMember],
    horizon: &[ProjectId],
    outcomes: &mut Vec<PreparationOutcome>,
) -> Result<Vec<GroupProjectLaunch>, ActionError> {
    fn aborted(
        reason: &'static str,
        members: &[GroupMember],
        outcomes: &[PreparationOutcome],
    ) -> ActionError {
        let outcomes = members
            .iter()
            .map(|member| {
                let id = member.project.id;
                outcomes
                    .iter()
                    .find(|item| item.id == id)
                    .cloned()
                    .unwrap_or(PreparationOutcome {
                        id,
                        reason: "not_attempted",
                    })
            })
            .collect();
        ActionError::GroupPreparation { reason, outcomes }
    }

    if ![
        method,
        "mutation.receipt",
        "provider.resolvePhp",
        "project.launchFence",
    ]
    .into_iter()
    .all(|name| client.supports(name))
    {
        return Err(aborted("group_compatibility", members, outcomes));
    }

    let mut in_flight = None;
    let prepare = tokio::time::timeout(PREPARATION_DEADLINE, async {
        let mut runtimes = Vec::new();
        for member in members {
            let id = member.project.id;
            let reason = if member
                .launchable
                .is_some_and(|entry| !entry.workers && !entry.scheduler)
            {
                "no_enabled_services"
            } else {
                in_flight = Some(id);
                let result = project_ops::prepare_on(client, id, None).await;
                in_flight = None;
                match result {
                    Ok(runtime) => {
                        runtimes.push((id, runtime));
                        "prepared"
                    }
                    Err(PreparationError::Member(reason)) => reason,
                    Err(PreparationError::Batch(reason)) => {
                        outcomes.push(PreparationOutcome { id, reason });
                        return Err(reason);
                    }
                }
            };
            outcomes.push(PreparationOutcome { id, reason });
        }
        Ok(runtimes)
    })
    .await;

    let runtimes = match prepare {
        Ok(Ok(runtimes)) if !runtimes.is_empty() => runtimes,
        Ok(Ok(_)) => return Err(aborted("nothing_prepared", members, outcomes)),
        Ok(Err(reason)) => return Err(aborted(reason, members, outcomes)),
        Err(_) => {
            if let Some(id) = in_flight {
                outcomes.push(PreparationOutcome {
                    id,
                    reason: "group_preparation_timeout",
                });
            }
            return Err(aborted("group_preparation_timeout", members, outcomes));
        }
    };

    let mut launches = Vec::with_capacity(runtimes.len());
    let mut daemon = None;
    for (id, runtime) in runtimes {
        let Ok((php, fence)) = runtime.runtime(id, runtime.ticket()) else {
            if let Some(outcome) = outcomes.iter_mut().find(|item| item.id == id) {
                outcome.reason = "expired_launch";
            }
            return Err(aborted("expired_launch", members, outcomes));
        };
        if daemon
            .replace(fence.daemon_id)
            .is_some_and(|previous| previous != fence.daemon_id)
        {
            if let Some(outcome) = outcomes.iter_mut().find(|item| item.id == id) {
                outcome.reason = "preparation_daemon_changed";
            }
            return Err(aborted("preparation_daemon_changed", members, outcomes));
        }
        launches.push(GroupProjectLaunch {
            id,
            php: php.to_owned(),
            fence: Some(fence.clone()),
            allow_horizon: horizon.contains(&id),
        });
    }
    Ok(launches)
}

async fn checked_group(
    client: &mut Client,
    id: GroupId,
    revision: Revision,
) -> Result<GroupDetails, ActionError> {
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

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use roost_core::{Group, Project};
    use roost_ipc::{
        DISCOVERY_TIMEOUT, DISCOVERY_UNAVAILABLE, INVALID_PARAMS, MAX_REQUEST,
        endpoint::SOCKET_NAME, groups::GroupLaunchability, mutations::LaunchFence, read_frame,
        write_frame,
    };
    use serde_json::json;
    use tokio::{io::BufReader, net::UnixListener};

    use super::*;

    #[derive(Clone, Copy)]
    enum Fault {
        AllMembers,
        Interrupted,
        Changed,
        Replaced,
        CapabilityMissing,
        LegacyDecoder,
        Partial,
    }

    async fn exercise(fault: Fault) -> (ActionErrorOrReceipt, Vec<Value>) {
        let root = tempfile::tempdir_in("/private/tmp").unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let socket = root.path().join(SOCKET_NAME);
        let listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let members: Vec<_> = ["alpha", "beta"]
            .into_iter()
            .map(|name| {
                let directory = root.path().join(name);
                fs::create_dir(&directory).unwrap();
                fs::write(directory.join("artisan"), "").unwrap();
                GroupMember {
                    project: Project::register(&directory).unwrap(),
                    scheduler_desired_state: None,
                    launchable: (!matches!(fault, Fault::AllMembers)).then_some(
                        GroupLaunchability {
                            workers: true,
                            scheduler: false,
                        },
                    ),
                }
            })
            .collect();
        let ids = [members[0].project.id, members[1].project.id];
        let details = GroupDetails {
            group: Group::new("Fleet".into()).unwrap(),
            members,
        };
        let (id, revision) = (details.group.id, details.group.revision);
        let key = Uuid::new_v4();
        let server = tokio::spawn(async move {
            let mut channel = BufReader::new(listener.accept().await.unwrap().0);
            let mut seen = Vec::new();
            let daemon = Uuid::new_v4();
            let replacement = Uuid::new_v4();
            let mut fences = 0;
            while let Some(frame) = read_frame(&mut channel, MAX_REQUEST).await.unwrap() {
                let request: Value = serde_json::from_slice(&frame).unwrap();
                seen.push(request.clone());
                let project_id = request["params"]["id"].as_str();
                let first = project_id == Some(ids[0].0.to_string().as_str());
                let mut reply = match request["method"].as_str().unwrap() {
                    "daemon.hello" => {
                        let mut capabilities = vec![
                            "group.get",
                            "group.start",
                            "mutation.receipt",
                            "provider.resolvePhp",
                        ];
                        if !matches!(fault, Fault::CapabilityMissing) {
                            capabilities.push("project.launchFence");
                        }
                        json!({"result":{"protocol_version":1,"capabilities":capabilities}})
                    }
                    "group.get" => json!({"result":details}),
                    "project.launchFence" => {
                        fences += 1;
                        json!({"result":LaunchFence {
                            daemon_id: if !first && matches!(fault, Fault::Replaced) { replacement } else { daemon },
                            project_id: if first { ids[0] } else { ids[1] },
                            project_revision: if matches!(fault, Fault::Changed) && fences == 4 { Revision(2) } else { Revision(1) },
                            workers: vec![], scheduler: None,
                        }})
                    }
                    "provider.resolvePhp" if matches!(fault, Fault::Interrupted) && !first => break,
                    "provider.resolvePhp"
                        if matches!(fault, Fault::AllMembers)
                            || (matches!(fault, Fault::Partial) && first) =>
                    {
                        json!({"error":{"code":if first {DISCOVERY_UNAVAILABLE} else {DISCOVERY_TIMEOUT},"message":"fixture error"}})
                    }
                    "provider.resolvePhp" => {
                        json!({"result":{"path":"/usr/bin/true","source":"system"}})
                    }
                    "group.start" if matches!(fault, Fault::LegacyDecoder) => {
                        json!({"error":{"code":INVALID_PARAMS,"message":"invalid fields for this method"}})
                    }
                    "group.start" if matches!(fault, Fault::Partial) => json!({"result":{
                        "operation_id":key,
                        "result":{"id":id,"projects":[
                            {"id":ids[0],"status":"failed","error":{"code":INVALID_PARAMS,"message":"no PHP"}},
                            {"id":ids[1],"status":"accepted","workers":true,"scheduler":false}
                        ]}
                    }}),
                    method => panic!("unexpected request {method}"),
                };
                reply["jsonrpc"] = json!("2.0");
                reply["id"] = request["id"].clone();
                write_frame(channel.get_mut(), &serde_json::to_vec(&reply).unwrap())
                    .await
                    .unwrap();
            }
            seen
        });

        let action = Action::Lifecycle {
            id,
            revision,
            operation: Operation::Start,
            members: ids.to_vec(),
            horizon: vec![ids[1]],
        };
        let result = match Request::prepare(root.path(), action, key).await {
            Ok(mut request) => request
                .submit(root.path())
                .await
                .map(|receipt| serde_json::to_value(receipt).unwrap()),
            Err(error) => Err(error),
        };
        let requests = tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("fixture connection was not closed")
            .unwrap();
        (result, requests)
    }

    type ActionErrorOrReceipt = Result<Value, ActionError>;

    #[tokio::test]
    async fn failed_preparation_sends_no_mutation() {
        for (fault, expected, member_reasons) in [
            (
                Fault::AllMembers,
                "nothing_prepared",
                ["php_unavailable", "php_resolution_timeout"],
            ),
            (
                Fault::Interrupted,
                "preparation_disconnected",
                ["prepared", "preparation_disconnected"],
            ),
            (
                Fault::Changed,
                "configuration_changed",
                ["prepared", "configuration_changed"],
            ),
            (
                Fault::Replaced,
                "preparation_daemon_changed",
                ["prepared", "preparation_daemon_changed"],
            ),
            (
                Fault::CapabilityMissing,
                "group_compatibility",
                ["not_attempted", "not_attempted"],
            ),
        ] {
            let (result, sent) = exercise(fault).await;
            assert!(
                !sent
                    .iter()
                    .any(|request| request["method"] == "group.start")
            );
            let Err(ActionError::GroupPreparation { reason, outcomes }) = result else {
                panic!("expected a failed preparation");
            };
            assert_eq!(reason, expected);
            assert_eq!(
                outcomes
                    .iter()
                    .map(|outcome| outcome.reason)
                    .collect::<Vec<_>>(),
                member_reasons
            );
        }
    }

    #[tokio::test]
    async fn partial_preparation_keeps_member_errors_and_the_valid_fence() {
        let (result, sent) = exercise(Fault::Partial).await;
        let receipt = result.unwrap();
        assert_eq!(receipt["outcomes"][0]["reason"], "php_unavailable");
        assert_eq!(receipt["outcomes"][1]["status"], "accepted");
        let launch = &sent.last().unwrap()["params"]["launches"];
        assert_eq!(launch.as_array().unwrap().len(), 1);
        assert!(launch[0]["fence"]["daemon_id"].is_string());
        assert_eq!(launch[0]["allow_horizon"], true);
    }

    #[tokio::test]
    async fn legacy_decoder_rejection_never_falls_back_to_an_unguarded_mutation() {
        let (result, sent) = exercise(Fault::LegacyDecoder).await;
        assert!(matches!(
            result,
            Err(ActionError::Rejected {
                reason: "group_compatibility"
            })
        ));
        let mutations: Vec<_> = sent
            .iter()
            .filter(|request| request["method"] == "group.start")
            .collect();
        assert_eq!(mutations.len(), 1);
        let launches = mutations[0]["params"]["launches"].as_array().unwrap();
        assert_eq!(launches.len(), 2);
        assert!(
            launches
                .iter()
                .all(|launch| launch["fence"]["daemon_id"].is_string())
        );
    }
}
