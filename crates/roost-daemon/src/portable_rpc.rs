mod plan;
pub(super) mod setup;
mod source;

use std::path::PathBuf;

use roost_core::{ConfigOwner, DesiredState, Project, ProjectId};
use roost_ipc::{
    GetParams, Mutation, RpcError,
    config::{Applied, Apply, Detach, Effective, Outcome, Preview, Review, Source, Status, Target},
};
use roost_store::{Error as StoreError, Store};
use serde_json::{Value, json};

use crate::{
    DaemonService, decode, encode, internal_error, request_key, rpc, store_error,
    supervisor::Supervisor, worker_error,
};
use plan::Plan;
use source::Loaded;

pub(crate) enum Call {
    Get(GetParams),
    Validate(Target),
    Apply(Apply),
    Detach(Detach),
    Export(GetParams),
}

impl Call {
    pub(crate) fn decode(method: &str, value: Value) -> Result<Self, RpcError> {
        Ok(match method {
            "config.get" => Self::Get(decode(value)?),
            "config.validate" => Self::Validate(decode(value)?),
            "config.apply" => Self::Apply(decode(value)?),
            "config.detach" => Self::Detach(decode(value)?),
            "config.export" => Self::Export(decode(value)?),
            _ => return Err(RpcError::new(rpc::METHOD_NOT_FOUND, "method not available")),
        })
    }

    pub(crate) fn execute(self, service: &DaemonService) -> Result<Value, RpcError> {
        let store = Store::open_for_metric_writes(&service.db)
            .map_err(store_error)?
            .with_event_wake(service.feeds.event_wake.clone());
        match self {
            Self::Get(params) => {
                let current = snapshot(&store, params.id)?;
                let source = source_status(
                    source::load(&current.project.path).as_ref(),
                    current.attachment.source_hash.as_deref(),
                );
                encode(Status {
                    effective: current,
                    source,
                })
            }
            Self::Validate(target) => encode(preview(service, &store, target)?),
            Self::Apply(params) => apply(service, &store, params),
            Self::Detach(params) => detach(service, &store, params),
            Self::Export(params) => {
                encode(plan::export(snapshot(&store, params.id)?).map_err(conflict)?)
            }
        }
    }
}

fn project(store: &Store, id: ProjectId) -> Result<Project, StoreError> {
    store.get_project(id)?.ok_or(StoreError::NotFound)
}

fn effective(store: &Store, id: ProjectId) -> Result<Effective, StoreError> {
    let mut project = project(store, id)?;
    let workers = store.portable_workers(id)?;
    let scheduler = store.project_scheduler(id)?;
    let attachment = store.portable_attachment(id)?;
    let configuration_hash = source::digest(&serde_json::to_vec(&(
        &project,
        &workers,
        &scheduler,
        &attachment,
    ))?);
    project.desired_state = store.project_intent(id)?.desired();
    Ok(Effective {
        project,
        workers,
        scheduler,
        attachment,
        configuration_hash,
    })
}

fn snapshot(store: &Store, id: ProjectId) -> Result<Effective, RpcError> {
    store
        .transaction_read(|store| effective(store, id))
        .map_err(store_error)
}

fn source_status(loaded: Result<&Loaded, &Source>, applied: Option<&str>) -> Source {
    match loaded {
        Err(problem) => problem.clone(),
        Ok(file) => match applied {
            None => Source::Unattached {
                hash: file.hash.clone(),
            },
            Some(hash) if hash == file.hash => Source::Unchanged {
                hash: file.hash.clone(),
            },
            Some(_) => Source::Changed {
                hash: file.hash.clone(),
            },
        },
    }
}

fn review(
    service: &DaemonService,
    current: &Effective,
    file: &Loaded,
    plan: &Plan,
) -> Result<Review, RpcError> {
    let bytes = serde_json::to_vec(&(&current.configuration_hash, file.root, plan.changes()))
        .map_err(|_| internal_error())?;
    Ok(Review {
        daemon_id: service.daemon_id,
        revision: current.project.revision,
        source_hash: file.hash.clone(),
        configuration_hash: source::digest(&bytes),
    })
}

fn preview(service: &DaemonService, store: &Store, target: Target) -> Result<Preview, RpcError> {
    let (root, mut blockers, valid_root): (PathBuf, Vec<String>, bool) = match target {
        Target::Project { id } => {
            let project = project(store, id).map_err(store_error)?;
            let valid = project.validate_location().is_ok();
            let blockers = (!valid)
                .then(|| "invalid_project_root".to_owned())
                .into_iter()
                .collect();
            (project.path, blockers, valid)
        }
        Target::Root { ref path } if path.is_absolute() => {
            let candidate = Project::register(path).map_err(|_| invalid("invalid_project_root"))?;
            let duplicate = store
                .project_at_path(&candidate.path)
                .map_err(store_error)?
                .is_some();
            (
                candidate.path,
                duplicate
                    .then(|| "duplicate_root".to_owned())
                    .into_iter()
                    .collect(),
                true,
            )
        }
        Target::Root { .. } => return Err(invalid("invalid_project_root")),
    };
    let loaded = if valid_root {
        source::load(&root)
    } else {
        Err(Source::Invalid {
            reason: "invalid_project_root".into(),
            field: None,
        })
    };
    let current = match target {
        Target::Project { id } => Some(snapshot(store, id)?),
        Target::Root { .. } => None,
    };
    let mut response = Preview {
        root,
        root_identity: loaded.as_ref().ok().map(|file| {
            source::digest(&[file.root.0.to_le_bytes(), file.root.1.to_le_bytes()].concat())
        }),
        source: source_status(
            loaded.as_ref(),
            current
                .as_ref()
                .and_then(|c| c.attachment.source_hash.as_deref()),
        ),
        manifest: loaded.as_ref().ok().map(|file| file.manifest.clone()),
        effective: current,
        workers: vec![],
        review: None,
        blockers: vec![],
    };
    if let (Ok(file), Some(current)) = (loaded, response.effective.as_ref()) {
        match Plan::build(current, &file.manifest) {
            Ok(plan) => {
                if plan.changed {
                    let supervisor = service.workers.lock().map_err(|_| internal_error())?;
                    if let Err(error) = check_custody(&supervisor, store, current.project.id, true)
                    {
                        blockers.push(error_reason(&error));
                    }
                    if let Err(error) = check_watch_capacity(
                        store,
                        !current.project.watch_enabled && file.manifest.watch.enabled,
                    ) {
                        blockers.push(error_reason(&error));
                    }
                }
                response.workers = plan.changes();
                response.review = Some(review(service, current, &file, &plan)?);
            }
            Err(reason) => blockers.push(reason.into()),
        }
    }
    response.blockers = blockers;
    Ok(response)
}

fn error_reason(error: &RpcError) -> String {
    error
        .data
        .as_ref()
        .and_then(|data| data["reason"].as_str())
        .unwrap_or("temporarily_unavailable")
        .to_owned()
}

fn check_custody(
    supervisor: &Supervisor,
    store: &Store,
    id: ProjectId,
    allow_terminal: bool,
) -> Result<(), RpcError> {
    supervisor.validate_mutation().map_err(worker_error)?;
    if store.project_intent(id).map_err(store_error)?.desired() != DesiredState::Stopped {
        return Err(conflict("workers_running_intent"));
    }
    if store.scheduler_intent(id).map_err(store_error)?.desired() != DesiredState::Stopped {
        return Err(conflict("scheduler_running_intent"));
    }
    supervisor
        .validate_worker_config_change(store, id, allow_terminal)
        .map_err(|error| custody_error(error, "worker_cleanup_pending"))?;
    supervisor
        .validate_scheduler_config_change(store, id, allow_terminal)
        .map_err(|error| custody_error(error, "scheduler_cleanup_pending"))?;
    Ok(())
}

fn custody_error(error: crate::supervisor::Error, reason: &str) -> RpcError {
    if matches!(error, crate::supervisor::Error::Conflict(_)) {
        conflict(reason)
    } else {
        worker_error(error)
    }
}

fn check_watch_capacity(store: &Store, new_watch: bool) -> Result<(), RpcError> {
    if new_watch
        && store
            .list_projects()
            .map_err(store_error)?
            .iter()
            .filter(|project| project.watch_enabled)
            .count()
            >= roost_watch::MAX_PROJECTS
    {
        return Err(conflict("watch_capacity"));
    }
    Ok(())
}

fn clean_terminal(supervisor: &Supervisor, store: &Store, id: ProjectId) -> Result<(), RpcError> {
    supervisor.clean_previous(store, id).map_err(worker_error)?;
    supervisor
        .clean_previous_scheduler(store, id)
        .map_err(worker_error)
}

#[derive(Debug)]
struct MutationError(RpcError);

impl From<StoreError> for MutationError {
    fn from(error: StoreError) -> Self {
        Self(store_error(error))
    }
}

impl From<RpcError> for MutationError {
    fn from(error: RpcError) -> Self {
        Self(error)
    }
}

fn committed(
    store: &Store,
    method: &str,
    params: &impl serde::Serialize,
    key: uuid::Uuid,
) -> Result<Option<Value>, RpcError> {
    let original = serde_json::to_value(params).map_err(|_| internal_error())?;
    store
        .mutation_receipt(key, &json!([method, original]))
        .map_err(store_error)?
        .map(|result| {
            encode(Mutation {
                operation_id: key,
                result,
            })
        })
        .transpose()
}

fn reviewed_plan(
    service: &DaemonService,
    current: &Effective,
    file: &Loaded,
    expected: &Review,
) -> Result<Plan, RpcError> {
    if expected.daemon_id != service.daemon_id {
        return Err(conflict("stale_daemon"));
    }
    if expected.source_hash != file.hash {
        return Err(conflict("source_changed"));
    }
    let plan = Plan::build(current, &file.manifest).map_err(conflict)?;
    if review(service, current, file, &plan)? != *expected {
        return Err(conflict("configuration_changed"));
    }
    Ok(plan)
}

fn apply(service: &DaemonService, store: &Store, params: Apply) -> Result<Value, RpcError> {
    const METHOD: &str = "config.apply";
    if let Some(receipt) = committed(store, METHOD, &params, params.idempotency_key)? {
        return Ok(receipt);
    }
    let file = (|| {
        let project = project(store, params.id).map_err(store_error)?;
        project
            .validate_location()
            .map_err(|_| conflict("invalid_project_root"))?;
        source::load(&project.path).map_err(|source| {
            fail(
                rpc::CONFLICT,
                "portable source must be validated again",
                "source_unavailable",
                Some(source),
            )
        })
    })();
    let request = request_key(METHOD, &params)?;
    let supervisor = service.workers.lock().map_err(|_| internal_error())?;
    if let Some(receipt) = committed(store, METHOD, &params, params.idempotency_key)? {
        return Ok(receipt);
    }
    let file = file?;
    let current = snapshot(store, params.id)?;
    let plan = reviewed_plan(service, &current, &file, &params.review)?;
    if plan.changed {
        clean_terminal(&supervisor, store, params.id)?;
    }
    let mut publish = None;
    let (operation_id, result) = store
        .try_mutate::<_, MutationError>(Some(params.idempotency_key), &request, |store| {
            let current = effective(store, params.id)?;
            let plan = reviewed_plan(service, &current, &file, &params.review)?;
            let outcome = if plan.changed {
                check_custody(&supervisor, store, params.id, false)?;
                check_watch_capacity(
                    store,
                    !current.project.watch_enabled && file.manifest.watch.enabled,
                )?;
                let watch_changed = plan.watch_changed;
                plan.persist(store, file.hash.clone())?;
                publish = Some(watch_changed);
                Outcome::Applied
            } else if current.attachment.source_hash.as_deref() != Some(file.hash.as_str()) {
                let mut attachment = current.attachment;
                attachment.source_hash = Some(file.hash.clone());
                store.set_portable_attachment(params.id, &attachment)?;
                Outcome::SourceAcknowledged
            } else {
                Outcome::Unchanged
            };
            Ok(Applied {
                outcome,
                effective: effective(store, params.id)?,
            })
        })
        .map_err(|error| error.0)?;
    if let Some(watch_changed) = publish {
        publish_changes(service, &result.effective.project, watch_changed)?;
    }
    encode(Mutation {
        operation_id,
        result,
    })
}

fn detach(service: &DaemonService, store: &Store, params: Detach) -> Result<Value, RpcError> {
    const METHOD: &str = "config.detach";
    let request = request_key(METHOD, &params)?;
    let supervisor = service.workers.lock().map_err(|_| internal_error())?;
    if let Some(receipt) = committed(store, METHOD, &params, params.idempotency_key)? {
        return Ok(receipt);
    }
    let current = snapshot(store, params.id)?;
    require_attachment(&current, &params)?;
    clean_terminal(&supervisor, store, params.id)?;
    let (operation_id, result) = store
        .try_mutate::<_, MutationError>(Some(params.idempotency_key), &request, |store| {
            let mut current = effective(store, params.id)?;
            require_attachment(&current, &params)?;
            check_custody(&supervisor, store, params.id, false)?;
            current.project.config_owner = ConfigOwner::Local;
            current.attachment.source_hash = None;
            store.set_portable_attachment(params.id, &current.attachment)?;
            store.update_project(current.project)?;
            Ok(Applied {
                outcome: Outcome::Detached,
                effective: effective(store, params.id)?,
            })
        })
        .map_err(|error| error.0)?;
    encode(Mutation {
        operation_id,
        result,
    })
}

fn require_attachment(current: &Effective, params: &Detach) -> Result<(), RpcError> {
    if current.configuration_hash != params.configuration_hash {
        return Err(conflict("configuration_changed"));
    }
    if current.project.config_owner != ConfigOwner::File || current.attachment.source_hash.is_none()
    {
        return Err(conflict("not_attached"));
    }
    Ok(())
}

fn publish_changes(
    service: &DaemonService,
    project: &Project,
    watch_changed: bool,
) -> Result<(), RpcError> {
    if watch_changed {
        let mut revisions = service
            .watch_config_revisions
            .lock()
            .map_err(|_| internal_error())?;
        if project.watch_enabled {
            revisions.insert(project.id, project.revision);
        } else {
            revisions.remove(&project.id);
        }
    }
    service
        .snapshots
        .lock()
        .map_err(|_| internal_error())?
        .invalidate(project.id);
    service
        .queue_metrics
        .lock()
        .map_err(|_| internal_error())?
        .invalidate(project.id);
    Ok(())
}

pub(crate) fn conflict(reason: &str) -> RpcError {
    fail(
        rpc::CONFLICT,
        "portable configuration conflicts with current state",
        reason,
        None,
    )
}

fn invalid(reason: &str) -> RpcError {
    fail(
        rpc::INVALID_PARAMS,
        "portable configuration request is invalid",
        reason,
        None,
    )
}

fn fail(code: i32, message: &str, reason: &str, source: Option<Source>) -> RpcError {
    let mut error = RpcError::new(code, message);
    error.data = Some(json!({ "reason": reason, "source": source }));
    error
}
