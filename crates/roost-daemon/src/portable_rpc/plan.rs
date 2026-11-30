use std::collections::{HashMap, HashSet};

use roost_core::{
    ConfigOwner, Project, WorkerProfile, WorkerProfileId,
    portable::{
        Attachment, Binding, MAX_RETAINED_WORKERS, Manifest, Php, Scheduler, Watch, Worker,
    },
    scheduler::{SchedulerProfile, SchedulerProfileId},
};
use roost_ipc::config::{Effect, Effective, WorkerChange};
use roost_store::{Error, Store};
use uuid::Uuid;

// Keep portability types separate from SQLite service identities.
struct Entry {
    profile: WorkerProfile,
    binding: Binding,
    change: WorkerChange,
    write: bool,
}

pub(super) struct Plan {
    project: Project,
    entries: Vec<Entry>,
    scheduler: Option<SchedulerProfile>,
    scheduler_retired: bool,
    scheduler_changed: bool,
    pub changed: bool,
    pub watch_changed: bool,
}

impl Plan {
    pub(super) fn build(current: &Effective, manifest: &Manifest) -> Result<Self, &'static str> {
        let mut project = current.project.clone();
        project.name.clone_from(&manifest.name);
        project.provider = manifest.php.provider;
        project.config_owner = ConfigOwner::File;
        project.watch_enabled = manifest.watch.enabled;
        project.watch_rules = manifest.watch.rules();
        let by_id: HashMap<_, _> = current
            .attachment
            .workers
            .iter()
            .map(|b| (b.id, b))
            .collect();
        let by_key: HashMap<_, _> = current
            .attachment
            .workers
            .iter()
            .filter_map(|b| b.key.as_deref().map(|key| (key, b.id)))
            .collect();
        let mut used = HashSet::new();
        let mut entries = Vec::new();
        for worker in &manifest.workers {
            let bound = by_key
                .get(worker.key.as_str())
                .and_then(|id| current.workers.iter().find(|p| &p.id == id));
            let existing = match bound {
                Some(profile) => Some(profile),
                None if current.project.config_owner == ConfigOwner::Local => {
                    let mut matches = current.workers.iter().filter(|profile| {
                        profile.name == worker.name
                            && !used.contains(&profile.id)
                            && by_id.get(&profile.id).is_none_or(|b| b.key.is_none())
                    });
                    let first = matches.next();
                    if matches.next().is_some() {
                        return Err("ambiguous_profile_adoption");
                    }
                    first
                }
                None => None,
            };
            let profile = worker.profile(current.project.id, existing);
            let write = existing != Some(&profile);
            let binding = Binding {
                id: profile.id,
                key: Some(worker.key.clone()),
                retired: false,
            };
            let effect = match existing {
                None => Effect::Add,
                Some(profile) => {
                    used.insert(profile.id);
                    match by_id.get(&profile.id) {
                        Some(binding) if binding.retired => Effect::Restore,
                        _ if bound.is_none() => Effect::Adopt,
                        _ if write => Effect::Update,
                        _ => Effect::Keep,
                    }
                }
            };
            let change = WorkerChange {
                effect,
                id: existing.map(|p| p.id),
                key: binding.key.clone(),
                name: profile.name.clone(),
            };
            entries.push(Entry {
                profile,
                binding,
                change,
                write,
            });
        }
        for existing in &current.workers {
            if used.contains(&existing.id) {
                continue;
            }
            let mut profile = existing.clone();
            profile.enabled = false;
            let binding = Binding {
                id: existing.id,
                key: by_id.get(&existing.id).and_then(|b| b.key.clone()),
                retired: true,
            };
            let effect =
                if by_id.get(&existing.id).is_some_and(|b| **b == binding) && !existing.enabled {
                    Effect::Keep
                } else {
                    Effect::Retire
                };
            let change = WorkerChange {
                effect,
                id: Some(existing.id),
                key: binding.key.clone(),
                name: profile.name.clone(),
            };
            entries.push(Entry {
                profile,
                binding,
                change,
                write: existing.enabled,
            });
        }
        if entries.len() > MAX_RETAINED_WORKERS {
            return Err("retained_profile_limit");
        }
        let scheduler = match &manifest.scheduler {
            Some(scheduler) => Some(scheduler.profile(project.id, current.scheduler.as_ref())),
            None => current.scheduler.clone().map(|mut profile| {
                profile.enabled = false;
                profile
            }),
        };
        let scheduler_retired = manifest.scheduler.is_none() && scheduler.is_some();
        let scheduler_changed = scheduler != current.scheduler;
        let changed = current.attachment.source_hash.is_none()
            || project != current.project
            || scheduler_changed
            || scheduler_retired != current.attachment.scheduler_retired
            || entries
                .iter()
                .any(|e| e.write || by_id.get(&e.binding.id).is_none_or(|b| **b != e.binding));
        let watch_changed = project.watch_enabled != current.project.watch_enabled
            || project.watch_rules != current.project.watch_rules;
        Ok(Self {
            project,
            entries,
            scheduler,
            scheduler_changed,
            scheduler_retired,
            changed,
            watch_changed,
        })
    }

    pub(super) fn changes(&self) -> Vec<WorkerChange> {
        self.entries
            .iter()
            .map(|entry| entry.change.clone())
            .collect()
    }

    pub(super) fn persist(self, store: &Store, hash: String) -> Result<(), Error> {
        let id = self.project.id;
        let mut bindings = Vec::new();
        for entry in self.entries {
            let Entry {
                mut profile,
                mut binding,
                write,
                ..
            } = entry;
            if profile.id.0.is_nil() {
                profile.id = WorkerProfileId(Uuid::new_v4());
                binding.id = profile.id;
                store.create_worker_profile(&profile)?;
            } else if write {
                store.update_worker_profile(profile)?;
            }
            bindings.push(binding);
        }
        if self.scheduler_changed
            && let Some(mut scheduler) = self.scheduler
        {
            if scheduler.id.0.is_nil() {
                scheduler.id = SchedulerProfileId(Uuid::new_v4());
                store.create_scheduler(&scheduler)?;
            } else {
                store.update_scheduler(scheduler)?;
            }
        }
        bindings.sort_by_key(|b| b.id.0);
        store.set_portable_attachment(
            id,
            &Attachment {
                source_hash: Some(hash),
                workers: bindings,
                scheduler_retired: self.scheduler_retired,
            },
        )?;
        if self.changed {
            store.update_project(self.project)?;
        }
        Ok(())
    }
}

pub(super) fn export(current: Effective) -> Result<Manifest, &'static str> {
    let bindings: HashMap<_, _> = current
        .attachment
        .workers
        .iter()
        .map(|b| (b.id, b))
        .collect();
    let mut used: HashSet<String> = current
        .attachment
        .workers
        .iter()
        .filter_map(|b| b.key.clone())
        .collect();
    let mut profiles = current.workers;
    profiles.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.0.cmp(&b.id.0)));
    let mut workers = Vec::new();
    for profile in profiles {
        let binding = bindings.get(&profile.id);
        if binding.is_some_and(|b| b.retired) && !profile.enabled {
            continue;
        }
        let key = if let Some(key) = binding.and_then(|b| b.key.clone()) {
            key
        } else {
            let stem: String = profile
                .name
                .bytes()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase() as char
                    } else {
                        '-'
                    }
                })
                .take(55)
                .collect();
            let stem = stem.trim_matches('-');
            let stem = if stem.is_empty() { "worker" } else { stem };
            let mut key = stem.to_owned();
            let mut suffix = 2;
            while !used.insert(key.clone()) {
                key = format!("{stem}-{suffix}");
                suffix += 1;
            }
            key
        };
        workers.push(Worker::from_profile(key, profile));
    }
    let project = current.project;
    let manifest = Manifest {
        version: 1,
        name: project.name,
        php: Php {
            provider: project.provider,
        },
        workers,
        scheduler: current
            .scheduler
            .filter(|p| !current.attachment.scheduler_retired || p.enabled)
            .map(|p| Scheduler {
                enabled: p.enabled,
                crash_restart: p.crash_restart,
                graceful_stop_seconds: p.graceful_stop_seconds,
            }),
        watch: Watch {
            enabled: project.watch_enabled,
            include: project.watch_rules.include,
            exclude: project.watch_rules.exclude,
        },
    };
    super::source::validate(&manifest).map_err(|_| "unrepresentable_settings")?;
    if serde_json::to_vec_pretty(&manifest)
        .map_err(|_| "unrepresentable_settings")?
        .len()
        >= roost_core::portable::MAX_FILE_BYTES
    {
        return Err("export_too_large");
    }
    Ok(manifest)
}
