use super::*;
use roost_core::portable::FILENAME;
use roost_ipc::config::{Apply, Detach, Effect, Outcome, Source, Target};

#[path = "portable_config_benchmark.rs"]
mod benchmark;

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

fn assert_owned<T: std::fmt::Debug>(result: Result<T, ClientError>) {
    assert!(
        matches!(&result, Err(ClientError::Rpc(error)) if error.code == CONFLICT
            && (error.message.contains("file-owned") || error.message.contains("portable project configuration"))),
        "{result:?}",
    );
}

#[tokio::test]
async fn attached_ownership_survives_missing_and_invalid_source() {
    use roost_core::alerts::Rule;
    use roost_ipc::alerts::{ThresholdProfileParams, ThresholdUpdateParams};

    let h = Harness::new();
    let app = h.app("ownership", "graceful");
    let source = app.join(FILENAME);
    fs::write(&source, FIRST).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = review(&mut client, id).await;
    client.apply_portable(&params).await.unwrap();
    let group = group_members(&mut client, &h.root, &[]).await;

    for phase in 0..3 {
        match phase {
            1 => fs::remove_file(&source).unwrap(),
            2 => fs::write(&source, "{").unwrap(),
            _ => {}
        }
        let current = client.portable_config(id).await.unwrap();
        assert!(matches!(
            (phase, current.source),
            (0, Source::Unchanged { .. }) | (1, Source::Missing) | (2, Source::Invalid { .. })
        ));
        let effective = current.effective;
        let project = &effective.project;
        let worker = &effective.workers[0];
        let scheduler = effective.scheduler.as_ref().unwrap();
        assert_eq!(project.config_owner, ConfigOwner::File);
        for (name, php) in [
            (Some("Rejected".into()), None),
            (
                None,
                Some(PhpConfiguration {
                    provider: PhpProvider::Herd,
                    php_override: project.php_override.clone(),
                }),
            ),
        ] {
            assert_owned(
                client
                    .update_project(&UpdateProjectParams {
                        id,
                        expected_revision: project.revision,
                        name,
                        php,
                        idempotency_key: None,
                    })
                    .await,
            );
        }
        assert_owned(
            client
                .create_worker(&CreateWorkerParams {
                    project_id: id,
                    name: "Rejected".into(),
                    connection: "database".into(),
                    options: WorkerOptions::default(),
                    idempotency_key: None,
                })
                .await,
        );
        assert_owned(
            client
                .update_worker(&UpdateWorkerParams {
                    id: worker.id,
                    expected_revision: worker.revision,
                    settings: profile_settings("Rejected"),
                    idempotency_key: None,
                })
                .await,
        );
        assert_owned(
            client
                .edit_worker(&EditWorkerParams {
                    id: worker.id,
                    expected_revision: worker.revision,
                    settings: profile_settings("Rejected"),
                    restart: true,
                    idempotency_key: None,
                })
                .await,
        );
        assert_owned(
            client
                .scale_worker(&ScaleWorkerParams {
                    id: worker.id,
                    expected_revision: worker.revision,
                    instances: 2,
                    idempotency_key: None,
                })
                .await,
        );
        assert_owned(
            client
                .set_code_restart(&CodeRestartParams {
                    id: worker.id,
                    expected_revision: worker.revision,
                    policy: CodeRestartPolicy::OnChange,
                    idempotency_key: None,
                })
                .await,
        );
        assert_owned(
            client
                .configure_scheduler(&ConfigureSchedulerParams {
                    id,
                    expected_revision: Some(scheduler.revision),
                    options: SchedulerOptions {
                        enabled: false,
                        ..SchedulerOptions::default()
                    },
                    idempotency_key: None,
                })
                .await,
        );
        assert_owned(
            client
                .enable_watch(&EnableWatchParams {
                    id,
                    expected_revision: project.revision,
                    rules: Some(WatchRules {
                        include: vec!["src/**".into()],
                        exclude: vec![],
                    }),
                    idempotency_key: None,
                })
                .await,
        );
        assert_owned(
            client
                .disable_watch(&DisableWatchParams {
                    id,
                    expected_revision: project.revision,
                    idempotency_key: None,
                })
                .await,
        );
        assert_eq!(
            client.portable_config(id).await.unwrap().effective,
            effective
        );

        let details = client
            .get_group(&GroupParams { id: group.id })
            .await
            .unwrap();
        let membership = GroupMembershipParams {
            id: group.id,
            project_id: id,
            expected_revision: details.group.revision,
            idempotency_key: None,
        };
        let joined = if project.group_id.is_none() {
            client.add_project_to_group(&membership).await.unwrap()
        } else {
            client.remove_project_from_group(&membership).await.unwrap()
        };
        assert_eq!(
            joined.result.members.len(),
            usize::from(project.group_id.is_none())
        );
        let current = client.get_project(&GetParams { id }).await.unwrap();
        let toggled = client
            .set_autostart(&AutostartParams {
                id,
                enabled: !current.autostart,
                expected_revision: Some(current.revision),
                idempotency_key: None,
            })
            .await
            .unwrap()
            .result;
        assert_ne!(toggled.autostart, current.autostart);
        let rules = vec![Rule::RssBytes {
            clear_at: 0,
            breach_at: (phase as u64 + 1) << 40,
            restart: false,
        }];
        client
            .update_thresholds(&ThresholdUpdateParams {
                profile_id: worker.id,
                expected_revision: worker.revision,
                rules: rules.clone(),
                notifications: Some(!worker.notifications),
                idempotency_key: None,
            })
            .await
            .unwrap();
        let alerts = client
            .thresholds(&ThresholdProfileParams {
                profile_id: worker.id,
            })
            .await
            .unwrap();
        assert_eq!(alerts["notifications"], !worker.notifications);
        assert_eq!(alerts["rules"], serde_json::to_value(rules).unwrap());

        let php = UpdateProjectParams {
            id,
            expected_revision: toggled.revision,
            name: None,
            php: Some(PhpConfiguration {
                provider: project.provider,
                php_override: project.php_override.is_none().then(|| h.php.clone()),
            }),
            idempotency_key: None,
        };
        let stop = StopParams {
            id,
            idempotency_key: None,
        };
        client.start_project(&h.launch(id)).await.unwrap();
        let before = until_status(&mut client, id, all_in(ObservedState::Running, 1)).await;
        client
            .start_scheduler(&scheduler_launch(&h, id))
            .await
            .unwrap();
        let scheduler_before =
            until_scheduler(&mut client, id, |s| s.state == ObservedState::Running).await;
        if phase == 0 {
            client
                .restart_scheduler(&scheduler_launch(&h, id))
                .await
                .unwrap();
            until_scheduler(&mut client, id, |s| {
                s.state == ObservedState::Running && s.identity != scheduler_before.identity
            })
            .await;
        }
        assert!(
            matches!(client.update_project(&php).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
        );
        client.restart_project(&h.launch(id)).await.unwrap();
        until_status(&mut client, id, |slots| {
            all_in(ObservedState::Running, 1)(slots) && slots[0].identity != before[0].identity
        })
        .await;
        client.stop_project(&stop).await.unwrap();
        until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
        assert!(
            matches!(client.update_project(&php).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
        );
        client.stop_scheduler(&stop).await.unwrap();
        until_scheduler(&mut client, id, |s| s.state == ObservedState::Stopped).await;
        let saved = client.update_project(&php).await.unwrap().result;
        assert_ne!(saved.php_override, project.php_override);
        assert_eq!(saved.config_owner, ConfigOwner::File);
        assert_eq!(saved.provider, project.provider);
    }
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn portable_retirement_preserves_history_and_key_lineage() {
    use roost_core::alerts::Rule;
    use roost_ipc::{
        alerts::{AlertListParams, ThresholdProfileParams, ThresholdUpdateParams},
        notifications::EventPolicyParams,
    };

    let h = Harness::new();
    let app = h.app("retirement", "graceful");
    let source = app.join(FILENAME);
    fs::write(&source, FIRST).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = review(&mut client, id).await;
    let attached = client
        .apply_portable(&params)
        .await
        .unwrap()
        .result
        .effective;
    let original = attached.workers[0].id;
    let scheduler = attached.scheduler.unwrap().id;
    let thresholds = ThresholdProfileParams {
        profile_id: original,
    };
    client
        .update_thresholds(&ThresholdUpdateParams {
            profile_id: original,
            expected_revision: attached.workers[0].revision,
            rules: vec![Rule::RssBytes {
                clear_at: 0,
                breach_at: 1,
                restart: true,
            }],
            notifications: Some(true),
            idempotency_key: None,
        })
        .await
        .unwrap();
    client.start_project(&h.launch(id)).await.unwrap();
    until_status(&mut client, id, |slots| {
        all_in(ObservedState::Running, 1)(slots) && slots[0].generation == 2
    })
    .await;
    let stop = StopParams {
        id,
        idempotency_key: None,
    };
    client.stop_project(&stop).await.unwrap();
    until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    let alert_list = AlertListParams {
        project_id: id,
        cursor: None,
        limit: None,
    };
    let deadline = Instant::now() + TOTAL_WAIT;
    let history = loop {
        let history = client.list_alerts(&alert_list).await.unwrap();
        if history["alerts"][0]["closed_at"].is_u64() {
            break history;
        }
        assert!(
            Instant::now() < deadline,
            "the old generation's episode stayed open"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let episode = &history["alerts"][0];
    assert_eq!(episode["restart_charged"], true);
    let event_id = serde_json::from_value(episode["id"].clone()).unwrap();
    let events = client
        .event_history(&EventHistoryParams {
            project_id: Some(id),
            cursor: None,
            limit: None,
        })
        .await
        .unwrap();
    let policy_request = EventPolicyParams {
        id: event_id,
        lineage: events["lineage"].as_str().unwrap().to_owned(),
    };
    let policy = client.notification_policy(&policy_request).await.unwrap();
    assert_eq!(policy["policy"], "eligible");
    let db = h.root.join("daemon/roost.sqlite3");
    let accounting = |table| {
        sqlite_command(
            &db,
            &format!(
                "SELECT * FROM {table} WHERE profile_id='{}' ORDER BY 1,2",
                original.0,
            ),
        )
    };
    let cooldowns = accounting("alert_cooldowns");
    let attempts = accounting("alert_restart_attempts");
    assert!(!cooldowns.is_empty());
    assert_eq!(attempts.lines().count(), 1);
    let original_rules = client.thresholds(&thresholds).await.unwrap()["rules"].clone();
    assert_eq!(original_rules.as_array().unwrap().len(), 1);
    let group = group_members(&mut client, &h.root, &[id]).await;
    let group_params = GroupParams { id: group.id };

    // A renamed key is a new identity even with an identical display name.
    fs::write(&source, FIRST.replace("\"main\"", "\"replacement\"")).unwrap();
    let renamed = client
        .validate_portable(&Target::Project { id })
        .await
        .unwrap();
    assert!(
        renamed
            .workers
            .iter()
            .any(|w| w.key.as_deref() == Some("main")
                && w.effect == Effect::Retire
                && w.id == Some(original))
    );
    assert!(
        renamed
            .workers
            .iter()
            .any(|w| w.key.as_deref() == Some("replacement") && w.effect == Effect::Add)
    );
    let params = review(&mut client, id).await;
    let saved = client
        .apply_portable(&params)
        .await
        .unwrap()
        .result
        .effective;
    let replacement = saved.workers.iter().find(|w| w.id != original).unwrap();
    assert_eq!(replacement.name, "Queue Worker");
    assert!(!replacement.notifications);
    assert!(
        client
            .thresholds(&ThresholdProfileParams {
                profile_id: replacement.id
            })
            .await
            .unwrap()["rules"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let retired_original = saved.workers.iter().find(|w| w.id == original).unwrap();
    assert!(!retired_original.enabled);
    assert!(retired_original.notifications);
    assert_eq!(
        client.thresholds(&thresholds).await.unwrap()["rules"],
        original_rules
    );
    assert_eq!(accounting("alert_cooldowns"), cooldowns);
    assert_eq!(accounting("alert_restart_attempts"), attempts);
    assert_eq!(
        saved
            .workers
            .iter()
            .filter(|w| w.enabled)
            .map(|w| w.desired_instances)
            .sum::<u32>(),
        1,
    );
    client.start_project(&h.launch(id)).await.unwrap();
    let slots = until_status(&mut client, id, |slots| {
        slots.iter().any(|s| s.state == ObservedState::Running)
    })
    .await;
    assert_eq!(
        slots
            .iter()
            .filter(|s| s.state == ObservedState::Running)
            .map(|s| s.profile_id)
            .collect::<Vec<_>>(),
        [replacement.id]
    );
    client.stop_project(&stop).await.unwrap();
    until_status(&mut client, id, |slots| {
        !slots.is_empty() && slots.iter().all(|s| s.state == ObservedState::Stopped)
    })
    .await;

    fs::write(&source, r#"{"version":1,"name":"Portable Dispatch"}"#).unwrap();
    let params = review(&mut client, id).await;
    let retired = client
        .apply_portable(&params)
        .await
        .unwrap()
        .result
        .effective;
    assert!(
        retired
            .workers
            .iter()
            .all(|w| !w.enabled && w.desired_instances == 1)
    );
    assert!(retired.attachment.workers.iter().all(|w| w.retired));
    let eligibility = client.get_group(&group_params).await.unwrap().members[0]
        .launchable
        .unwrap();
    assert!(!eligibility.workers && !eligibility.scheduler);
    assert!(
        matches!(client.start_project(&h.launch(id)).await, Err(ClientError::Rpc(error)) if error.message.contains("no enabled worker profiles"))
    );

    fs::write(&source, FIRST).unwrap();
    let params = review(&mut client, id).await;
    let restored = client
        .apply_portable(&params)
        .await
        .unwrap()
        .result
        .effective;
    assert!(
        restored
            .workers
            .iter()
            .any(|w| w.id == original && w.enabled && w.notifications)
    );
    assert_eq!(restored.scheduler.unwrap().id, scheduler);
    assert_eq!(
        client.thresholds(&thresholds).await.unwrap()["rules"],
        original_rules
    );
    assert_eq!(client.list_alerts(&alert_list).await.unwrap(), history);
    assert_eq!(
        client.notification_policy(&policy_request).await.unwrap(),
        policy
    );
    assert_eq!(accounting("alert_cooldowns"), cooldowns);
    assert_eq!(accounting("alert_restart_attempts"), attempts);

    fs::write(&source, r#"{"version":1,"name":"Portable Dispatch"}"#).unwrap();
    let params = review(&mut client, id).await;
    let retired = client
        .apply_portable(&params)
        .await
        .unwrap()
        .result
        .effective;
    let detached = client
        .detach_portable(&Detach {
            id,
            configuration_hash: retired.configuration_hash,
            idempotency_key: Uuid::new_v4(),
        })
        .await
        .unwrap()
        .result
        .effective;
    assert!(detached.attachment.scheduler_retired);
    assert!(detached.attachment.workers.iter().all(|b| b.retired));
    let previous = detached.workers.iter().find(|w| w.id == original).unwrap();
    let reenabled = client
        .update_worker(&UpdateWorkerParams {
            id: original,
            expected_revision: previous.revision,
            settings: WorkerSettings {
                notifications: true,
                ..profile_settings("Queue Worker")
            },
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    assert!(reenabled.enabled);
    let configured = client
        .configure_scheduler(&ConfigureSchedulerParams {
            expected_revision: Some(detached.scheduler.unwrap().revision),
            ..scheduler_config(id, CrashRestartPolicy::Never)
        })
        .await
        .unwrap()
        .result;
    assert!(configured.enabled);
    assert_eq!(configured.id, scheduler);
    let after = client.portable_config(id).await.unwrap().effective;
    assert!(!after.attachment.scheduler_retired);
    for binding in after.attachment.workers {
        assert_eq!(binding.retired, binding.id != original);
    }
    let exported = client.export_portable(id).await.unwrap();
    assert_eq!(exported.workers.len(), 1);
    assert_eq!(exported.workers[0].key, "main");
    assert!(exported.scheduler.unwrap().enabled);
    assert_eq!(
        client.thresholds(&thresholds).await.unwrap()["rules"],
        original_rules
    );
    assert_eq!(accounting("alert_cooldowns"), cooldowns);
    assert_eq!(accounting("alert_restart_attempts"), attempts);
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn manifest_edits_do_not_restart_workers_under_a_broad_native_watch() {
    let h = Harness::new();
    let app = h.app("native-watch", "graceful");
    let source = app.join(FILENAME);
    let control = app.join("watched.json");
    fs::write(&control, "{}").unwrap();
    let manifest = FIRST.replace(
        "\"connection\":",
        "\"code_restart\":\"on_change\",\"connection\":",
    );
    fs::write(&source, &manifest).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = review(&mut client, id).await;
    let applied = client
        .apply_portable(&params)
        .await
        .unwrap()
        .result
        .effective;
    until_watch(&mut client, id, |w| w.state == WatchState::Watching).await;
    client.start_project(&h.launch(id)).await.unwrap();
    let before = until_status(&mut client, id, all_in(ObservedState::Running, 1))
        .await
        .remove(0);

    fs::write(
        &source,
        manifest.replace("Portable Dispatch", "In-place edit"),
    )
    .unwrap();
    let temporary = app.join("manifest-edit.tmp");
    fs::write(
        &temporary,
        manifest.replace("Portable Dispatch", "Unapplied name"),
    )
    .unwrap();
    fs::rename(&temporary, &source).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let current = client.list_processes(&ProjectParams { id }).await.unwrap();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].state, ObservedState::Running);
        assert_eq!(current[0].id, before.id);
        assert_eq!(current[0].identity, before.identity);
        assert_eq!(current[0].generation, before.generation);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let current = client.portable_config(id).await.unwrap();
    assert!(matches!(current.source, Source::Changed { .. }));
    assert_eq!(current.effective.attachment, applied.attachment);
    assert_eq!(current.effective.project.revision, applied.project.revision);
    assert_eq!(current.effective.project.name, applied.project.name);
    fs::write(&control, "{\"changed\":true}").unwrap();
    until_status(&mut client, id, |slots| {
        all_in(ObservedState::Running, 1)(slots) && slots[0].identity != before.identity
    })
    .await;
    terminate(&mut daemon).await;
}
