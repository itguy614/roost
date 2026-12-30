mod alerts;
mod config;
mod discovery;
mod events;
mod groups;
mod metrics;
mod projects;
mod queue_metrics;
mod scheduler;
mod setup;
mod watch;
mod workers;

use std::time::Duration;
use std::{ffi::OsString, io, path::PathBuf, process::ExitCode};

use roost_ipc::{AddParams, Client, ClientError, RemoveParams, endpoint::SOCKET_NAME};
use uuid::Uuid;

const USAGE: &str = "Usage:
  roost [--state-dir ABSOLUTE_PATH] daemon status
  roost [--state-dir ABSOLUTE_PATH] service status
  roost service disposable install SOURCE.app STATE_DIR DEST.app (M6 disposable build only)
  roost service disposable status|start|stop-now|reconcile|uninstall-app APP STATE_DIR
  Disposable login registration mutations are deferred to a separately reviewed isolated native slice.
  roost [--state-dir ABSOLUTE_PATH] notifications status
  roost [--state-dir ABSOLUTE_PATH] event history [--project ID] [--limit N] [--cursor CURSOR]
  roost [--state-dir ABSOLUTE_PATH] event get ID --lineage VALUE
  roost [--state-dir ABSOLUTE_PATH] project add PATH
  roost [--state-dir ABSOLUTE_PATH] project list
  roost [--state-dir ABSOLUTE_PATH] project get ID
  roost [--state-dir ABSOLUTE_PATH] project setup inspect PATH
  roost [--state-dir ABSOLUTE_PATH] project setup discover ROOT_JSON --provider herd|system --allow-bootstrap
  roost [--state-dir ABSOLUTE_PATH] project setup review DRAFT_JSON
  roost [--state-dir ABSOLUTE_PATH] project setup finish REVIEWED_JSON --operation-id UUID
  roost [--state-dir ABSOLUTE_PATH] project setup finish REVIEWED_JSON --check-receipt UUID
  roost [--state-dir ABSOLUTE_PATH] config get ID
  roost [--state-dir ABSOLUTE_PATH] config validate ID | config validate --root PATH
  roost [--state-dir ABSOLUTE_PATH] config apply ID --review FILE --operation-id UUID
  roost [--state-dir ABSOLUTE_PATH] config detach ID --configuration-hash HASH --operation-id UUID
  roost [--state-dir ABSOLUTE_PATH] config export ID
  Use --check-receipt UUID in place of --operation-id UUID for read-only config receipt lookup.
  roost [--state-dir ABSOLUTE_PATH] project edit ID --revision REV [--name NAME] [--provider herd|system [--php ABSOLUTE_PATH]] [--operation-id UUID | --check-receipt UUID]
  roost [--state-dir ABSOLUTE_PATH] project remove ID
  roost [--state-dir ABSOLUTE_PATH] project start ID [PHP_PATH | --provider herd|system] [--allow-horizon]
  roost [--state-dir ABSOLUTE_PATH] project stop ID
  roost [--state-dir ABSOLUTE_PATH] project autostart ID on|off
  roost [--state-dir ABSOLUTE_PATH] project restart ID [PHP_PATH | --provider herd|system] [--allow-horizon]
  roost [--state-dir ABSOLUTE_PATH] worker profile create ID NAME CONNECTION [QUEUE ...]
  roost [--state-dir ABSOLUTE_PATH] worker profile create ID NAME CONNECTION --options-json JSON
  roost [--state-dir ABSOLUTE_PATH] worker profile list ID
  roost [--state-dir ABSOLUTE_PATH] worker profile update PROFILE_ID --revision REV --settings-json JSON
  roost [--state-dir ABSOLUTE_PATH] worker profile edit PROFILE_ID --revision REV --settings-json JSON [--restart]
  roost [--state-dir ABSOLUTE_PATH] worker profile restart PROJECT_ID PROFILE_ID --revision REV
  roost [--state-dir ABSOLUTE_PATH] worker profile scale PROFILE_ID INSTANCES --revision REV
  roost [--state-dir ABSOLUTE_PATH] worker profile set-code-restart PROFILE_ID never|on-change --revision REV
  roost [--state-dir ABSOLUTE_PATH] watch status ID
  roost [--state-dir ABSOLUTE_PATH] watch enable ID --revision REV [--rules-json JSON]
  roost [--state-dir ABSOLUTE_PATH] watch disable ID --revision REV
  roost [--state-dir ABSOLUTE_PATH] process list ID
  roost [--state-dir ABSOLUTE_PATH] process restart PROJECT_ID INSTANCE_ID --generation GENERATION
  roost [--state-dir ABSOLUTE_PATH] metrics process current ID
  roost [--state-dir ABSOLUTE_PATH] metrics process history ID --from UNIX_SECONDS [--to UNIX_SECONDS] [--profile ID] [--resolution raw|5m] [--limit N] [--cursor CURSOR]
  roost [--state-dir ABSOLUTE_PATH] metrics project summary ID
  roost [--state-dir ABSOLUTE_PATH] metrics alerts list PROJECT_ID [--limit N] [--cursor CURSOR]
  roost [--state-dir ABSOLUTE_PATH] metrics thresholds get PROFILE_ID
  roost [--state-dir ABSOLUTE_PATH] metrics thresholds update PROFILE_ID --revision REV --rules-json JSON [--notifications on|off]
  roost [--state-dir ABSOLUTE_PATH] metrics queue enable ID
  roost [--state-dir ABSOLUTE_PATH] metrics queue disable ID
  roost [--state-dir ABSOLUTE_PATH] metrics queue current ID
  roost [--state-dir ABSOLUTE_PATH] metrics queue history ID --from UNIX_SECONDS [--to UNIX_SECONDS] [--connection NAME] [--queue NAME] [--resolution raw|5m] [--limit N] [--cursor CURSOR]
  roost [--state-dir ABSOLUTE_PATH] log tail ID
  roost [--state-dir ABSOLUTE_PATH] log read workers|scheduler ID [CURSOR]
  roost [--state-dir ABSOLUTE_PATH] worker crashes ID
  roost [--state-dir ABSOLUTE_PATH] worker crash get REPORT_ID
  roost [--state-dir ABSOLUTE_PATH] provider list
  roost [--state-dir ABSOLUTE_PATH] provider detect ID
  roost [--state-dir ABSOLUTE_PATH] provider resolve-php ID [--php PATH | --provider herd|system]
  roost [--state-dir ABSOLUTE_PATH] provider check-php ID --revision REV [--provider herd|system [--php ABSOLUTE_PATH]] [--info]
  roost [--state-dir ABSOLUTE_PATH] queue connections ID
  roost [--state-dir ABSOLUTE_PATH] queue discover ID [--php PATH | --provider herd|system]
  roost [--state-dir ABSOLUTE_PATH] queue suggestions ID [NAME ...]
  roost [--state-dir ABSOLUTE_PATH] scheduler configure ID [--revision REV] [--options-json JSON]
  roost [--state-dir ABSOLUTE_PATH] scheduler status ID
  roost [--state-dir ABSOLUTE_PATH] scheduler start ID [PHP_PATH | --provider herd|system]
  roost [--state-dir ABSOLUTE_PATH] scheduler restart ID [PHP_PATH | --provider herd|system]
  roost [--state-dir ABSOLUTE_PATH] scheduler stop ID
  roost [--state-dir ABSOLUTE_PATH] scheduler logs ID
  roost [--state-dir ABSOLUTE_PATH] scheduler crashes ID
  roost [--state-dir ABSOLUTE_PATH] scheduler crash get REPORT_ID
  roost [--state-dir ABSOLUTE_PATH] group list
  roost [--state-dir ABSOLUTE_PATH] group get ID
  roost [--state-dir ABSOLUTE_PATH] group create NAME [--options-json JSON]
  roost [--state-dir ABSOLUTE_PATH] group update ID NAME --revision REV --options-json JSON
  roost [--state-dir ABSOLUTE_PATH] group delete ID --revision REV
  roost [--state-dir ABSOLUTE_PATH] group add-project ID PROJECT_ID --revision REV
  roost [--state-dir ABSOLUTE_PATH] group remove-project ID PROJECT_ID --revision REV
  roost [--state-dir ABSOLUTE_PATH] group start|restart ID [--php PATH | --provider herd|system] [--allow-horizon]
  roost [--state-dir ABSOLUTE_PATH] group stop ID [--revision REV]";

enum Command {
    Status,
    ServiceStatus,
    NotificationStatus,
    Events(events::Command),
    Add(PathBuf),
    List,
    Remove(Uuid),
    Project(projects::Command),
    Config(config::Command),
    Setup(setup::Command),
    Worker(workers::Command),
    Discovery(discovery::Command),
    Group(groups::Command),
    Metrics(metrics::Command),
    Alerts(alerts::Command),
    QueueMetrics(queue_metrics::Command),
    Scheduler(scheduler::Command),
    Watch(watch::Command),
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("roost: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let (dir, args) = match args.as_slice() {
        [flag, dir, rest @ ..] if flag == "--state-dir" => (Some(PathBuf::from(dir)), rest),
        args => (None, args),
    };
    #[cfg(feature = "m6-disposable-controller")]
    if let Some(result) = run_disposable_service(args)? {
        return Ok(result);
    }
    let command = match args {
        [help] if help == "-h" || help == "--help" => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        [noun, verb] if noun == "daemon" && verb == "status" => Command::Status,
        [noun, verb] if noun == "service" && verb == "status" => Command::ServiceStatus,
        [noun, ..] if noun == "service" => {
            return Err(io::Error::other("usage: roost service status").into());
        }
        [noun, verb] if noun == "notifications" && verb == "status" => Command::NotificationStatus,
        [noun, verb] if noun == "project" && verb == "list" => Command::List,
        [noun, verb, path] if noun == "project" && verb == "add" => {
            let path = std::path::absolute(path)?;
            if path.to_str().is_none() {
                return Err(io::Error::other("project path must be valid UTF-8").into());
            }
            Command::Add(path)
        }
        [noun, verb, id] if noun == "project" && verb == "remove" => {
            let id = id
                .to_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .ok_or_else(|| io::Error::other("project ID must be a UUID"))?;
            Command::Remove(id)
        }
        _ => {
            if let Some(params) = events::parse(args)? {
                Command::Events(params)
            } else if let Some(command) = config::Command::parse(args)? {
                Command::Config(command)
            } else if let Some(command) = setup::Command::parse(args)? {
                Command::Setup(command)
            } else if let Some(command) = projects::Command::parse(args)? {
                Command::Project(command)
            } else if let Some(command) = discovery::Command::parse(args)? {
                Command::Discovery(command)
            } else if let Some(command) = groups::Command::parse(args)? {
                Command::Group(command)
            } else if let Some(command) = queue_metrics::Command::parse(args)? {
                Command::QueueMetrics(command)
            } else if let Some(command) = alerts::Command::parse(args)? {
                Command::Alerts(command)
            } else if let Some(command) = metrics::Command::parse(args)? {
                Command::Metrics(command)
            } else if let Some(command) = scheduler::Command::parse(args)? {
                Command::Scheduler(command)
            } else if let Some(command) = watch::Command::parse(args)? {
                Command::Watch(command)
            } else {
                Command::Worker(
                    workers::Command::parse(args)?.ok_or_else(|| io::Error::other(USAGE))?,
                )
            }
        }
    };
    let dir = match dir {
        Some(dir) => dir,
        None => roost_ipc::state_dir()?,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        if matches!(command, Command::ServiceStatus) {
            let status = roost_service::inspect(&dir).await;
            println!("{}", serde_json::to_string_pretty(&status)?);
            return Ok(ExitCode::SUCCESS);
        }
        let mut client = match Client::connect(&dir).await {
            Ok(client) => client,
            Err(ClientError::Io(error))
                if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) =>
            {
                return Err(io::Error::new(error.kind(), format!(
                    "cannot reach the Roost daemon at {} ({error}). Start roost-daemon in another terminal. If using --state-dir, pass the same directory to both commands.",
                    dir.join(SOCKET_NAME).display(),
                )).into());
            }
            Err(error) => return Err(error.into()),
        };
        let mut failed = false;
        let result = match command {
            Command::ServiceStatus => unreachable!("service status is handled before daemon IPC"),
            Command::Events(events::Command::History(params)) => {
                client.event_history(&params).await?
            }
            Command::Events(events::Command::Get(params)) => {
                if !client.supports("event.get") {
                    return Err(io::Error::other(
                        "daemon does not support event.get; update the Roost daemon",
                    )
                    .into());
                }
                serde_json::to_value(client.event_get(&params).await?)?
            }
            Command::NotificationStatus => client.notification_status().await?,
            Command::Status => serde_json::to_value(client.status().await?)?,
            Command::Add(path) => serde_json::to_value(
                client
                    .add_project(&AddParams {
                        path,
                        idempotency_key: Some(Uuid::new_v4()),
                    })
                    .await?,
            )?,
            Command::List => serde_json::to_value(client.list_projects().await?)?,
            Command::Remove(id) => serde_json::to_value(
                client
                    .remove_project(&RemoveParams {
                                                expected_revision: None,
                        id: roost_core::ProjectId(id),
                        idempotency_key: Some(Uuid::new_v4()),
                    })
                    .await?,
            )?,
            Command::Worker(command) => command.execute(&mut client).await?,
            Command::Discovery(command) => command.execute(&mut client).await?,
            Command::Project(command) => command.execute(&mut client).await?,
            Command::Config(command) => command.execute(&mut client).await?,
            Command::Setup(command) => command.execute(&mut client).await?,
            Command::Alerts(command) => command.execute(&mut client).await?,
            Command::Metrics(command) => command.execute(&mut client).await?,
            Command::QueueMetrics(command) => command.execute(&mut client).await?,
            Command::Group(command) => {
                let (result, partial_failure) = command.execute(&mut client).await?;
                failed = partial_failure;
                result
            }
            Command::Scheduler(command) => command.execute(&mut client).await?,
            Command::Watch(command) => command.execute(&mut client).await?,
        };
        println!("{}", serde_json::to_string_pretty(&result)?);
        Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
    });
    // `spawn_blocking` work cannot be cancelled. In particular, a stalled
    // Service Management status call must not make this one-shot CLI wait
    // forever while dropping its runtime.
    runtime.shutdown_timeout(Duration::from_millis(250));
    result
}

#[cfg(feature = "m6-disposable-controller")]
fn run_disposable_service(
    args: &[OsString],
) -> Result<Option<ExitCode>, Box<dyn std::error::Error>> {
    use std::path::Path;
    if args.len() < 3 || args[0] != "service" || args[1] != "disposable" {
        return Ok(None);
    }
    let word = |index: usize| args.get(index).and_then(|value| value.to_str());
    let output = match (word(2), args.len()) {
        (Some("enable-login" | "disable-login"), _) => {
            return Err(roost_service::ControllerError::LoginMutationsDeferred.into());
        }
        (Some("install"), 6) => {
            let bundle = roost_service::DisposableBundle::install_only(
                Path::new(word(3).ok_or_else(|| io::Error::other("bundle path must be UTF-8"))?),
                Path::new(word(4).ok_or_else(|| io::Error::other("state path must be UTF-8"))?),
                Path::new(
                    word(5).ok_or_else(|| io::Error::other("destination path must be UTF-8"))?,
                ),
            )?;
            serde_json::json!({"installed": bundle.path, "state_directory": bundle.state_directory, "manifest": bundle.manifest})
        }
        (Some("status"), 5) => {
            let bundle = roost_service::DisposableBundle::inspect(
                Path::new(word(3).ok_or_else(|| io::Error::other("bundle path must be UTF-8"))?),
                Path::new(word(4).ok_or_else(|| io::Error::other("state path must be UTF-8"))?),
            )?;
            serde_json::json!({
                "bundle": bundle.path,
                "manifest": bundle.manifest,
                "service_registration": bundle.registration_status()?,
                "launchd_job": bundle.launchd_status()?,
                "daemon_lock_held": bundle.daemon_lock_held()?,
                "registration_provenance": bundle.registration_provenance()?,
                "daemon_owner": roost_service::MaintenanceLease::acquire(&bundle.state_directory)?.owner_record()?,
                "operation": bundle.operation_status()?
            })
        }
        (Some("login-preflight"), 9)
            if word(5) == Some("--expected-uid") && word(7) == Some("--expected-home") =>
        {
            let expected_uid = word(6)
                .ok_or_else(|| io::Error::other("expected UID must be UTF-8"))?
                .parse::<u32>()?;
            let expected_home =
                Path::new(word(8).ok_or_else(|| io::Error::other("expected home must be UTF-8"))?);
            roost_service::DisposableBundle::validate_login_fixture_context(
                expected_uid,
                expected_home,
            )?;
            let bundle = roost_service::DisposableBundle::inspect(
                Path::new(word(3).ok_or_else(|| io::Error::other("bundle path must be UTF-8"))?),
                Path::new(word(4).ok_or_else(|| io::Error::other("state path must be UTF-8"))?),
            )?;
            serde_json::to_value(bundle.login_fixture_preflight(expected_uid, expected_home)?)?
        }
        (Some("start"), 5) => {
            let bundle = roost_service::DisposableBundle::inspect(
                Path::new(word(3).ok_or_else(|| io::Error::other("bundle path must be UTF-8"))?),
                Path::new(word(4).ok_or_else(|| io::Error::other("state path must be UTF-8"))?),
            )?;
            serde_json::json!({"started": true, "daemon_pid": bundle.start_session()?})
        }
        (Some("stop-now"), 5) => {
            let bundle = roost_service::DisposableBundle::inspect(
                Path::new(word(3).ok_or_else(|| io::Error::other("bundle path must be UTF-8"))?),
                Path::new(word(4).ok_or_else(|| io::Error::other("state path must be UTF-8"))?),
            )?;
            bundle.stop_now()?;
            serde_json::json!({"stopped": true, "login_registration_preserved": true})
        }
        (Some("uninstall-app"), 5) => {
            let bundle = roost_service::DisposableBundle::inspect(
                Path::new(word(3).ok_or_else(|| io::Error::other("bundle path must be UTF-8"))?),
                Path::new(word(4).ok_or_else(|| io::Error::other("state path must be UTF-8"))?),
            )?;
            bundle.uninstall_app()?;
            serde_json::json!({"app_removed": true, "daemon_state_preserved": true})
        }
        (Some("reconcile"), 5) => {
            let bundle = roost_service::DisposableBundle::inspect(
                Path::new(word(3).ok_or_else(|| io::Error::other("bundle path must be UTF-8"))?),
                Path::new(word(4).ok_or_else(|| io::Error::other("state path must be UTF-8"))?),
            )?;
            serde_json::to_value(bundle.reconcile()?)?
        }
        _ => {
            return Err(io::Error::other(
                "usage: roost service disposable install SOURCE.app STATE_DIR DEST.app | status|start|stop-now|reconcile|uninstall-app APP STATE_DIR",
            )
            .into());
        }
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(Some(ExitCode::SUCCESS))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    #[test]
    fn one_shot_cli_shutdown_is_bounded_with_stalled_blocking_status_work() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.spawn_blocking(|| std::thread::sleep(Duration::from_millis(500)));
        let started = Instant::now();
        runtime.shutdown_timeout(Duration::from_millis(50));
        assert!(started.elapsed() < Duration::from_millis(300));
    }
}
