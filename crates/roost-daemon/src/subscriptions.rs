mod replay;
#[cfg(test)]
mod tests;

use std::{sync::Arc, time::Duration};

use roost_ipc::{
    RpcError,
    subscriptions::{
        self as wire, Acknowledgement, EventScope, FeedMessage, MetricScope, Phase, Subscribe,
        Unsubscribe, Update,
    },
};
use roost_store::Store;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufRead, AsyncWrite, BufReader},
    net::UnixStream,
    sync::{Semaphore, watch},
    time::{Instant, sleep_until, timeout},
};
use uuid::Uuid;

use crate::{DaemonService, decode, encode, error_response, internal_error, rpc, store_error};
use replay::{Checkpoint, Frame, Scope, feed_error};

const SESSIONS: usize = 4;
const BURST_FRAMES: u8 = 8;
const RECONCILE: Duration = Duration::from_secs(5);

pub(super) struct Feeds {
    sessions: Arc<Semaphore>,
    reads: Arc<Semaphore>,
    stop: watch::Sender<bool>,
    pub events: watch::Sender<()>,
    pub event_wake: roost_store::EventWake,
    pub process_raw: watch::Sender<()>,
    pub process_rollup: watch::Sender<()>,
    pub queue_raw: watch::Sender<()>,
    pub queue_rollup: watch::Sender<()>,
}

impl Default for Feeds {
    fn default() -> Self {
        let events = watch::Sender::new(());
        let signal = events.clone();
        Self {
            sessions: Arc::new(Semaphore::new(SESSIONS)),
            reads: Arc::new(Semaphore::new(SESSIONS)),
            stop: watch::Sender::new(false),
            events,
            event_wake: Arc::new(move || wake(&signal)),
            process_raw: watch::Sender::new(()),
            process_rollup: watch::Sender::new(()),
            queue_raw: watch::Sender::new(()),
            queue_rollup: watch::Sender::new(()),
        }
    }
}

impl Feeds {
    pub(super) fn stop(&self) {
        self.stop.send_replace(true);
    }

    async fn query<T: Send + 'static>(
        &self,
        service: &DaemonService,
        run: impl FnOnce(&Store) -> Result<T, RpcError> + Send + 'static,
    ) -> Result<T, RpcError> {
        let permit = self
            .reads
            .clone()
            .try_acquire_owned()
            .map_err(|_| feed_error("reader_busy"))?;
        let path = service.db.clone();
        tokio::task::spawn_blocking(move || {
            // Cancellation may drop the join future. Keep its budget until the
            // bounded SQLite read has finished and released the connection.
            let _permit = permit;
            run(&Store::open_for_metric_writes(&path).map_err(store_error)?)
        })
        .await
        .map_err(|_| internal_error())?
    }

    fn wake_for(&self, scope: &Scope) -> watch::Receiver<()> {
        use roost_ipc::metrics::Resolution;
        match scope {
            Scope::Event(_) => &self.events,
            Scope::Metric(MetricScope::Process {
                resolution: Resolution::Raw,
                ..
            }) => &self.process_raw,
            Scope::Metric(MetricScope::Process { .. }) => &self.process_rollup,
            Scope::Metric(MetricScope::Queue {
                resolution: Resolution::Raw,
                ..
            }) => &self.queue_raw,
            Scope::Metric(MetricScope::Queue { .. }) => &self.queue_rollup,
        }
        .subscribe()
    }
}

pub(super) fn wake(signal: &watch::Sender<()>) {
    // No allocations or store reads while no client is interested.
    let _ = signal.send(());
}

#[derive(Clone, Copy)]
pub(super) enum Family {
    Event,
    Metric,
}

impl Family {
    pub(super) fn for_subscribe(method: &str) -> Option<Self> {
        match method {
            "event.subscribe" => Some(Self::Event),
            "metrics.subscribe" => Some(Self::Metric),
            _ => None,
        }
    }

    fn update(self) -> &'static str {
        match self {
            Self::Event => "event.update",
            Self::Metric => "metrics.update",
        }
    }

    fn unsubscribe(self) -> &'static str {
        match self {
            Self::Event => "event.unsubscribe",
            Self::Metric => "metrics.unsubscribe",
        }
    }
}

fn version(version: u32) -> Result<(), RpcError> {
    if version == wire::STREAM_VERSION {
        Ok(())
    } else {
        Err(feed_error("stream_version_unsupported"))
    }
}

pub(super) async fn poll(service: &DaemonService, params: Value) -> Result<Value, RpcError> {
    let params: Subscribe<MetricScope> = decode(params)?;
    version(params.stream_version)?;
    let scope = Scope::Metric(params.scope);
    scope.validate()?;
    let batch = service
        .feeds
        .query(service, move |store| {
            let start = scope.prepare(store, params.position)?;
            scope.batch(store, &start.checkpoint, Some(start.high), Frame::Poll)
        })
        .await?;
    encode(batch.page)
}

pub(super) fn valid_id(id: &Value) -> bool {
    (id.is_string() || id.is_number())
        && serde_json::to_vec(id).is_ok_and(|bytes| bytes.len() <= 128)
}

pub(super) async fn serve(
    stream: BufReader<UnixStream>,
    service: &DaemonService,
    id: Value,
    family: Family,
    params: Value,
) {
    let mut shutdown = service.feeds.stop.subscribe();
    tokio::select! {
        biased;
        _ = shutdown.wait_for(|stop| *stop) => {}
        result = upgrade(stream, service, id, family, params) => {
            if let Err(error) = result {
                tracing::debug!(kind = ?error.kind(), "feed transport closed");
            }
        }
    }
}

async fn upgrade(
    stream: BufReader<UnixStream>,
    service: &DaemonService,
    request_id: Value,
    family: Family,
    params: Value,
) -> std::io::Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let attempt = async {
        let (scope, version_number, position) = match family {
            Family::Event => {
                let params: Subscribe<EventScope> = decode(params)?;
                (
                    Scope::Event(params.scope),
                    params.stream_version,
                    params.position,
                )
            }
            Family::Metric => {
                let params: Subscribe<MetricScope> = decode(params)?;
                (
                    Scope::Metric(params.scope),
                    params.stream_version,
                    params.position,
                )
            }
        };
        version(version_number)?;
        scope.validate()?;
        let admission = service
            .feeds
            .sessions
            .clone()
            .try_acquire_owned()
            .map_err(|_| feed_error("subscription_limit"))?;
        // Register before reading the committed high-water mark.
        let wake = service.feeds.wake_for(&scope);
        let start = service
            .feeds
            .query(service, {
                let scope = scope.clone();
                move |store| scope.prepare(store, position)
            })
            .await?;
        let id = Uuid::new_v4();
        let acknowledgement = Acknowledgement {
            stream_version: wire::STREAM_VERSION,
            subscription_id: id,
            lineage: start.checkpoint.lineage.clone(),
            replay_through: start.high.to_string(),
            pruned_through: start.pruned.to_string(),
            checkpoint_through: start.checkpoint.after.to_string(),
            next_cursor: scope.cursor(&start.checkpoint.lineage, start.checkpoint.after)?,
        };
        Ok((admission, scope, wake, start, acknowledgement))
    }
    .await;
    let (_admission, scope, wake, start, acknowledgement) = match attempt {
        Ok(session) => session,
        Err(error) => return send(&mut writer, error_response(request_id, error)).await,
    };
    send(
        &mut writer,
        json!({"jsonrpc":"2.0","id":request_id,"result":acknowledgement}),
    )
    .await?;

    let mut reader = BufReader::new(reader);
    Session {
        service,
        family,
        id: acknowledgement.subscription_id,
        scope,
        wake,
        checkpoint: start.checkpoint,
        replay_high: Some(start.high),
        burst: 0,
        frames: 0,
        queries: 0,
        scanned: 0,
    }
    .run(&mut reader, &mut writer)
    .await
}

struct Session<'a> {
    service: &'a DaemonService,
    family: Family,
    id: Uuid,
    scope: Scope,
    wake: watch::Receiver<()>,
    checkpoint: Checkpoint,
    replay_high: Option<u64>,
    burst: u8,
    frames: u64,
    queries: u64,
    scanned: u64,
}

impl Session<'_> {
    async fn run(
        mut self,
        reader: &mut (impl AsyncBufRead + Unpin),
        writer: &mut (impl AsyncWrite + Unpin),
    ) -> std::io::Result<()> {
        // Keep the same read future through wakeups so partial controls cannot
        // lose bytes. Only one complete control is accepted before closure.
        let mut control = std::pin::pin!(rpc::read_frame(reader, rpc::MAX_REQUEST));
        let mut heartbeat = Instant::now() + wire::HEARTBEAT;
        let mut pending = true;
        loop {
            if pending {
                let next = tokio::select! {
                    biased;
                    request = &mut control => return self.ack_control(writer, request).await,
                    result = self.prepare_frame() => result,
                };
                // Finish a frame before accepting a control. Cancelling a
                // partial write and then writing an ACK would corrupt framing.
                // A blocked write closes the socket at its deadline instead.
                let Some(more) = self.publish(writer, next).await? else {
                    return Ok(());
                };
                pending = more;
                // Limit the work per turn even if SQLite and socket writes
                // finish immediately and the peer supplies no controls.
                tokio::task::yield_now().await;
            } else {
                tokio::select! {
                    biased;
                    request = &mut control => return self.ack_control(writer, request).await,
                    _ = sleep_until(heartbeat) => {
                        self.send(writer, FeedMessage::Heartbeat).await?;
                        heartbeat = Instant::now() + wire::HEARTBEAT;
                    }
                    _ = self.wake.changed() => pending = true,
                    _ = tokio::time::sleep(RECONCILE) => pending = true,
                }
            }
        }
    }

    async fn prepare_frame(&self) -> Result<Option<(Phase, replay::Batch)>, RpcError> {
        if self.replay_high == Some(self.checkpoint.after) {
            return Ok(None);
        }
        let phase = if self.replay_high.is_some() {
            Phase::Replay
        } else {
            Phase::Live
        };
        let frame = Frame::Push {
            id: self.id,
            phase,
            method: self.family.update(),
        };
        let scope = self.scope.clone();
        let checkpoint = self.checkpoint.clone();
        let high = self.replay_high;
        let batch = self
            .service
            .feeds
            .query(self.service, move |store| {
                scope.batch(store, &checkpoint, high, frame)
            })
            .await?;
        Ok(Some((phase, batch)))
    }

    async fn publish(
        &mut self,
        writer: &mut (impl AsyncWrite + Unpin),
        next: Result<Option<(Phase, replay::Batch)>, RpcError>,
    ) -> std::io::Result<Option<bool>> {
        match next {
            Ok(None) => {
                let cursor = self
                    .scope
                    .cursor(&self.checkpoint.lineage, self.checkpoint.after)
                    .map_err(std::io::Error::other)?;
                self.send(
                    writer,
                    FeedMessage::Data {
                        phase: Phase::Live,
                        items: Vec::new(),
                        next_cursor: cursor,
                        checkpoint_through: self.checkpoint.after.to_string(),
                    },
                )
                .await?;
                self.replay_high = None;
                self.burst = 0;
                Ok(Some(true)) // immediately check for commits during replay
            }
            Ok(Some((phase, batch))) => {
                self.queries += 1;
                self.scanned += batch.scanned;
                let more = batch.page.has_more;
                if batch.after > self.checkpoint.after {
                    self.send(
                        writer,
                        FeedMessage::Data {
                            phase,
                            items: batch.page.items,
                            next_cursor: batch.page.next_cursor,
                            checkpoint_through: batch.page.checkpoint_through,
                        },
                    )
                    .await?;
                    self.checkpoint.after = batch.after;
                    self.burst += 1;
                }
                if more && self.burst >= BURST_FRAMES {
                    self.send(
                        writer,
                        FeedMessage::Terminal {
                            error: feed_error("catch_up_required"),
                        },
                    )
                    .await?;
                    return Ok(None);
                }
                if !more && self.replay_high.is_none() {
                    self.burst = 0;
                }
                Ok(Some(more || self.replay_high.is_some()))
            }
            Err(error) => {
                self.send(writer, FeedMessage::Terminal { error }).await?;
                Ok(None)
            }
        }
    }

    async fn ack_control(
        &self,
        writer: &mut (impl AsyncWrite + Unpin),
        request: Result<Option<Vec<u8>>, rpc::FrameError>,
    ) -> std::io::Result<()> {
        let Ok(Some(bytes)) = request else {
            return Ok(());
        };
        let value: Value = serde_json::from_slice(&bytes)?;
        let id = &value["id"];
        let result = value["jsonrpc"] == "2.0"
            && valid_id(id)
            && value["method"] == self.family.unsubscribe()
            && serde_json::from_value::<Unsubscribe>(value["params"].clone())
                .is_ok_and(|params| params.subscription_id == self.id);
        let response = if result {
            json!({"jsonrpc":"2.0","id":id,"result":{"subscription_id":self.id}})
        } else {
            error_response(
                Value::Null,
                RpcError::new(rpc::INVALID_REQUEST, "expected matching unsubscribe"),
            )
        };
        send(writer, response).await
    }

    async fn send(
        &mut self,
        writer: &mut (impl AsyncWrite + Unpin),
        message: FeedMessage,
    ) -> std::io::Result<()> {
        let update = Update {
            subscription_id: self.id,
            message,
        };
        send(
            writer,
            json!({"jsonrpc":"2.0","method":self.family.update(),"params":update}),
        )
        .await?;
        self.frames += 1;
        Ok(())
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        tracing::debug!(
            frames = self.frames,
            queries = self.queries,
            sequence_positions_scanned = self.scanned,
            "feed session closed"
        );
    }
}

async fn send(writer: &mut (impl AsyncWrite + Unpin), value: Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&value)?;
    if bytes.len() > wire::MAX_FRAME {
        return Err(std::io::Error::other("feed frame exceeds its byte limit"));
    }
    timeout(rpc::IO_TIMEOUT, rpc::write_frame(writer, &bytes)).await?
}
