use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{APP_DIRECTORY, ObservationIssue};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "path", rename_all = "snake_case")]
pub enum FixedAppPath {
    Absent,
    Present(PathBuf),
    Unavailable { reason: ObservationIssue },
}

#[derive(Debug, thiserror::Error)]
pub enum FixedPathError {
    #[error("home directory must be absolute")]
    HomeNotAbsolute,
    #[error("application path does not match the fixed per-user install location")]
    WrongLocation,
    #[error("path component is a symlink or has an untrusted type")]
    SymlinkOrType,
    #[error("application path is not owned by the current user")]
    WrongOwner,
    #[error("filesystem inspection failed")]
    Io(#[source] io::Error),
}

/// Inspect only the fixed per-user app location. This is a read-only check, not
/// sufficient for later destructive replacement; mutation must use no-follow
/// descriptor-relative operations to close the check/use race.
pub fn inspect_fixed_app_path(
    home: &Path,
    candidate: &Path,
) -> Result<FixedAppPath, FixedPathError> {
    if !home.is_absolute() || !candidate.is_absolute() {
        return Err(FixedPathError::HomeNotAbsolute);
    }
    let expected = home.join(APP_DIRECTORY);
    if candidate != expected {
        return Err(FixedPathError::WrongLocation);
    }
    let home_metadata = fs::symlink_metadata(home).map_err(FixedPathError::Io)?;
    if home_metadata.file_type().is_symlink() || !home_metadata.is_dir() {
        return Err(FixedPathError::SymlinkOrType);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if home_metadata.uid() != unsafe { libc::geteuid() } as u32
            || home_metadata.mode() & 0o022 != 0
        {
            return Err(FixedPathError::WrongOwner);
        }
    }
    let mut current = home.to_path_buf();
    for component in ["Applications", "Roost.app"] {
        current.push(component);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(FixedAppPath::Absent);
            }
            Err(error) => return Err(FixedPathError::Io(error)),
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(FixedPathError::SymlinkOrType);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // The installation and parent application directory are user-owned.
            if metadata.uid() != unsafe { libc::geteuid() } as u32 || metadata.mode() & 0o022 != 0 {
                return Err(FixedPathError::WrongOwner);
            }
        }
    }
    Ok(FixedAppPath::Present(current))
}
