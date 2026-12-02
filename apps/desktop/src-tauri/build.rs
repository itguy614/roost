fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "dashboard_snapshot",
            "project_diagnostics",
            "choose_project_directory",
            "inspect_project_setup",
            "discover_project_setup",
            "review_project_setup",
            "finish_project_setup",
            "reconcile_project_setup",
            "project_setup_services",
            "start_project_setup_service",
            "resolve_project_php",
            "discover_project_queues",
            "check_project_php",
            "read_portable_config",
            "review_portable_config",
            "export_portable_config",
            "project_action",
            "reconcile_project_action",
            "group_action",
            "reconcile_group_action",
        ]),
    ))
    .expect("desktop build configuration is valid");
}
