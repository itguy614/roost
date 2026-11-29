use roost_core::{
    DesiredState, Project, WorkerProfile, WorkerProfileId,
    worker_runtime::{ProjectIntent, StopCause},
};
use roost_store::Store;

use super::{Error, Slot, Supervisor, verify_horizon};

pub(crate) struct ScalePlan {
    project: roost_core::ProjectId,
    profile: WorkerProfileId,
    instances: u32,
    additions: Vec<Slot>,
}

impl Supervisor {
    pub(crate) fn prepare_scale(
        &self,
        store: &Store,
        project: &Project,
        profile: &WorkerProfile,
    ) -> Result<Option<ScalePlan>, Error> {
        self.validate_mutation()?;
        let id = project.id;
        self.verify_worker_leases(store, id)?;
        if self.recovering.iter().any(|(pending, _)| *pending == id) {
            return Err(Error::RecoveryBlocked);
        }

        let Some(runtime) = self.projects.get(&id) else {
            if self.recovery_errors.contains_key(&id)
                && store.project_intent(id)?.desired() == DesiredState::Running
            {
                return Err(Error::Conflict(
                    "worker recovery failed; start the project explicitly or stop it before scaling",
                ));
            }
            return Ok(None);
        };
        if runtime.replacement.is_some() {
            return Err(Error::Conflict("wait for the project restart to finish"));
        }
        if runtime.desired == DesiredState::Stopped {
            if runtime
                .slots
                .iter()
                .any(|slot| slot.has_guardian() || slot.recovery_blocked())
            {
                return Err(Error::Conflict("wait for worker cleanup before scaling"));
            }
            return Ok(None);
        }
        if !profile.enabled {
            return Ok(None);
        }

        let ProjectIntent::Running(launch) = store.project_intent(id)? else {
            return Err(Error::Conflict(
                "worker intent changed; refresh project status",
            ));
        };
        let mut new_indices = Vec::new();
        for index in 0..profile.desired_instances {
            if let Some(slot) = runtime
                .slots
                .iter()
                .find(|slot| slot.profile_slot() == (profile.id, index))
            {
                if slot.desired() == DesiredState::Running {
                    continue;
                }
                if slot.has_guardian() || slot.recovery_blocked() || slot.lease_id.is_some() {
                    return Err(Error::Conflict(
                        "wait for the retired worker slot to finish cleanup",
                    ));
                }
            }
            new_indices.push(index);
        }
        if new_indices.len() > self.available_capacity() {
            return Err(Error::Capacity);
        }
        let mut additions = Vec::with_capacity(new_indices.len());
        if !new_indices.is_empty() {
            verify_horizon(project, launch.allow_horizon)?;
            let php =
                roost_process::validate_worker(project, profile, &launch.php).map_err(|_| {
                    Error::Invalid(
                        "project, worker profile, or saved PHP executable failed validation",
                    )
                })?;
            for index in new_indices {
                additions.push(Slot::new(
                    id,
                    profile.clone(),
                    index,
                    php.clone(),
                    launch.allow_horizon,
                ));
            }
        }

        Ok(Some(ScalePlan {
            project: id,
            profile: profile.id,
            instances: profile.desired_instances,
            additions,
        }))
    }

    pub(crate) fn apply_scale(&mut self, plan: ScalePlan) {
        let runtime = self
            .projects
            .get_mut(&plan.project)
            .expect("runtime stayed locked through scale commit");
        for slot in &mut runtime.slots {
            let (profile, index) = slot.profile_slot();
            if profile == plan.profile
                && index >= plan.instances
                && slot.desired() == DesiredState::Running
            {
                slot.stop(StopCause::ProjectStop);
            }
        }
        // Only replace retired slot records whose cleanup was confirmed in prepare_scale.
        runtime.slots.retain(|slot| {
            !plan
                .additions
                .iter()
                .any(|added| added.profile_slot() == slot.profile_slot())
        });
        runtime.slots.extend(plan.additions);
    }
}
