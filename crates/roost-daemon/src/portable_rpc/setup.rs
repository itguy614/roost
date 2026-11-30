use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Duration, Instant},
};

use roost_core::{
    Project, ProjectId,
    portable::{Manifest, Php, Scheduler, Watch},
};
use roost_ipc::{
    Mutation, RpcError,
    config::{Effective, Source},
    setup::{
        Candidate, Discover, Discovery, Draft, Fence, Finish, Horizon, Inspect, METHODS, Preview,
        ReviewWarning, Reviewed, Root, Settings, SourceObservation,
    },
};
use roost_providers::Resolver;
use roost_store::Store;
use serde_json::Value;
use uuid::Uuid;

use super::{
    MutationError, committed, conflict, effective, plan::Plan, publish_changes, source,
    source_status,
};
use crate::{
    DaemonService, decode, encode, internal_error, request_key, rpc, shared_watch_root,
    store_error, supervisor, worker_error,
};

pub(crate) enum Call {
    Inspect(Inspect),
    Discover(Discover),
    Review(Draft),
    Finish(Finish),
}

impl Call {
    pub(crate) fn decode(method: &str, value: Value) -> Result<Self, RpcError> {
        Ok(match method {
            "project.setup.inspect" => Self::Inspect(decode(value)?),
            "project.setup.discover" => Self::Discover(decode(value)?),
            "project.setup.review" => Self::Review(decode(value)?),
            "project.setup.finish" => Self::Finish(decode(value)?),
            _ => return Err(RpcError::new(rpc::METHOD_NOT_FOUND, "method not available")),
        })
    }

    pub(crate) fn needs_probe(&self) -> bool {
        matches!(self, Self::Discover(_))
    }

    pub(crate) fn execute(
        self,
        service: &DaemonService,
        started: Instant,
    ) -> Result<Value, RpcError> {
        let store = Store::open_for_metric_writes(&service.db).map_err(store_error)?;
        match self {
            Self::Inspect(params) => encode(inspect(&store, &params.path)?),
            Self::Discover(params) => encode(discover(&store, params, started)?),
            Self::Review(draft) => {
                let plan = SetupPlan::prepare(&store, &draft)?;
                let fence = plan.fence(service, &draft)?;
                let mut warnings = vec![ReviewWarning::RuntimeUnverified];
                if !plan.manifest.workers.is_empty() {
                    warnings.push(ReviewWarning::WorkerConnectionsUnverified);
                }
                if !plan
                    .manifest
                    .workers
                    .iter()
                    .any(|worker| worker.enabled && worker.instances > 0)
                    && !plan
                        .manifest
                        .scheduler
                        .as_ref()
                        .is_some_and(|scheduler| scheduler.enabled)
                {
                    warnings.push(ReviewWarning::NoServicesConfigured);
                }
                encode(Preview {
                    effective: plan.manifest,
                    reviewed: Reviewed { draft, fence },
                    warnings,
                })
            }
            Self::Finish(params) => finish(service, &store, params),
        }
    }
}

fn register_candidate(path: &Path) -> Result<Project, RpcError> {
    if !path.is_absolute() {
        return Err(invalid("invalid_project_root"));
    }
    Project::register(path).map_err(|_| invalid("invalid_project_root"))
}

fn stamp(project: &Project) -> Result<(u64, u64), RpcError> {
    project
        .validate_location()
        .map_err(|_| conflict("root_changed"))?;
    let metadata = fs::symlink_metadata(&project.path).map_err(|_| conflict("root_changed"))?;
    if !metadata.is_dir() {
        return Err(conflict("root_changed"));
    }
    Ok((metadata.dev(), metadata.ino()))
}

fn identity(stamp: (u64, u64)) -> String {
    source::digest(&[stamp.0.to_le_bytes(), stamp.1.to_le_bytes()].concat())
}

fn verify_root(project: &Project, root: &Root) -> Result<(u64, u64), RpcError> {
    let observed = stamp(project)?;
    if project.path != root.path || identity(observed) != root.identity {
        return Err(conflict("root_changed"));
    }
    Ok(observed)
}

fn existing(store: &Store, path: &Path) -> Result<Option<ProjectId>, RpcError> {
    Ok(store
        .project_at_path(path)
        .map_err(store_error)?
        .map(|project| project.id))
}

fn ensure_unregistered(store: &Store, path: &Path) -> Result<(), RpcError> {
    if let Some(id) = existing(store, path)? {
        let mut error = conflict("duplicate_root");
        error.data = Some(serde_json::json!({ "reason": "duplicate_root", "project_id": id }));
        return Err(error);
    }
    if shared_watch_root(store, path).map_err(store_error)? {
        return Err(conflict("shared_watch_root"));
    }
    Ok(())
}

fn inspect(store: &Store, path: &Path) -> Result<Candidate, RpcError> {
    let project = register_candidate(path)?;
    let observed = stamp(&project)?;
    let loaded = read_source(&project, observed)?;
    let source = source_status(loaded.as_ref(), None);
    let existing_project = existing(store, &project.path)?;
    let mut blockers = Vec::new();
    if existing_project.is_some() {
        blockers.push("duplicate_root".into());
    }
    if shared_watch_root(store, &project.path).map_err(store_error)? {
        blockers.push("shared_watch_root".into());
    }
    Ok(Candidate {
        root: Root {
            path: project.path,
            identity: identity(observed),
        },
        name: project.name,
        preferred_provider: project.provider,
        providers: roost_providers::PROVIDERS.to_vec(),
        existing_project,
        blockers,
        source,
        portable: loaded.ok().map(|file| file.manifest),
    })
}

fn read_source(
    project: &Project,
    observed: (u64, u64),
) -> Result<Result<source::Loaded, Source>, RpcError> {
    let loaded = source::load(&project.path);
    if loaded.as_ref().is_ok_and(|file| file.root != observed) || stamp(project)? != observed {
        return Err(conflict("root_changed"));
    }
    Ok(loaded)
}

fn checked_source(
    project: &Project,
    observed: (u64, u64),
    expected: &SourceObservation,
) -> Result<Result<source::Loaded, Source>, RpcError> {
    let loaded = read_source(project, observed)?;
    if SourceObservation::from(&source_status(loaded.as_ref(), None)) != *expected {
        return Err(conflict("source_changed"));
    }
    Ok(loaded)
}

fn discover(store: &Store, params: Discover, started: Instant) -> Result<Discovery, RpcError> {
    if !params.allow_bootstrap {
        return Err(invalid("discovery_consent_required"));
    }
    let project = register_candidate(&params.root.path).map_err(|_| conflict("root_changed"))?;
    let observed = verify_root(&project, &params.root)?;
    ensure_unregistered(store, &project.path)?;
    let directory =
        roost_process::ProbeDirectory::open(&project.path).map_err(|_| conflict("root_changed"))?;
    if directory.identity().map_err(|_| conflict("root_changed"))? != observed {
        return Err(conflict("root_changed"));
    }
    let deadline = started + Duration::from_millis(4500);
    let resolver = Resolver::default();
    let runtime = if Instant::now() + Duration::from_millis(1450) < deadline {
        resolver.resolve_candidate(
            &project,
            params.provider,
            &directory,
            Instant::now() + Duration::from_millis(1450),
        )
    } else {
        return Err(conflict("discovery_deadline"));
    };
    let mut discovery = Discovery {
        runtime: None,
        php_version: None,
        laravel_version: None,
        connections: None,
        default_queue: None,
        recommended_connection: None,
        suggestions: None,
        horizon: Horizon::Unknown,
        problem: None,
    };
    match runtime {
        Ok(runtime) => {
            if stamp(&project)? != observed {
                return Err(conflict("root_changed"));
            }
            match roost_providers::discover_candidate_connections(
                &resolver,
                &project,
                &runtime,
                &directory,
                deadline.min(Instant::now() + Duration::from_millis(2400)),
            ) {
                Ok(found) => {
                    discovery.recommended_connection = found
                        .connections
                        .default
                        .as_ref()
                        .filter(|name| {
                            found.connections.connections.iter().any(|connection| {
                                connection.name == **name
                                    && matches!(
                                        connection.driver.as_deref(),
                                        Some("database" | "redis")
                                    )
                            })
                        })
                        .cloned();
                    discovery.connections = Some(found.connections);
                    discovery.default_queue = found.default_queue;
                    discovery.php_version = found.php_version;
                    discovery.laravel_version = found.laravel_version;
                }
                Err(error) => {
                    discovery.problem = Some(discovery_problem(error).into());
                    if Instant::now() + Duration::from_millis(350) < deadline
                        && stamp(&project)? == observed
                    {
                        discovery.php_version = resolver.version_before(
                            &directory,
                            &runtime,
                            deadline.min(Instant::now() + Duration::from_millis(550)),
                        );
                    }
                }
            }
            discovery.runtime = Some(runtime);
        }
        Err(error) => discovery.problem = Some(discovery_problem(error).into()),
    }
    if stamp(&project)? != observed {
        return Err(conflict("root_changed"));
    }
    if Instant::now() + Duration::from_millis(200) < deadline {
        discovery.horizon = match supervisor::horizon_present(&project, 256 * 1024) {
            Ok(true) => Horizon::Detected,
            Ok(false) => Horizon::NotDetected,
            Err(_) => Horizon::Unknown,
        };
    }
    if matches!(discovery.horizon, Horizon::Detected) {
        discovery.recommended_connection = None;
    }
    if Instant::now() + Duration::from_millis(75) < deadline {
        discovery.suggestions = Some(roost_providers::suggest_queues_before(
            &project.path,
            &[],
            &[],
            deadline - Duration::from_millis(50),
        ));
    }
    if stamp(&project)? != observed {
        return Err(conflict("root_changed"));
    }
    ensure_unregistered(store, &project.path)?;
    Ok(discovery)
}

fn discovery_problem(error: roost_providers::Error) -> &'static str {
    use roost_process::ProbeError;
    use roost_providers::Error;
    match error {
        Error::HerdUnavailable => "herd_unavailable",
        Error::HerdResolution => "herd_resolution_failed",
        Error::SystemUnavailable => "system_unavailable",
        Error::BootstrapFiles => "laravel_bootstrap_missing",
        Error::HerdProbe(ProbeError::Timeout) | Error::DiscoveryProbe(ProbeError::Timeout) => {
            "discovery_timed_out"
        }
        Error::HerdProbe(ProbeError::OutputLimit)
        | Error::DiscoveryProbe(ProbeError::OutputLimit) => "discovery_output_limit",
        Error::HerdProbe(ProbeError::Cleanup) | Error::DiscoveryProbe(ProbeError::Cleanup) => {
            "discovery_cleanup_unconfirmed"
        }
        _ => "laravel_discovery_unavailable",
    }
}

struct SetupPlan {
    project: Project,
    manifest: Manifest,
    portable_hash: Option<String>,
}

impl SetupPlan {
    fn prepare(store: &Store, draft: &Draft) -> Result<Self, RpcError> {
        let project = register_candidate(&draft.root.path).map_err(|_| conflict("root_changed"))?;
        let observed = verify_root(&project, &draft.root)?;
        ensure_unregistered(store, &project.path)?;
        let loaded = checked_source(&project, observed, &draft.source)?;
        let (manifest, portable_hash) = match &draft.settings {
            Settings::Portable => {
                let file = loaded.map_err(|_| conflict("source_unavailable"))?;
                (file.manifest, Some(file.hash))
            }
            Settings::Local {
                name,
                provider,
                worker,
                scheduler,
                watching,
            } => {
                let mut workers = Vec::new();
                if let Some(worker) = worker {
                    let mut worker = worker.clone();
                    worker.key = "default".into();
                    workers.push(worker);
                }
                let manifest = Manifest {
                    version: 1,
                    name: name.clone(),
                    php: Php {
                        provider: *provider,
                    },
                    workers,
                    scheduler: scheduler.then(Scheduler::default),
                    watch: Watch {
                        enabled: *watching,
                        ..Watch::default()
                    },
                };
                source::validate(&manifest).map_err(|problem| {
                    let Source::Invalid { reason, field } = problem else {
                        return invalid("invalid_setup");
                    };
                    let mut error = RpcError::new(rpc::INVALID_PARAMS, "invalid setup settings");
                    error.data = Some(serde_json::json!({ "reason": reason, "field": field }));
                    error
                })?;
                (manifest, None)
            }
        };
        super::check_watch_capacity(store, manifest.watch.enabled)?;
        Ok(Self {
            project,
            manifest,
            portable_hash,
        })
    }

    fn fence(&self, service: &DaemonService, draft: &Draft) -> Result<Fence, RpcError> {
        let normalized =
            serde_json::to_vec(&(draft, &self.manifest)).map_err(|_| internal_error())?;
        Ok(Fence {
            daemon_id: service.daemon_id,
            setup_hash: source::digest(&normalized),
        })
    }

    fn persist(mut self, store: &Store, draft: &Draft) -> Result<Effective, MutationError> {
        let observed = verify_root(&self.project, &draft.root)?;
        ensure_unregistered(store, &self.project.path)?;
        super::check_watch_capacity(store, self.manifest.watch.enabled)?;
        // The transaction persists the prepared snapshot only if this bounded read
        // still matches the reviewed source classification and any valid digest.
        drop(checked_source(&self.project, observed, &draft.source)?);

        let id = self.project.id;
        if let Some(hash) = self.portable_hash {
            let initial = Effective {
                project: self.project,
                workers: Vec::new(),
                scheduler: None,
                attachment: Default::default(),
                configuration_hash: String::new(),
            };
            let plan = Plan::build(&initial, &self.manifest).map_err(conflict)?;
            store.create_project(&initial.project)?;
            plan.persist(store, hash)?;
        } else {
            self.project.name = self.manifest.name;
            self.project.provider = self.manifest.php.provider;
            self.project.watch_enabled = self.manifest.watch.enabled;
            self.project.watch_rules = self.manifest.watch.rules();
            store.create_project(&self.project)?;
            for worker in &self.manifest.workers {
                let mut profile = worker.profile(id, None);
                profile.id = roost_core::WorkerProfileId(Uuid::new_v4());
                store.create_worker_profile(&profile)?;
            }
            if let Some(scheduler) = self.manifest.scheduler {
                let mut profile = scheduler.profile(id, None);
                profile.id = roost_core::scheduler::SchedulerProfileId(Uuid::new_v4());
                store.create_scheduler(&profile)?;
            }
        }
        Ok(effective(store, id)?)
    }
}

fn finish(service: &DaemonService, store: &Store, params: Finish) -> Result<Value, RpcError> {
    let method = METHODS[3];
    let idempotency_key = params.idempotency_key;
    if let Some(receipt) = committed(store, method, &params, idempotency_key)? {
        return Ok(receipt);
    }
    let draft = &params.reviewed.draft;
    let prepared = (|| {
        if params.reviewed.fence.daemon_id != service.daemon_id {
            return Err(conflict("stale_daemon"));
        }
        let plan = SetupPlan::prepare(store, draft)?;
        if plan.fence(service, draft)? != params.reviewed.fence {
            return Err(conflict("configuration_changed"));
        }
        Ok(plan)
    })();
    let request = request_key(method, &params)?;
    let supervisor = service.workers.lock().map_err(|_| internal_error())?;
    if let Some(receipt) = committed(store, method, &params, idempotency_key)? {
        return Ok(receipt);
    }
    let plan = prepared?;
    supervisor.validate_mutation().map_err(worker_error)?;
    let (operation_id, result) = store
        .try_mutate::<_, MutationError>(Some(idempotency_key), &request, |store| {
            plan.persist(store, draft)
        })
        .map_err(|error| error.0)?;
    if result.project.watch_enabled && publish_changes(service, &result.project, true).is_err() {
        tracing::error!("saved project setup could not publish watch configuration");
    }
    encode(Mutation {
        operation_id,
        result,
    })
}

fn invalid(reason: &str) -> RpcError {
    let mut error = RpcError::new(rpc::INVALID_PARAMS, "invalid project setup request");
    error.data = Some(serde_json::json!({ "reason": reason }));
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_rechecks_source_after_preparation_without_persisting_any_rows() {
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let temp = Temp(std::env::temp_dir().join(format!("roost-setup-{}", Uuid::new_v4())));
        fs::create_dir(&temp.0).unwrap();
        let db = temp.0.canonicalize().unwrap().join("roost.sqlite3");
        Store::initialize(&db).unwrap();
        let store = Store::open(&db).unwrap();
        let app = temp.0.join("app");
        fs::create_dir(&app).unwrap();
        fs::write(app.join("artisan"), "<?php").unwrap();
        let path = app.join(".roost.json");
        let source = r#"{"version":1,"name":"Reviewed","workers":[{"key":"reports","name":"Reports","connection":"database"}],"scheduler":{}}"#;
        let worker = serde_json::from_str::<Manifest>(source)
            .unwrap()
            .workers
            .remove(0);
        let local = Settings::Local {
            name: "Local project".into(),
            provider: roost_core::PhpProvider::System,
            worker: Some(worker),
            scheduler: true,
            watching: false,
        };

        for (settings, source_exists) in [
            (Settings::Portable, true),
            (local.clone(), true),
            (local, false),
        ] {
            if source_exists {
                fs::write(&path, source).unwrap();
            } else {
                fs::remove_file(&path).unwrap();
            }
            let candidate = inspect(&store, &app).unwrap();
            let draft = Draft {
                root: candidate.root,
                source: SourceObservation::from(&candidate.source),
                settings,
            };
            let plan = SetupPlan::prepare(&store, &draft).unwrap();
            let id = plan.project.id;
            let method = METHODS[3];
            let params = Finish {
                reviewed: Reviewed {
                    draft,
                    // The outer Finish handler has already checked the fence at this point.
                    fence: Fence {
                        daemon_id: Uuid::new_v4(),
                        setup_hash: String::new(),
                    },
                },
                idempotency_key: Uuid::new_v4(),
            };
            let request = request_key(method, &params).unwrap();

            // Keep the manifest equivalent when changing its exact digest. The
            // missing-source case exercises a change of classification instead.
            fs::write(&path, format!("{source}\n")).unwrap();
            let error = store
                .try_mutate::<_, MutationError>(Some(params.idempotency_key), &request, |store| {
                    plan.persist(store, &params.reviewed.draft)
                })
                .expect_err("the final source read must reject the change");
            assert_eq!(error.0.data.unwrap()["reason"], "source_changed");
            assert!(store.list_projects().unwrap().is_empty());
            assert!(store.list_worker_profiles(id).unwrap().is_empty());
            assert!(store.project_scheduler(id).unwrap().is_none());
            assert_eq!(store.portable_attachment(id).unwrap(), Default::default());
            assert!(
                store
                    .mutation_receipt(params.idempotency_key, &serde_json::json!([method, params]))
                    .unwrap()
                    .is_none()
            );
        }
    }
}
