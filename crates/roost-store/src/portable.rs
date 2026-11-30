use std::path::Path;

use roost_core::{
    Project, ProjectId, WorkerProfile, WorkerProfileId,
    portable::{Attachment, MAX_RETAINED_WORKERS},
};

use crate::{Error, Store};

impl Store {
    pub fn portable_workers(&self, project: ProjectId) -> Result<Vec<WorkerProfile>, Error> {
        let (records, bytes): (usize, usize) = self
            .one(
                c"SELECT json_array(count(*), coalesce(sum(length(CAST(data AS BLOB))), 0))
              FROM worker_profiles WHERE project_id = ?1",
                &project.0.to_string(),
            )?
            .ok_or(Error::Schema)?;
        // Leave room for preview and JSON-RPC envelope fields below the IPC frame limit.
        if records > MAX_RETAINED_WORKERS || bytes > 2 * 1024 * 1024 {
            return Err(Error::ConfigurationSnapshotLimit);
        }
        self.list_worker_profiles(project)
    }

    pub fn unretire_local_worker(
        &self,
        project: ProjectId,
        id: WorkerProfileId,
    ) -> Result<(), Error> {
        let mut attachment = self.portable_attachment(project)?;
        if attachment.source_hash.is_none()
            && let Some(binding) = attachment
                .workers
                .iter_mut()
                .find(|binding| binding.id == id && binding.retired)
        {
            binding.retired = false;
            self.set_portable_attachment(project, &attachment)?;
        }
        Ok(())
    }

    pub fn unretire_local_scheduler(&self, project: ProjectId) -> Result<(), Error> {
        let mut attachment = self.portable_attachment(project)?;
        if attachment.source_hash.is_none() && attachment.scheduler_retired {
            attachment.scheduler_retired = false;
            self.set_portable_attachment(project, &attachment)?;
        }
        Ok(())
    }

    pub fn portable_attachment(&self, project: ProjectId) -> Result<Attachment, Error> {
        Ok(self
            .one(
                c"SELECT data FROM portable_attachments WHERE project_id = ?1",
                &project.0.to_string(),
            )?
            .unwrap_or_default())
    }

    pub fn set_portable_attachment(
        &self,
        project: ProjectId,
        attachment: &Attachment,
    ) -> Result<(), Error> {
        self.0.query(
            c"INSERT INTO portable_attachments (project_id, data) VALUES (?1, ?2)
              ON CONFLICT(project_id) DO UPDATE SET data = excluded.data",
            &[
                Some(&project.0.to_string()),
                Some(&serde_json::to_string(attachment)?),
            ],
        )?;
        Ok(())
    }

    pub fn project_at_path(&self, path: &Path) -> Result<Option<Project>, Error> {
        self.one(
            c"SELECT data FROM projects WHERE path = ?1",
            path.to_str().ok_or(Error::Schema)?,
        )
    }
}
