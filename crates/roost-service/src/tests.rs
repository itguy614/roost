use std::{
    path::{Path, PathBuf},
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
        nested_signatures: vec![],
        mutation_authority: Observation::Present(AuthorizedBundleIdentity {
            policy: "test fixture policy".into(),
            identifier: APP_BUNDLE_ID.into(),
            team_identifier: None,
            cdhash: Some("fixture".into()),
        }),
        launch_descriptor: Observation::Present(LaunchAgentDescriptor {
            label: DAEMON_LABEL.into(),
            bundle_program: "Contents/Helpers/roost-daemon".into(),
            program_arguments: vec!["Contents/Helpers/roost-daemon".into()],
            run_at_load: true,
            keep_alive: false,
            has_environment: false,
            has_keep_alive_key: false,
            has_program_override: false,
            has_working_directory: false,
            unexpected_keys: vec![],
        }),
    }
}

fn snapshot(
    app: Observation<InstalledBundle>,
    registration: Observation<ServiceRegistration>,
    launchd: Observation<LaunchdJob>,
    daemon: Observation<DaemonObservation>,
) -> ServiceSnapshot {
    let process_for = |pid: u32, executable: PathBuf| {
        Observation::Present(NativeProcess {
            identity: roost_core::worker_runtime::ProcessIdentity {
                pid,
                group: pid,
                uid: 501,
                started_seconds: 1,
                started_microseconds: 2,
            },
            executable,
        })
    };
    let (lock, launchd_process, ipc_process) = match (&app, &launchd, &daemon) {
        (Observation::Present(app), Observation::Present(job), Observation::Present(daemon)) => (
            Observation::Present(DaemonLockObservation::Held {
                pid: Some(daemon.pid),
                device: 1,
                inode: 2,
            }),
            process_for(job.pid.unwrap_or(0), app.daemon_executable.clone()),
            process_for(daemon.pid, app.daemon_executable.clone()),
        ),
        (Observation::Present(app), Observation::Present(job), _) => (
            Observation::Present(DaemonLockObservation::Held {
                pid: job.pid,
                device: 1,
                inode: 2,
            }),
            process_for(job.pid.unwrap_or(0), app.daemon_executable.clone()),
            Observation::Unavailable {
                reason: ObservationIssue::ConnectionUnavailable,
            },
        ),
        _ => (
            Observation::Present(DaemonLockObservation::FileAbsent),
            Observation::Absent,
            Observation::Absent,
        ),
    };
    ServiceSnapshot::from_full_observations(
        1,
        PathBuf::from("/Users/test/Library/Application Support/Roost"),
        StateDirectoryScope::DefaultRoostState,
        ServiceObservations {
            installed_bundle: app,
            daemon_login_intent: Observation::Unavailable {
                reason: ObservationIssue::NotPersisted,
            },
            registration,
            launchd,
            daemon_lock: lock,
            daemon,
            launchd_process,
            ipc_process,
        },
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

fn recompute(snapshot: &ServiceSnapshot) -> ControllerState {
    ServiceSnapshot::from_full_observations(
        snapshot.observed_at_unix_ms,
        snapshot.state_directory.clone(),
        snapshot.state_directory_scope,
        ServiceObservations {
            installed_bundle: snapshot.installed_bundle.clone(),
            daemon_login_intent: snapshot.daemon_login_intent.clone(),
            registration: snapshot.registration.clone(),
            launchd: snapshot.launchd.clone(),
            daemon_lock: snapshot.daemon_lock.clone(),
            daemon: snapshot.daemon.clone(),
            launchd_process: snapshot.launchd_process.clone(),
            ipc_process: snapshot.ipc_process.clone(),
        },
    )
    .state
}

fn job(app: &InstalledBundle, pid: u32) -> Observation<LaunchdJob> {
    Observation::Present(LaunchdJob {
        label: DAEMON_LABEL.into(),
        domain: format!("gui/501/{DAEMON_LABEL}"),
        pid: Some(pid),
        bundle_program_identifier: Some("Contents/Helpers/roost-daemon".into()),
        program: LaunchProgram::Absolute(app.daemon_executable.clone()),
        absolute_program: Some(app.daemon_executable.clone()),
        state: "running".into(),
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
        snapshot(
            present.clone(),
            enabled.clone(),
            no_job.clone(),
            no_daemon.clone()
        )
        .state,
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
        snapshot(present.clone(), enabled.clone(), job(&app, 7), daemon(7)).state,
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
                let exact_pair = matches!((launchd, daemon_observation),
                    (Observation::Present(observed_job), Observation::Present(observed_daemon))
                        if observed_job.pid == Some(observed_daemon.pid)
                            && observed_job.program == LaunchProgram::Absolute(app.daemon_executable.clone()));
                assert_eq!(
                    state == ControllerState::RunningManaged,
                    exact_pair
                        && registration == Observation::Present(ServiceRegistration::Enabled),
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
fn unknown_authority_or_custom_state_scope_never_authorizes_a_fixed_service_plan() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let mut observed = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    let Observation::Present(mut installed) = observed.installed_bundle.clone() else {
        unreachable!()
    };
    installed.mutation_authority = Observation::Unavailable {
        reason: ObservationIssue::SignaturePolicyUnavailable,
    };
    observed.installed_bundle = Observation::Present(installed);
    assert_eq!(
        plan(Operation::StartSession, &observed),
        Err(PlanError::BundleNotVerified)
    );

    let mut custom = snapshot(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    custom.state_directory_scope = StateDirectoryScope::Custom;
    assert_eq!(
        plan(Operation::StartSession, &custom),
        Err(PlanError::CustomStateDirectory)
    );
}

#[test]
fn unexpected_launch_descriptor_is_not_accepted_by_planner() {
    let root = Path::new("/Users/test/Applications");
    let mut app = bundle(root);
    let Observation::Present(mut descriptor) = app.launch_descriptor.clone() else {
        unreachable!()
    };
    descriptor.keep_alive = true;
    descriptor.has_keep_alive_key = true;
    app.launch_descriptor = Observation::Present(descriptor);
    let observed = snapshot(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::StartSession, &observed),
        Err(PlanError::DescriptorMismatch)
    );
}

#[test]
fn planner_rejects_unreviewed_launchd_keys_even_when_known_flags_are_clear() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let mut app = app;
    let Observation::Present(mut descriptor) = app.launch_descriptor.clone() else {
        panic!("fixture descriptor")
    };
    descriptor.unexpected_keys = vec!["StartInterval".to_owned()];
    app.launch_descriptor = Observation::Present(descriptor);
    let observed = snapshot(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::StartSession, &observed),
        Err(PlanError::DescriptorMismatch)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn launch_descriptor_parser_records_every_unapproved_key() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("agent.plist");
    let mut dict = plist::Dictionary::new();
    dict.insert("Label".into(), plist::Value::String(DAEMON_LABEL.into()));
    dict.insert(
        "BundleProgram".into(),
        plist::Value::String("Contents/Helpers/roost-daemon".into()),
    );
    dict.insert(
        "ProgramArguments".into(),
        plist::Value::Array(vec![plist::Value::String(
            "Contents/Helpers/roost-daemon".into(),
        )]),
    );
    dict.insert("RunAtLoad".into(), plist::Value::Boolean(true));
    dict.insert("StartInterval".into(), plist::Value::Integer(10.into()));
    plist::Value::Dictionary(dict).to_file_xml(&path).unwrap();
    let Observation::Present(descriptor) = super::inspect::inspect_launch_descriptor(&path) else {
        panic!("well-formed plist should parse")
    };
    assert_eq!(descriptor.unexpected_keys, ["StartInterval"]);
}

#[cfg(target_os = "macos")]
#[test]
fn inspector_style_missing_endpoint_produces_partial_stopped_state_not_clear_custody() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let temp = tempfile::tempdir().unwrap();
    let state_path = temp.path().join("state");
    let lock = super::inspect::inspect_daemon_lock(&state_path);
    let job = super::inspect::classify_launchctl(
        Some(113),
        b"",
        b"Could not find service \"dev.roost.daemon\" in domain for user gui: 501\n",
        "gui/501/dev.roost.daemon",
    );
    let make = |bundle, registration| {
        ServiceSnapshot::from_full_observations(
            1,
            state_path.clone(),
            StateDirectoryScope::DefaultRoostState,
            ServiceObservations {
                installed_bundle: bundle,
                daemon_login_intent: Observation::Unavailable {
                    reason: ObservationIssue::NotPersisted,
                },
                registration,
                launchd: job.clone(),
                daemon_lock: lock.clone(),
                daemon: Observation::Unavailable {
                    reason: ObservationIssue::ConnectionUnavailable,
                },
                launchd_process: Observation::Unavailable {
                    reason: ObservationIssue::InvalidProcessIdentity,
                },
                ipc_process: Observation::Unavailable {
                    reason: ObservationIssue::ConnectionUnavailable,
                },
            },
        )
    };
    let stopped = make(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::NotRegistered),
    );
    assert_eq!(stopped.state, ControllerState::InstalledStoppedObserved);
    assert_eq!(
        plan(Operation::StartSession, &stopped),
        Err(PlanError::IncompleteObservation)
    );
    let absent_app = make(
        Observation::Absent,
        Observation::Unavailable {
            reason: ObservationIssue::NotInstalled,
        },
    );
    assert_eq!(absent_app.state, ControllerState::NotInstalledObserved);
}

#[test]
fn login_plans_require_observed_registration_and_allow_only_exact_pending_disable() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let pending = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::RequiresApproval),
        Observation::Absent,
        Observation::Absent,
    );
    let disable = plan(Operation::DisableDaemonLogin, &pending).unwrap();
    assert_eq!(
        disable.steps,
        vec![
            PlanStep::AcquireMaintenanceLock,
            PlanStep::VerifyLaunchdAndIpcIdentity,
            PlanStep::PersistDisabledLoginIntentAndOperation,
            PlanStep::UnregisterExactLaunchAgent
        ]
    );
    assert_eq!(
        plan(Operation::EnableDaemonLogin, &pending),
        Err(PlanError::ApprovalRequired)
    );
    let registered_stopped = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::Enabled),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        registered_stopped.state,
        ControllerState::LoginEnabledStopped
    );
    assert_eq!(
        plan(Operation::StartSession, &registered_stopped),
        Err(PlanError::RegisteredServiceStartNotSupported)
    );
    let pending_running = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::RequiresApproval),
        job(&app, 7),
        daemon(7),
    );
    assert_eq!(
        pending_running.state,
        ControllerState::RunningApprovalRequired
    );
    let disable = plan(Operation::DisableDaemonLogin, &pending_running).unwrap();
    assert_eq!(
        disable.steps,
        vec![
            PlanStep::AcquireMaintenanceLock,
            PlanStep::VerifyLaunchdAndIpcIdentity,
            PlanStep::PersistDisabledLoginIntentAndOperation,
            PlanStep::StopSessionDaemonAndWaitForCleanup,
            PlanStep::UnregisterExactLaunchAgent,
        ]
    );

    let unknown = snapshot(
        Observation::Present(app),
        Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
        },
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::EnableDaemonLogin, &unknown),
        Err(PlanError::IncompleteObservation)
    );
    assert_eq!(
        plan(Operation::DisableDaemonLogin, &unknown),
        Err(PlanError::IncompleteObservation)
    );
}

#[test]
fn process_start_identity_and_lock_owner_gate_managed_classification() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let mut observed = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::Enabled),
        job(&app, 7),
        daemon(7),
    );
    assert_eq!(observed.state, ControllerState::RunningManaged);
    let Observation::Present(mut launchd_process) = observed.launchd_process.clone() else {
        unreachable!()
    };
    launchd_process.identity.started_microseconds += 1;
    observed.launchd_process = Observation::Present(launchd_process);
    assert_eq!(recompute(&observed), ControllerState::Conflicted);

    let mut observed = snapshot(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::Enabled),
        job(&bundle(Path::new("/Users/test/Applications")), 7),
        daemon(7),
    );
    observed.daemon_lock = Observation::Present(DaemonLockObservation::Held {
        pid: Some(99),
        device: 1,
        inode: 2,
    });
    assert_eq!(recompute(&observed), ControllerState::Conflicted);
    observed.daemon_lock = Observation::Present(DaemonLockObservation::Held {
        pid: None,
        device: 1,
        inode: 2,
    });
    assert_eq!(recompute(&observed), ControllerState::RunningObserved);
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
    assert!(
        stop.steps
            .contains(&PlanStep::StopSessionDaemonAndWaitForCleanup)
    );
    assert!(!stop.steps.contains(&PlanStep::BootoutExactLaunchdJob));
    assert!(!stop.steps.contains(&PlanStep::UnregisterExactLaunchAgent));

    let disable = plan(Operation::DisableDaemonLogin, &running).unwrap();
    let stop_index = disable
        .steps
        .iter()
        .position(|step| *step == PlanStep::StopSessionDaemonAndWaitForCleanup)
        .unwrap();
    let unregister_index = disable
        .steps
        .iter()
        .position(|step| *step == PlanStep::UnregisterExactLaunchAgent)
        .unwrap();
    assert!(stop_index < unregister_index);
    let intent_index = disable
        .steps
        .iter()
        .position(|step| *step == PlanStep::PersistDisabledLoginIntentAndOperation)
        .unwrap();
    assert!(intent_index < stop_index);
    assert!(!stop.steps.contains(&PlanStep::UnregisterExactLaunchAgent));

    assert_eq!(
        plan(Operation::Uninstall, &running),
        Err(PlanError::StopNowBeforeUninstall)
    );

    let stopped = snapshot(
        Observation::Present(app),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::Uninstall, &stopped),
        Err(PlanError::ReconciliationRequired)
    );
    let login_enabled_stopped = snapshot(
        Observation::Present(bundle(Path::new("/Users/test/Applications"))),
        Observation::Present(ServiceRegistration::Enabled),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::Uninstall, &login_enabled_stopped),
        Err(PlanError::DisableLoginBeforeUninstall)
    );
    let approval_required = snapshot(
        Observation::Present(bundle(Path::new("/Users/test/Applications"))),
        Observation::Present(ServiceRegistration::RequiresApproval),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::Uninstall, &approval_required),
        Err(PlanError::DisableLoginBeforeUninstall)
    );
    let mut explicitly_never_requested = stopped;
    explicitly_never_requested.daemon_login_intent =
        Observation::Present(LoginIntent::NeverRequested);
    assert_eq!(
        plan(Operation::Uninstall, &explicitly_never_requested),
        Err(PlanError::ReconciliationRequired),
        "the observation-only planner cannot prove no pending operation"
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
        Err(PlanError::StopSessionBeforeEnable)
    );
}

#[test]
fn raw_not_registered_cannot_complete_disable_or_authorize_session_start_with_enabled_intent() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let not_registered = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    assert_eq!(
        plan(Operation::DisableDaemonLogin, &not_registered),
        Err(PlanError::ReconciliationRequired)
    );

    let mut retained_enabled_intent = not_registered;
    retained_enabled_intent.daemon_login_intent = Observation::Present(LoginIntent::Enabled);
    assert_eq!(
        plan(Operation::StartSession, &retained_enabled_intent),
        Err(PlanError::ReconciliationRequired)
    );
    assert_eq!(
        plan(Operation::EnableDaemonLogin, &retained_enabled_intent),
        Err(PlanError::ReconciliationRequired)
    );
}

#[test]
fn first_registration_and_session_start_require_unambiguous_durable_intent() {
    let app = bundle(Path::new("/Users/test/Applications"));
    let mut initial = snapshot(
        Observation::Present(app.clone()),
        Observation::Present(ServiceRegistration::NotRegistered),
        Observation::Absent,
        Observation::Absent,
    );
    initial.daemon_login_intent = Observation::Present(LoginIntent::NeverRequested);
    assert!(
        plan(Operation::EnableDaemonLogin, &initial)
            .unwrap()
            .steps
            .contains(&PlanStep::RegisterExactLaunchAgent)
    );
    assert!(
        plan(Operation::StartSession, &initial)
            .unwrap()
            .steps
            .contains(&PlanStep::BootstrapExactSessionJob)
    );

    let mut disabled = initial;
    disabled.daemon_login_intent = Observation::Present(LoginIntent::Disabled);
    assert_eq!(
        plan(Operation::EnableDaemonLogin, &disabled),
        Err(PlanError::ReconciliationRequired),
        "disabled may reflect an in-flight disable without an operation observation"
    );
    assert_eq!(
        plan(Operation::StartSession, &disabled),
        Err(PlanError::ReconciliationRequired),
        "session start must wait until durable operation state is available"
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
        Err(PlanError::UncertainCustody)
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
        "gui/501/dev.roost.daemon = {\njob state = running\npid = 123\nprogram identifier = Contents/Helpers/roost-daemon (mode: 0x1)\nprogram = /Users/test/Applications/Roost.app/Contents/Helpers/roost-daemon\nstate = running\n}\n",
        "gui/501/dev.roost.daemon",
    );
    let Observation::Present(job) = parsed else {
        panic!("expected job")
    };
    assert_eq!(job.label, DAEMON_LABEL);
    assert_eq!(job.pid, Some(123));
    assert_eq!(job.state, "running");
    assert_eq!(
        job.bundle_program_identifier.as_deref(),
        Some(Path::new("Contents/Helpers/roost-daemon"))
    );
    assert_eq!(
        job.absolute_program.as_deref(),
        Some(Path::new(
            "/Users/test/Applications/Roost.app/Contents/Helpers/roost-daemon"
        ))
    );
    let relative_only = super::inspect::parse_launchd(
        "gui/501/dev.roost.daemon = {\njob state = running\npid = 123\nprogram identifier = Contents/Helpers/roost-daemon (mode: 0x1)\n}\n",
        "gui/501/dev.roost.daemon",
    );
    assert!(matches!(
        relative_only,
        Observation::Present(LaunchdJob {
            program: LaunchProgram::BundleRelative(_),
            absolute_program: None,
            ..
        })
    ));
    let absolute_only = super::inspect::parse_launchd(
        "gui/501/dev.roost.daemon = {\nstate = running\npid = 123\nprogram = /Users/test/Applications/Roost.app/Contents/Helpers/roost-daemon\n}\n",
        "gui/501/dev.roost.daemon",
    );
    assert!(matches!(
        absolute_only,
        Observation::Present(LaunchdJob {
            program: LaunchProgram::Absolute(_),
            ..
        })
    ));
    let malformed = super::inspect::parse_launchd(
        "gui/501/dev.roost.daemon = {\njob state = running\nprogram = /tmp/daemon\nstate = running\n}\n",
        "gui/501/dev.roost.daemon",
    );
    assert!(matches!(
        malformed,
        Observation::Unavailable {
            reason: ObservationIssue::ParseFailure
        }
    ));
    let ambiguous = super::inspect::parse_launchd(
        "gui/501/dev.roost.daemon = {\njob state = running\npid = 12\npid = 13\nprogram = /tmp/daemon\nstate = running\n}\n",
        "gui/501/dev.roost.daemon",
    );
    assert!(matches!(
        ambiguous,
        Observation::Unavailable {
            reason: ObservationIssue::ParseFailure
        }
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn launchctl_parser_accepts_complete_nested_native_shape_and_ignores_nested_identity_fields() {
    let fixture = "gui/501/dev.roost.daemon = {\n\tactive count = 1\n\tpath = /Users/test/Library/LaunchAgents/dev.roost.daemon.plist\n\ttype = LaunchAgent\n\tstate = running\n\tprogram identifier = Contents/Helpers/roost-daemon (mode: 0x1)\n\targuments = {\n\t\t0 = Contents/Helpers/roost-daemon\n\t\tpid = 9999\n\t}\n\tenvironment = {\n\t\tstate = stopped\n\t}\n\tpid = 123\n}\n";
    let parsed = super::inspect::parse_launchd(fixture, "gui/501/dev.roost.daemon");
    let Observation::Present(job) = parsed else {
        panic!("complete nested launchctl output should parse: {parsed:?}")
    };
    assert_eq!(job.pid, Some(123));
    assert_eq!(job.state, "running");

    for malformed in [
        "gui/501/dev.roost.daemon = {\n state = running\n pid = 123\n",
        "gui/501/dev.roost.daemon = {\n arguments = {\n pid = 123\n}\n state = running\n",
        "gui/502/dev.roost.daemon = {\n state = running\n pid = 123\n}\n",
        "gui/501/dev.roost.daemon = {\n state = running\n pid = 123\n pid = 124\n program = /tmp/d\n}\n",
        "gui/501/dev.roost.daemon = {\n job state = running\n state = stopped\n pid = 123\n program = /tmp/d\n}\n",
    ] {
        assert!(matches!(
            super::inspect::parse_launchd(malformed, "gui/501/dev.roost.daemon"),
            Observation::Unavailable {
                reason: ObservationIssue::ParseFailure
            }
        ));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn launchctl_absence_requires_exit_113_and_exact_service_message() {
    let expected = "gui/501/dev.roost.daemon";
    let message =
        "Bad request.\nCould not find service \"dev.roost.daemon\" in domain for user gui: 501\n";
    assert_eq!(
        super::inspect::classify_launchctl(Some(113), b"", message.as_bytes(), expected),
        Observation::Absent
    );
    assert!(matches!(
        super::inspect::classify_launchctl(Some(1), b"", message.as_bytes(), expected),
        Observation::Unavailable { .. }
    ));
    assert!(matches!(
        super::inspect::classify_launchctl(Some(113), b"", b"service not found", expected),
        Observation::Unavailable { .. }
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn unproven_signature_class_is_unknown_not_adhoc() {
    assert_eq!(
        super::inspect::classify_signature_kind("Identifier=dev.roost.desktop\n", None),
        SignatureKind::Unknown
    );
    assert_eq!(
        super::inspect::classify_signature_kind("Signature=adhoc\n", None),
        SignatureKind::AdHoc
    );
    assert_eq!(
        super::inspect::classify_signature_kind("Identifier=dev.roost.desktop\n", Some("TEAM123")),
        SignatureKind::DeveloperSigned {
            team_identifier: Some("TEAM123".into())
        }
    );
}

#[cfg(target_os = "macos")]
#[test]
fn state_scope_distinguishes_effective_home_environment_mismatch_and_custom_paths() {
    let effective = Path::new("/Users/owner/Library/Application Support/Roost");
    let custom = Path::new("/tmp/alternate-roost-state");
    let environment = Path::new("/Users/other/Library/Application Support/Roost");
    assert_eq!(
        super::inspect::classify_state_directory_scope(effective, Some(effective), Some(effective)),
        StateDirectoryScope::DefaultRoostState
    );
    assert_eq!(
        super::inspect::classify_state_directory_scope(
            effective,
            Some(effective),
            Some(environment)
        ),
        StateDirectoryScope::EnvironmentHomeMismatch
    );
    assert_eq!(
        super::inspect::classify_state_directory_scope(custom, Some(effective), Some(effective)),
        StateDirectoryScope::Custom
    );
}

#[cfg(target_os = "macos")]
#[test]
fn daemon_lock_observation_is_read_only_and_distinguishes_absent_unlocked_and_held() {
    use std::os::{
        fd::AsRawFd,
        unix::fs::{OpenOptionsExt, PermissionsExt},
    };
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    std::fs::create_dir(&state_dir).unwrap();
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let lock_path = state_dir.join("daemon.lock");
    assert_eq!(
        super::inspect::inspect_daemon_lock(&state_dir),
        Observation::Present(DaemonLockObservation::FileAbsent)
    );
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&lock_path)
        .unwrap();
    let unlocked = super::inspect::inspect_daemon_lock(&state_dir);
    assert!(
        matches!(
            unlocked,
            Observation::Present(DaemonLockObservation::Unlocked { .. })
        ),
        "{unlocked:?}"
    );
    assert_eq!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert!(matches!(
        super::inspect::inspect_daemon_lock(&state_dir),
        Observation::Present(DaemonLockObservation::Held { .. })
    ));
    assert_eq!(std::fs::metadata(lock_path).unwrap().len(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn native_process_probe_returns_current_start_identity_and_executable() {
    let observed = super::inspect::inspect_native_process(std::process::id());
    let Observation::Present(process) = observed else {
        panic!("current test process must be observable: {observed:?}")
    };
    assert_eq!(process.identity.pid, std::process::id());
    assert!(process.identity.started_seconds > 0);
    assert!(process.executable.is_absolute());
}

#[cfg(target_os = "macos")]
#[test]
fn lock_inspection_never_creates_missing_state_or_lock_paths() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("missing-parent/state");
    assert!(matches!(
        super::inspect::inspect_daemon_lock(&state_dir),
        Observation::Unavailable { .. }
    ));
    assert!(!state_dir.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn lock_inspection_distinguishes_valid_missing_state_path_from_missing_parent() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let state_parent = temp.path().join("Library");
    std::fs::create_dir(&state_parent).unwrap();
    std::fs::set_permissions(&state_parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    let missing_state = state_parent.join("Roost");
    assert_eq!(
        super::inspect::inspect_daemon_lock(&missing_state),
        Observation::Present(DaemonLockObservation::FileAbsent)
    );
    assert!(!missing_state.exists());

    assert!(matches!(
        super::inspect::inspect_daemon_lock(&state_parent.join("missing-parent/Roost")),
        Observation::Unavailable { .. }
    ));
}
