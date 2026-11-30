use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

use roost_core::{
    ProjectId,
    portable::{FILENAME, MAX_FILE_BYTES, MAX_WORKERS, Manifest},
    worker_runtime::{MAX_GRACEFUL_STOP_SECONDS, MAX_PROFILE_INSTANCES},
};
use roost_ipc::config::Source;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(super) struct Loaded {
    pub manifest: Manifest,
    pub hash: String,
    pub root: (u64, u64),
}

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn load(path: &Path) -> Result<Loaded, Source> {
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| invalid("root_unavailable", None))?;
    let meta = directory
        .metadata()
        .map_err(|_| invalid("root_unavailable", None))?;
    if path.canonicalize().ok().as_deref() != Some(path) {
        return Err(invalid("root_unavailable", None));
    }
    // SAFETY: the descriptor is live and the filename is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c".roost.json".as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(
            if io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
                Source::Missing
            } else {
                invalid("source_unreadable", None)
            },
        );
    }
    // SAFETY: a successful openat transfers ownership of the descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    let before = file
        .metadata()
        .map_err(|_| invalid("source_unreadable", None))?;
    if !before.is_file() {
        return Err(invalid("source_not_regular", None));
    }
    if before.len() > MAX_FILE_BYTES as u64 {
        return Err(invalid("source_too_large", None));
    }
    let mut bytes = Vec::new();
    (&file)
        .take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid("source_unreadable", None))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(invalid("source_too_large", None));
    }
    let after = file
        .metadata()
        .map_err(|_| invalid("source_unreadable", None))?;
    let named = path
        .join(FILENAME)
        .symlink_metadata()
        .map_err(|_| invalid("source_changed_during_read", None))?;
    let named_root = path
        .symlink_metadata()
        .map_err(|_| invalid("source_changed_during_read", None))?;
    let fingerprint = |m: &std::fs::Metadata| {
        (
            m.dev(),
            m.ino(),
            m.size(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    if (named_root.dev(), named_root.ino()) != (meta.dev(), meta.ino())
        || fingerprint(&before) != fingerprint(&after)
        || fingerprint(&after) != fingerprint(&named)
    {
        return Err(invalid("source_changed_during_read", None));
    }
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid_schema", None))?;
    validate(&manifest)?;
    Ok(Loaded {
        manifest,
        hash: digest(&bytes),
        root: (meta.dev(), meta.ino()),
    })
}

pub(super) fn valid_key(key: &str) -> bool {
    let head = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    key.len() <= 64
        && key.bytes().next().is_some_and(head)
        && key.bytes().all(|c| head(c) || matches!(c, b'-' | b'_'))
}

pub(super) fn validate(manifest: &Manifest) -> Result<(), Source> {
    use std::collections::HashSet;

    if manifest.version != 1 {
        return Err(invalid("unsupported_version", Some("version".into())));
    }
    if manifest.name.is_empty()
        || manifest.name.trim() != manifest.name
        || manifest.name.chars().any(char::is_control)
    {
        return Err(invalid("invalid_setting", Some("name".into())));
    }
    if manifest.workers.len() > MAX_WORKERS {
        return Err(invalid("too_many_profiles", Some("workers".into())));
    }
    let id = ProjectId(Uuid::nil());
    let mut keys = HashSet::new();
    let mut names = HashSet::new();
    let mut capacity = 0;
    for (index, worker) in manifest.workers.iter().enumerate() {
        if !valid_key(&worker.key) || !keys.insert(&worker.key) {
            return Err(invalid(
                "invalid_or_duplicate_key",
                Some(format!("workers[{index}].key")),
            ));
        }
        if !names.insert(&worker.name) {
            return Err(invalid(
                "duplicate_profile_name",
                Some(format!("workers[{index}].name")),
            ));
        }
        if worker.instances > MAX_PROFILE_INSTANCES
            || worker.graceful_stop_seconds > MAX_GRACEFUL_STOP_SECONDS
        {
            return Err(invalid("profile_limit", Some(format!("workers[{index}]"))));
        }
        if !roost_core::queue_metrics::safe_identifier(&worker.connection)
            || !worker
                .queues
                .iter()
                .all(|name| roost_core::queue_metrics::safe_identifier(name))
        {
            return Err(invalid(
                "unsafe_symbolic_identifier",
                Some(format!("workers[{index}]")),
            ));
        }
        worker
            .profile(id, None)
            .validate()
            .map_err(|_| invalid("invalid_setting", Some(format!("workers[{index}]"))))?;
        if worker.enabled {
            capacity += worker.instances;
        }
    }
    if let Some(scheduler) = &manifest.scheduler {
        scheduler
            .profile(id, None)
            .validate()
            .map_err(|_| invalid("invalid_setting", Some("scheduler".into())))?;
        capacity += u32::from(scheduler.enabled);
    }
    if capacity > crate::supervisor::MAX_ACTIVE as u32 {
        return Err(invalid("project_capacity", Some("workers".into())));
    }
    roost_watch::Rules::compile(&manifest.watch.rules())
        .map_err(|_| invalid("invalid_watch_rules", Some("watch".into())))?;
    Ok(())
}

fn invalid(reason: &str, field: Option<String>) -> Source {
    Source::Invalid {
        reason: reason.into(),
        field,
    }
}
