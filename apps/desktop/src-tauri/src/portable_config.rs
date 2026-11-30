use std::{io::Write, path::Path};

use roost_core::ProjectId;
use roost_ipc::{
    Client,
    config::{Preview, Status, Target},
};
use tauri_plugin_dialog::DialogExt;

use crate::{Bridge, BridgeError};

async fn connect(state: &Path, method: &str) -> Result<Client, BridgeError> {
    let client = Client::connect(state).await?;
    if !client.supports(method) {
        return Err(BridgeError::Unsupported);
    }
    Ok(client)
}

fn read_error(error: roost_ipc::ClientError) -> BridgeError {
    match error {
        roost_ipc::ClientError::Rpc(ref rpc) if rpc.code == roost_ipc::DISCOVERY_BUSY => {
            BridgeError::Busy
        }
        _ => error.into(),
    }
}

#[tauri::command]
pub(crate) async fn read_portable_config(
    bridge: tauri::State<'_, Bridge>,
    id: ProjectId,
) -> Result<Status, BridgeError> {
    let mut client = connect(&bridge.state_dir, "config.get").await?;
    client.portable_config(id).await.map_err(read_error)
}

#[tauri::command]
pub(crate) async fn review_portable_config(
    bridge: tauri::State<'_, Bridge>,
    id: ProjectId,
) -> Result<Preview, BridgeError> {
    let mut client = connect(&bridge.state_dir, "config.validate").await?;
    client
        .validate_portable(&Target::Project { id })
        .await
        .map_err(read_error)
}

#[tauri::command]
pub(crate) async fn export_portable_config(
    bridge: tauri::State<'_, Bridge>,
    app: tauri::AppHandle,
    id: ProjectId,
) -> Result<bool, &'static str> {
    let _operation = bridge.operation.try_lock().map_err(|_| "busy")?;
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export portable settings")
        .set_file_name("roost-config.json")
        .add_filter("Roost configuration", &["json"])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "destination")? else {
        return Ok(false);
    };
    let path = path.into_path().map_err(|_| "destination")?;
    let mut client = connect(&bridge.state_dir, "config.export")
        .await
        .map_err(|_| "connection")?;
    let project = client
        .get_project(&roost_ipc::GetParams { id })
        .await
        .map_err(|_| "connection")?;
    let manifest = client
        .export_portable(id)
        .await
        .map_err(|error| match error {
            roost_ipc::ClientError::Rpc(rpc) if rpc.code == roost_ipc::CONFLICT => {
                "unrepresentable"
            }
            _ => "connection",
        })?;
    let mut json = serde_json::to_vec_pretty(&manifest).map_err(|_| "destination")?;
    json.push(b'\n');
    tokio::task::spawn_blocking(move || save_export(&path, &project.path, &json))
        .await
        .map_err(|_| "destination")??;
    Ok(true)
}

fn save_export(path: &Path, root: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let parent = path
        .parent()
        .filter(|_| path.is_absolute())
        .ok_or("destination")?;
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(roost_core::portable::FILENAME))
        && parent.canonicalize().map_err(|_| "destination")? == root
    {
        return Err("destination_source");
    }
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|_| "destination")?;
    staged.write_all(bytes).map_err(|_| "destination")?;
    staged.as_file().sync_all().map_err(|_| "destination")?;
    staged
        .persist_noclobber(path)
        .map_err(|error| match error.error.kind() {
            std::io::ErrorKind::AlreadyExists => "destination_exists",
            _ => "destination",
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_preserves_existing_source_and_writes_new_destination() {
        let root = tempfile::tempdir().unwrap();
        let canonical = root.path().canonicalize().unwrap();
        let source = root.path().join(".roost.json");
        let export = root.path().join("roost-config.json");
        std::fs::write(&source, b"source").unwrap();
        assert_eq!(
            save_export(&source, &canonical, b"export"),
            Err("destination_source")
        );
        assert_eq!(std::fs::read(&source).unwrap(), b"source");
        let absent = root.path().join(".ROOST.JSON");
        std::fs::remove_file(source).unwrap();
        assert_eq!(
            save_export(&absent, &canonical, b"export"),
            Err("destination_source")
        );
        assert!(!absent.exists());
        save_export(&export, &canonical, b"export").unwrap();
        assert_eq!(
            save_export(&export, &canonical, b"replacement"),
            Err("destination_exists")
        );
        assert_eq!(std::fs::read(export).unwrap(), b"export");
    }
}
