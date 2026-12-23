use std::{io, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("roost-daemon: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [flag, db] = args.as_slice()
        && flag == roost_daemon::guardian::ARG
    {
        // The guardian reports through its lease and never logs project output.
        return roost_daemon::guardian::run(&PathBuf::from(db))
            .map_err(|_| io::Error::other("worker guardian did not complete").into());
    }
    let mut startup_operation = None;
    let mut state_dir = None;
    let mut startup_source = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].to_str() {
            Some("--state-dir") if index + 1 < args.len() && state_dir.is_none() => {
                state_dir = Some(PathBuf::from(&args[index + 1]));
                index += 2;
            }
            Some("--service-operation")
                if index + 1 < args.len() && startup_operation.is_none() =>
            {
                startup_operation = Some(
                    args[index + 1]
                        .to_str()
                        .ok_or_else(|| io::Error::other("service operation ID must be UTF-8"))?
                        .parse::<uuid::Uuid>()?,
                );
                index += 2;
            }
            Some("--startup-source") if index + 1 < args.len() && startup_source.is_none() => {
                startup_source = Some(match args[index + 1].to_str() {
                    Some("login-agent") => roost_service::StartupSource::LoginAgent,
                    Some("standalone-cli") => roost_service::StartupSource::StandaloneCli,
                    _ => {
                        return Err(io::Error::other(
                            "startup source must be login-agent or standalone-cli",
                        )
                        .into());
                    }
                });
                index += 2;
            }
            Some("--help" | "-h") if args.len() == 1 => {
                println!(
                    "Usage: roost-daemon [--state-dir ABSOLUTE_PATH] [--service-operation UUID | --startup-source login-agent|standalone-cli]"
                );
                return Ok(());
            }
            _ => {
                return Err(io::Error::other(
                    "usage: roost-daemon [--state-dir ABSOLUTE_PATH] [--service-operation UUID | --startup-source login-agent|standalone-cli]",
                )
                .into());
            }
        }
    }
    let dir = match state_dir {
        Some(state_dir) => state_dir,
        None => roost_ipc::state_dir()?,
    };
    let mut filter = tracing_subscriber::filter::Targets::new().with_default(tracing::Level::INFO);
    if std::env::var_os("ROOST_FEED_DIAGNOSTICS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        filter = filter
            .with_target("roost_daemon::subscriptions", tracing::Level::DEBUG)
            .with_target("roost_daemon::logs", tracing::Level::DEBUG);
    }
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_ansi(false),
        )
        .init();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        let daemon = roost_daemon::Daemon::bind_with_start_request(
            &dir,
            roost_service::DaemonStartRequest {
                source: startup_source.unwrap_or_else(|| {
                    if startup_operation.is_some() {
                        roost_service::StartupSource::SessionController
                    } else {
                        roost_service::StartupSource::Unknown
                    }
                }),
                operation_id: startup_operation,
            },
        )
        .await?;
        tracing::info!("Roost IPC is ready");
        let result = tokio::select! {
            result = daemon.run() => result,
            _ = terminate.recv() => Ok(()),
            _ = interrupt.recv() => Ok(()),
        };
        daemon.shutdown(result.is_ok()).await;
        result?;
        Ok(())
    });
    runtime.shutdown_timeout(roost_ipc::IO_TIMEOUT);
    result
}
