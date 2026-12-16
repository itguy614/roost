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
    fn enqueue(&mut self, route: Option<Route>) -> Option<RouteNotice> {
        if route.as_ref().is_some_and(|route| {
            self.current
                .as_ref()
                .is_some_and(|current| current.route.as_ref() == Some(route))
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
            .on_open_url(move |event| open_routes.activate_urls(event.urls()));
        let current_urls = app.deep_link().get_current().map_err(|error| {
            let error: Box<dyn std::error::Error> = Box::new(error);
            tauri::Error::Setup(error.into())
        })?;
        if let Some(urls) = current_urls {
            routes.activate_urls(urls);
        }
        Ok(())
    }

    fn activate_urls(&self, urls: Vec<Url>) {
        let Some(url) = urls.last() else { return };
        self.reveal_window();
        let route = parse_route(url.as_str());
        let notice = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            // One current route is the single latest-pending slot. An active
            // lookup is tracked separately and cannot be replaced in flight.
            let Some(notice) = state.enqueue(route) else {
                return;
            };
            notice
        };
        self.publish(notice);
        self.wake.notify_one();
    }

    fn reveal_window(&self) {
        if let Some(window) = self.app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.set_focus();
        }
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

        let first_notice = state.enqueue(Some(first.clone())).unwrap();
        assert_eq!(state.claim(), Some((first_notice.revision, first.clone())));
        assert_eq!(
            state.claim(),
            None,
            "a second read must not start concurrently"
        );

        let second_notice = state.enqueue(Some(second)).unwrap();
        let latest_notice = state.enqueue(Some(latest.clone())).unwrap();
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
            state.enqueue(Some(latest)).is_none(),
            "duplicate activation reuses current resolution"
        );
    }

    #[test]
    fn repeated_same_pending_activation_is_deduplicated_and_dismissal_is_revision_scoped() {
        let mut state = State::default();
        let route = route("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
        let notice = state.enqueue(Some(route.clone())).unwrap();
        assert!(state.enqueue(Some(route.clone())).is_none());
        let newer = state.enqueue(None).unwrap();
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
            state.enqueue(Some(route)).is_some(),
            "a later operator activation can open it again"
        );
    }
}
