use std::{ffi::OsString, io};

use crate::{
    discovery::{absolute_utf8, parse_id, selection_params, utf8},
    watch::revision,
};
use roost_core::WorkerProfileId;
use roost_ipc::{
    Client,
    discovery::ResolvePhpParams,
    logs::{Scope, Source},
    subscriptions::Position,
    workers::{
        AutostartParams, CrashParams, CreateWorkerParams, EditWorkerParams, LaunchParams,
        ProjectParams, RestartProfileParams, RestartWorkerParams, ScaleWorkerParams, StopParams,
        UpdateWorkerParams, WorkerOptions,
    },
};
use serde_json::Value;
use uuid::Uuid;

pub enum Command {
    Create(CreateWorkerParams),
    Update(UpdateWorkerParams),
    Edit(EditWorkerParams),
    Scale(ScaleWorkerParams),
    Profiles(ProjectParams),
    Processes(ProjectParams),
    RestartWorker(RestartWorkerParams),
    RestartProfile(RestartProfileParams),
    Logs(ProjectParams),
    ReadLogs(Scope, Position),
    Crashes(ProjectParams),
    Crash(CrashParams),
    Autostart(AutostartParams),
    Launch {
        php: ResolvePhpParams,
        restart: bool,
        allow_horizon: bool,
    },
    Stop(StopParams),
}

impl Command {
    pub fn parse(args: &[OsString]) -> io::Result<Option<Self>> {
        let [noun, verb, rest @ ..] = args else {
            return Ok(None);
        };
        let command = match (noun.to_str(), verb.to_str(), rest) {
            (Some("project"), Some("start" | "restart"), [id, options @ ..]) => {
                let (allow_horizon, options) = match options.split_last() {
                    Some((flag, rest)) if flag == "--allow-horizon" => (true, rest),
                    _ => (false, options),
                };
                let id = parse_id(id)?;
                let php = match options {
                    [path] if !path.to_string_lossy().starts_with("--") => ResolvePhpParams {
                        id,
                        provider: None,
                        php: Some(absolute_utf8(path)?),
                    },
                    options => selection_params(id, options)?,
                };
                Self::Launch {
                    php,
                    restart: verb == "restart",
                    allow_horizon,
                }
            }
            (Some("project"), Some("autostart"), [id, value]) => {
                let enabled = match value.to_str() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err(io::Error::other("autostart expects on or off")),
                };
                Self::Autostart(AutostartParams {
                    expected_revision: None,
                    id: parse_id(id)?,
                    enabled,
                    idempotency_key: Some(Uuid::new_v4()),
                })
            }
            (Some("worker"), Some("crash"), [action, id]) if action == "get" => {
                Self::Crash(CrashParams {
                    id: utf8(id)?
                        .parse()
                        .map_err(|_| io::Error::other("report ID must be a UUID"))?,
                })
            }
            (Some("worker"), Some("crashes"), [id]) => {
                Self::Crashes(ProjectParams { id: parse_id(id)? })
            }
            (Some("project"), Some("stop"), [id]) => Self::Stop(StopParams {
                id: parse_id(id)?,
                idempotency_key: Some(Uuid::new_v4()),
            }),
            (Some("process"), Some("restart"), [id, instance, flag, generation])
                if flag == "--generation" =>
            {
                Self::RestartWorker(RestartWorkerParams {
                    id: parse_id(id)?,
                    instance_id: utf8(instance)?
                        .parse()
                        .map_err(|_| io::Error::other("worker instance ID must be a UUID"))?,
                    generation: utf8(generation)?
                        .parse()
                        .map_err(|_| io::Error::other("worker generation must be an integer"))?,
                    idempotency_key: Some(Uuid::new_v4()),
                })
            }
            (Some("process"), Some("list"), [id]) => {
                Self::Processes(ProjectParams { id: parse_id(id)? })
            }
            (Some("log"), Some("tail"), [id]) => Self::Logs(ProjectParams { id: parse_id(id)? }),
            (Some("log"), Some("read"), [source, id, rest @ ..]) => {
                let source = match source.to_str() {
                    Some("workers") => Source::Workers,
                    Some("scheduler") => Source::Scheduler,
                    _ => return Err(io::Error::other("log source must be workers or scheduler")),
                };
                let position = match rest {
                    [] => Position::Recent,
                    [cursor] => Position::Resume {
                        cursor: utf8(cursor)?.to_owned(),
                    },
                    _ => return Err(io::Error::other("log read accepts one cursor")),
                };
                Self::ReadLogs(
                    Scope {
                        project_id: parse_id(id)?,
                        source,
                    },
                    position,
                )
            }

            (Some("worker"), Some("profile"), [action, project, id, flag, rev])
                if action == "restart" && flag == "--revision" =>
            {
                Self::RestartProfile(RestartProfileParams {
                    project_id: parse_id(project)?,
                    id: profile_id(id)?,
                    expected_revision: revision(rev)?,
                    idempotency_key: Some(Uuid::new_v4()),
                })
            }
            (Some("worker"), Some("profile"), [action, id]) if action == "list" => {
                Self::Profiles(ProjectParams { id: parse_id(id)? })
            }
            (
                Some("worker"),
                Some("profile"),
                [
                    action,
                    id,
                    rev_flag,
                    rev,
                    settings_flag,
                    settings,
                    extra @ ..,
                ],
            ) if matches!(action.to_str(), Some("update" | "edit"))
                && rev_flag == "--revision"
                && settings_flag == "--settings-json" =>
            {
                let params = UpdateWorkerParams {
                    id: profile_id(id)?,
                    expected_revision: revision(rev)?,
                    settings: serde_json::from_str(utf8(settings)?)
                        .map_err(|_| io::Error::other("invalid worker settings JSON"))?,
                    idempotency_key: Some(Uuid::new_v4()),
                };
                match (action.to_str(), extra) {
                    (Some("update"), []) => Self::Update(params),
                    (Some("edit"), rest)
                        if rest.is_empty() || matches!(rest, [flag] if flag == "--restart") =>
                    {
                        Self::Edit(EditWorkerParams {
                            id: params.id,
                            expected_revision: params.expected_revision,
                            settings: params.settings,
                            restart: !rest.is_empty(),
                            idempotency_key: params.idempotency_key,
                        })
                    }
                    _ => return Err(io::Error::other("invalid worker profile edit arguments")),
                }
            }
            (Some("worker"), Some("profile"), [action, id, count, rev_flag, rev])
                if action == "scale" && rev_flag == "--revision" =>
            {
                Self::Scale(ScaleWorkerParams {
                    id: profile_id(id)?,
                    expected_revision: revision(rev)?,
                    instances: utf8(count)?
                        .parse()
                        .map_err(|_| io::Error::other("instances must be a nonnegative integer"))?,
                    idempotency_key: Some(Uuid::new_v4()),
                })
            }
            (Some("worker"), Some("profile"), [action, id, name, connection, arguments @ ..])
                if action == "create" =>
            {
                let mut options = WorkerOptions::default();
                match arguments {
                    [flag, json] if flag == "--options-json" => {
                        options = serde_json::from_str(utf8(json)?)
                            .map_err(|_| io::Error::other("invalid worker options JSON"))?;
                    }
                    queues => {
                        options.queues = queues
                            .iter()
                            .map(|queue| utf8(queue).map(str::to_owned))
                            .collect::<io::Result<_>>()?;
                    }
                }
                Self::Create(CreateWorkerParams {
                    project_id: parse_id(id)?,
                    name: utf8(name)?.to_owned(),
                    connection: utf8(connection)?.to_owned(),
                    options,
                    idempotency_key: Some(Uuid::new_v4()),
                })
            }
            _ => return Ok(None),
        };
        Ok(Some(command))
    }

    pub async fn execute(self, client: &mut Client) -> Result<Value, Box<dyn std::error::Error>> {
        Ok(match self {
            Self::Create(params) => serde_json::to_value(client.create_worker(&params).await?)?,
            Self::Update(params) => serde_json::to_value(client.update_worker(&params).await?)?,
            Self::Edit(params) => serde_json::to_value(client.edit_worker(&params).await?)?,
            Self::Scale(params) => serde_json::to_value(client.scale_worker(&params).await?)?,
            Self::Profiles(params) => serde_json::to_value(client.list_profiles(&params).await?)?,
            Self::RestartProfile(params) => {
                serde_json::to_value(client.restart_profile(&params).await?)?
            }
            Self::RestartWorker(params) => {
                serde_json::to_value(client.restart_worker(&params).await?)?
            }
            Self::Processes(params) => serde_json::to_value(client.list_processes(&params).await?)?,
            Self::Autostart(params) => serde_json::to_value(client.set_autostart(&params).await?)?,
            Self::Crash(params) => serde_json::to_value(client.worker_crash(&params).await?)?,
            Self::Crashes(params) => serde_json::to_value(client.recent_crashes(&params).await?)?,
            Self::Logs(params) => serde_json::to_value(client.tail_logs(&params).await?)?,
            Self::ReadLogs(scope, position) => {
                serde_json::to_value(client.log_read(scope, position).await?)?
            }
            Self::Launch {
                php,
                restart,
                allow_horizon,
            } => {
                let (fence, path) = crate::discovery::prepare_launch(client, &php).await?;
                let params = LaunchParams {
                    fence,
                    id: php.id,
                    php: path,
                    allow_horizon,
                    idempotency_key: Some(Uuid::new_v4()),
                };
                let intent = if restart {
                    client.restart_project(&params).await?
                } else {
                    client.start_project(&params).await?
                };
                serde_json::to_value(intent)?
            }
            Self::Stop(params) => serde_json::to_value(client.stop_project(&params).await?)?,
        })
    }
}

fn profile_id(value: &OsString) -> io::Result<WorkerProfileId> {
    utf8(value)?
        .parse()
        .map(WorkerProfileId)
        .map_err(|_| io::Error::other("profile ID must be a UUID"))
}
