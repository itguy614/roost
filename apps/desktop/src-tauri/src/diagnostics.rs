use std::{io, path::Path, time::Duration};

use roost_core::{
    ProjectId,
    worker_runtime::{OutputSummary, ProcessCrash, ProcessExit, ProcessProfileId},
};
use roost_ipc::{
    Client, ClientError, NOT_FOUND,
    workers::{CrashDetail, CrashOutputState, CrashParams, ProjectParams},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Bridge, BridgeError};

mod metrics;

const DEADLINE: Duration = Duration::from_secs(3);
const OUTPUT_BYTES: usize = 64 * 1024;
const OUTPUT_ROWS: usize = 128;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Source {
    Workers,
    Scheduler,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Read {
    Output(OutputRead),
    Metrics(metrics::Read),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum OutputRead {
    Logs,
    Crashes,
    Crash { crash_id: Uuid },
}

#[derive(Serialize)]
pub(crate) struct Output {
    rows: Vec<OutputSummary>,
    truncated: bool,
}

impl Output {
    fn bounded(mut rows: Vec<OutputSummary>) -> Self {
        let count = rows.len();
        let mut bytes = OUTPUT_BYTES;
        // Retain the latest timestamp groups, preserving daemon order on ties.
        rows.sort_by_key(|row| row.at);
        let mut visible = Vec::new();
        let mut truncated = false;
        for mut row in rows.into_iter().rev().take(OUTPUT_ROWS) {
            if row.text.len() > bytes {
                let mut start = row.text.len() - bytes;
                while !row.text.is_char_boundary(start) {
                    start += 1;
                }
                row.text.drain(..start);
                truncated = true;
            }
            bytes -= row.text.len();
            visible.push(row);
            if bytes == 0 {
                break;
            }
        }
        truncated |= visible.len() < count;
        visible.reverse();
        Self {
            rows: visible,
            truncated,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Report {
    id: Uuid,
    profile_id: Uuid,
    slot: u32,
    exit: ProcessExit,
    reason: String,
}

impl<P: ProcessProfileId> From<ProcessCrash<P>> for Report {
    fn from(report: ProcessCrash<P>) -> Self {
        Self {
            id: report.id,
            profile_id: report.profile_id.uuid(),
            slot: report.slot,
            exit: report.exit,
            reason: report.reason,
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Snapshot {
    Logs {
        output: Output,
    },
    Crashes {
        reports: Vec<Report>,
    },
    Crash {
        report: Report,
        output: Output,
        output_state: CrashOutputState,
    },
    #[serde(untagged)]
    Metrics(metrics::Snapshot),
}

fn scoped_crash<P: ProcessProfileId>(
    reply: CrashDetail<P>,
    id: ProjectId,
    crash_id: Uuid,
) -> Result<Snapshot, BridgeError> {
    if reply.report.project_id != id || reply.report.id != crash_id {
        return Err(BridgeError::NotFound);
    }
    let mut report = reply.report;
    let output = Output::bounded(std::mem::take(&mut report.output));
    Ok(Snapshot::Crash {
        report: report.into(),
        output,
        output_state: reply.output_state,
    })
}

fn fault(error: ClientError) -> BridgeError {
    if matches!(&error, ClientError::Rpc(rpc) if rpc.code == NOT_FOUND) {
        BridgeError::NotFound
    } else {
        error.into()
    }
}

async fn fetch(
    state: &Path,
    project: ProjectId,
    source: Source,
    read: Read,
    cursor: Option<String>,
) -> Result<Snapshot, BridgeError> {
    let mut client = Client::connect(state).await.map_err(|error| {
        if matches!(&error, ClientError::Io(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused))
        {
            BridgeError::Offline
        } else {
            fault(error)
        }
    })?;
    let read = match read {
        Read::Output(read) if cursor.is_none() => read,
        Read::Output(_) => return Err(BridgeError::InvalidResponse),
        Read::Metrics(read) => {
            if !client.supports(read.method()) {
                return Err(BridgeError::Unsupported);
            }
            return read
                .fetch(&mut client, project, cursor)
                .await
                .map(Snapshot::Metrics);
        }
    };
    let method = match (&read, source) {
        (OutputRead::Logs, Source::Workers) => "log.tail",
        (OutputRead::Logs, Source::Scheduler) => "scheduler.logs",
        (OutputRead::Crashes, Source::Workers) => "worker.crashes",
        (OutputRead::Crashes, Source::Scheduler) => "scheduler.crashes",
        (OutputRead::Crash { .. }, Source::Workers) => "worker.crash.get",
        (OutputRead::Crash { .. }, Source::Scheduler) => "scheduler.crash.get",
    };
    if !client.supports(method) {
        return Err(BridgeError::Unsupported);
    }

    let params = ProjectParams { id: project };
    match read {
        OutputRead::Logs => {
            let rows = match source {
                Source::Workers => client.tail_logs(&params).await,
                Source::Scheduler => client.scheduler_logs(&params).await,
            }
            .map_err(fault)?;
            Ok(Snapshot::Logs {
                output: Output::bounded(rows),
            })
        }
        OutputRead::Crashes => {
            // These legacy reads can reconcile Roost-owned leases. The desktop
            // invokes them only on entry, source change or explicit refresh.
            let reports = match source {
                Source::Workers => client
                    .recent_crashes(&params)
                    .await
                    .map_err(fault)?
                    .into_iter()
                    .filter(|report| report.project_id == project)
                    .map(Report::from)
                    .collect(),
                Source::Scheduler => client
                    .scheduler_crashes(&params)
                    .await
                    .map_err(fault)?
                    .into_iter()
                    .filter(|report| report.project_id == project)
                    .map(Report::from)
                    .collect(),
            };
            Ok(Snapshot::Crashes { reports })
        }
        OutputRead::Crash { crash_id } => {
            let params = CrashParams { id: crash_id };
            match source {
                Source::Workers => scoped_crash(
                    client.worker_crash(&params).await.map_err(fault)?,
                    project,
                    crash_id,
                ),
                Source::Scheduler => scoped_crash(
                    client.scheduler_crash(&params).await.map_err(fault)?,
                    project,
                    crash_id,
                ),
            }
        }
    }
}

#[tauri::command]
pub(crate) async fn project_diagnostics(
    bridge: tauri::State<'_, Bridge>,
    project: ProjectId,
    source: Source,
    read: Read,
    cursor: Option<String>,
) -> Result<Snapshot, BridgeError> {
    bridge.feeds.trace("canonical_read");
    let _read = bridge
        .diagnostics
        .try_lock()
        .map_err(|_| BridgeError::Busy)?;
    tokio::time::timeout(
        DEADLINE,
        fetch(&bridge.state_dir, project, source, read, cursor),
    )
    .await
    .map_err(|_| BridgeError::Timeout)?
}

#[cfg(test)]
mod tests {
    use roost_core::{WorkerProfileId, worker_runtime::OutputStream};

    use super::*;

    fn output(text: &str, at: u64) -> OutputSummary {
        OutputSummary {
            instance_id: Uuid::nil(),
            generation: 1,
            at,
            stream: OutputStream::Stdout,
            bytes: text.len() as u32,
            newlines: 0,
            text: text.into(),
        }
    }

    #[test]
    fn recent_output_is_bounded_and_retains_duplicate_rows_and_valid_utf8() {
        let report = Output::bounded(vec![output("duplicate", 1), output("duplicate", 1)]);
        assert_eq!(report.rows.len(), 2);
        assert!(!report.truncated);

        let oversized = "€".repeat(OUTPUT_BYTES);
        let report = Output::bounded(vec![output("older", 1), output(&oversized, 2)]);
        assert!(report.truncated);
        let text = &report.rows.last().unwrap().text;
        assert!(text.len() <= OUTPUT_BYTES && text.ends_with('€'));

        let rows = vec![output("", 0); OUTPUT_ROWS + 1];
        let report = Output::bounded(rows);
        assert!(report.truncated);
        assert_eq!(report.rows.len(), OUTPUT_ROWS);
    }

    #[test]
    fn crash_detail_requires_the_selected_project_and_report() {
        let project = ProjectId(Uuid::new_v4());
        let id = Uuid::new_v4();
        let report = || CrashDetail {
            report: ProcessCrash {
                id,
                project_id: project,
                profile_id: WorkerProfileId(Uuid::new_v4()),
                slot: 1,
                exit: ProcessExit {
                    code: Some(1),
                    signal: None,
                    at: 42,
                    requested_stop: false,
                    stop_cause: None,
                    forced: false,
                },
                reason: "worker exited".into(),
                output: Vec::new(),
            },
            output_state: CrashOutputState::Unavailable,
        };
        assert!(matches!(
            scoped_crash(report(), ProjectId(Uuid::new_v4()), id),
            Err(BridgeError::NotFound)
        ));
        assert!(matches!(
            scoped_crash(report(), project, Uuid::new_v4()),
            Err(BridgeError::NotFound)
        ));
        assert!(matches!(
            scoped_crash(report(), project, id),
            Ok(Snapshot::Crash {
                output_state: CrashOutputState::Unavailable,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn metrics_history_negotiates_and_forwards_exact_pinned_scope() {
        use roost_ipc::{read_frame, write_frame};
        use serde_json::{Value, json};
        use std::os::unix::fs::PermissionsExt;
        use tokio::{io::BufReader, net::UnixListener};

        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint = roost_ipc::endpoint::private_directory(root.path(), false)
            .unwrap()
            .join(roost_ipc::endpoint::SOCKET_NAME);
        let listener = UnixListener::bind(&endpoint).unwrap();
        std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600)).unwrap();

        let project = ProjectId(Uuid::new_v4());
        let profile = Uuid::new_v4();
        let server = tokio::spawn(async move {
            let mut channel = BufReader::new(listener.accept().await.unwrap().0);
            for (method, result) in [
                (
                    "daemon.hello",
                    json!({"protocol_version":1,"capabilities":["metrics.process.history"]}),
                ),
                (
                    "metrics.process.history",
                    json!({"resolution":"raw","retention_floor":10,
                    "items":[],"has_more":false,"next_cursor":"next"}),
                ),
            ] {
                let frame = read_frame(&mut channel, 65_536).await.unwrap().unwrap();
                let request: Value = serde_json::from_slice(&frame).unwrap();
                assert_eq!(request["method"], method);
                if method == "metrics.process.history" {
                    assert_eq!(
                        request["params"],
                        json!({"project_id":project,"profile_id":profile,
                        "resolution":"raw","from":10,"to":20,"cursor":"previous","limit":128})
                    );
                }
                let response = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
                write_frame(channel.get_mut(), &serde_json::to_vec(&response).unwrap())
                    .await
                    .unwrap();
            }
        });
        let read = serde_json::from_value(json!({"kind":"process_history","profile_id":profile,
            "range":{"resolution":"raw","from":10,"to":20}}))
        .unwrap();
        let snapshot = fetch(
            root.path(),
            project,
            Source::Workers,
            read,
            Some("previous".into()),
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(snapshot).unwrap(),
            json!({"kind":"process_history",
            "result":{"resolution":"raw","retention_floor":10,"items":[],"has_more":false,"next_cursor":"next"}})
        );
        server.await.unwrap();
    }
}
