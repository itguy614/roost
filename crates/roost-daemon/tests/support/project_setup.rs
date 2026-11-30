use super::*;
use roost_core::{portable::Worker, scheduler::SchedulerIntent};
use roost_ipc::setup::{
    Candidate, Discover, Draft, Finish, Horizon, Inspect, Settings, SourceObservation,
};

fn local(candidate: &Candidate) -> Draft {
    Draft {
        root: candidate.root.clone(),
        source: SourceObservation::from(&candidate.source),
        settings: Settings::Local {
            name: "Reviewed project".into(),
            provider: PhpProvider::System,
            worker: Some(Worker {
                key: "default".into(),
                name: "Default".into(),
                connection: "database".into(),
                queues: vec![],
                instances: 1,
                sleep_seconds: 3,
                tries: 1,
                timeout_seconds: 60,
                graceful_stop_seconds: 1,
                crash_restart: CrashRestartPolicy::OnFailure,
                code_restart: CodeRestartPolicy::OnChange,
                enabled: true,
            }),
            scheduler: true,
            watching: true,
        },
    }
}

fn rejected(result: impl std::fmt::Debug, error: ClientError, reason: &str) {
    assert!(
        matches!(&error, ClientError::Rpc(response) if response.data.as_ref().is_some_and(|data| data["reason"] == reason)),
        "{result:?}: {error:?}"
    );
}

async fn inspect(client: &mut Client, app: &Path) -> Candidate {
    client
        .inspect_setup(&Inspect { path: app.into() })
        .await
        .unwrap()
}

#[tokio::test]
async fn finish_is_atomic_and_recovers_the_exact_receipt_after_daemon_restart() {
    let h = Harness::new();
    fs::create_dir(h.root.join("monorepo")).unwrap();
    let app = h.app("monorepo/app with spaces", "graceful");
    let (mut daemon, mut client) = h.daemon().await;
    let invalid = client
        .inspect_setup(&Inspect {
            path: h.root.clone(),
        })
        .await
        .unwrap_err();
    rejected("invalid folder", invalid, "invalid_project_root");
    let alias = h.root.join("alias");
    std::os::unix::fs::symlink(&app, &alias).unwrap();
    let candidate = inspect(&mut client, &alias).await;
    assert_eq!(candidate.root.path, app);
    assert!(candidate.blockers.is_empty());
    let draft = local(&candidate);
    let preview = client.review_setup(&draft).await.unwrap();
    assert!(preview.effective.workers[0].queues.is_empty());
    assert!(
        preview
            .warnings
            .contains(&roost_ipc::setup::ReviewWarning::RuntimeUnverified)
    );
    assert!(client.list_projects().await.unwrap().is_empty());
    let request = Finish {
        reviewed: preview.reviewed,
        idempotency_key: Uuid::new_v4(),
    };
    let receipt = ReceiptParams {
        operation_id: request.idempotency_key,
        method: "project.setup.finish".into(),
        params: serde_json::to_value(&request).unwrap(),
    };
    fs::remove_file(app.join("artisan")).unwrap();
    let stale = client.finish_setup(&request).await.unwrap_err();
    rejected("removed artisan", stale, "root_changed");
    fs::write(app.join("artisan"), "graceful").unwrap();

    let db = h.root.join("daemon/roost.sqlite3");
    sqlite_command(
        &db,
        "CREATE TRIGGER fail_setup_receipt BEFORE INSERT ON mutation_receipts BEGIN SELECT RAISE(ABORT,'fixture'); END",
    );
    assert!(client.finish_setup(&request).await.is_err());
    assert!(client.list_projects().await.unwrap().is_empty());
    assert!(client.mutation_receipt(&receipt).await.unwrap().is_none());
    assert_eq!(
        sqlite_command(
            &db,
            "SELECT (SELECT count(*) FROM worker_profiles), (SELECT count(*) FROM scheduler_profiles), (SELECT count(*) FROM portable_attachments);"
        ),
        "0|0|0\n"
    );
    sqlite_command(&db, "DROP TRIGGER fail_setup_receipt;");

    let (front, proxy) = UnixStream::pair().unwrap();
    let sock = h.root.join("daemon").join(roost_ipc::endpoint::SOCKET_NAME);
    let relay = tokio::spawn(async move {
        let mut browser = BufReader::new(proxy);
        let mut backend = BufReader::new(UnixStream::connect(sock).await.unwrap());
        let mut line = String::new();
        for forward in [true, false] {
            browser.read_line(&mut line).await.unwrap();
            backend.get_mut().write_all(line.as_bytes()).await.unwrap();
            line.clear();
            backend.read_line(&mut line).await.unwrap();
            if forward {
                browser.get_mut().write_all(line.as_bytes()).await.unwrap();
                line.clear();
            }
        }
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    });
    let mut interrupted = Client::negotiate(front).await.unwrap();
    assert!(interrupted.finish_setup(&request).await.is_err());
    assert_eq!(
        relay.await.unwrap()["result"]["operation_id"],
        request.idempotency_key.to_string()
    );
    let id = client.list_projects().await.unwrap()[0].id;
    let duplicate = inspect(&mut client, &alias).await;
    assert_eq!(duplicate.existing_project, Some(id));
    let db_store = Store::open(&db).unwrap();
    assert_eq!(
        db_store.scheduler_intent(id).unwrap(),
        SchedulerIntent::Stopped
    );
    assert_eq!(
        db_store.project_intent(id).unwrap().desired(),
        DesiredState::Stopped
    );
    assert!(
        client
            .list_processes(&ProjectParams { id })
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        client
            .scheduler_status(&ProjectParams { id })
            .await
            .unwrap()
            .process
            .is_none()
    );
    terminate(&mut daemon).await;

    fs::remove_file(app.join("artisan")).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let saved = client.mutation_receipt(&receipt).await.unwrap().unwrap();
    let replayed = client.finish_setup(&request).await.unwrap();
    assert_eq!(saved.operation_id, request.idempotency_key);
    assert_eq!(replayed.result.project.id, id);
    assert!(replayed.result.project.watch_enabled);
    assert!(!replayed.result.project.autostart);
    assert_eq!(replayed.result.project.config_owner, ConfigOwner::Local);
    assert_eq!(saved.result, serde_json::to_value(replayed.result).unwrap());
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn portable_setup_and_deliberate_local_setup_are_fenced_by_root_and_source() {
    let h = Harness::new();
    let app = h.app("portable", "graceful");
    let manifest = app.join(".roost.json");
    let first = r#"{"version":1,"name":"From File","workers":[{"key":"reports","name":"Reports","connection":"database"}],"scheduler":{}}"#;
    fs::write(&manifest, first).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let candidate = inspect(&mut client, &app).await;
    let local_only = client.review_setup(&local(&candidate)).await.unwrap();
    let portable = Draft {
        root: candidate.root.clone(),
        source: SourceObservation::from(&candidate.source),
        settings: Settings::Portable,
    };
    let reviewed = client.review_setup(&portable).await.unwrap().reviewed;
    fs::write(&manifest, format!("{first}\n")).unwrap();
    for review in [reviewed, local_only.reviewed] {
        let error = client
            .finish_setup(&Finish {
                reviewed: review,
                idempotency_key: Uuid::new_v4(),
            })
            .await
            .unwrap_err();
        rejected("changed source", error, "source_changed");
    }
    let updated = inspect(&mut client, &app).await;
    let portable = Draft {
        source: SourceObservation::from(&updated.source),
        ..portable
    };
    let reviewed = client.review_setup(&portable).await.unwrap().reviewed;
    let moved = h.root.join("old-root");
    fs::rename(&app, &moved).unwrap();
    h.app("portable", "graceful");
    fs::write(&manifest, format!("{first}\n")).unwrap();
    let error = client
        .finish_setup(&Finish {
            reviewed,
            idempotency_key: Uuid::new_v4(),
        })
        .await
        .unwrap_err();
    rejected("replaced directory", error, "root_changed");

    let candidate = inspect(&mut client, &app).await;
    let portable = Draft {
        root: candidate.root,
        source: SourceObservation::from(&candidate.source),
        settings: Settings::Portable,
    };
    let left = client.review_setup(&portable).await.unwrap().reviewed;
    let right = client.review_setup(&portable).await.unwrap().reviewed;
    let mut second = Client::connect(&h.root.join("daemon")).await.unwrap();
    let a = Finish {
        reviewed: left,
        idempotency_key: Uuid::new_v4(),
    };
    let b = Finish {
        reviewed: right,
        idempotency_key: Uuid::new_v4(),
    };
    let (a, b) = tokio::join!(client.finish_setup(&a), second.finish_setup(&b));
    let result = match (a, b) {
        (Ok(result), Err(error)) | (Err(error), Ok(result)) => {
            rejected("concurrent duplicate", error, "duplicate_root");
            result.result
        }
        other => panic!("expected one successful registration: {other:?}"),
    };
    assert_eq!(result.project.name, "From File");
    assert_eq!(result.project.config_owner, ConfigOwner::File);
    assert_eq!(result.attachment.workers[0].key.as_deref(), Some("reports"));
    assert_eq!(result.attachment.workers[0].id, result.workers[0].id);
    assert_eq!(fs::read_to_string(manifest).unwrap(), format!("{first}\n"));
    assert_eq!(client.list_projects().await.unwrap().len(), 1);

    let manual_app = h.app("manual", "graceful");
    let candidate = inspect(&mut client, &manual_app).await;
    let draft = Draft {
        root: candidate.root,
        source: SourceObservation::Missing,
        settings: Settings::Local {
            name: "Manual".into(),
            provider: PhpProvider::Herd,
            worker: None,
            scheduler: false,
            watching: false,
        },
    };
    let reviewed = client.review_setup(&draft).await.unwrap().reviewed;
    let result = client
        .finish_setup(&Finish {
            reviewed,
            idempotency_key: Uuid::new_v4(),
        })
        .await
        .unwrap()
        .result;
    assert!(result.workers.is_empty() && result.scheduler.is_none());
    assert!(!result.project.autostart);
    terminate(&mut daemon).await;
}

fn discovery_app(h: &Harness, name: &str, mode: &str) -> PathBuf {
    let path = h.app(name, mode);
    fs::create_dir(path.join("vendor")).unwrap();
    fs::create_dir(path.join("bootstrap")).unwrap();
    fs::write(path.join("vendor/autoload.php"), "").unwrap();
    fs::write(path.join("bootstrap/app.php"), "").unwrap();
    fs::write(path.join("Job.php"), "<?php Queue::pushOn('mail', $job);").unwrap();
    path
}

#[tokio::test]
async fn candidate_discovery_requires_consent_and_keeps_saturation_away_from_supervision() {
    let h = Harness::new();
    let bins = h.root.join("discovery-bin");
    fs::create_dir(&bins).unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc)
            .args(["--edition=2024", "tests/fixtures/discovery_php.rs", "-o"])
            .arg(bins.join("php"))
            .status()
            .unwrap()
            .success()
    );
    let (mut daemon, mut client) = h.daemon_with_path(Stdio::inherit(), Some(&bins)).await;
    let app = discovery_app(&h, "discovery", "setup");
    fs::write(
        app.join("composer.json"),
        r#"{"require":{"laravel/horizon":"*"}} "#,
    )
    .unwrap();
    let candidate = inspect(&mut client, &app).await;
    assert!(!app.join("discovery-ran").exists());
    let request = Discover {
        root: candidate.root,
        provider: PhpProvider::System,
        allow_bootstrap: false,
    };
    let error = client.discover_setup(&request).await.unwrap_err();
    rejected("missing consent", error, "discovery_consent_required");
    assert!(!app.join("discovery-ran").exists());

    let discovered = client
        .discover_setup(&Discover {
            allow_bootstrap: true,
            root: request.root.clone(),
            ..request
        })
        .await
        .unwrap();
    assert!(matches!(discovered.horizon, Horizon::Detected));
    assert_eq!(discovered.php_version.as_deref(), Some("8.4.14"));
    assert_eq!(discovered.laravel_version.as_deref(), Some("12.39.0"));
    assert_eq!(
        discovered.connections.unwrap().default.as_deref(),
        Some("jobs")
    );
    assert_eq!(discovered.default_queue.as_deref(), Some("emails"));
    assert!(discovered.recommended_connection.is_none());
    let suggestions = discovered.suggestions.unwrap();
    assert!(!suggestions.complete);
    assert!(suggestions.suggestions.iter().any(|s| s.name == "mail"));
    assert!(client.list_projects().await.unwrap().is_empty());

    fs::remove_file(app.join("composer.json")).unwrap();
    let ordinary = client
        .discover_setup(&Discover {
            allow_bootstrap: true,
            ..request
        })
        .await
        .unwrap();
    assert!(matches!(ordinary.horizon, Horizon::NotDetected));
    assert_eq!(ordinary.recommended_connection.as_deref(), Some("jobs"));

    let sync = discovery_app(&h, "sync", "setup-sync");
    let root = inspect(&mut client, &sync).await.root;
    let sync = client
        .discover_setup(&Discover {
            root,
            provider: PhpProvider::System,
            allow_bootstrap: true,
        })
        .await
        .unwrap();
    assert!(sync.recommended_connection.is_none());

    let failed = discovery_app(&h, "php-no-config", "fail");
    let root = inspect(&mut client, &failed).await.root;
    let partial = client
        .discover_setup(&Discover {
            root,
            provider: PhpProvider::System,
            allow_bootstrap: true,
        })
        .await
        .unwrap();
    assert_eq!(partial.php_version.as_deref(), Some("8.4.14"));
    assert_eq!(
        partial.problem.as_deref(),
        Some("laravel_discovery_unavailable")
    );
    assert!(partial.connections.is_none() && partial.default_queue.is_none());
    assert!(
        !serde_json::to_string(&partial)
            .unwrap()
            .contains("private-fixture-value")
    );
    assert!(client.list_projects().await.unwrap().is_empty());

    let worker = h
        .register(
            &mut client,
            &h.app("supervised", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    client.start_project(&h.launch(worker)).await.unwrap();
    let running = until_status(&mut client, worker, all_in(ObservedState::Running, 1)).await;
    let original = &running[0];
    let identity = original.identity.expect("running worker identity");
    let assert_continuity = |statuses: &[WorkerStatus]| {
        assert_eq!(statuses.len(), 1);
        let current = &statuses[0];
        assert_eq!(current.state, ObservedState::Running);
        assert_eq!(current.id, original.id);
        assert_eq!(current.generation, original.generation);
        assert_eq!(current.identity, Some(identity));
    };
    let state = h.root.join("daemon");
    let mut probes = Vec::new();
    let mut busy_apps = Vec::new();
    for name in ["busy-a", "busy-b"] {
        let app = discovery_app(&h, name, "hang");
        let root = inspect(&mut client, &app).await.root;
        busy_apps.push(app);
        let mut connection = Client::connect(&state).await.unwrap();
        probes.push(tokio::spawn(async move {
            let start = Instant::now();
            let discovery = connection
                .discover_setup(&Discover {
                    root,
                    provider: PhpProvider::System,
                    allow_bootstrap: true,
                })
                .await
                .unwrap();
            assert!(discovery.connections.is_none());
            assert!(discovery.problem.is_some());
            assert!(
                start.elapsed() < Duration::from_millis(4500),
                "{:?}",
                start.elapsed()
            );
        }));
    }
    eventually(|| {
        busy_apps
            .iter()
            .all(|app| app.join("discovery-ran").exists())
    })
    .await;
    let candidate = inspect(&mut client, &app).await;
    assert!(matches!(
        client.discover_setup(&Discover { root: candidate.root.clone(), provider: PhpProvider::System, allow_bootstrap: true }).await,
        Err(ClientError::Rpc(error)) if error.code == roost_ipc::DISCOVERY_BUSY
    ));
    let reviewed = client
        .review_setup(&local(&candidate))
        .await
        .unwrap()
        .reviewed;
    let manual = client
        .finish_setup(&Finish {
            reviewed,
            idempotency_key: Uuid::new_v4(),
        })
        .await
        .unwrap();
    assert_eq!(manual.result.project.desired_state, DesiredState::Stopped);
    let mut latency = Vec::new();
    for _ in 0..30 {
        let at = Instant::now();
        client.status().await.unwrap();
        let statuses = client
            .list_processes(&ProjectParams { id: worker })
            .await
            .unwrap();
        latency.push(at.elapsed());
        assert_continuity(&statuses);
    }
    latency.sort();
    eprintln!(
        "setup saturation status + process.list p95 {:?}",
        latency[28]
    );
    assert!(latency[28] < Duration::from_millis(100), "{latency:?}");
    for probe in probes {
        probe.await.unwrap();
    }
    let statuses = client
        .list_processes(&ProjectParams { id: worker })
        .await
        .unwrap();
    assert_continuity(&statuses);
    assert_eq!(client.list_projects().await.unwrap().len(), 2);
    terminate(&mut daemon).await;
}
