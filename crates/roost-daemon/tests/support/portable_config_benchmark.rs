use super::*;

fn near_limit_manifest(batch: usize, tries: u32) -> Vec<u8> {
    use roost_core::portable::{MAX_FILE_BYTES, MAX_WORKERS};
    let queues: Vec<_> = (0..9)
        .map(|i| format!("queue-{i}-{}", "x".repeat(86)))
        .collect();
    let workers: Vec<_> = (0..MAX_WORKERS)
        .map(|index| {
            let key = format!("profile-{batch}-{index}");
            serde_json::json!({
                "key": key, "name": key, "connection": "database", "queues": queues,
                "instances": 1, "tries": tries,
            })
        })
        .collect();
    let mut bytes = serde_json::to_vec(&serde_json::json!({
        "version": 1, "name": "Near-limit portable config", "workers": workers,
    }))
    .unwrap();
    assert!(bytes.len() >= 30 * 1024);
    assert!(bytes.len() <= MAX_FILE_BYTES - 64);
    bytes.resize(MAX_FILE_BYTES - 64, b' ');
    bytes
}

#[derive(Default)]
struct Timings(Vec<f64>);

impl Timings {
    fn record(&mut self, start: Instant) {
        self.0.push(start.elapsed().as_secs_f64() * 1000.0);
    }

    fn report(mut self, label: &str) -> f64 {
        self.0.sort_by(f64::total_cmp);
        let len = self.0.len();
        let p95 = self.0[(len * 95).div_ceil(100) - 1];
        println!(
            "{label}: n={len}, p50={:.2} ms, p95={p95:.2} ms, max={:.2} ms",
            self.0[(len - 1) / 2],
            self.0[len - 1]
        );
        p95
    }
}

fn daemon_resources(pid: u32) -> (f64, u64) {
    let output = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "time=,rss="])
        .output()
        .unwrap();
    assert!(output.status.success());
    let output = std::str::from_utf8(&output.stdout).unwrap();
    let mut fields = output.split_whitespace();
    let cpu_seconds = fields
        .next()
        .unwrap()
        .split(':')
        .fold(0.0, |acc, part| acc * 60.0 + part.parse::<f64>().unwrap());
    (cpu_seconds, fields.next().unwrap().parse().unwrap())
}

async fn portable_traffic(
    state_dir: &Path,
    id: ProjectId,
    source: &Path,
    end: Instant,
    read_ms: u64,
    apply_ms: u64,
) {
    use roost_core::portable::MAX_RETAINED_WORKERS;

    let mut reader = Client::connect(state_dir).await.unwrap();
    let mut writer = Client::connect(state_dir).await.unwrap();
    let reads = async {
        let (mut get, mut validate) = (Timings::default(), Timings::default());
        let mut source_races = 0;
        while Instant::now() < end {
            let start = Instant::now();
            let status = reader.portable_config(id).await.unwrap();
            get.record(start);
            assert_eq!(status.effective.workers.len(), MAX_RETAINED_WORKERS);
            let start = Instant::now();
            let preview = reader
                .validate_portable(&Target::Project { id })
                .await
                .unwrap();
            validate.record(start);
            if matches!(preview.source, Source::Invalid { reason, .. } if reason == "source_changed_during_read")
            {
                source_races += 1;
            } else {
                assert!(preview.blockers.is_empty(), "{:?}", preview.blockers);
                assert!(preview.review.is_some());
            }
            tokio::time::sleep(Duration::from_millis(read_ms)).await;
        }
        get.report("config.get");
        validate.report("config.validate");
        println!("config.validate concurrent source replacement conflicts: {source_races}");
    };
    let writes = async {
        let mut apply = Timings::default();
        let mut tries = 3 - writer
            .portable_config(id)
            .await
            .unwrap()
            .effective
            .workers
            .iter()
            .find(|profile| profile.enabled)
            .unwrap()
            .tries;
        while Instant::now() < end {
            let stage = source.with_extension("tmp");
            fs::write(&stage, near_limit_manifest(3, tries)).unwrap();
            fs::rename(stage, source).unwrap();
            let request = review(&mut writer, id).await;
            let start = Instant::now();
            let result = writer.apply_portable(&request).await.unwrap().result;
            apply.record(start);
            assert_eq!(result.outcome, Outcome::Applied);
            assert_eq!(result.effective.workers.len(), MAX_RETAINED_WORKERS);
            tries = 3 - tries;
            tokio::time::sleep(Duration::from_millis(apply_ms)).await;
        }
        apply.report("config.apply (substantive, 32 profile updates)");
    };
    tokio::join!(reads, writes);
}

#[tokio::test]
#[ignore = "optimized native resource comparison; run in isolation"]
async fn measure_portable_config_during_full_worker_supervision() {
    use roost_core::portable::MAX_RETAINED_WORKERS;

    let h = Harness::new();
    let app = h.app("portable-benchmark", "graceful");
    let source = app.join(FILENAME);
    let state_dir = h.root.join("daemon");
    let (mut daemon, mut client) = h.daemon().await;
    let id = client
        .add_project(&AddParams {
            path: app,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result
        .id;
    for batch in 0..4 {
        fs::write(&source, near_limit_manifest(batch, 1)).unwrap();
        let request = review(&mut client, id).await;
        client.apply_portable(&request).await.unwrap();
    }
    let effective = client.portable_config(id).await.unwrap().effective;
    assert_eq!(effective.workers.len(), MAX_RETAINED_WORKERS);
    assert_eq!(
        effective
            .attachment
            .workers
            .iter()
            .filter(|b| b.retired)
            .count(),
        96
    );
    let running = h
        .register(
            &mut client,
            &h.app("independent-workers", "graceful"),
            16,
            CrashRestartPolicy::Never,
        )
        .await;
    client
        .create_worker(&CreateWorkerParams {
            project_id: running,
            name: "Other workers".into(),
            connection: "database".into(),
            options: WorkerOptions {
                queues: vec!["critical".into(), "default".into()],
                instances: 16,
                graceful_stop_seconds: 1,
                crash_restart: CrashRestartPolicy::Never,
                ..WorkerOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap();
    client.start_project(&h.launch(running)).await.unwrap();
    let mut before = until_status(&mut client, running, all_in(ObservedState::Running, 32)).await;
    let pid = daemon.0.id();

    for (label, load) in [
        ("baseline", None),
        ("deliberate edits", Some((1_000, 4_000))),
        ("sustained traffic", Some((50, 500))),
    ] {
        let (mut daemon_status, mut process_status) = (Timings::default(), Timings::default());
        let (cpu_start, mut max_rss) = daemon_resources(pid);
        let start = Instant::now();
        let end = start + Duration::from_secs(12);
        let mut next_sample = start + Duration::from_secs(1);
        let mut restart: Option<Instant> = None;
        let mut recovery = None;
        let target = &before[0];
        let params = ProjectParams { id: running };
        let observation = async {
            let mut cadence = tokio::time::interval(Duration::from_millis(100));
            cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                cadence.tick().await;
                if Instant::now() >= end {
                    break;
                }
                let request = Instant::now();
                assert_eq!(client.status().await.unwrap().pid, pid);
                daemon_status.record(request);
                let request = Instant::now();
                let now = client.list_processes(&params).await.unwrap();
                process_status.record(request);
                assert_eq!(now.len(), 32);
                for slot in &now {
                    let original = before.iter().find(|old| old.id == slot.id).unwrap();
                    if slot.id != target.id || restart.is_none() {
                        assert_eq!(slot.state, ObservedState::Running);
                        assert_eq!(slot.identity, original.identity);
                        assert_eq!(slot.generation, original.generation);
                    }
                }
                if let Some(at) = restart {
                    if recovery.is_none()
                        && now.iter().any(|slot| {
                            slot.id == target.id
                                && slot.generation == target.generation + 1
                                && slot.state == ObservedState::Running
                                && slot.identity != target.identity
                        })
                    {
                        recovery = Some(at.elapsed());
                    }
                } else if start.elapsed() >= Duration::from_secs(4) {
                    let at = Instant::now();
                    client
                        .restart_worker(&RestartWorkerParams {
                            id: running,
                            instance_id: target.id,
                            generation: target.generation,
                            idempotency_key: Some(Uuid::new_v4()),
                        })
                        .await
                        .unwrap();
                    restart = Some(at);
                }
                if Instant::now() >= next_sample {
                    max_rss = max_rss.max(daemon_resources(pid).1);
                    next_sample += Duration::from_secs(1);
                }
            }
            let (cpu_end, rss) = daemon_resources(pid);
            println!(
                "{label} daemon: {:.2}% of one core, {:.2} MiB peak sampled RSS, replacement observed at {:?}",
                100.0 * (cpu_end - cpu_start) / start.elapsed().as_secs_f64(),
                max_rss.max(rss) as f64 / 1024.0,
                recovery.expect("the worker should be replaced during the measurement")
            );
            assert!(daemon_status.report(&format!("{label} daemon.status")) < 100.0);
            assert!(process_status.report(&format!("{label} process.list")) < 100.0);
        };
        let traffic = async {
            if let Some((read_ms, apply_ms)) = load {
                println!("{label} config traffic");
                portable_traffic(&state_dir, id, &source, end, read_ms, apply_ms).await;
            }
        };
        tokio::join!(observation, traffic);
        before = until_status(&mut client, running, all_in(ObservedState::Running, 32)).await;
    }
    assert!(
        client
            .list_processes(&ProjectParams { id })
            .await
            .unwrap()
            .is_empty()
    );
    terminate(&mut daemon).await;
}
