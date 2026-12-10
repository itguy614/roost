use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use std::{
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
};

use roost_core::{
    DesiredState, ProjectId, WorkerProfile,
    worker_runtime::{
        LaunchIntent, ObservedState, OutputSummary, ProjectIntent, StopCause, WorkerLeaseState,
        WorkerStatus,
    },
};
use roost_store::Store;

mod scaling;
mod scheduler;
mod slot;
use crate::supervised::SupervisedProfile;
pub(crate) use scheduler::SchedulerPlan;
use scheduler::Schedulers;
pub(super) use slot::Slot;
use slot::status_for;

pub(crate) const MAX_ACTIVE: usize = 32;
const MAX_OUTPUT_SLOTS: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(#[from] roost_store::Error),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("process recovery is blocked until the previous guardian confirms cleanup")]
    RecoveryBlocked,
    #[error("daemon capacity is 32 managed process instances")]
    Capacity,
}

pub struct Supervisor {
    binary: PathBuf,
    db: PathBuf,
    projects: HashMap<ProjectId, ProjectRuntime>,
    closing: bool,
    schedulers: Schedulers,
    recovering: Vec<(ProjectId, LaunchIntent)>,
    recovery_errors: HashMap<ProjectId, String>,
    next_recovery: Instant,
    event_wake: Option<roost_store::EventWake>,
}

struct ProjectRuntime {
    desired: DesiredState,
    replacement: Option<Plan>,
    slots: Vec<Slot>,
}

pub struct Plan {
    php: PathBuf,
    allow_horizon: bool,
    slots: Vec<(WorkerProfile, u32)>,
}

pub(crate) enum ProfileRestart {
    Restart { php: PathBuf, allow_horizon: bool },
    Stop,
}

impl Plan {
    pub fn php(&self) -> &Path {
        &self.php
    }
}

impl Supervisor {
    pub(super) fn threshold_target(
        &mut self,
        store: &Store,
        subject: roost_core::metrics::MetricSubject,
    ) -> Result<Option<&mut Slot>, Error> {
        if store.project_intent(subject.key.project_id)?.desired() != DesiredState::Running {
            return Ok(None);
        }
        let Some(slot) = self.threshold_slot(subject) else {
            return Ok(None);
        };
        let Some(id) = slot.lease_id else {
            return Ok(None);
        };
        let valid = store.process_lease::<roost_core::WorkerProfileId>(id)?.is_some_and(|lease|
            matches!(lease.state, WorkerLeaseState::Running { identity } if identity == subject.process));
        Ok(valid.then_some(slot))
    }

    pub(super) fn threshold_slot(
        &mut self,
        subject: roost_core::metrics::MetricSubject,
    ) -> Option<&mut Slot> {
        if self.closing {
            return None;
        }
        self.projects
            .get_mut(&subject.key.project_id)
            .filter(|runtime| {
                runtime.desired == DesiredState::Running && runtime.replacement.is_none()
            })?
            .slots
            .iter_mut()
            .find(|slot| {
                slot.desired() == DesiredState::Running && slot.metric_subject() == Some(subject)
            })
    }

    pub(super) fn threshold_restart(slot: &mut Slot) {
        slot.request_slot_restart(StopCause::ResourceThreshold);
    }

    pub(crate) fn owned_metric_leases(&self) -> std::collections::HashSet<uuid::Uuid> {
        self.projects
            .values()
            .flat_map(|runtime| &runtime.slots)
            .filter(|slot| slot.has_guardian() && !slot.recovery_blocked())
            .filter_map(|slot| slot.lease_id)
            .chain(self.schedulers.owned_metric_leases())
            .collect()
    }

    pub(crate) fn metric_subjects(&self) -> Vec<roost_core::metrics::MetricSubject> {
        self.projects
            .values()
            .flat_map(|runtime| &runtime.slots)
            .filter_map(Slot::metric_subject)
            .chain(self.schedulers.metric_subjects())
            .collect()
    }

    pub fn new(
        binary: PathBuf,
        db: PathBuf,
        recovering: Vec<(ProjectId, LaunchIntent)>,
        recovering_schedulers: Vec<(ProjectId, PathBuf)>,
    ) -> Self {
        Self {
            binary,
            db,
            projects: HashMap::new(),
            closing: false,
            schedulers: Schedulers::new(recovering_schedulers),
            recovering,
            recovery_errors: HashMap::new(),
            next_recovery: Instant::now(),
            event_wake: None,
        }
    }

    pub(super) fn with_event_wake(mut self, wake: roost_store::EventWake) -> Self {
        self.event_wake = Some(wake);
        self
    }

    pub fn desired(&self, id: ProjectId) -> DesiredState {
        self.projects
            .get(&id)
            .map_or(DesiredState::Stopped, |project| project.desired)
    }

    pub(crate) fn available_capacity(&self) -> usize {
        let occupied = self
            .projects
            .values()
            .map(ProjectRuntime::reserved_capacity)
            .sum::<usize>()
            + self.schedulers.reserved_capacity(None);
        MAX_ACTIVE.saturating_sub(occupied)
    }

    pub(crate) fn additional_capacity(
        &self,
        id: ProjectId,
        workers: Option<&Plan>,
        scheduler: Option<&SchedulerPlan>,
    ) -> usize {
        let current = self
            .projects
            .get(&id)
            .map_or(0, ProjectRuntime::reserved_capacity);
        let worker_growth = workers.map_or(0, |plan| plan.slots.len().saturating_sub(current));
        let scheduler_growth = usize::from(
            scheduler.is_some()
                && self.schedulers.reserved_capacity(None)
                    == self.schedulers.reserved_capacity(Some(id)),
        );
        worker_growth + scheduler_growth
    }

    pub fn validate_mutation(&self) -> Result<(), Error> {
        if self.closing {
            return Err(Error::Conflict("daemon is shutting down"));
        }
        Ok(())
    }

    pub fn validate_config_change(&self, store: &Store, id: ProjectId) -> Result<(), Error> {
        self.validate_worker_config_change(store, id, false)
    }

    pub(crate) fn validate_worker_config_change(
        &self,
        store: &Store,
        id: ProjectId,
        allow_completed_orphans: bool,
    ) -> Result<(), Error> {
        self.validate_mutation()?;
        if self.desired(id) == DesiredState::Running
            || self.recovering.iter().any(|(project, _)| *project == id)
            || store
                .project_leases::<roost_core::WorkerProfileId>(id)?
                .iter()
                .any(|lease| !allow_completed_orphans || !self.completed_worker_orphan(lease))
        {
            return Err(Error::Conflict(
                "stop the project and wait for worker cleanup first",
            ));
        }
        Ok(())
    }

    fn verify_worker_leases(&self, store: &Store, id: ProjectId) -> Result<(), Error> {
        let runtime = self.projects.get(&id);
        for lease in store.project_leases::<roost_core::WorkerProfileId>(id)? {
            if lease.state.is_complete() {
                continue;
            }
            if runtime.is_none_or(|runtime| {
                !runtime.slots.iter().any(|slot| {
                    slot.has_guardian()
                        && slot.lease_id == Some(lease.id)
                        && !matches!(lease.state, WorkerLeaseState::Uncertain { .. })
                })
            }) {
                return Err(Error::RecoveryBlocked);
            }
        }
        Ok(())
    }

    pub(crate) fn prepare_worker_restart(
        &mut self,
        store: &Store,
        params: &roost_ipc::workers::RestartWorkerParams,
    ) -> Result<(PathBuf, bool), Error> {
        self.validate_mutation()?;
        let conflict = Error::Conflict("the selected worker changed or is no longer running");
        let subject = self
            .projects
            .get(&params.id)
            .and_then(|runtime| {
                runtime.slots.iter().find_map(|slot| {
                    slot.metric_subject().filter(|subject| {
                        subject.key.instance_id == params.instance_id
                            && subject.key.generation == params.generation
                    })
                })
            })
            .ok_or(conflict)?;
        let slot = self
            .threshold_target(store, subject)?
            .ok_or(Error::Conflict(
                "the selected worker changed or is no longer running",
            ))?;
        let (profile_id, index) = slot.profile_slot();
        let project = store
            .get_project(params.id)?
            .ok_or(roost_store::Error::NotFound)?;
        let profile = store
            .get_worker_profile(profile_id)?
            .ok_or(roost_store::Error::NotFound)?;
        let ProjectIntent::Running(launch) = store.project_intent(params.id)? else {
            return Err(Error::Conflict(
                "worker intent changed; refresh project status",
            ));
        };
        if !profile.enabled || index >= profile.desired_instances {
            return Err(Error::Conflict(
                "the selected worker is no longer enabled in the saved profile",
            ));
        }
        verify_horizon(&project, launch.allow_horizon)?;
        let php =
            roost_process::validate_worker(&project, &profile, &launch.php).map_err(|_| {
                Error::Invalid("project, worker profile, or saved PHP executable failed validation")
            })?;
        Ok((php, launch.allow_horizon))
    }

    pub(crate) fn apply_worker_restart(
        &mut self,
        params: &roost_ipc::workers::RestartWorkerParams,
        php: &Path,
        allow_horizon: bool,
    ) {
        let slot = self
            .projects
            .get_mut(&params.id)
            .and_then(|runtime| {
                runtime.slots.iter_mut().find(|slot| {
                    slot.metric_subject().is_some_and(|subject| {
                        subject.key.instance_id == params.instance_id
                            && subject.key.generation == params.generation
                    })
                })
            })
            .expect("worker stayed locked through restart receipt commit");
        slot.restart_manually(php, allow_horizon);
    }

    pub(crate) fn prepare_profile_restart(
        &self,
        store: &Store,
        project: &roost_core::Project,
        profile: &WorkerProfile,
    ) -> Result<ProfileRestart, Error> {
        self.verify_worker_leases(store, project.id)?;
        let runtime = self
            .projects
            .get(&project.id)
            .filter(|runtime| {
                runtime.desired == DesiredState::Running && runtime.replacement.is_none()
            })
            .ok_or(Error::Conflict(
                "profile restart requires active worker supervision",
            ))?;
        let mut has_target = false;
        for slot in runtime
            .slots
            .iter()
            .filter(|slot| slot.profile_slot().0 == profile.id)
        {
            let status = slot.status();
            if matches!(
                status.state,
                ObservedState::Starting | ObservedState::Stopping
            ) {
                return Err(Error::Conflict(
                    "wait for this profile's workers to finish starting or stopping",
                ));
            }
            has_target |= slot.desired() == DesiredState::Running;
        }
        if !has_target {
            return Err(Error::Conflict(
                "profile restart requires existing worker slots",
            ));
        }
        let ProjectIntent::Running(launch) = store.project_intent(project.id)? else {
            return Err(Error::Conflict(
                "worker intent changed; refresh project status",
            ));
        };
        if !profile.enabled {
            return Ok(ProfileRestart::Stop);
        }
        verify_horizon(project, launch.allow_horizon)?;
        let php = roost_process::validate_worker(project, profile, &launch.php).map_err(|_| {
            Error::Invalid("project, worker profile, or saved PHP executable failed validation")
        })?;
        Ok(ProfileRestart::Restart {
            php,
            allow_horizon: launch.allow_horizon,
        })
    }

    pub(crate) fn apply_profile_restart(&mut self, profile: &WorkerProfile, plan: ProfileRestart) {
        let runtime = self
            .projects
            .get_mut(&profile.project_id)
            .expect("runtime stayed locked through profile edit commit");
        for slot in runtime.slots.iter_mut().filter(|slot| {
            slot.profile_slot().0 == profile.id && slot.desired() == DesiredState::Running
        }) {
            match &plan {
                ProfileRestart::Restart { php, allow_horizon } => {
                    slot.restart_manually(php, *allow_horizon)
                }
                ProfileRestart::Stop => slot.stop(StopCause::ProjectStop),
            }
        }
    }

    pub fn prepare(
        &self,
        store: &Store,
        id: ProjectId,
        php: &Path,
        allow_horizon: bool,
        restart: bool,
    ) -> Result<Option<Plan>, Error> {
        self.validate_mutation()?;
        let project = store.get_project(id)?.ok_or(roost_store::Error::NotFound)?;
        self.verify_worker_leases(store, id)?;
        if !restart && self.desired(id) == DesiredState::Running {
            return Ok(None);
        }
        if !cfg!(target_os = "macos") {
            return Err(Error::Invalid(
                "worker supervision is currently supported on macOS",
            ));
        }
        verify_horizon(&project, allow_horizon)?;
        let mut slots = Vec::new();
        let mut executable = None;
        for profile in store
            .list_worker_profiles(id)?
            .into_iter()
            .filter(|p| p.enabled && p.desired_instances > 0)
        {
            let php = roost_process::validate_worker(&project, &profile, php).map_err(|_| {
                Error::Invalid("project, worker profile, or PHP executable failed validation")
            })?;
            if slots.len() + profile.desired_instances as usize > MAX_ACTIVE {
                return Err(Error::Invalid("project exceeds 32 worker instances"));
            }
            executable = Some(php);
            slots.extend((0..profile.desired_instances).map(|slot| (profile.clone(), slot)));
        }
        let php = executable.ok_or(Error::Invalid(
            "project has no enabled worker profiles with instances",
        ))?;
        let other_count: usize = self
            .projects
            .iter()
            .filter(|(project, _)| **project != id)
            .map(|(_, runtime)| runtime.reserved_capacity())
            .sum();
        if other_count + slots.len() + self.schedulers.reserved_capacity(None) > MAX_ACTIVE {
            return Err(Error::Capacity);
        }
        Ok(Some(Plan {
            php,
            allow_horizon,
            slots,
        }))
    }

    pub fn cancel_recovery(&mut self, id: ProjectId) {
        self.recovering.retain(|(project, _)| *project != id);
        self.recovery_errors.remove(&id);
    }

    fn recover_projects(&mut self, store: &Store) {
        self.next_recovery = Instant::now() + Duration::from_secs(1);
        for (id, launch) in std::mem::take(&mut self.recovering) {
            let result = self
                .clean_previous(store, id)
                .and_then(|()| self.prepare(store, id, &launch.php, launch.allow_horizon, false));
            match result {
                Ok(Some(plan)) => self.apply_start(id, plan),
                Ok(None) => {}
                Err(error @ (Error::RecoveryBlocked | Error::Capacity)) => {
                    self.recovery_errors.insert(id, error.to_string());
                    self.recovering.push((id, launch));
                }
                Err(Error::Store(_)) => {
                    self.recovery_errors
                        .insert(id, "could not read worker recovery state".into());
                    self.recovering.push((id, launch));
                }
                Err(error) => {
                    self.recovery_errors.insert(id, error.to_string());
                }
            }
        }
    }

    pub fn apply_start(&mut self, id: ProjectId, plan: Plan) {
        self.cancel_recovery(id);
        let runtime = self.projects.entry(id).or_insert_with(|| ProjectRuntime {
            desired: DesiredState::Stopped,
            replacement: None,
            slots: Vec::new(),
        });
        runtime.stop_slots(StopCause::ProjectRestart);
        runtime.desired = DesiredState::Running;
        runtime.replacement = Some(plan);
        runtime.install_replacement(id);
    }

    pub fn apply_stop(&mut self, id: ProjectId) {
        self.cancel_recovery(id);
        if let Some(project) = self.projects.get_mut(&id) {
            project.desired = DesiredState::Stopped;
            project.replacement = None;
            project.stop_slots(StopCause::ProjectStop);
        }
    }

    pub(crate) fn restart_changed_workers(&mut self, id: ProjectId, changed_at: Instant) {
        if !self.closing
            && let Some(runtime) = self.projects.get_mut(&id)
            && runtime.desired == DesiredState::Running
            && runtime.replacement.is_none()
        {
            for slot in &mut runtime.slots {
                slot.request_code_restart(changed_at);
            }
        }
    }

    pub fn remove(&mut self, id: ProjectId) {
        self.cancel_recovery(id);
        self.projects.remove(&id);
    }

    pub fn shutdown(&mut self) {
        self.closing = true;
        self.schedulers.shutdown();
        self.recovering.clear();
        for runtime in self.projects.values_mut() {
            runtime.replacement = None;
            runtime.desired = DesiredState::Stopped;
            runtime.stop_slots(StopCause::DaemonShutdown);
        }
    }

    pub fn has_children(&self) -> bool {
        self.schedulers.has_children()
            || self
                .projects
                .values()
                .any(|project| project.slots.iter().any(|slot| slot.has_guardian()))
    }

    fn worker_phase(
        &self,
        id: ProjectId,
        desired: DesiredState,
    ) -> roost_ipc::workers::WorkerRuntimePhase {
        use roost_ipc::workers::WorkerRuntimePhase;
        if desired == DesiredState::Stopped {
            return WorkerRuntimePhase::Stopped;
        }
        if let Some(runtime) = self.projects.get(&id)
            && runtime.desired == DesiredState::Running
        {
            return if runtime.replacement.is_some() {
                WorkerRuntimePhase::Replacing
            } else {
                WorkerRuntimePhase::Active
            };
        }
        if self.recovering.iter().any(|(project, _)| *project == id) {
            WorkerRuntimePhase::Recovering
        } else if self.recovery_errors.contains_key(&id) {
            WorkerRuntimePhase::RecoveryFailed
        } else {
            WorkerRuntimePhase::Dormant
        }
    }

    pub fn status(
        &self,
        store: &Store,
        id: ProjectId,
    ) -> Result<roost_ipc::workers::ProjectWorkerStatus, Error> {
        let mut statuses: Vec<_> = self
            .projects
            .get(&id)
            .into_iter()
            .flat_map(|runtime| runtime.slots.iter().map(Slot::status))
            .collect();
        let desired = store.project_intent(id)?.desired();
        for lease in store.project_leases::<roost_core::WorkerProfileId>(id)? {
            if lease.state.is_complete()
                || self.projects.get(&id).is_some_and(|runtime| {
                    runtime
                        .slots
                        .iter()
                        .any(|slot| slot.lease_id == Some(lease.id))
                })
            {
                continue;
            }
            let identity = match lease.state {
                WorkerLeaseState::Running { identity } => Some(identity),
                WorkerLeaseState::Uncertain { identity } => identity,
                _ => None,
            };
            statuses.push(WorkerStatus {
                identity,
                ..WorkerStatus {
                    state: ObservedState::Failed,
                    recovery_blocked: true,
                    last_error: Some("previous guardian has not confirmed worker cleanup".into()),
                    reason: Some("previous guardian has not confirmed worker cleanup".into()),
                    ..status_for(
                        lease.id,
                        lease.project_id,
                        lease.profile_id,
                        lease.slot,
                        desired,
                    )
                }
            });
        }
        if statuses.is_empty()
            && let Some(error) = self.recovery_errors.get(&id)
        {
            for profile in store
                .list_worker_profiles(id)?
                .into_iter()
                .filter(|p| p.enabled && p.desired_instances > 0)
            {
                statuses.push(WorkerStatus {
                    state: ObservedState::Failed,
                    reason: Some(error.clone()),
                    last_error: Some(error.clone()),
                    ..status_for(profile.id.0, id, profile.id, 0, desired)
                });
            }
        }
        Ok(roost_ipc::workers::ProjectWorkerStatus {
            phase: self.worker_phase(id, desired),
            slots: statuses,
        })
    }

    pub fn logs(&self, id: ProjectId) -> Vec<OutputSummary> {
        self.projects
            .get(&id)
            .into_iter()
            .flat_map(|runtime| runtime.slots.iter())
            .flat_map(Slot::logs)
            .collect()
    }

    pub(crate) fn tick(&mut self, logs: &mut crate::logs::Stage) -> Result<(), Error> {
        let pending = self.projects.values().any(|runtime| {
            runtime.replacement.is_some()
                || runtime.slots.iter().any(|slot| {
                    slot.has_guardian() || slot.should_launch() || slot.has_recovery_event()
                })
        });
        let recover_now = !self.recovering.is_empty() && Instant::now() >= self.next_recovery;
        if !pending && !recover_now && !self.schedulers.pending() {
            return Ok(());
        }
        let mut store = Store::open(&self.db)?;
        if let Some(wake) = &self.event_wake {
            store = store.with_event_wake(wake.clone());
        }
        if recover_now {
            self.recover_projects(&store);
        }
        self.recover_schedulers(&store);
        let mut outcome = Ok(());
        for (&id, runtime) in &mut self.projects {
            for slot in &mut runtime.slots {
                if let Err(error) = slot.poll(&store, logs) {
                    outcome = Err(error);
                }
            }
            runtime.install_replacement(id);
            for slot in &mut runtime.slots {
                if slot.should_launch()
                    && let Err(error) = slot.launch_worker(&store, &self.binary, &self.db)
                {
                    outcome = Err(error);
                }
            }
        }
        trim_slots(
            self.projects
                .values_mut()
                .flat_map(|runtime| &mut runtime.slots),
        );
        if let Err(error) = self.schedulers.tick(&store, &self.binary, &self.db, logs) {
            outcome = Err(error);
        }
        outcome
    }

    pub fn clean_previous(&self, store: &Store, id: ProjectId) -> Result<(), Error> {
        for lease in store.project_leases::<roost_core::WorkerProfileId>(id)? {
            if self.completed_worker_orphan(&lease) {
                store.finish_previous_process(&lease)?;
            }
        }
        Ok(())
    }

    fn completed_worker_orphan(&self, lease: &roost_core::worker_runtime::WorkerLease) -> bool {
        lease.state.is_complete()
            && self.projects.get(&lease.project_id).is_none_or(|runtime| {
                !runtime
                    .slots
                    .iter()
                    .any(|slot| slot.lease_id == Some(lease.id))
            })
    }
}

fn trim_slots<'a, P: SupervisedProfile + 'a>(slots: impl Iterator<Item = &'a mut Slot<P>>) {
    let mut retained: Vec<_> = slots
        .filter_map(|slot| slot.output_priority().map(|priority| (priority, slot)))
        .collect();
    if retained.len() > MAX_OUTPUT_SLOTS {
        retained.sort_unstable_by_key(|(priority, _)| *priority);
        let excess = retained.len() - MAX_OUTPUT_SLOTS;
        for (_, slot) in retained.into_iter().take(excess) {
            slot.discard_output();
        }
    }
}

impl ProjectRuntime {
    fn install_replacement(&mut self, id: ProjectId) {
        if self
            .slots
            .iter()
            .any(|slot| slot.has_guardian() || slot.recovery_blocked())
        {
            return;
        }
        if let Some(plan) = self.replacement.take() {
            self.slots = plan
                .slots
                .into_iter()
                .map(|(profile, index)| {
                    Slot::new(id, profile, index, plan.php.clone(), plan.allow_horizon)
                })
                .collect();
        }
    }

    fn reserved_capacity(&self) -> usize {
        let current = self
            .slots
            .iter()
            .filter(|slot| slot.has_guardian() || slot.desired() == DesiredState::Running)
            .count();
        current.max(self.replacement.as_ref().map_or(0, |plan| plan.slots.len()))
    }

    fn stop_slots(&mut self, cause: StopCause) {
        for slot in &mut self.slots {
            slot.stop(cause);
        }
    }
}

fn verify_horizon(project: &roost_core::Project, allow: bool) -> Result<(), Error> {
    if !allow && horizon_present(project, HORIZON_LAUNCH_METADATA_BYTES)? {
        return Err(Error::Conflict(
            "Horizon is listed in Composer metadata; explicit confirmation is required",
        ));
    }
    Ok(())
}

const HORIZON_LAUNCH_METADATA_BYTES: u64 = 8 * 1024 * 1024;

pub(crate) fn horizon_present(
    project: &roost_core::Project,
    byte_limit: u64,
) -> Result<bool, Error> {
    for name in ["composer.json", "composer.lock"] {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(project.path.join(name))
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Err(Error::Invalid(
                    "could not check Composer metadata for Horizon",
                ));
            }
        };
        if !file
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() <= byte_limit)
        {
            return Err(Error::Invalid(
                if byte_limit == HORIZON_LAUNCH_METADATA_BYTES {
                    "Composer metadata must be a regular file of at most 8 MiB"
                } else {
                    "Composer metadata is not a regular file within the size limit"
                },
            ));
        }
        let input = file.take(byte_limit + 1);
        let data: serde_json::Value = serde_json::from_reader(input)
            .map_err(|_| Error::Invalid("could not check Composer metadata for Horizon"))?;
        let declared = ["require", "require-dev"]
            .iter()
            .any(|key| data[key].get("laravel/horizon").is_some());
        let installed = ["packages", "packages-dev"].iter().any(|key| {
            data[key]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["name"] == "laravel/horizon"))
        });
        if declared || installed {
            return Ok(true);
        }
    }
    Ok(false)
}
