use std::{
    path::Path,
    sync::{Arc, Barrier},
    thread,
};

use super::*;

fn bundle(root: &Path) -> InstalledBundle {
    InstalledBundle {
        path: root.join("Roost.app"),
        bundle_identifier: APP_BUNDLE_ID.into(),
        gui_executable: root.join("Roost.app/Contents/MacOS/roost-desktop"),
        cli_executable: root.join("Roost.app/Contents/Helpers/roost"),
        daemon_executable: root.join("Roost.app/Contents/Helpers/roost-daemon"),
        notification_helper: root.join("Roost.app/Contents/Library/LoginItems/Roost Notifications.app/Contents/MacOS/RoostNotificationHelper"),
        agent_plist: root.join("Roost.app/Contents/Library/LaunchAgents/dev.roost.daemon.plist"),
        signature: SignatureKind::AdHoc,
    }
}

fn snapshot(
    app: Observation<InstalledBundle>,
    registration: Observation<ServiceRegistration>,
    launchd: Observation<LaunchdJob>,
    daemon: Observation<DaemonObservation>,
) -> ServiceSnapshot {
    ServiceSnapshot::from_observations(
        1,
        app,
        Observation::Unavailable {
            reason: ObservationIssue::NotPersisted,
        },
        registration,
        launchd,
        daemon,
    )
}

fn daemon(pid: u32) -> Observation<DaemonObservation> {
    Observation::Present(DaemonObservation {
        pid,
        protocol_version: 1,
        uptime_seconds: 20,
        startup: None,
        notification_helper: HelperConnection::Unsupported,
    })
}

fn job(app: &InstalledBundle, pid: u32) -> Observation<LaunchdJob> {
    Observation::Present(LaunchdJob {
        label: DAEMON_LABEL.into(),
        pid: Some(pid),
        program: Some(app.daemon_executable.clone()),
        state: Some("running".into()),
    })
}

#[test]
fn derives_only_supported_observed_states() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let present = Observation::Present(app.clone());
    let not_registered = Observation::Present(ServiceRegistration::NotRegistered);
    let enabled = Observation::Present(ServiceRegistration::Enabled);
    let no_app = Observation::Absent;
    let no_job = Observation::Absent;
    let no_daemon = Observation::Absent;

    assert_eq!(
        snapshot(
            no_app,
            Observation::Unavailable {
                reason: ObservationIssue::NotInstalled
            },
            no_job.clone(),
            no_daemon.clone()
        )
        .state,
        ControllerState::NotInstalled
    );
    assert_eq!(
        snapshot(
            Observation::Absent,
            Observation::Unavailable {
                reason: ObservationIssue::NotPersisted,
            },
            no_job.clone(),
            no_daemon.clone(),
        )
        .daemon_login_intent,
        Observation::Unavailable {
            reason: ObservationIssue::NotPersisted,
        }
    );
    assert_eq!(
        snapshot(
            present.clone(),
            not_registered.clone(),
            no_job.clone(),
            no_daemon.clone()
        )
        .state,
        ControllerState::InstalledStopped
    );
    assert_eq!(
        snapshot(present.clone(), enabled, no_job.clone(), no_daemon.clone()).state,
        ControllerState::LoginEnabledStopped
    );
    assert_eq!(
        snapshot(
            present.clone(),
            Observation::Present(ServiceRegistration::RequiresApproval),
            no_job.clone(),
            no_daemon.clone()
        )
        .state,
        ControllerState::ApprovalRequired
    );
    assert_eq!(
        snapshot(
            present.clone(),
            not_registered.clone(),
            job(&app, 7),
            daemon(7)
        )
        .state,
        ControllerState::RunningManaged
    );
    assert_eq!(
        snapshot(
            present.clone(),
            not_registered.clone(),
            job(&app, 7),
            daemon(8)
        )
        .state,
        ControllerState::Conflicted
    );
    assert_eq!(
        snapshot(present.clone(), not_registered.clone(), no_job, daemon(8)).state,
        ControllerState::UnmanagedDaemon
    );
    assert_eq!(
        snapshot(
            present.clone(),
            not_registered.clone(),
            job(&app, 7),
            no_daemon
        )
        .state,
        ControllerState::RunningUnhealthy
    );
    assert_eq!(
        snapshot(
            present,
            Observation::Unavailable {
                reason: ObservationIssue::TimedOut
            },
            Observation::Unavailable {
                reason: ObservationIssue::TimedOut
            },
            Observation::Absent
        )
        .state,
        ControllerState::IncompleteObservation
    );
    let unsupported_bundle: Observation<InstalledBundle> = Observation::Unavailable {
        reason: ObservationIssue::UnsupportedPlatform,
    };
    let unsupported_registration: Observation<ServiceRegistration> = Observation::Unavailable {
        reason: ObservationIssue::UnsupportedPlatform,
    };
    let unsupported_job: Observation<LaunchdJob> = Observation::Unavailable {
        reason: ObservationIssue::UnsupportedPlatform,
    };
    let unsupported_daemon: Observation<DaemonObservation> = Observation::Unavailable {
        reason: ObservationIssue::UnsupportedPlatform,
    };
    assert_eq!(
        snapshot(
            unsupported_bundle,
            unsupported_registration,
            unsupported_job,
            unsupported_daemon,
        )
        .state,
        ControllerState::UnsupportedPlatform
    );
}

#[test]
fn registration_job_and_ipc_state_matrix_never_promotes_unknown_custody_to_healthy() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let registrations = [
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Present(ServiceRegistration::Enabled),
        Observation::Present(ServiceRegistration::RequiresApproval),
        Observation::Present(ServiceRegistration::NotFound),
        Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
        },
    ];
    let jobs = [
        Observation::Absent,
        job(&app, 7),
        job(&app, 8),
        Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
        },
    ];
    let daemons = [
        Observation::Absent,
        daemon(7),
        daemon(8),
        Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
        },
    ];

    for registration in registrations {
        for launchd in &jobs {
            for daemon_observation in &daemons {
                let state = snapshot(
                    Observation::Present(app.clone()),
                    registration.clone(),
                    launchd.clone(),
                    daemon_observation.clone(),
                )
                .state;
                let approval =
                    registration == Observation::Present(ServiceRegistration::RequiresApproval);
                let exact_pair = matches!((launchd, daemon_observation),
                    (Observation::Present(observed_job), Observation::Present(observed_daemon))
                        if observed_job.pid == Some(observed_daemon.pid)
                            && observed_job.program.as_ref() == Some(&app.daemon_executable));
                assert_eq!(
                    state == ControllerState::RunningManaged,
                    exact_pair && !approval,
                    "unexpected healthy result: registration={registration:?}, launchd={launchd:?}, daemon={daemon_observation:?}"
                );
                if matches!(launchd, Observation::Unavailable { .. })
                    || matches!(daemon_observation, Observation::Unavailable { .. })
                {
                    assert_ne!(state, ControllerState::RunningManaged);
                }
            }
        }
    }
}

#[test]
fn approval_and_uncertain_custody_fail_closed_in_pure_plan() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let approval = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::RequiresApproval),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::StartSession, &approval),
        Err(PlanError::ApprovalRequired)
    );

    let unmanaged = snapshot(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        daemon(99),
    );
    assert_eq!(unmanaged.state, ControllerState::UnmanagedDaemon);
    assert_eq!(
        plan(Operation::StopNow, &unmanaged),
        Err(PlanError::UncertainCustody)
    );
    assert_eq!(
        plan(Operation::StartSession, &unmanaged),
        Err(PlanError::UncertainCustody)
    );
}

#[test]
fn stop_now_preserves_login_intent_and_uninstall_preserves_user_state() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let running = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::Enabled),
        job(&app, 7),
        daemon(7),
    );
    let stop = plan(Operation::StopNow, &running).unwrap();
    assert!(stop.steps.contains(&PlanStep::BootoutExactLaunchdJob));
    assert!(!stop.steps.contains(&PlanStep::UnregisterExactLaunchAgent));

    let stopped = snapshot(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    let uninstall = plan(Operation::Uninstall, &stopped).unwrap();
    assert!(uninstall.steps.contains(&PlanStep::PreserveUserState));
    assert!(
        uninstall
            .steps
            .contains(&PlanStep::RemoveOnlyVerifiedAppFiles)
    );
}

#[test]
fn session_only_running_service_cannot_be_silently_converted_to_login_mode() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let running = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::NotRegistered),
        job(&app, 7),
        daemon(7),
    );
    assert_eq!(
        plan(Operation::EnableDaemonLogin, &running),
        Err(PlanError::InvalidState)
    );
}

#[test]
fn login_operations_fail_closed_when_observed_service_custody_is_uncertain() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let enabled_unmanaged = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::Enabled),
        Observation::Absent,
        daemon(99),
    );
    assert_eq!(enabled_unmanaged.state, ControllerState::UnmanagedDaemon);
    assert_eq!(
        plan(Operation::EnableDaemonLogin, &enabled_unmanaged),
        Err(PlanError::UncertainCustody)
    );
    assert_eq!(
        plan(Operation::DisableDaemonLogin, &enabled_unmanaged),
        Err(PlanError::UncertainCustody)
    );

    let unknown_running_registration = snapshot(
        Observation::Present(app),
        Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
        },
        job(&bundle(Path::new("/Users/test/Applications")), 7),
        daemon(7),
    );
    assert_eq!(
        plan(Operation::Uninstall, &unknown_running_registration),
        Err(PlanError::IncompleteObservation)
    );
}

#[test]
fn in_process_gate_has_single_owner_and_releases_on_drop() {
    let gate = InProcessOperationGate::default();
    let owner = gate.try_acquire().unwrap();
    assert_eq!(gate.try_acquire().unwrap_err(), GateBusy);
    drop(owner);
    assert!(gate.try_acquire().is_ok());
}

#[test]
fn simultaneous_gate_acquisition_has_exactly_one_winner() {
    let gate = InProcessOperationGate::default();
    let start = Arc::new(Barrier::new(9));
    let finish = Arc::new(Barrier::new(9));
    let mut joins = Vec::new();
    for _ in 0..8 {
        let gate = gate.clone();
        let start = Arc::clone(&start);
        let finish = Arc::clone(&finish);
        joins.push(thread::spawn(move || {
            start.wait();
            let lease = gate.try_acquire();
            finish.wait();
            lease.is_ok()
        }));
    }
    start.wait();
    finish.wait();
    let winners = joins
        .into_iter()
        .map(|join| join.join().unwrap())
        .filter(|won| *won)
        .count();
    assert_eq!(winners, 1);
}

#[cfg(unix)]
#[test]
fn fixed_app_path_checks_exact_home_location_and_rejects_symlinks() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let candidate = home.join(APP_DIRECTORY);
    assert_eq!(
        inspect_fixed_app_path(&home, &candidate).unwrap(),
        FixedAppPath::Absent
    );
    std::fs::create_dir(home.join("Applications")).unwrap();
    std::fs::create_dir(&candidate).unwrap();
    assert_eq!(
        inspect_fixed_app_path(&home, &candidate).unwrap(),
        FixedAppPath::Present(candidate.clone())
    );

    let other = temp.path().join("other");
    assert!(matches!(
        inspect_fixed_app_path(&home, &other),
        Err(FixedPathError::WrongLocation)
    ));

    let linked_home = temp.path().join("linked-home");
    symlink(&home, &linked_home).unwrap();
    assert!(matches!(
        inspect_fixed_app_path(&linked_home, &linked_home.join(APP_DIRECTORY)),
        Err(FixedPathError::SymlinkOrType)
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn parses_exact_launchd_observation_without_treating_other_errors_as_absence() {
    let parsed = super::inspect::parse_launchd(
        "label = dev.roost.daemon\nstate = running\npid = 123\nprogram = /Users/test/Applications/Roost.app/Contents/Helpers/roost-daemon\n",
    );
    let Observation::Present(job) = parsed else {
        panic!("expected job")
    };
    assert_eq!(job.label, DAEMON_LABEL);
    assert_eq!(job.pid, Some(123));
    assert_eq!(job.state.as_deref(), Some("running"));
}
