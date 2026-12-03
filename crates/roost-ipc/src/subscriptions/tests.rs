use std::{
    future::{Future, poll_fn},
    task::Poll,
};

use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

use super::*;
use crate::{FrameError, VERSION};

const ID: &str = "ae5cb624-9d8d-4587-8f8b-60eb72266c0f";

async fn recv(peer: &mut BufReader<UnixStream>) -> Value {
    let bytes = read_frame(peer, MAX_FRAME).await.unwrap().unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn send(peer: &mut BufReader<UnixStream>, value: Value) {
    write_frame(peer.get_mut(), &serde_json::to_vec(&value).unwrap())
        .await
        .unwrap();
}

fn ack() -> Value {
    json!({"stream_version":STREAM_VERSION, "subscription_id":ID, "lineage":"store",
        "pruned_through":"2", "checkpoint_through":"2", "replay_through":"5",
        "next_cursor":"opaque initial cursor"})
}

async fn subscribe(
    position: Position,
    ack: Value,
) -> (
    Result<Subscription, ClientError>,
    BufReader<UnixStream>,
    Value,
) {
    let (client, peer) = UnixStream::pair().unwrap();
    let peer = async {
        let mut peer = BufReader::new(peer);
        let hello = recv(&mut peer).await;
        assert_eq!(hello["method"], "daemon.hello");
        send(&mut peer, json!({"jsonrpc":"2.0","id":hello["id"],
            "result":{"protocol_version":VERSION,"capabilities":["event.subscribe","event.unsubscribe"]}})).await;
        let request = recv(&mut peer).await;
        assert_eq!(request["method"], "event.subscribe");
        send(
            &mut peer,
            json!({"jsonrpc":"2.0","id":request["id"],"result":ack}),
        )
        .await;
        (peer, request["params"]["position"].clone())
    };
    let client = async {
        Subscription::subscribe(
            Client::negotiate(client).await.unwrap(),
            Family::Event,
            EventScope { project_id: None },
            position,
        )
        .await
    };
    let (client, (peer, position)) = tokio::join!(client, peer);
    (client, peer, position)
}

fn data(phase: &str, through: &str, sequences: &[&str], cursor: &str) -> Value {
    let items: Vec<_> = sequences
        .iter()
        .map(|sequence| json!({"sequence":sequence}))
        .collect();
    json!({"jsonrpc":"2.0","method":"event.update","params":{"subscription_id":ID,
        "message":{"kind":"data","phase":phase,"checkpoint_through":through,
            "next_cursor":cursor,"items":items}}})
}

async fn assert_closed(mut client: Subscription, peer: &mut BufReader<UnixStream>) {
    assert!(
        matches!(client.next().await, Err(ClientError::Io(error)) if error.kind() == io::ErrorKind::NotConnected)
    );
    assert!(
        matches!(client.unsubscribe().await, Err(ClientError::Io(error)) if error.kind() == io::ErrorKind::NotConnected)
    );
    assert!(read_frame(peer, MAX_FRAME).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn partial_frame_timeout_closes_the_socket_and_prevents_reuse() {
    let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
    let mut client = client.unwrap();
    partial_frame(&mut client, &mut peer).await;
    {
        let mut pending = std::pin::pin!(client.next());
        poll_fn(|cx| {
            assert!(pending.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        tokio::time::advance(SILENCE).await;
        assert!(matches!(pending.await, Err(ClientError::Timeout(_))));
    }
    assert_closed(client, &mut peer).await;
}

async fn partial_frame(client: &mut Subscription, peer: &mut BufReader<UnixStream>) {
    let partial = b"{\"jsonrpc\":\"2.0\",";
    peer.get_mut().write_all(partial).await.unwrap();
    // Preload the partial bytes so polling next must consume them before it waits.
    let buffered = client
        .client
        .as_mut()
        .unwrap()
        .stream
        .fill_buf()
        .await
        .unwrap();
    assert!(!buffered.is_empty());
    assert!(partial.starts_with(buffered));
}

#[tokio::test]
async fn cancelled_partial_frame_closes_transport_and_reconnect_uses_applied_cursor() {
    let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
    let mut client = client.unwrap();
    send(&mut peer, data("replay", "3", &["3"], "applied cursor")).await;
    let FeedMessage::Data {
        next_cursor: applied,
        ..
    } = client.next().await.unwrap()
    else {
        panic!("expected first replay page");
    };
    send(&mut peer, data("replay", "4", &["4"], "received only")).await;
    assert!(matches!(client.next().await, Ok(FeedMessage::Data { .. })));
    partial_frame(&mut client, &mut peer).await;
    {
        let mut read = std::pin::pin!(client.next());
        poll_fn(|cx| {
            assert!(read.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
    }
    assert_closed(client, &mut peer).await;

    let mut resumed = ack();
    resumed["checkpoint_through"] = json!("3");
    resumed["next_cursor"] = json!(applied);
    let (client, mut peer, position) =
        subscribe(Position::Resume { cursor: applied }, resumed).await;
    assert_eq!(position, json!({"kind":"resume","cursor":"applied cursor"}));
    let mut client = client.unwrap();
    send(
        &mut peer,
        data("replay", "4", &["4"], "same redelivered record"),
    )
    .await;
    let FeedMessage::Data { items, .. } = client.next().await.unwrap() else {
        panic!("expected duplicate across sockets");
    };
    assert_eq!(items[0].sequence, "4");
}

#[tokio::test]
async fn truncated_frame_closes_transport() {
    let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
    let mut client = client.unwrap();
    partial_frame(&mut client, &mut peer).await;
    peer.get_mut().shutdown().await.unwrap();
    assert!(matches!(
        client.next().await,
        Err(ClientError::Frame(FrameError::Truncated))
    ));
    assert_closed(client, &mut peer).await;
}

#[tokio::test]
async fn invalid_acknowledgements_close_the_socket() {
    for (field, value) in [
        ("stream_version", json!(2)),
        ("lineage", json!("")),
        ("next_cursor", json!("")),
        ("replay_through", json!("+5")),
        ("replay_through", json!("9223372036854775808")),
        ("checkpoint_through", json!("")),
        ("checkpoint_through", json!("6")),
        ("checkpoint_through", json!("3")),
        ("pruned_through", json!("-1")),
        ("pruned_through", json!("3")),
    ] {
        let mut response = ack();
        response[field] = value;
        let (client, mut peer, _) = subscribe(Position::Retained, response).await;
        assert!(matches!(client, Err(ClientError::Response)), "{field}");
        assert!(read_frame(&mut peer, MAX_FRAME).await.unwrap().is_none());
    }
    let (client, mut peer, _) = subscribe(Position::Latest, ack()).await;
    assert!(matches!(client, Err(ClientError::Response)));
    assert!(read_frame(&mut peer, MAX_FRAME).await.unwrap().is_none());
}

#[tokio::test]
async fn rejects_invalid_replay_and_live_updates() {
    for invalid in [
        data("live", "2", &[], "early handoff"),
        data("replay", "6", &[], "past replay watermark"),
        data("replay", "2", &[], "repeated checkpoint"),
        data("replay", "1", &[], "backwards checkpoint"),
        data("replay", "4", &["2"], "already delivered"),
        data("replay", "4", &["5"], "past delivered checkpoint"),
        data("replay", "4", &["4", "3"], "out of order"),
        data("replay", "4", &["3", "3"], "duplicate within frame"),
        data("replay", "4", &["3.0"], "nondecimal sequence"),
        data("replay", "4", &["0"], "invalid sequence"),
        data("replay", " 4", &[], "nondecimal checkpoint"),
        data("replay", "4", &[], ""),
    ] {
        let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
        let mut client = client.unwrap();
        send(&mut peer, invalid).await;
        assert!(matches!(client.next().await, Err(ClientError::Response)));
        assert_closed(client, &mut peer).await;
    }
    for invalid in [
        data("live", "6", &["6"], "missing handoff marker"),
        data("live", "5", &["5"], "handoff with records"),
    ] {
        let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
        let mut client = client.unwrap();
        send(&mut peer, data("replay", "5", &[], "end of replay")).await;
        assert!(client.next().await.is_ok());
        send(&mut peer, invalid).await;
        assert!(matches!(client.next().await, Err(ClientError::Response)));
        assert_closed(client, &mut peer).await;
    }
    let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
    let mut client = client.unwrap();
    send(&mut peer, data("replay", "5", &[], "end of replay")).await;
    assert!(client.next().await.is_ok());
    send(&mut peer, data("live", "5", &[], "handoff")).await;
    assert!(client.next().await.is_ok());
    send(&mut peer, data("replay", "5", &[], "return to replay")).await;
    assert!(matches!(client.next().await, Err(ClientError::Response)));
    assert_closed(client, &mut peer).await;
}

#[tokio::test]
async fn accepts_filtered_checkpoints_handoff_and_ordered_live_records() {
    let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
    let mut client = client.unwrap();
    for message in [
        data("replay", "4", &["3"], "first page"),
        data("replay", "5", &[], "empty replay page"),
        data("live", "5", &[], "handoff"),
        data("live", "8", &[], "empty live page"),
        data("live", "14", &["9", "12"], "live sparse records"),
    ] {
        send(&mut peer, message).await;
        assert!(matches!(client.next().await, Ok(FeedMessage::Data { .. })));
    }
    let control = async {
        let request = recv(&mut peer).await;
        assert_eq!(request["method"], "event.unsubscribe");
        send(&mut peer, data("live", "15", &["15"], "in flight")).await;
        send(
            &mut peer,
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"subscription_id":ID}}),
        )
        .await;
    };
    let (result, ()) = tokio::join!(client.unsubscribe(), control);
    result.unwrap();
    assert!(read_frame(&mut peer, MAX_FRAME).await.unwrap().is_none());
}

#[tokio::test]
async fn terminal_update_and_invalid_json_close_transport() {
    let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
    let mut client = client.unwrap();
    send(
        &mut peer,
        json!({"jsonrpc":"2.0","method":"event.update","params":{
        "subscription_id":ID,"message":{"kind":"heartbeat"}}}),
    )
    .await;
    assert!(matches!(client.next().await, Ok(FeedMessage::Heartbeat)));
    send(&mut peer, json!({"jsonrpc":"2.0","method":"event.update","params":{
        "subscription_id":ID,"message":{"kind":"terminal","error":{"code":FEED_ERROR,"message":"catch up"}}}})).await;
    assert!(
        matches!(client.next().await, Ok(FeedMessage::Terminal { error }) if error.code == FEED_ERROR)
    );
    assert_closed(client, &mut peer).await;

    let (client, mut peer, _) = subscribe(Position::Retained, ack()).await;
    let mut client = client.unwrap();
    write_frame(peer.get_mut(), b"{").await.unwrap();
    assert!(matches!(client.next().await, Err(ClientError::Json(_))));
    assert_closed(client, &mut peer).await;
}
