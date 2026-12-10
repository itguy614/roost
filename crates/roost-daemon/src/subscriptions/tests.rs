use std::{fs, path::PathBuf};

use roost_core::{
    Project, ProjectId,
    event::{Event, EventKind},
    metrics::{ProcessGeneration, ProcessKind, ProcessSample, RAW_SECONDS},
    unix_timestamp,
};
use roost_ipc::{
    Client, ClientError, HelloParams,
    events::EventHistoryParams,
    metrics::Resolution,
    subscriptions::{Position, Subscription},
};
use tokio::task::JoinHandle;

use super::*;
use crate::Daemon;

const WAIT: Duration = Duration::from_secs(9);

struct Harness {
    daemon: Arc<Daemon>,
    task: JoinHandle<std::io::Result<()>>,
    path: PathBuf,
}

impl Harness {
    async fn new() -> Self {
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "r34-{}",
            &Uuid::new_v4().simple().to_string()[..12]
        ));
        // macOS's Unix socket path limit is shorter than the system temporary
        // directory can accommodate under some test runners.
        let path = if path.as_os_str().len() > 78 {
            PathBuf::from("/tmp").join(path.file_name().unwrap())
        } else {
            path
        };
        Self::bind(path).await
    }

    async fn bind(path: PathBuf) -> Self {
        let daemon = Arc::new(Daemon::bind(&path).await.unwrap());
        let task = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.accept().await }
        });
        Self { daemon, task, path }
    }

    fn store(&self) -> Store {
        Store::open(&self.daemon.service.db).unwrap()
    }

    fn project(&self) -> ProjectId {
        let path = self.path.join(Uuid::new_v4().simple().to_string());
        fs::create_dir(&path).unwrap();
        fs::write(path.join("artisan"), "").unwrap();
        let project = Project::register(&path).unwrap();
        self.store().create_project(&project).unwrap();
        project.id
    }

    fn publish_event(&self, project_id: ProjectId, at: u64) -> Event {
        let event = Event {
            id: Uuid::new_v4(),
            project_id,
            at,
            profile_id: Uuid::nil(),
            slot: 0,
            process_kind: ProcessKind::Worker,
            kind: EventKind::PermanentRecoveryFailure,
            crash_id: None,
            actions_suppressed: false,
        };
        self.store()
            .with_event_wake(self.daemon.service.feeds.event_wake.clone())
            .record_recovery_failure(&event)
            .unwrap();
        event
    }

    async fn events(&self, project_id: Option<ProjectId>, position: Position) -> Subscription {
        Subscription::events(&self.path, EventScope { project_id }, position)
            .await
            .unwrap()
    }

    fn samples(&self, project_id: ProjectId, at: u64, count: usize) {
        let sample = ProcessSample {
            identity: ProcessGeneration {
                project_id,
                kind: ProcessKind::Worker,
                profile_id: Uuid::new_v4(),
                slot: 0,
                instance_id: Uuid::new_v4(),
                generation: 1,
            },
            observed_at: at,
            cpu_percent: Some(11.0),
            rss_bytes: Some(1),
            uptime_seconds: Some(2),
            peak_rss_bytes: Some(3),
        };
        self.store()
            .save_process_samples(&vec![sample; count])
            .unwrap();
        wake(&self.daemon.service.feeds.process_raw);
    }

    async fn wait_for_capacity(&self, count: usize) {
        timeout(WAIT, async {
            while self.daemon.service.feeds.sessions.available_permits() != count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.daemon.service.feeds.stop();
        self.task.abort();
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn process(project_id: ProjectId) -> MetricScope {
    MetricScope::Process {
        project_id,
        profile_id: None,
        resolution: Resolution::Raw,
    }
}

async fn next(subscription: &mut Subscription) -> FeedMessage {
    timeout(WAIT, subscription.next()).await.unwrap().unwrap()
}

async fn data(subscription: &mut Subscription, expected: Phase) -> (Vec<wire::Record>, String) {
    let FeedMessage::Data {
        phase,
        items,
        next_cursor,
        checkpoint_through,
    } = next(subscription).await
    else {
        panic!("expected a {expected:?} data frame");
    };
    assert_eq!(phase, expected);
    assert_eq!(
        serde_json::from_str::<Value>(&next_cursor).unwrap()["after"].to_string(),
        checkpoint_through
    );
    (items, next_cursor)
}

fn resume(cursor: &str) -> Position {
    Position::Resume {
        cursor: cursor.into(),
    }
}

fn error_kind(error: ClientError) -> Value {
    let ClientError::Rpc(error) = error else {
        panic!("expected RPC error, got {error}");
    };
    error.data.unwrap()["kind"].clone()
}

#[tokio::test]
async fn subscription_replays_then_follows_commits_and_reconnects_via_legacy_polling() {
    let h = Harness::new().await;
    let project = h.project();
    let replay = h.publish_event(project, 100);
    let mut feed = h.events(Some(project), Position::Retained).await;
    let initial = feed.acknowledgement().next_cursor.clone();
    assert_eq!(feed.acknowledgement().replay_through, "1");
    // The write is guaranteed to occur after the server captured the replay
    // watermark. The peer has deliberately consumed no replay data yet.
    let live = h.publish_event(project, 99);
    let (records, _) = data(&mut feed, Phase::Replay).await;
    assert_eq!(records[0].data["id"], json!(replay.id));
    let (boundary, _) = data(&mut feed, Phase::Live).await;
    assert!(boundary.is_empty());
    let (records, checkpoint) = data(&mut feed, Phase::Live).await;
    assert_eq!(records[0].data["id"], json!(live.id));
    feed.unsubscribe().await.unwrap();
    h.wait_for_capacity(SESSIONS).await;

    let mut polling = Client::connect(&h.path).await.unwrap();
    let page = polling
        .event_history(&EventHistoryParams {
            project_id: Some(project),
            cursor: Some(initial),
            limit: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(page["items"][0]["id"], json!(replay.id));
    let pending = page["next_cursor"].as_str().unwrap();
    let err = Subscription::events(
        &h.path,
        EventScope {
            project_id: Some(project),
        },
        resume(pending),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error_kind(err), "cursor_not_drained");
    let page = polling
        .event_history(&EventHistoryParams {
            project_id: Some(project),
            cursor: Some(pending.into()),
            limit: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(page["items"][0]["id"], json!(live.id));
    assert_eq!(page["next_cursor"], checkpoint);
    let mut feed = h.events(Some(project), resume(&checkpoint)).await;
    assert!(data(&mut feed, Phase::Live).await.0.is_empty());
    let after = h.publish_event(project, 101);
    assert_eq!(
        data(&mut feed, Phase::Live).await.0[0].data["id"],
        json!(after.id)
    );
}

#[tokio::test]
async fn metric_feed_polling_and_push_share_exact_retention_lineage_and_scope() {
    let h = Harness::new().await;
    let project = h.project();
    let other = h.project();
    let now = unix_timestamp();
    h.samples(project, now, 1);
    h.samples(other, now + 10_000, 1);
    let mut client = Client::connect(&h.path).await.unwrap();

    let page = client
        .metric_feed_history(process(project), Position::Retained)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let checkpoint = page.next_cursor;
    let old = h.events(None, Position::Latest).await;
    let event_cursor = old.acknowledgement().next_cursor.clone();
    old.unsubscribe().await.unwrap();
    let err = client
        .metric_feed_history(process(project), resume(&event_cursor))
        .await
        .unwrap_err();
    assert_eq!(error_kind(err), "cursor_invalid");
    let err = client
        .metric_feed_history(process(other), resume(&checkpoint))
        .await
        .unwrap_err();
    assert_eq!(error_kind(err), "cursor_scope_mismatch");
    let future = client
        .metric_feed_history(process(other), Position::Retained)
        .await
        .unwrap();
    assert_eq!(future.items[0].sequence, "2");

    // A backwards wall clock change and deletion of the last (unrelated)
    // series must leave the project checkpoint at the same committed head.
    h.store().maintain_process_metrics(now - 1).unwrap();
    h.store().delete_project(other).unwrap();
    let mut feed = Subscription::metrics(&h.path, process(project), resume(&checkpoint))
        .await
        .unwrap();
    assert_eq!(feed.acknowledgement().replay_through, "2");
    assert_eq!(data(&mut feed, Phase::Live).await.1, checkpoint);
    feed.unsubscribe().await.unwrap();

    let initial = Scope::Metric(process(project))
        .cursor(&page.lineage, 0)
        .unwrap();
    h.store()
        .maintain_process_metrics(now + RAW_SECONDS + 300)
        .unwrap();
    let expired = client
        .metric_feed_history(process(project), resume(&initial))
        .await
        .unwrap_err();
    let ClientError::Rpc(expired) = expired else {
        panic!("expected expired checkpoint")
    };
    let expired = expired.data.unwrap();
    assert_eq!(expired["kind"], "cursor_expired");
    assert_eq!(expired["pruned_through"], "1");
    let recovery = expired["recovery_cursor"].as_str().unwrap();
    assert!(
        client
            .metric_feed_history(process(project), resume(recovery))
            .await
            .unwrap()
            .items
            .is_empty()
    );
}

#[tokio::test]
async fn sustained_live_backlog_ends_on_resumable_checkpoint_and_replays_duplicates() {
    let h = Harness::new().await;
    let project = h.project();
    let mut feed = Subscription::metrics(&h.path, process(project), Position::Latest)
        .await
        .unwrap();
    let (_, initial) = data(&mut feed, Phase::Live).await;
    h.samples(project, unix_timestamp(), 600);
    let mut cursor = initial.clone();
    let mut delivered = 0;
    for _ in 0..BURST_FRAMES {
        let (rows, next) = data(&mut feed, Phase::Live).await;
        assert_eq!(rows.len(), wire::MAX_ITEMS);
        for record in rows {
            delivered += 1;
            assert_eq!(record.sequence, delivered.to_string());
        }
        cursor = next;
    }
    let FeedMessage::Terminal { error } = next(&mut feed).await else {
        panic!("expected catch-up outcome");
    };
    assert_eq!(error.data.unwrap()["kind"], "catch_up_required");
    h.wait_for_capacity(SESSIONS).await;

    let mut ordinary = Client::connect(&h.path).await.unwrap();
    let duplicate = ordinary
        .metric_feed_history(process(project), resume(&initial))
        .await
        .unwrap();
    assert_eq!(duplicate.items[0].sequence, "1");
    let mut feed = Subscription::metrics(&h.path, process(project), resume(&cursor))
        .await
        .unwrap();
    let (first, _) = data(&mut feed, Phase::Replay).await;
    let (rest, _) = data(&mut feed, Phase::Replay).await;
    assert_eq!(first[0].sequence, "513");
    assert_eq!(rest.last().unwrap().sequence, "600");
    assert!(data(&mut feed, Phase::Live).await.0.is_empty());
}

async fn raw_request(socket: &mut BufReader<UnixStream>, request: Value) {
    rpc::write_frame(socket.get_mut(), &serde_json::to_vec(&request).unwrap())
        .await
        .unwrap();
}

async fn raw_frame(socket: &mut BufReader<UnixStream>) -> Option<Value> {
    timeout(WAIT, rpc::read_frame(socket, wire::MAX_FRAME))
        .await
        .unwrap()
        .unwrap()
        .map(|bytes| serde_json::from_slice(&bytes).unwrap())
}

async fn raw_connection(h: &Harness) -> BufReader<UnixStream> {
    BufReader::new(
        UnixStream::connect(h.path.join(rpc::endpoint::SOCKET_NAME))
            .await
            .unwrap(),
    )
}

async fn negotiate(socket: &mut BufReader<UnixStream>) {
    raw_request(
        socket,
        json!({"jsonrpc":"2.0","id":1,"method":"daemon.hello",
        "params":HelloParams { protocol_version: 1 }}),
    )
    .await;
    assert_eq!(
        raw_frame(socket).await.unwrap()["result"]["protocol_version"],
        1
    );
}

#[tokio::test]
async fn admission_releases_after_repeated_ack_disconnect_and_shutdown() {
    let h = Harness::new().await;
    let mut legacy = raw_connection(&h).await;
    raw_request(
        &mut legacy,
        json!({"jsonrpc":"2.0","id":1,"method":"event.subscribe",
        "params":{"stream_version":1,"scope":{},"position":{"kind":"latest"}}}),
    )
    .await;
    assert!(raw_frame(&mut legacy).await.unwrap()["error"].is_object());
    negotiate(&mut legacy).await;

    let mut held = Vec::new();
    for _ in 0..SESSIONS {
        held.push(h.events(None, Position::Latest).await);
    }
    let err = Subscription::events(&h.path, EventScope { project_id: None }, Position::Latest)
        .await
        .err()
        .unwrap();
    assert_eq!(error_kind(err), "subscription_limit");
    raw_request(
        &mut legacy,
        json!({"jsonrpc":"2.0","id":2,"method":"daemon.status"}),
    )
    .await;
    assert!(raw_frame(&mut legacy).await.unwrap()["result"].is_object());

    for _ in 0..8 {
        held.pop().unwrap().unsubscribe().await.unwrap();
        h.wait_for_capacity(1).await;
        held.push(h.events(None, Position::Latest).await);
    }
    drop(held.pop());
    h.wait_for_capacity(1).await;
    let mut raw = raw_connection(&h).await;
    negotiate(&mut raw).await;
    raw_request(
        &mut raw,
        json!({"jsonrpc":"2.0","id":2,"method":"event.subscribe",
        "params":{"stream_version":1,"scope":{},"position":{"kind":"latest"}}}),
    )
    .await;
    let subscription = raw_frame(&mut raw).await.unwrap()["result"]["subscription_id"].clone();
    assert!(subscription.is_string());
    raw_request(
        &mut raw,
        json!({"jsonrpc":"2.0","id":3,"method":"event.unsubscribe",
        "params":{"subscription_id":subscription}}),
    )
    .await;
    loop {
        let frame = raw_frame(&mut raw).await.unwrap();
        if frame["id"] == 3 {
            assert_eq!(frame["result"]["subscription_id"], subscription);
            break;
        }
        assert_eq!(frame["method"], "event.update");
    }
    assert!(raw_frame(&mut raw).await.is_none());
    h.wait_for_capacity(1).await;
    h.daemon.shutdown(false).await;
    h.wait_for_capacity(SESSIONS).await;
    timeout(WAIT, async {
        while h.daemon.service.feeds.reads.available_permits() != SESSIONS {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

fn restrict_receive_buffer(raw: &BufReader<UnixStream>) {
    use std::os::fd::AsRawFd;
    let size: libc::c_int = 1024;
    // Restrict the socket's receive buffer and leave replay unread.
    let result = unsafe {
        libc::setsockopt(
            raw.get_ref().as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&size as *const libc::c_int).cast(),
            size_of_val(&size) as libc::socklen_t,
        )
    };
    assert_eq!(result, 0);
}

#[tokio::test]
async fn blocked_reader_times_out_and_releases_the_admission() {
    let h = Harness::new().await;
    let project = h.project();
    h.samples(project, unix_timestamp(), 600);
    let mut raw = raw_connection(&h).await;
    negotiate(&mut raw).await;
    raw_request(&mut raw, json!({"jsonrpc":"2.0","id":2,"method":"metrics.subscribe",
        "params":Subscribe { stream_version:1, scope:process(project), position:Position::Retained }})).await;
    let ack = raw_frame(&mut raw).await.unwrap();
    assert!(ack["result"].is_object());
    restrict_receive_buffer(&raw);
    let mut ordinary = Client::connect(&h.path).await.unwrap();
    assert!(ordinary.status().await.is_ok());
    let started = Instant::now();
    h.wait_for_capacity(SESSIONS).await;
    assert!(
        started.elapsed() >= Duration::from_secs(4),
        "reader did not stall a frame"
    );
    assert!(
        Client::connect(&h.path)
            .await
            .unwrap()
            .status()
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn missed_wake_reconciles_only_while_a_feed_is_open() {
    let h = Harness::new().await;
    let project = h.project();
    let mut feed = h.events(None, Position::Latest).await;
    data(&mut feed, Phase::Live).await;
    let event = Event {
        id: Uuid::new_v4(),
        project_id: project,
        at: 100,
        profile_id: Uuid::nil(),
        slot: 0,
        process_kind: ProcessKind::Worker,
        kind: EventKind::PermanentRecoveryFailure,
        crash_id: None,
        actions_suppressed: false,
    };
    // Deliberately use a store connection without a commit signal.
    h.store().record_recovery_failure(&event).unwrap();
    assert_eq!(
        data(&mut feed, Phase::Live).await.0[0].data["id"],
        json!(event.id)
    );
    feed.unsubscribe().await.unwrap();
    h.wait_for_capacity(SESSIONS).await;
    assert_eq!(h.daemon.service.feeds.events.receiver_count(), 0);
}

#[tokio::test]
async fn commit_while_replay_is_held_is_delivered_on_the_live_side() {
    let h = Harness::new().await;
    let project = h.project();
    let before = h.publish_event(project, 100);
    let service = &h.daemon.service;
    let scope = Scope::Event(EventScope {
        project_id: Some(project),
    });
    let wake = service.feeds.wake_for(&scope);
    let prepared = scope.prepare(&h.store(), Position::Retained).unwrap();
    let mut session = Session {
        service,
        family: Family::Event,
        id: Uuid::new_v4(),
        scope,
        wake,
        checkpoint: prepared.checkpoint,
        log_removals: 0,
        replay_high: Some(prepared.high),
        burst: 0,
        frames: 0,
        queries: 0,
        scanned: 0,
    };
    let (mut writer, reader) = tokio::io::duplex(4096);
    let mut reader = BufReader::new(reader);
    let replay = session.prepare_frame().await;
    let after = h.publish_event(project, 99);
    session.publish(&mut writer, replay).await.unwrap();
    assert!(session.prepare_frame().await.unwrap().is_none());
    session.publish(&mut writer, Ok(None)).await.unwrap();
    let live = session.prepare_frame().await;
    session.publish(&mut writer, live).await.unwrap();

    for (phase, ids) in [
        ("replay", vec![before.id]),
        ("live", vec![]),
        ("live", vec![after.id]),
    ] {
        let raw = rpc::read_frame(&mut reader, wire::MAX_FRAME)
            .await
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_slice(&raw).unwrap();
        let message = &reply["params"]["message"];
        assert_eq!(message["phase"], phase);
        let actual = message["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>();
        assert_eq!(json!(actual), json!(ids));
    }
}

#[tokio::test]
async fn cancelling_a_read_retains_its_budget_until_the_blocking_job_exits() {
    let h = Harness::new().await;
    let service = h.daemon.service.clone();
    let (started, running) = tokio::sync::oneshot::channel();
    let (release, finish) = std::sync::mpsc::channel();
    let query = tokio::spawn(async move {
        service
            .feeds
            .query(&service, move |_store| {
                started.send(()).unwrap();
                finish.recv_timeout(WAIT).unwrap();
                Ok(())
            })
            .await
    });
    timeout(WAIT, running).await.unwrap().unwrap();
    query.abort();
    assert!(query.await.unwrap_err().is_cancelled());
    assert_eq!(
        h.daemon.service.feeds.reads.available_permits(),
        SESSIONS - 1
    );
    release.send(()).unwrap();
    timeout(WAIT, async {
        while h.daemon.service.feeds.reads.available_permits() != SESSIONS {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn raw_and_rollup_checkpoints_are_independent_and_live_retention_is_reported() {
    let h = Harness::new().await;
    let project = h.project();
    let now = unix_timestamp() / 300 * 300;
    h.samples(project, now - 600, 1);
    h.samples(project, now - 300, 1);
    for _ in 0..2 {
        h.store().maintain_process_metrics(now).unwrap();
    }

    let rollup_scope = MetricScope::Process {
        project_id: project,
        profile_id: None,
        resolution: Resolution::FiveMinutes,
    };
    let mut rollups = Subscription::metrics(&h.path, rollup_scope.clone(), Position::Retained)
        .await
        .unwrap();
    let (rows, rollup_cursor) = data(&mut rollups, Phase::Replay).await;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.data.contains_key("from") && row.data.contains_key("to"))
    );
    rollups.unsubscribe().await.unwrap();

    let mut ordinary = Client::connect(&h.path).await.unwrap();
    let err = ordinary
        .metric_feed_history(process(project), resume(&rollup_cursor))
        .await
        .unwrap_err();
    assert_eq!(error_kind(err), "cursor_scope_mismatch");
    // A separate profile cursor also cannot be reused for this project-wide feed.
    let unrelated_profile = MetricScope::Process {
        project_id: project,
        profile_id: Some(Uuid::new_v4()),
        resolution: Resolution::Raw,
    };
    let filtered = ordinary
        .metric_feed_history(unrelated_profile, Position::Retained)
        .await
        .unwrap();
    assert!(filtered.items.is_empty());
    assert_eq!(
        serde_json::from_str::<Value>(&filtered.next_cursor).unwrap()["after"],
        2
    );
    let err = ordinary
        .metric_feed_history(process(project), resume(&filtered.next_cursor))
        .await
        .unwrap_err();
    assert_eq!(error_kind(err), "cursor_scope_mismatch");

    let mut raw = Subscription::metrics(&h.path, process(project), Position::Latest)
        .await
        .unwrap();
    data(&mut raw, Phase::Live).await;
    h.samples(project, now, 1);
    let (row, _) = data(&mut raw, Phase::Live).await;
    assert_eq!(row[0].sequence, "3");
    // Make a commit visible to the store without waking this connection, then
    // prune through it before notifying the reader.
    let sample = ProcessSample {
        identity: ProcessGeneration {
            project_id: project,
            kind: ProcessKind::Worker,
            profile_id: Uuid::new_v4(),
            slot: 0,
            instance_id: Uuid::new_v4(),
            generation: 1,
        },
        observed_at: now + 1,
        cpu_percent: None,
        rss_bytes: None,
        uptime_seconds: None,
        peak_rss_bytes: None,
    };
    h.store().save_process_samples(&[sample]).unwrap();
    h.store()
        .maintain_process_metrics(now + RAW_SECONDS + 300)
        .unwrap();
    wake(&h.daemon.service.feeds.process_raw);
    let FeedMessage::Terminal { error } = next(&mut raw).await else {
        panic!("expected retention terminal");
    };
    let details = error.data.unwrap();
    assert_eq!(details["kind"], "cursor_expired");
    assert_eq!(details["pruned_through"], "4");
    let recovery = details["recovery_cursor"].as_str().unwrap();
    let poll = ordinary
        .metric_feed_history(process(project), resume(recovery))
        .await
        .unwrap();
    assert!(poll.items.is_empty());
}

#[tokio::test]
async fn restart_resumes_same_database_and_rejects_cursor_for_replacement_database() {
    let mut original = Harness::new().await;
    let id = original.project();
    let project = original.store().get_project(id).unwrap().unwrap();
    let first = original.publish_event(id, 10);
    let mut feed = original.events(Some(id), Position::Retained).await;
    let (rows, checkpoint) = data(&mut feed, Phase::Replay).await;
    assert_eq!(rows[0].data["id"], json!(first.id));
    feed.unsubscribe().await.unwrap();

    // Release the actual daemon and its socket/lock before binding again.
    original.daemon.shutdown(true).await;
    original.wait_for_capacity(SESSIONS).await;
    original.task.abort();
    assert!((&mut original.task).await.unwrap_err().is_cancelled());
    let state = std::mem::take(&mut original.path);
    drop(original);

    let restarted = Harness::bind(state).await;
    let second = restarted.publish_event(id, 11);
    let mut feed = restarted.events(Some(id), resume(&checkpoint)).await;
    let (rows, _) = data(&mut feed, Phase::Replay).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].data["id"], json!(second.id));
    feed.unsubscribe().await.unwrap();

    // Keep the project and scope valid, but replace the backing lineage.
    let replacement = Harness::new().await;
    replacement.store().create_project(&project).unwrap();
    let error = Subscription::events(
        &replacement.path,
        EventScope {
            project_id: Some(id),
        },
        resume(&checkpoint),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error_kind(error), "cursor_lineage_changed");
    replacement.wait_for_capacity(SESSIONS).await;
}

fn log_status(project: ProjectId) -> roost_core::worker_runtime::WorkerStatus {
    roost_core::worker_runtime::WorkerStatus {
        id: Uuid::new_v4(),
        project_id: project,
        profile_id: roost_core::WorkerProfileId(Uuid::new_v4()),
        slot: 2,
        generation: 1,
        desired_state: roost_core::DesiredState::Running,
        state: roost_core::worker_runtime::ObservedState::Running,
        identity: None,
        started_at: None,
        last_exit: None,
        restarts: 0,
        rapid_failures: 0,
        retry_in_ms: None,
        recovery_blocked: false,
        last_error: None,
        reason: None,
        launch_failure: None,
    }
}

fn stage_log(
    stage: &mut crate::logs::Stage,
    status: &roost_core::worker_runtime::WorkerStatus,
    stream: roost_core::worker_runtime::OutputStream,
    lines: &[&str],
    summaries: usize,
) {
    let ring = lines
        .iter()
        .map(|line| roost_core::worker_runtime::OutputSummary {
            instance_id: status.id,
            generation: status.generation,
            at: 100,
            stream,
            bytes: line.len() as u32,
            newlines: 1,
            text: (*line).to_owned(),
        })
        .collect();
    stage.pipe(
        status,
        stream,
        &roost_process::DrainResult {
            complete: false,
            saw_output: true,
            summaries,
            interrupted: None,
        },
        &ring,
    );
}

fn workers_log(project_id: ProjectId) -> rpc::logs::Scope {
    rpc::logs::Scope {
        project_id,
        source: rpc::logs::Source::Workers,
    }
}

#[tokio::test]
async fn staged_final_output_keeps_order_and_attribution_after_replacement() {
    use roost_core::worker_runtime::OutputStream::{Stderr, Stdout};
    use rpc::logs::{Entry, GapReason};
    use std::{sync::Barrier, thread};

    let h = Harness::new().await;
    let service = &h.daemon.service;
    let initial = log_status(h.project());
    let mut replacement = initial.clone();
    replacement.id = Uuid::new_v4();
    replacement.generation += 1;
    let mut quiet = initial.clone();
    quiet.slot += 1;
    quiet.id = Uuid::new_v4();
    let staged = Barrier::new(2);
    let finish = Barrier::new(2);
    thread::scope(|threads| {
        threads.spawn(|| {
            assert!(service.capture_and_publish(|stage| {
                {
                    let _guard = service.workers.lock().unwrap();
                    stage_log(
                        stage,
                        &initial,
                        Stderr,
                        &["terminal error", "stack tail"],
                        400,
                    );
                    stage.gap(&initial, Stderr, GapReason::ExitDrainInterrupted, None);
                    stage_log(stage, &quiet, Stdout, &["quiet"], 1);
                }
                staged.wait();
                finish.wait();
                true
            }));
        });
        staged.wait();
        assert!(service.workers.try_lock().is_ok());
        assert!(service.logs.try_lock().is_ok());
        // The old capture pass has released supervision, but a following pass
        // cannot publish a replacement ahead of that already staged tail.
        assert!(service.log_stage.try_lock().is_err());
        threads.spawn(|| {
            assert!(service.capture_and_publish(|stage| {
                stage_log(stage, &replacement, Stderr, &["new generation"], 1);
                true
            }));
        });
        finish.wait();
    });
    let mut client = Client::connect(&h.path).await.unwrap();
    let page = client
        .log_read(workers_log(initial.project_id), Position::Retained)
        .await
        .unwrap();
    assert_eq!(
        page.items
            .iter()
            .map(|row| row.sequence.as_str())
            .collect::<Vec<_>>(),
        ["1", "2", "3", "4", "5", "6"]
    );
    assert!(matches!(
        &page.items[0].entry,
        Entry::CaptureGap {
            reason: GapReason::IngressLimit,
            omitted: Some(398),
            ..
        }
    ));
    for (item, (owner, stream, text)) in [1, 2, 4, 5].into_iter().map(|i| &page.items[i]).zip([
        (&initial, Stderr, "terminal error"),
        (&initial, Stderr, "stack tail"),
        (&quiet, Stdout, "quiet"),
        (&replacement, Stderr, "new generation"),
    ]) {
        assert_eq!(
            (item.profile_id, item.slot),
            (owner.profile_id.0, owner.slot)
        );
        assert!(matches!(&item.entry, Entry::Output { summary } if
            (summary.instance_id, summary.generation, summary.stream, summary.text.as_str()) ==
            (owner.id, owner.generation, stream, text)));
    }
    assert!(matches!(
        &page.items[3].entry,
        Entry::CaptureGap {
            reason: GapReason::ExitDrainInterrupted,
            omitted: None,
            ..
        }
    ));
}

#[tokio::test]
async fn log_cursor_recent_resume_retention_scope_and_boot_lineage() {
    use roost_core::worker_runtime::OutputStream::Stdout;
    let mut h = Harness::new().await;
    let status = log_status(h.project());
    let scope = workers_log(status.project_id);
    let other = workers_log(h.project());
    let mut client = Client::connect(&h.path).await.unwrap();
    let initial = client.log_read(scope, Position::Latest).await.unwrap();
    let long = "\\".repeat(512);
    for _ in 0..140 {
        h.daemon.service.capture_and_publish(|stage| {
            stage_log(stage, &status, Stdout, &[&long], 1);
            true
        });
    }

    let mut page = client.log_read(scope, Position::Recent).await.unwrap();
    assert!(
        page.skipped_through
            .as_ref()
            .unwrap()
            .parse::<usize>()
            .unwrap()
            > 12
    );
    let skipped = page
        .skipped_through
        .clone()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let mut expected = skipped + 1;
    loop {
        for row in &page.items {
            assert_eq!(row.sequence.parse::<u64>().unwrap(), expected);
            expected += 1;
        }
        if !page.has_more {
            break;
        }
        assert!(page.items.len() < rpc::logs::MAX_ITEMS);
        page = client
            .log_read(
                scope,
                Position::Resume {
                    cursor: page.next_cursor,
                },
            )
            .await
            .unwrap();
    }
    assert_eq!(expected, 141);
    for wrong in [
        other,
        rpc::logs::Scope {
            source: rpc::logs::Source::Scheduler,
            ..scope
        },
    ] {
        let error = client
            .log_read(
                wrong,
                Position::Resume {
                    cursor: page.next_cursor.clone(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, ClientError::Rpc { .. }));
    }

    for _ in 0..66 {
        h.daemon.service.capture_and_publish(|stage| {
            for _ in 0..64 {
                stage_log(stage, &status, Stdout, &["short"], 1);
            }
            true
        });
    }
    let filtered = client.log_read(other, Position::Retained).await.unwrap();
    assert!(filtered.items.is_empty() && filtered.has_more);
    assert_eq!(
        filtered.checkpoint_through.parse::<u64>().unwrap(),
        filtered.pruned_through.parse::<u64>().unwrap() + replay::SCAN_WINDOW
    );
    let error = client
        .log_read(
            scope,
            Position::Resume {
                cursor: initial.next_cursor,
            },
        )
        .await
        .unwrap_err();
    let ClientError::Rpc(rpc::RpcError {
        data: Some(data), ..
    }) = error
    else {
        panic!("{error:?}")
    };
    assert_eq!(data["kind"], "cursor_expired");
    assert_eq!(data["missing_from"], "1");
    assert_eq!(data["scope_uncertain"], true);
    let boundary = data["pruned_through"]
        .as_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let recovered = client
        .log_read(
            scope,
            Position::Resume {
                cursor: data["recovery_cursor"].as_str().unwrap().to_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        recovered.items[0].sequence.parse::<u64>().unwrap(),
        boundary + 1
    );

    let state = std::mem::take(&mut h.path);
    drop(client);
    h.daemon.shutdown(false).await;
    h.task.abort();
    assert!((&mut h.task).await.unwrap_err().is_cancelled());
    drop(h);
    let restarted = Harness::bind(state).await;
    let error = Client::connect(&restarted.path)
        .await
        .unwrap()
        .log_read(
            scope,
            Position::Resume {
                cursor: recovered.next_cursor,
            },
        )
        .await
        .unwrap_err();
    let ClientError::Rpc(rpc::RpcError {
        data: Some(data), ..
    }) = error
    else {
        panic!("{error:?}")
    };
    assert_eq!(data["kind"], "cursor_lineage_changed");
    assert_ne!(data["lineage"], recovered.lineage);
}

#[tokio::test]
async fn log_subscription_replays_then_hands_off_and_releases_its_separate_slot() {
    use roost_core::worker_runtime::OutputStream::Stdout;
    use rpc::logs::{Message, Subscription as LogSubscription};
    let h = Harness::new().await;
    let status = log_status(h.project());
    let scope = workers_log(status.project_id);
    let publish = || {
        h.daemon.service.capture_and_publish(|stage| {
            stage_log(stage, &status, Stdout, &["identical"], 1);
            true
        })
    };
    publish();
    let mut feed = LogSubscription::open(&h.path, scope, Position::Retained)
        .await
        .unwrap();
    assert_eq!(feed.acknowledgement().replay_through, "1");
    let denied = LogSubscription::open(&h.path, scope, Position::Latest).await;
    assert!(matches!(denied, Err(ClientError::Rpc { .. })));
    let other_family = h.events(None, Position::Latest).await;
    publish();
    let mut last_applied = String::new();
    for (wanted, sequence) in [(Phase::Replay, "1"), (Phase::Live, "2")] {
        loop {
            let message = timeout(WAIT, feed.next()).await.unwrap().unwrap();
            let Message::Data {
                phase,
                items,
                next_cursor,
                ..
            } = message
            else {
                panic!("expected data")
            };
            if items.is_empty() {
                continue;
            }
            assert_eq!(phase, wanted);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].sequence, sequence);
            if sequence == "1" {
                last_applied = next_cursor;
            }
            break;
        }
    }
    feed.unsubscribe().await.unwrap();
    let mut resumed = LogSubscription::open(
        &h.path,
        scope,
        Position::Resume {
            cursor: last_applied,
        },
    )
    .await
    .unwrap();
    let Message::Data {
        phase: Phase::Replay,
        items,
        ..
    } = timeout(WAIT, resumed.next()).await.unwrap().unwrap()
    else {
        panic!("expected replay")
    };
    assert_eq!(items[0].sequence, "2");
    resumed.unsubscribe().await.unwrap();
    other_family.unsubscribe().await.unwrap();
    h.wait_for_capacity(SESSIONS).await;
}

#[tokio::test]
async fn blocked_log_reader_releases_admission_and_removed_scope_closes_feed() {
    use roost_core::worker_runtime::OutputStream::Stdout;
    use rpc::logs::{Message, Subscription as LogSubscription};
    let h = Harness::new().await;
    let status = log_status(h.project());
    let scope = workers_log(status.project_id);
    let large = "\\".repeat(512);
    for _ in 0..8 {
        assert!(h.daemon.service.capture_and_publish(|stage| {
            for _ in 0..64 {
                stage_log(stage, &status, Stdout, &[&large], 1);
            }
            true
        }));
    }
    let mut raw = raw_connection(&h).await;
    negotiate(&mut raw).await;
    restrict_receive_buffer(&raw);
    raw_request(
        &mut raw,
        json!({"jsonrpc":"2.0","id":2,"method":"log.subscribe",
        "params":Subscribe { stream_version:1, scope, position:Position::Retained }}),
    )
    .await;
    assert!(raw_frame(&mut raw).await.unwrap()["result"].is_object());
    let started = Instant::now();
    assert!(
        Client::connect(&h.path)
            .await
            .unwrap()
            .status()
            .await
            .is_ok()
    );
    h.wait_for_capacity(SESSIONS).await;
    assert!(
        started.elapsed() >= Duration::from_secs(4),
        "log reader did not block a frame"
    );

    let mut feed = LogSubscription::open(&h.path, scope, Position::Latest)
        .await
        .unwrap();
    let mut ordinary = Client::connect(&h.path).await.unwrap();
    ordinary
        .remove_project(&rpc::RemoveParams {
            id: status.project_id,
            expected_revision: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    timeout(WAIT, async {
        loop {
            if let Message::Terminal { error } = feed.next().await.unwrap() {
                assert_eq!(error.code, rpc::NOT_FOUND);
                break;
            }
        }
    })
    .await
    .unwrap();
    h.wait_for_capacity(SESSIONS).await;
    assert!(ordinary.status().await.is_ok());
}

#[tokio::test]
async fn log_live_catchup_stops_at_the_last_delivered_checkpoint() {
    use roost_core::worker_runtime::OutputStream::Stdout;
    use rpc::logs::{Message, Subscription as LogSubscription};
    let h = Harness::new().await;
    let status = log_status(h.project());
    let scope = workers_log(status.project_id);
    let mut feed = LogSubscription::open(&h.path, scope, Position::Latest)
        .await
        .unwrap();
    assert!(matches!(
        feed.next().await.unwrap(),
        Message::Data { phase: Phase::Live, items, .. } if items.is_empty()
    ));
    for _ in 0..4 {
        h.daemon.service.capture_and_publish(|stage| {
            for _ in 0..96 {
                stage_log(stage, &status, Stdout, &["continued"], 1);
            }
            true
        });
    }

    let mut after = 0;
    let mut cursor = String::new();
    for _ in 0..BURST_FRAMES {
        let Message::Data {
            phase: Phase::Live,
            items,
            next_cursor,
            ..
        } = timeout(WAIT, feed.next()).await.unwrap().unwrap()
        else {
            panic!("expected live data")
        };
        assert_eq!(items.len(), rpc::logs::MAX_ITEMS);
        for item in items {
            after += 1;
            assert_eq!(item.sequence.parse::<u64>().unwrap(), after);
        }
        cursor = next_cursor;
    }
    assert!(matches!(feed.next().await.unwrap(),
        Message::Terminal { error } if error.data.as_ref().is_some_and(|data| data["kind"] == "catch_up_required")));
    let page = Client::connect(&h.path)
        .await
        .unwrap()
        .log_read(scope, Position::Resume { cursor })
        .await
        .unwrap();
    assert_eq!(page.items[0].sequence.parse::<u64>().unwrap(), after + 1);
    h.wait_for_capacity(SESSIONS).await;
}
