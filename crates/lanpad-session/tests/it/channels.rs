use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket as StdUdpSocket};
use std::time::Duration;

use lanpad_protocol::protocol::{
    Buttons, ContactFrame, Contacts, KeyEvent, KeySet, ReturnRequest, StreamMessage,
};
use lanpad_session::{
    BulkInbox, DEFAULT_BULK_RATE_BYTES_PER_SEC, Identity, Peer, Server, Session, SessionConfig,
    SessionError, accept, connect, connect_with_config, decode_bulk_frame, encode_bulk_frame,
};
use tokio::sync::oneshot;
use tokio::time::{interval, sleep, timeout};

use crate::common::localhost_any;

async fn connect_retry(mac: &Identity, peer: &Peer) -> Result<Session, SessionError> {
    let mut attempt = 0_u8;
    loop {
        match timeout(Duration::from_millis(120), connect(mac, peer)).await {
            Ok(Ok(session)) => return Ok(session),
            Ok(Err(_)) | Err(_) if attempt < 25 => {
                attempt = attempt.saturating_add(1);
                sleep(Duration::from_millis(15)).await;
            }
            Ok(Err(err)) => return Err(err),
            Err(_) => {
                return Err(SessionError::InvalidConfig("connect retry timed out"));
            }
        }
    }
}

async fn run_split_server(mut server: Server) -> Result<(), &'static str> {
    let Ok(srv) = server.accept().await else {
        return Err("accept failed");
    };
    if !format!("{srv:?}").contains("Session")
        || srv.remote_addr().ip() != IpAddr::V4(Ipv4Addr::LOCALHOST)
    {
        return Err("unexpected session metadata");
    }
    let parts = srv.split();
    if !format!("{parts:?}").contains("SessionParts")
        || !format!("{:?}", parts.contacts).contains("ContactChannel")
        || !format!("{:?}", parts.control_tx).contains("ControlSender")
        || !format!("{:?}", parts.control_rx).contains("ControlReceiver")
    {
        return Err("unexpected debug formatting");
    }
    let mut rx = parts.control_rx;
    let mut tx = parts.control_tx;
    let Ok(StreamMessage::Key(KeyEvent::Down {
        usage: 0x05,
        at_us: _,
    })) = rx.recv_stream().await
    else {
        return Err("unexpected stream message");
    };
    let ret = ReturnRequest {
        epoch: 7,
        edge_pos: 123,
    };
    if tx.send_return(&ret).await.is_err() {
        return Err("send_return failed");
    }
    let Ok(Ok(frame)) = timeout(Duration::from_secs(3), parts.contacts.recv_frame()).await else {
        return Err("recv_frame failed");
    };
    if frame.epoch != 7 || frame.seq != 1 {
        return Err("unexpected frame");
    }
    server.close();
    Ok(())
}

#[tokio::test]
async fn config_validates_idle_timeouts_and_allows_none() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let peer = Peer {
        addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9),
        key: win.public_key(),
    };

    let over_u64 = SessionConfig {
        max_idle_timeout: Some(Duration::MAX),
        ..SessionConfig::default()
    };
    assert!(matches!(
        connect_with_config(&mac, &peer, over_u64).await,
        Err(SessionError::InvalidConfig(_))
    ));

    let over_varint = SessionConfig {
        max_idle_timeout: Some(Duration::from_millis(1_u64 << 62)),
        ..SessionConfig::default()
    };
    assert!(matches!(
        connect_with_config(&mac, &peer, over_varint).await,
        Err(SessionError::InvalidConfig(_))
    ));

    let no_idle = SessionConfig {
        keep_alive_interval: None,
        max_idle_timeout: None,
        ..SessionConfig::default()
    };
    let bound = Server::bind(localhost_any(), &win, &[mac.public_key()], no_idle);
    assert_eq!(bound.as_ref().err().map(ToString::to_string), None);
    if let Ok(mut srv) = bound {
        assert!(format!("{srv:?}").contains("Server"));
        srv.close();
        assert!(matches!(srv.accept().await, Err(SessionError::Io(_))));
    }
}

#[tokio::test]
async fn split_channels_debug_and_oversized_bulk_behave() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let Ok(server) = Server::bind(
        localhost_any(),
        &win,
        &[mac.public_key()],
        SessionConfig::default(),
    ) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };
    let server_task = tokio::spawn(run_split_server(server));

    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let Ok(Ok(client)) = timeout(Duration::from_secs(5), connect(&mac, &peer)).await else {
        assert_eq!("connect failed", "");
        return;
    };
    let client_parts = client.split();
    let mut c_tx = client_parts.control_tx;
    let mut c_rx = client_parts.control_rx;
    let key_msg = StreamMessage::Key(KeyEvent::Down {
        usage: 0x05,
        at_us: 42,
    });
    assert_eq!(
        c_tx.send_stream(&key_msg)
            .await
            .err()
            .map(|e| e.to_string()),
        None
    );
    assert_eq!(
        c_rx.recv_return().await.ok(),
        Some(ReturnRequest {
            epoch: 7,
            edge_pos: 123,
        })
    );
    let frame = ContactFrame {
        epoch: 7,
        seq: 1,
        at_us: 99,
        sent_keys: 1,
        contacts: Contacts::new(),
        buttons: Buttons::EMPTY,
        keys_held: KeySet::new(),
    };
    assert_eq!(
        client_parts
            .contacts
            .send_frame(&frame)
            .err()
            .map(|e| e.to_string()),
        None
    );
    let Ok(bulk_tx) = client_parts.contacts.open_bulk_sender().await else {
        assert_eq!("open_bulk_sender failed", "");
        return;
    };
    assert!(format!("{bulk_tx:?}").contains("BulkSender"));
    let huge = vec![0_u8; 32 * 1024 * 1024 + 1];
    assert!(matches!(
        bulk_tx.send_all(&huge).await,
        Err(SessionError::FrameTooLarge { len: _, max: _ })
    ));
    assert_eq!(server_task.await.ok(), Some(Ok(())));
}

#[tokio::test]
async fn session_direct_bulk_and_single_accept_helper_work() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let Ok(probe) = StdUdpSocket::bind(localhost_any()) else {
        assert_eq!("probe bind failed", "");
        return;
    };
    let Ok(port) = probe.local_addr().map(|a| a.port()) else {
        assert_eq!("port failed", "");
        return;
    };
    drop(probe);

    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let win_accept = win.clone();
    let mac_key = mac.public_key();
    let (ready_tx, ready_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        let _ = ready_tx.send(());
        let Ok(srv) = accept(bind_addr, &win_accept, &[mac_key]).await else {
            return Err("accept helper failed");
        };
        let Ok(bulk_rx) = srv.accept_bulk().await else {
            return Err("accept_bulk failed");
        };
        if !format!("{bulk_rx:?}").contains("BulkReceiver") {
            return Err("unexpected BulkReceiver debug");
        }
        let Ok(bytes) = bulk_rx.read_all().await else {
            return Err("read_all failed");
        };
        Ok((srv, bytes))
    });

    let _ = ready_rx.await;
    sleep(Duration::from_millis(20)).await;
    let peer = Peer {
        addr: bind_addr,
        key: win.public_key(),
    };
    let Ok(client) = connect_retry(&mac, &peer).await else {
        assert_eq!("connect failed", "");
        return;
    };
    let Ok(bulk_tx) = client.open_bulk_sender().await else {
        assert_eq!("open_bulk_sender failed", "");
        return;
    };
    let payload = b"clipboard".to_vec();
    assert_eq!(
        bulk_tx
            .send_all(&payload)
            .await
            .err()
            .map(|e| e.to_string()),
        None
    );

    let Ok(Ok((srv, got))) = server_task.await else {
        assert_eq!("server task failed", "");
        return;
    };
    assert_eq!(got, payload);
    client.close();
    srv.close();
}

#[tokio::test]
async fn concurrent_trusted_peers_survive_across_accept_calls() {
    let Ok(mac1) = Identity::ephemeral() else {
        assert_eq!("mac1 identity failed", "");
        return;
    };
    let Ok(mac2) = Identity::ephemeral() else {
        assert_eq!("mac2 identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let Ok(mut server) = Server::bind(
        localhost_any(),
        &win,
        &[mac1.public_key(), mac2.public_key()],
        SessionConfig::default(),
    ) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };
    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let (res1, res2) = tokio::join!(
        timeout(Duration::from_secs(5), connect(&mac1, &peer)),
        timeout(Duration::from_secs(5), connect(&mac2, &peer)),
    );
    let (Ok(Ok(c1)), Ok(Ok(c2))) = (res1, res2) else {
        assert_eq!("both trusted peers should connect concurrently", "");
        return;
    };
    let Ok(Ok(s1)) = timeout(Duration::from_secs(5), server.accept()).await else {
        assert_eq!("first accept failed", "");
        return;
    };
    let Ok(Ok(s2)) = timeout(Duration::from_secs(5), server.accept()).await else {
        assert_eq!("second accept failed", "");
        return;
    };
    assert_ne!(s1.peer_key(), s2.peer_key());
    c1.close();
    c2.close();
    s1.close();
    s2.close();
    server.close();
}

#[tokio::test]
async fn ipv6_peer_unreachable_returns_connect_or_io_error() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let peer = Peer {
        addr: SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 1, 0, 0)),
        key: mac.public_key(),
    };
    let res = timeout(Duration::from_millis(250), connect(&mac, &peer)).await;
    assert!(!matches!(res, Ok(Ok(_))));
}

#[tokio::test]
async fn bulk_inbox_delivers_large_payload_across_concurrent_select_traffic() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let cfg = SessionConfig {
        bulk_rate_bytes_per_sec: 4 * 1024 * 1024,
        ..SessionConfig::default()
    };
    let Ok(mut server) = Server::bind(localhost_any(), &win, &[mac.public_key()], cfg) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };
    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let (client_res, server_res) = tokio::join!(
        timeout(
            Duration::from_secs(5),
            connect_with_config(&mac, &peer, cfg)
        ),
        timeout(Duration::from_secs(5), server.accept()),
    );
    let (Ok(Ok(client)), Ok(Ok(srv))) = (client_res, server_res) else {
        assert_eq!("handshake failed", "");
        return;
    };

    let client_parts = client.split();
    let srv_parts = srv.split();
    let mut inbox = client_parts.contacts.spawn_bulk_inbox(4);
    assert!(format!("{inbox:?}").contains("BulkInbox"));

    let expected: Vec<u8> = (0..512 * 1024_usize)
        .map(|i| u8::try_from(i % 251).unwrap_or(0))
        .collect();
    let payload_to_send = expected.clone();
    let srv_contacts = srv_parts.contacts;
    let bulk_task = tokio::spawn(async move {
        let Ok(sender) = srv_contacts.open_bulk_sender().await else {
            return false;
        };
        sender.send_all(&payload_to_send).await.is_ok()
    });

    let c_contacts = client_parts.contacts;
    let dgram_task = tokio::spawn(async move {
        for seq in 1..=60_u32 {
            let frame = ContactFrame {
                epoch: 1,
                seq,
                at_us: u64::from(seq),
                sent_keys: 0,
                contacts: Contacts::new(),
                buttons: Buttons::EMPTY,
                keys_held: KeySet::new(),
            };
            let _ = c_contacts.send_frame(&frame);
            sleep(Duration::from_millis(2)).await;
        }
    });

    let mut received: Option<Vec<u8>> = None;
    let mut ticks = interval(Duration::from_millis(1));
    let deadline = timeout(Duration::from_secs(10), async {
        loop {
            tokio::select! {
                _ = ticks.tick() => {}
                item = inbox.recv() => {
                    received = item;
                    break;
                }
            }
        }
    })
    .await;

    assert_eq!(
        deadline.err().map(|e| e.to_string()),
        None,
        "bulk payload timed out under select load"
    );
    assert_eq!(received.as_deref(), Some(expected.as_slice()));
    assert_eq!(inbox.dropped_count(), 0);
    assert!(bulk_task.await.is_ok_and(|ok| ok));
    let _ = dgram_task.await;

    inbox.close();
    assert_eq!(inbox.recv().await, None);
    server.close();
}

#[tokio::test]
async fn bulk_inbox_idle_timeout_counts_stalled_stream_and_recovers() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let cfg = SessionConfig::default();
    let Ok(mut server) = Server::bind(localhost_any(), &win, &[mac.public_key()], cfg) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };
    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let (client_res, server_res) = tokio::join!(
        timeout(
            Duration::from_secs(5),
            connect_with_config(&mac, &peer, cfg)
        ),
        timeout(Duration::from_secs(5), server.accept()),
    );
    let (Ok(Ok(client)), Ok(Ok(srv))) = (client_res, server_res) else {
        assert_eq!("handshake failed", "");
        return;
    };

    let client_parts = client.split();
    let srv_parts = srv.split();
    let mut inbox =
        BulkInbox::spawn_with_idle_timeout(client_parts.contacts, 4, Duration::from_millis(80));

    let Ok(stalled_sender) = srv_parts.contacts.open_bulk_sender().await else {
        assert_eq!("open stalled bulk sender failed", "");
        return;
    };
    let stall_task = tokio::spawn(async move {
        let _keep_open = stalled_sender;
        sleep(Duration::from_millis(300)).await;
    });

    let Ok(healthy_sender) = srv_parts.contacts.open_bulk_sender().await else {
        assert_eq!("open healthy bulk sender failed", "");
        return;
    };
    assert_eq!(
        healthy_sender
            .send_all(b"after-stall")
            .await
            .err()
            .map(|e| e.to_string()),
        None
    );

    let got = timeout(Duration::from_secs(3), inbox.recv()).await;
    assert_eq!(
        got.ok().flatten().as_deref(),
        Some(b"after-stall".as_slice())
    );

    let _ = stall_task.await;
    let deadline = timeout(Duration::from_secs(2), async {
        while inbox.dropped_count() == 0 {
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await;
    assert_eq!(deadline.err().map(|e| e.to_string()), None);

    inbox.close();
    server.close();
}

#[tokio::test]
async fn aborted_bulk_sender_resets_stream_instead_of_delivering_partial_bytes() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let cfg = SessionConfig {
        bulk_rate_bytes_per_sec: 4 * 1024,
        bulk_chunk_bytes: 256,
        ..SessionConfig::default()
    };
    let Ok(mut server) = Server::bind(localhost_any(), &win, &[mac.public_key()], cfg) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };
    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let (client_res, server_res) = tokio::join!(
        timeout(
            Duration::from_secs(5),
            connect_with_config(&mac, &peer, cfg)
        ),
        timeout(Duration::from_secs(5), server.accept()),
    );
    let (Ok(Ok(client)), Ok(Ok(srv))) = (client_res, server_res) else {
        assert_eq!("handshake failed", "");
        return;
    };

    let client_parts = client.split();
    let srv_parts = srv.split();
    let mut inbox = client_parts.contacts.spawn_bulk_inbox(4);

    let Ok(aborted_sender) = srv_parts.contacts.open_bulk_sender().await else {
        assert_eq!("open aborted bulk sender failed", "");
        return;
    };
    let partial = deterministic_incompressible(8 * 1024);
    let abort_task = tokio::spawn(async move {
        let _ = aborted_sender.send_all(&partial).await;
    });
    sleep(Duration::from_millis(60)).await;
    abort_task.abort();
    let _ = abort_task.await;

    let Ok(healthy_sender) = srv_parts.contacts.open_bulk_sender().await else {
        assert_eq!("open healthy bulk sender failed", "");
        return;
    };
    assert_eq!(
        healthy_sender
            .send_all(b"complete-payload")
            .await
            .err()
            .map(|e| e.to_string()),
        None
    );

    let got = timeout(Duration::from_secs(3), inbox.recv()).await;
    assert_eq!(
        got.ok().flatten().as_deref(),
        Some(b"complete-payload".as_slice())
    );

    let deadline = timeout(Duration::from_secs(2), async {
        while inbox.dropped_count() == 0 {
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await;
    assert_eq!(deadline.err().map(|e| e.to_string()), None);

    inbox.close();
    server.close();
}

fn deterministic_incompressible(len: usize) -> Vec<u8> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        out.push(u8::try_from((state >> 56) & 0xff).unwrap_or(0));
    }
    out
}

#[test]
fn bulk_frame_compresses_patterned_data_and_skips_incompressible() {
    assert_eq!(DEFAULT_BULK_RATE_BYTES_PER_SEC, 0);

    // Repeating data like a bitmap or text shrinks fast.
    let mut patterned = Vec::with_capacity(256 * 1024);
    for i in 0..(64 * 1024_u32) {
        patterned.extend_from_slice(&[0x20, 0x24, 0x28, u8::try_from(i & 0x03).unwrap_or(0)]);
    }
    let Ok(packed) = encode_bulk_frame(&patterned) else {
        assert_eq!("encode patterned failed", "");
        return;
    };
    assert!(
        packed.len() < patterned.len() / 10,
        "patterned data should shrink more than 10x"
    );
    assert_eq!(decode_bulk_frame(&packed).ok(), Some(patterned));

    // Random bytes take the raw path with only an 8-byte header.
    let random = deterministic_incompressible(32 * 1024);
    let Ok(raw_frame) = encode_bulk_frame(&random) else {
        assert_eq!("encode raw failed", "");
        return;
    };
    assert_eq!(raw_frame.len(), random.len() + 8);
    assert_eq!(decode_bulk_frame(&raw_frame).ok(), Some(random));

    // Short data stays raw and decodes back cleanly.
    let tiny = b"hello";
    let Ok(tiny_frame) = encode_bulk_frame(tiny) else {
        assert_eq!("encode tiny failed", "");
        return;
    };
    assert_eq!(tiny_frame.len(), tiny.len() + 8);
    assert_eq!(decode_bulk_frame(&tiny_frame).ok(), Some(tiny.to_vec()));

    // Oversized length in header fails before allocating.
    let mut bad_size = [b'L', b'B', 1, 0, 0, 0, 0, 0];
    let over = u32::try_from(32 * 1024 * 1024 + 1).unwrap_or(u32::MAX);
    bad_size[4..8].copy_from_slice(&over.to_be_bytes());
    assert!(matches!(
        decode_bulk_frame(&bad_size),
        Err(SessionError::FrameTooLarge { len: _, max: _ })
    ));

    // Bad magic bytes fail as invalid data.
    assert!(matches!(
        decode_bulk_frame(b"BADHDR00"),
        Err(SessionError::Io(_))
    ));

    // Medium compressible data skips the probe and still packs.
    let medium = vec![b'a'; 1_024];
    let Ok(medium_frame) = encode_bulk_frame(&medium) else {
        assert_eq!("encode medium failed", "");
        return;
    };
    assert!(medium_frame.len() < medium.len() / 2);
    assert_eq!(decode_bulk_frame(&medium_frame).ok(), Some(medium));

    // Raw length mismatch, bad codec, and bad LZ4 data fail cleanly.
    let raw_mismatch = [b'L', b'B', 0, 0, 0, 0, 0, 10, 1, 2];
    assert!(matches!(
        decode_bulk_frame(&raw_mismatch),
        Err(SessionError::Io(_))
    ));
    let bad_codec = [b'L', b'B', 9, 0, 0, 0, 0, 2, 1, 2];
    assert!(matches!(
        decode_bulk_frame(&bad_codec),
        Err(SessionError::Io(_))
    ));
    let bad_lz4 = [b'L', b'B', 1, 0, 0, 0, 0, 16, 0xff, 0xff];
    assert!(matches!(
        decode_bulk_frame(&bad_lz4),
        Err(SessionError::Io(_))
    ));
}

#[tokio::test]
async fn bulk_large_and_paced_payloads_round_trip() {
    let Ok(mac) = Identity::ephemeral() else {
        assert_eq!("mac identity failed", "");
        return;
    };
    let Ok(win) = Identity::ephemeral() else {
        assert_eq!("win identity failed", "");
        return;
    };
    let cfg = SessionConfig {
        bulk_rate_bytes_per_sec: 512 * 1024,
        bulk_chunk_bytes: 16 * 1024,
        ..SessionConfig::default()
    };
    let Ok(mut server) = Server::bind(localhost_any(), &win, &[mac.public_key()], cfg) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };
    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let (client_res, server_res) = tokio::join!(
        timeout(
            Duration::from_secs(5),
            connect_with_config(&mac, &peer, cfg)
        ),
        timeout(Duration::from_secs(5), server.accept()),
    );
    let (Ok(Ok(client)), Ok(Ok(srv))) = (client_res, server_res) else {
        assert_eq!("handshake failed", "");
        return;
    };

    let client_parts = client.split();
    let srv_parts = srv.split();
    let large_raw = deterministic_incompressible(96 * 1024);
    let expected = large_raw.clone();

    let rx_task = tokio::spawn(async move {
        let rx = srv_parts.contacts.accept_bulk().await?;
        rx.read_all().await
    });
    let Ok(tx) = client_parts.contacts.open_bulk_sender().await else {
        assert_eq!("open bulk sender failed", "");
        return;
    };
    assert_eq!(
        tx.send_all(&large_raw).await.err().map(|e| e.to_string()),
        None
    );
    let got = timeout(Duration::from_secs(5), rx_task).await;
    assert_eq!(
        got.ok().and_then(Result::ok).and_then(Result::ok),
        Some(expected)
    );
    server.close();
}
