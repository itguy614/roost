use super::*;
use roost_core::portable::FILENAME;
use roost_ipc::config::{Apply, Detach, Effect, Outcome, Source, Target};

const FIRST: &str = r#"{
    "version":1,"name":"Portable Dispatch",
    "php":{"provider":"system"},
    "workers":[{"key":"main","name":"Queue Worker","connection":"database","queues":["critical","default"]}],
    "scheduler":{"enabled":true},
    "watch":{"enabled":true,"include":["**/*.json","**/*.php"]}
}"#;

async fn review(client: &mut Client, id: ProjectId) -> Apply {
    let preview = client
        .validate_portable(&Target::Project { id })
        .await
        .unwrap();
    assert!(preview.blockers.is_empty(), "{:?}", preview.blockers);
    Apply {
        id,
        review: preview.review.unwrap(),
        idempotency_key: Uuid::new_v4(),
    }
}

fn has_reason(
    result: Result<roost_ipc::Mutation<roost_ipc::config::Applied>, ClientError>,
    reason: &str,
) -> bool {
    matches!(result, Err(ClientError::Rpc(error)) if error.data.as_ref().is_some_and(|data| data["reason"] == reason))
}

#[tokio::test]
async fn portable_config_reuses_profile_ids_and_keeps_last_applied_configuration() {
    let h = Harness::new();
    let app = h.app("app with spaces", "graceful");
    let source = app.join(FILENAME);
    fs::write(&source, FIRST).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let candidate = client
        .validate_portable(&Target::Root { path: app.clone() })
        .await
        .unwrap();
    assert!(matches!(candidate.source, Source::Unattached { .. }));
    assert!(candidate.manifest.is_some());
    assert!(candidate.effective.is_none());
    assert!(client.list_projects().await.unwrap().is_empty());

    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let project = client.get_project(&GetParams { id }).await.unwrap();
    let original = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: project.revision,
            name: None,
            php: Some(PhpConfiguration {
                provider: project.provider,
                php_override: Some(h.php.clone()),
            }),
            idempotency_key: None,
        })
        .await
        .unwrap();
    client
        .set_autostart(&AutostartParams {
            id,
            enabled: true,
            expected_revision: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let group = group_members(&mut client, &h.root, &[id]).await;
    client
        .update_thresholds(&roost_ipc::alerts::ThresholdUpdateParams {
            profile_id: original.id,
            expected_revision: original.revision,
            rules: vec![],
            notifications: Some(true),
            idempotency_key: None,
        })
        .await
        .unwrap();
    let duplicate = client
        .validate_portable(&Target::Root { path: app.clone() })
        .await
        .unwrap();
    assert_eq!(duplicate.blockers, ["duplicate_root"]);
    let expected = client
        .validate_portable(&Target::Project { id })
        .await
        .unwrap();
    assert_eq!(expected.workers[0].effect, Effect::Adopt);
    assert_eq!(expected.workers[0].id, Some(original.id));

    let prepared = client.launch_fence(&ProjectParams { id }).await.unwrap();
    let attach = review(&mut client, id).await;
    let attached = client.apply_portable(&attach).await.unwrap().result;
    assert_eq!(attached.outcome, Outcome::Applied);
    let effective = &attached.effective;
    assert_eq!(effective.project.config_owner, ConfigOwner::File);
    assert_eq!(effective.project.provider, PhpProvider::System);
    assert_eq!(effective.project.php_override, Some(h.php.clone()));
    assert!(effective.project.autostart);
    assert_eq!(effective.workers[0].id, original.id);
    assert!(effective.workers[0].notifications);
    assert_eq!(effective.project.group_id, Some(group.id));
    assert_eq!(effective.project.desired_state, DesiredState::Stopped);
    assert!(
        client
            .list_processes(&ProjectParams { id })
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        matches!(client.start_project(&LaunchParams { fence: Some(prepared), ..h.launch(id) }).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    assert!(matches!(client.update_project(&UpdateProjectParams {
        id, expected_revision: effective.project.revision, name: Some("Unreviewed".into()), php: None, idempotency_key: None,
    }).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    let local = client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: effective.project.revision,
            name: None,
            php: Some(PhpConfiguration {
                provider: PhpProvider::System,
                php_override: None,
            }),
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    assert!(local.php_override.is_none());

    let same = review(&mut client, id).await;
    let same = client.apply_portable(&same).await.unwrap().result;
    assert_eq!(same.outcome, Outcome::Unchanged);
    assert_eq!(same.effective.project.revision, local.revision);
    let exported = client.export_portable(id).await.unwrap();
    assert_eq!(exported, serde_json::from_str(FIRST).unwrap());
    fs::write(&source, format!("{FIRST}\n")).unwrap();
    let format_only = review(&mut client, id).await;
    let format_only = client.apply_portable(&format_only).await.unwrap().result;
    assert_eq!(format_only.outcome, Outcome::SourceAcknowledged);
    assert_eq!(format_only.effective.project.revision, local.revision);

    fs::write(&source, r#"{"version":1,"name":"Portable Dispatch"}"#).unwrap();
    let retire = review(&mut client, id).await;
    let retired = client
        .apply_portable(&retire)
        .await
        .unwrap()
        .result
        .effective;
    assert!(!retired.workers[0].enabled);
    assert!(retired.attachment.workers[0].retired);
    assert_eq!(retired.workers[0].id, original.id);
    assert!(retired.workers[0].notifications);
    assert!(retired.attachment.scheduler_retired);
    assert!(!retired.scheduler.as_ref().unwrap().enabled);
    assert!(client.export_portable(id).await.unwrap().workers.is_empty());

    fs::write(&source, FIRST.replace("Queue Worker", "New label")).unwrap();
    let restore = review(&mut client, id).await;
    let restored = client
        .apply_portable(&restore)
        .await
        .unwrap()
        .result
        .effective;
    assert_eq!(restored.workers[0].id, original.id);
    assert_eq!(restored.workers[0].name, "New label");
    assert!(restored.workers[0].enabled);
    fs::remove_file(&source).unwrap();
    let missing = client.portable_config(id).await.unwrap();
    assert_eq!(missing.source, Source::Missing);
    assert_eq!(missing.effective, restored);
    let original_receipt = client.apply_portable(&attach).await.unwrap().result;
    assert_eq!(original_receipt, attached);
    let detached = client
        .detach_portable(&Detach {
            id,
            configuration_hash: missing.effective.configuration_hash,
            idempotency_key: Uuid::new_v4(),
        })
        .await
        .unwrap()
        .result;
    assert_eq!(detached.outcome, Outcome::Detached);
    assert_eq!(detached.effective.project.config_owner, ConfigOwner::Local);
    assert_eq!(detached.effective.workers[0].id, original.id);
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn portable_config_rejects_invalid_stale_and_blocked_changes_and_rolls_back_receipt_failure()
{
    let h = Harness::new();
    let app = h.app("guarded", "graceful");
    let source = app.join(FILENAME);
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let target = Target::Project { id };
    for contents in [
        br#"{"version":1,"version":1,"name":"Invalid"}"#.as_slice(),
        br#"{"version":2,"name":"Invalid"}"#.as_slice(),
        br#"{"version":1,"name":"Invalid","php":{"executable":"/usr/bin/php"}}"#.as_slice(),
        br#"{"version":1,"name":"Invalid","watch":{"include":["../**"]}}"#.as_slice(),
        br#"{"version":1,"name":"Invalid","workers":[{"key":"main","name":"Default","connection":"redis://user:password@host"}]}"#.as_slice(),
        &vec![b' '; roost_core::portable::MAX_FILE_BYTES + 1],
    ] {
        fs::write(&source, contents).unwrap();
        assert!(matches!(
            client.validate_portable(&target).await.unwrap().source,
            Source::Invalid { .. }
        ));
    }
    fs::remove_file(&source).unwrap();
    std::os::unix::fs::symlink(app.join("artisan"), &source).unwrap();
    assert!(matches!(
        client.validate_portable(&target).await.unwrap().source,
        Source::Invalid { .. }
    ));
    fs::remove_file(&source).unwrap();

    fs::write(&source, FIRST).unwrap();
    let artisan = app.join("artisan");
    fs::remove_file(&artisan).unwrap();
    let invalid_root = client.validate_portable(&target).await.unwrap();
    assert_eq!(invalid_root.blockers, ["invalid_project_root"]);
    assert!(invalid_root.review.is_none());
    fs::write(&artisan, "graceful").unwrap();
    let stale = review(&mut client, id).await;
    fs::write(&source, format!("{FIRST}\n")).unwrap();
    assert!(has_reason(
        client.apply_portable(&stale).await,
        "source_changed"
    ));
    let stale = review(&mut client, id).await;
    let project = client.get_project(&GetParams { id }).await.unwrap();
    client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: project.revision,
            name: Some("Newer".into()),
            php: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert!(has_reason(
        client.apply_portable(&stale).await,
        "configuration_changed"
    ));

    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    let params = review(&mut client, id).await;
    let idempotency_key = params.idempotency_key;
    let receipt = ReceiptParams {
        operation_id: idempotency_key,
        method: "config.apply".into(),
        params: serde_json::to_value(&params).unwrap(),
    };
    let db = h.root.join("daemon/roost.sqlite3");
    sqlite_command(&db, &format!(
        "CREATE TRIGGER fail_portable_receipt BEFORE INSERT ON mutation_receipts WHEN NEW.id = '{idempotency_key}'
         BEGIN SELECT RAISE(ABORT, 'fixture'); END"
    ));
    let original = client.portable_config(id).await.unwrap().effective;
    assert!(client.apply_portable(&params).await.is_err());
    assert_eq!(
        client.portable_config(id).await.unwrap().effective,
        original
    );
    assert!(client.mutation_receipt(&receipt).await.unwrap().is_none());
    sqlite_command(&db, "DROP TRIGGER fail_portable_receipt;");

    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    until_scheduler(&mut client, id, |status| {
        status.state == ObservedState::Running
    })
    .await;
    assert!(has_reason(
        client.apply_portable(&params).await,
        "scheduler_running_intent"
    ));
    client
        .stop_scheduler(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    until_scheduler(&mut client, id, |status| {
        status.state == ObservedState::Stopped
    })
    .await;
    client.start_project(&h.launch(id)).await.unwrap();
    until_status(&mut client, id, all_in(ObservedState::Running, 1)).await;
    assert!(has_reason(
        client.apply_portable(&params).await,
        "workers_running_intent"
    ));
    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    let profile = original.workers[0].id;
    let lease = WorkerLease {
        id: Uuid::new_v4(),
        project_id: id,
        profile_id: profile,
        slot: 0,
        state: WorkerLeaseState::Reserved,
    };
    store.reserve_process(&lease).unwrap();
    let lease = store.claim_process(lease).unwrap();
    store
        .record_process_state(
            lease.clone(),
            WorkerLeaseState::Uncertain { identity: None },
        )
        .unwrap();
    assert!(has_reason(
        client.apply_portable(&params).await,
        "worker_cleanup_pending"
    ));
    store
        .record_process_state(lease, WorkerLeaseState::LaunchFailed)
        .unwrap();

    let (desktop, bridge) = UnixStream::pair().unwrap();
    let sock = h.root.join("daemon").join(roost_ipc::endpoint::SOCKET_NAME);
    let relay = tokio::spawn(async move {
        let mut front = BufReader::new(bridge);
        let mut back = BufReader::new(UnixStream::connect(sock).await.unwrap());
        for round in 0..2 {
            let mut line = String::new();
            front.read_line(&mut line).await.unwrap();
            back.get_mut().write_all(line.as_bytes()).await.unwrap();
            line.clear();
            back.read_line(&mut line).await.unwrap();
            if round == 0 {
                front.get_mut().write_all(line.as_bytes()).await.unwrap();
            } else {
                return serde_json::from_str::<serde_json::Value>(&line).unwrap();
            }
        }
        unreachable!()
    });
    let mut interrupted = Client::negotiate(desktop).await.unwrap();
    assert!(interrupted.apply_portable(&params).await.is_err());
    assert_eq!(
        relay.await.unwrap()["result"]["operation_id"],
        idempotency_key.to_string()
    );
    let committed = client.mutation_receipt(&receipt).await.unwrap().unwrap();
    assert_eq!(committed.result["outcome"], "applied");
    let before_restart = review(&mut client, id).await;
    terminate(&mut daemon).await;
    let (mut daemon, mut client) = h.daemon().await;
    assert!(has_reason(
        client.apply_portable(&before_restart).await,
        "stale_daemon"
    ));
    fs::remove_file(&source).unwrap();
    assert_eq!(
        client
            .mutation_receipt(&receipt)
            .await
            .unwrap()
            .unwrap()
            .result,
        committed.result
    );
    assert_eq!(
        client.apply_portable(&params).await.unwrap().operation_id,
        idempotency_key
    );
    terminate(&mut daemon).await;
}
