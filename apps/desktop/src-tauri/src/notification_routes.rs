use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use roost_ipc::{
    Client, ClientError, RpcError,
    events::{EventGetParams, EventGetResponse},
};
use serde::Serialize;
use tauri::{App, AppHandle, Emitter, Manager};
use tauri_plugin_deep_link::DeepLinkExt;
use tokio::sync::Notify;
use url::Url;
use uuid::Uuid;

const ROUTE_EVENT: &str = "roost://notification-route";
const LOOKUP_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Route {
    id: Uuid,
    lineage: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RouteStatus {
    Loading,
    Invalid,
    Offline,
    Timeout,
    Incompatible,
    Unsupported,
    Unavailable,
    LineageChanged,
    LookupFailed,
    Resolved { result: EventGetResponse },
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RouteNotice {
    revision: u64,
    #[serde(flatten)]
    status: RouteStatus,
}

#[derive(Clone)]
struct CurrentRoute {
    route: Option<Route>,
    notice: RouteNotice,
}

#[derive(Default)]
struct State {
    revision: u64,
    current: Option<CurrentRoute>,
    active_revision: Option<u64>,
    frontend_ready: bool,
}

impl State {
    fn enqueue(&mut self, route: Option<Route>, startup_snapshot: bool) -> Option<RouteNotice> {
        if route.as_ref().is_some_and(|route| {
            self.current.as_ref().is_some_and(|current| {
                current.route.as_ref() == Some(route)
                    && (matches!(current.notice.status, RouteStatus::Loading) || startup_snapshot)
            })
        }) {
            return None;
        }
        self.revision = self.revision.wrapping_add(1).max(1);
        let notice = RouteNotice {
            revision: self.revision,
            status: if route.is_some() {
                RouteStatus::Loading
            } else {
                RouteStatus::Invalid
            },
        };
        self.current = Some(CurrentRoute {
            route,
            notice: notice.clone(),
        });
        Some(notice)
    }

    fn claim(&mut self) -> Option<(u64, Route)> {
        if self.active_revision.is_some() {
            return None;
        }
        let current = self.current.as_ref()?;
        if !matches!(current.notice.status, RouteStatus::Loading) {
            return None;
        }
        let route = current.route.clone()?;
        let revision = current.notice.revision;
        self.active_revision = Some(revision);
        Some((revision, route))
    }

    fn finish(&mut self, revision: u64, status: RouteStatus) -> Option<RouteNotice> {
        if self.active_revision == Some(revision) {
            self.active_revision = None;
        }
        let current = self.current.as_mut()?;
        if current.notice.revision != revision {
            return None;
        }
        current.notice.status = status;
        Some(current.notice.clone())
    }

    fn dismiss(&mut self, revision: u64) {
        if self
            .current
            .as_ref()
            .is_some_and(|current| current.notice.revision == revision)
        {
            self.current = None;
        }
    }
}

#[derive(Clone)]
pub(crate) struct NotificationRoutes {
    app: AppHandle,
    state: Arc<Mutex<State>>,
    wake: Arc<Notify>,
}

impl NotificationRoutes {
    pub(crate) fn setup(app: &mut App, state_dir: std::path::PathBuf) -> tauri::Result<()> {
        let routes = Self {
            app: app.handle().clone(),
            state: Arc::new(Mutex::new(State::default())),
            wake: Arc::new(Notify::new()),
        };
        app.manage(routes.clone());

        let worker_routes = routes.clone();
        tauri::async_runtime::spawn(async move {
            worker_routes.run(state_dir).await;
        });

        // Subscribe before reading the cold-start route so activation between
        // the initial read and listener registration cannot be lost.
        let open_routes = routes.clone();
        app.deep_link()
            .on_open_url(move |event| open_routes.activate_urls(event.urls(), false));
        let current_urls = app.deep_link().get_current().map_err(|error| {
            let error: Box<dyn std::error::Error> = Box::new(error);
            tauri::Error::Setup(error.into())
        })?;
        if let Some(urls) = current_urls {
            routes.activate_urls(urls, true);
        }
        Ok(())
    }

    fn activate_urls(&self, urls: Vec<Url>, startup_snapshot: bool) {
        let Some(url) = urls.last() else { return };
        self.reveal_window();
        // `on_open_url` and `get_current` expose parsed `Url`s. Validate the
        // canonical serialization at this earliest public API boundary; the
        // original LaunchServices spelling and byte length may already have
        // been normalized by macOS/Tauri.
        let route = parse_native_url(url);
        let notice = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            // One current route is the single latest-pending slot. An active
            // lookup is tracked separately and cannot be replaced in flight.
            let Some(notice) = state.enqueue(route, startup_snapshot) else {
                return;
            };
            notice
        };
        self.publish(notice);
        self.wake.notify_one();
    }

    fn reveal_window(&self) {
        crate::menubar::reveal_main_window(&self.app);
    }

    fn frontend_ready(&self) -> Option<RouteNotice> {
        let notice = {
            let Ok(mut state) = self.state.lock() else {
                return None;
            };
            state.frontend_ready = true;
            state.current.as_ref().map(|current| current.notice.clone())
        };
        if let Some(notice) = notice.as_ref() {
            self.publish(notice.clone());
        }
        notice
    }

    fn publish(&self, notice: RouteNotice) {
        let ready = self.state.lock().is_ok_and(|state| state.frontend_ready);
        if ready {
            let _ = self.app.emit_to("main", ROUTE_EVENT, notice);
        }
    }

    pub(crate) fn dismiss(&self, revision: u64) {
        if let Ok(mut state) = self.state.lock() {
            state.dismiss(revision);
        }
    }

    pub(crate) fn retry(&self, revision: u64) -> Option<RouteNotice> {
        let notice = {
            let Ok(mut state) = self.state.lock() else {
                return None;
            };
            let current = state.current.as_ref()?;
            if current.notice.revision != revision
                || current.route.is_none()
                || matches!(current.notice.status, RouteStatus::Loading)
            {
                return None;
            }
            let route = current.route.clone();
            state.revision = state.revision.wrapping_add(1).max(1);
            let notice = RouteNotice {
                revision: state.revision,
                status: RouteStatus::Loading,
            };
            state.current = Some(CurrentRoute {
                route,
                notice: notice.clone(),
            });
            notice
        };
        self.publish(notice.clone());
        self.wake.notify_one();
        Some(notice)
    }

    async fn run(&self, state_dir: std::path::PathBuf) {
        loop {
            let next = {
                let Ok(mut state) = self.state.lock() else {
                    self.wake.notified().await;
                    continue;
                };
                state.claim()
            };

            let Some((revision, route)) = next else {
                self.wake.notified().await;
                continue;
            };

            let result =
                match tokio::time::timeout(LOOKUP_DEADLINE, resolve(&state_dir, &route)).await {
                    Ok(status) => status,
                    Err(_) => RouteStatus::Timeout,
                };
            let notice = {
                let Ok(mut state) = self.state.lock() else {
                    continue;
                };
                state.finish(revision, result)
            };
            if let Some(notice) = notice {
                self.publish(notice);
            }
            // A newer route may have replaced the single pending slot while this
            // read was running. Wake the loop to resolve that latest route.
            self.wake.notify_one();
        }
    }
}

fn parse_route(raw: &str) -> Option<Route> {
    if raw.len() > 512 || raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    if parsed.scheme() != "roost"
        || parsed.host_str() != Some("event")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let id_text = parsed.path().strip_prefix('/')?;
    if id_text.contains('/') || id_text.is_empty() {
        return None;
    }
    let id = Uuid::parse_str(id_text).ok()?;
    if id.hyphenated().to_string() != id_text {
        return None;
    }
    let raw_query = parsed.query()?;
    let mut pairs = parsed.query_pairs();
    let (key, lineage) = pairs.next()?;
    if key != "lineage"
        || pairs.next().is_some()
        || lineage.len() != 32
        || !lineage
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || raw_query != format!("lineage={lineage}")
    {
        return None;
    }
    let canonical = format!("roost://event/{id_text}?lineage={lineage}");
    if raw != canonical {
        return None;
    }
    Some(Route {
        id,
        lineage: lineage.into_owned(),
    })
}

fn parse_native_url(url: &Url) -> Option<Route> {
    let canonical = url.as_str();
    if canonical.len() > 512 {
        return None;
    }
    parse_route(canonical)
}

async fn resolve(state_dir: &std::path::Path, route: &Route) -> RouteStatus {
    let response = async {
        let mut client = Client::connect(state_dir).await?;
        if !client.supports("event.get") {
            return Ok(None);
        }
        client
            .event_get(&EventGetParams {
                id: route.id,
                lineage: route.lineage.clone(),
            })
            .await
            .map(Some)
    }
    .await;

    match response {
        Ok(Some(result)) => RouteStatus::Resolved { result },
        Ok(None) => RouteStatus::Unsupported,
        Err(ClientError::Rpc(error)) => rpc_status(error),
        Err(ClientError::Timeout(_)) => RouteStatus::Timeout,
        Err(ClientError::Io(_)) => RouteStatus::Offline,
        Err(_) => RouteStatus::LookupFailed,
    }
}

fn rpc_status(error: RpcError) -> RouteStatus {
    match error
        .data
        .as_ref()
        .and_then(|data| data.get("kind"))
        .and_then(serde_json::Value::as_str)
    {
        Some("event_unavailable") => RouteStatus::Unavailable,
        Some("lineage_changed") => RouteStatus::LineageChanged,
        _ if error.code == roost_ipc::METHOD_NOT_FOUND => RouteStatus::Unsupported,
        _ if error.code == roost_ipc::VERSION_MISMATCH => RouteStatus::Incompatible,
        _ => RouteStatus::LookupFailed,
    }
}

#[tauri::command]
pub(crate) fn notification_route_dismiss(
    routes: tauri::State<'_, NotificationRoutes>,
    revision: u64,
) {
    routes.dismiss(revision);
}

#[tauri::command]
pub(crate) fn notification_route_frontend_ready(
    routes: tauri::State<'_, NotificationRoutes>,
) -> Option<RouteNotice> {
    routes.frontend_ready()
}

#[tauri::command]
pub(crate) fn notification_route_retry(
    routes: tauri::State<'_, NotificationRoutes>,
    revision: u64,
) -> Option<RouteNotice> {
    routes.retry(revision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::PermissionsExt,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use roost_ipc::{read_frame, write_frame};
    use serde_json::json;
    use tokio::{io::BufReader, net::UnixListener};

    const UUID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const LINEAGE: &str = "0123456789abcdef0123456789abcdef";

    fn route(id: &str) -> Route {
        Route {
            id: Uuid::parse_str(id).unwrap(),
            lineage: LINEAGE.to_owned(),
        }
    }

    #[test]
    fn accepts_only_the_canonical_event_route() {
        let route = parse_route(&format!("roost://event/{UUID}?lineage={LINEAGE}")).unwrap();
        assert_eq!(route.id.to_string(), UUID);
        assert_eq!(route.lineage, LINEAGE);
    }

    #[test]
    fn rejects_untrusted_or_noncanonical_routes() {
        for raw in [
            "roost://user@event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef",
            "roost://event:80/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef",
            "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa/extra?lineage=0123456789abcdef0123456789abcdef",
            "roost://event/AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA?lineage=0123456789abcdef0123456789abcdef",
            "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef&lineage=0123456789abcdef0123456789abcdef",
            "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?other=0123456789abcdef0123456789abcdef",
            "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abc%2F",
            "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef#fragment",
            "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa/?lineage=0123456789abcdef0123456789abcdef",
            "ROOST://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef",
        ] {
            assert!(parse_route(raw).is_none(), "accepted {raw}");
        }
        assert!(parse_route(&format!("roost://event/{UUID}?lineage={LINEAGE}\n")).is_none());
        assert!(
            parse_route(&format!("roost://event/{UUID}?lineage={LINEAGE}").repeat(9)).is_none()
        );
    }

    #[test]
    fn native_boundary_validates_canonical_url_after_public_parser_normalization() {
        for original in [
            format!("ROOST://event/{UUID}?lineage={LINEAGE}"),
            format!("roost://event/ignored/../{UUID}?lineage={LINEAGE}"),
            format!(
                "roost://event/{}{}?lineage={LINEAGE}",
                "x/../".repeat(100),
                UUID
            ),
        ] {
            let parsed = Url::parse(&original).unwrap();
            assert!(parsed.as_str().len() <= 512);
            let route = parse_native_url(&parsed).expect("canonical public Url should resolve");
            assert_eq!(route.id.to_string(), UUID);
            assert_eq!(route.lineage, LINEAGE);
        }
    }

    #[test]
    fn native_boundary_rejects_noncanonical_visible_and_over_limit_serializations() {
        let visible_noncanonical =
            Url::parse(&format!("roost://event/{UUID}/extra?lineage={LINEAGE}")).unwrap();
        assert!(parse_native_url(&visible_noncanonical).is_none());

        let over_limit = Url::parse(&format!(
            "roost://event/{UUID}?lineage={LINEAGE}&padding={}",
            "x".repeat(512),
        ))
        .unwrap();
        assert!(over_limit.as_str().len() > 512);
        assert!(parse_native_url(&over_limit).is_none());
    }

    #[test]
    fn preserves_distinct_lookup_failure_semantics() {
        assert!(matches!(
            rpc_status(RpcError::new(roost_ipc::METHOD_NOT_FOUND, "missing")),
            RouteStatus::Unsupported
        ));
        assert!(matches!(
            rpc_status(RpcError::new(roost_ipc::VERSION_MISMATCH, "incompatible")),
            RouteStatus::Incompatible
        ));
        assert!(matches!(
            rpc_status(RpcError {
                code: roost_ipc::NOT_FOUND,
                message: "unavailable".into(),
                data: Some(serde_json::json!({"kind":"event_unavailable"})),
            }),
            RouteStatus::Unavailable
        ));
        assert!(matches!(
            rpc_status(RpcError {
                code: roost_ipc::CONFLICT,
                message: "lineage".into(),
                data: Some(serde_json::json!({"kind":"lineage_changed"})),
            }),
            RouteStatus::LineageChanged
        ));
        assert!(matches!(
            rpc_status(RpcError::new(roost_ipc::INTERNAL_ERROR, "unexpected")),
            RouteStatus::LookupFailed
        ));
    }

    #[test]
    fn distinguishes_valid_event_shapes_without_logging_input() {
        assert!(parse_route(&format!("roost://event/{UUID}?lineage={LINEAGE}")).is_some());
        assert!(parse_route(&format!("roost://event/{UUID}?lineage={}", "z".repeat(32))).is_none());
        assert!(parse_route(&format!("roost://event/not-a-uuid?lineage={LINEAGE}")).is_none());
    }

    #[test]
    fn only_one_lookup_runs_and_repeated_activations_keep_only_the_latest_pending_route() {
        let mut state = State::default();
        let first = route("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
        let second = route("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
        let latest = route("cccccccc-cccc-4ccc-8ccc-cccccccccccc");

        let first_notice = state.enqueue(Some(first.clone()), false).unwrap();
        assert_eq!(state.claim(), Some((first_notice.revision, first.clone())));
        assert_eq!(
            state.claim(),
            None,
            "a second read must not start concurrently"
        );

        let second_notice = state.enqueue(Some(second), false).unwrap();
        let latest_notice = state.enqueue(Some(latest.clone()), false).unwrap();
        assert!(latest_notice.revision > second_notice.revision);
        assert_eq!(
            state.claim(),
            None,
            "new activations stay in one pending slot"
        );

        assert!(
            state
                .finish(first_notice.revision, RouteStatus::Unavailable)
                .is_none()
        );
        assert_eq!(
            state.claim(),
            Some((latest_notice.revision, latest.clone()))
        );
        assert!(
            state
                .finish(first_notice.revision, RouteStatus::Offline)
                .is_none()
        );
        let resolved = state
            .finish(latest_notice.revision, RouteStatus::Unavailable)
            .unwrap();
        assert_eq!(resolved.revision, latest_notice.revision);
        assert!(matches!(resolved.status, RouteStatus::Unavailable));
        assert_eq!(state.active_revision, None);
        assert!(
            state.enqueue(Some(latest.clone()), false).is_some(),
            "a later activation performs a fresh read"
        );
    }

    #[test]
    fn repeated_same_pending_activation_is_deduplicated_and_dismissal_is_revision_scoped() {
        let mut state = State::default();
        let route = route("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
        let notice = state.enqueue(Some(route.clone()), false).unwrap();
        assert!(state.enqueue(Some(route.clone()), false).is_none());
        let newer = state.enqueue(None, false).unwrap();
        assert!(newer.revision > notice.revision);
        assert_eq!(
            state.claim(),
            None,
            "an invalid route is presented, not looked up"
        );
        assert!(
            state
                .finish(notice.revision, RouteStatus::Offline)
                .is_none()
        );
        state.dismiss(notice.revision);
        assert_eq!(
            state.current.as_ref().unwrap().notice.revision,
            newer.revision
        );
        state.dismiss(newer.revision);
        assert!(
            state.enqueue(Some(route), false).is_some(),
            "a later operator activation can open it again"
        );
    }

    #[test]
    fn startup_snapshot_deduplicates_delivery_but_later_activation_refreshes() {
        let mut state = State::default();
        let route = route("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
        let initial = state.enqueue(Some(route.clone()), false).unwrap();
        assert_eq!(state.claim(), Some((initial.revision, route.clone())));
        state
            .finish(initial.revision, RouteStatus::Offline)
            .unwrap();
        assert!(state.enqueue(Some(route.clone()), true).is_none());
        assert!(state.enqueue(Some(route.clone()), false).is_some());
    }

    #[test]
    fn settled_outcomes_are_relooked_up_on_later_clicks() {
        let mut state = State::default();
        let route = route("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
        let outcomes = [
            RouteStatus::Resolved {
                result: EventGetResponse {
                    event: roost_ipc::events::EventSummary {
                        id: route.id,
                        sequence: "1".into(),
                        kind: roost_core::event::EventKind::ProcessCrash,
                        at: 1,
                        project_id: roost_core::ProjectId(Uuid::nil()),
                        profile_id: Uuid::nil(),
                        process_kind: roost_core::metrics::ProcessKind::Worker,
                        slot: 0,
                        crash_id: None,
                    },
                    display: roost_ipc::events::EventDisplay {
                        project_name: None,
                        profile_name: None,
                    },
                },
            },
            RouteStatus::Unavailable,
            RouteStatus::Offline,
            RouteStatus::LineageChanged,
        ];
        let mut lookup_count = 0;
        for outcome in outcomes {
            let notice = state.enqueue(Some(route.clone()), false).unwrap();
            assert_eq!(state.claim(), Some((notice.revision, route.clone())));
            lookup_count += 1;
            state.finish(notice.revision, outcome).unwrap();
        }
        assert_eq!(lookup_count, 4, "each click starts a new direct event.get");
    }

    #[tokio::test]
    async fn a_later_activation_performs_a_fresh_event_get_over_ipc() {
        let root = tempfile::tempdir_in("/private/tmp").unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let private = roost_ipc::endpoint::private_directory(root.path(), true).unwrap();
        let socket = private.join(roost_ipc::endpoint::SOCKET_NAME);
        let listener = UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let server_calls = calls.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut channel = BufReader::new(stream);
                while let Some(frame) = read_frame(&mut channel, roost_ipc::MAX_REQUEST)
                    .await
                    .unwrap()
                {
                    let request: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                    let id = request["id"].clone();
                    let response = match request["method"].as_str().unwrap() {
                        "daemon.hello" => {
                            json!({"result":{"protocol_version":1,"capabilities":["event.get"]}})
                        }
                        "event.get" => {
                            let index = server_calls.fetch_add(1, Ordering::SeqCst);
                            if index == 0 {
                                json!({"error":{"code":roost_ipc::NOT_FOUND,"message":"unavailable","data":{"kind":"event_unavailable"}}})
                            } else {
                                json!({"result":{"event":{
                                    "id":UUID,"sequence":"1","project_id":"00000000-0000-0000-0000-000000000000",
                                    "profile_id":"00000000-0000-0000-0000-000000000000","process_kind":"worker",
                                    "slot":0,"kind":"process_crash","at":1,"crash_id":null
                                },"display":{"project_name":null,"profile_name":null}}})
                            }
                        }
                        method => panic!("unexpected method {method}"),
                    };
                    let mut response = response;
                    response["jsonrpc"] = json!("2.0");
                    response["id"] = id;
                    write_frame(channel.get_mut(), &serde_json::to_vec(&response).unwrap())
                        .await
                        .unwrap();
                    if request["method"] == "event.get" {
                        break;
                    }
                }
            }
        });

        let mut state = State::default();
        let route = route(UUID);
        for expected in 0..2 {
            let notice = state.enqueue(Some(route.clone()), false).unwrap();
            let (revision, claimed) = state.claim().unwrap();
            assert_eq!(revision, notice.revision);
            assert_eq!(claimed, route);
            let result = resolve(root.path(), &claimed).await;
            if expected == 0 {
                assert!(matches!(&result, RouteStatus::Unavailable));
            } else {
                assert!(matches!(&result, RouteStatus::Resolved { .. }));
            }
            state.finish(revision, result).unwrap();
        }
        server.await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "each settled activation reached event.get over IPC"
        );
    }

    #[test]
    fn repeated_a_b_a_activation_keeps_the_latest_intent_after_one_inflight_read() {
        let mut state = State::default();
        let a = route("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
        let b = route("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
        let first_a = state.enqueue(Some(a.clone()), false).unwrap();
        assert_eq!(state.claim(), Some((first_a.revision, a.clone())));
        state.enqueue(Some(b), false).unwrap();
        let latest_a = state.enqueue(Some(a.clone()), false).unwrap();
        assert!(
            state
                .finish(first_a.revision, RouteStatus::Unavailable)
                .is_none()
        );
        assert_eq!(state.claim(), Some((latest_a.revision, a)));
    }
}
