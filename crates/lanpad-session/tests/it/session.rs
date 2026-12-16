use std::sync::atomic::Ordering;
use std::time::Duration;

use lanpad_protocol::focus::ReceiverState;
use lanpad_protocol::protocol::{
    Buttons, Contact, ContactFrame, Contacts, KeyEvent, KeySet, PROTOCOL_VERSION, PadSize,
    ReturnRequest, Screen, Setup, StreamMessage,
};
use lanpad_session::{
    Identity, IdentityError, Peer, Server, Session, SessionConfig, SessionError, accept, connect,
    connect_with_config,
};
use tokio::time::{sleep, timeout};

use crate::common::{LossyUdpProxy, localhost_any};

fn test_identities() -> Option<(Identity, Identity)> {
    let mac = Identity::ephemeral().ok()?;
    let win = Identity::ephemeral().ok()?;
    Some((mac, win))
}

fn sample_setup_and_input() -> (Setup, StreamMessage, ContactFrame) {
    let setup = Setup::Hello {
        version: PROTOCOL_VERSION,
        screen: Screen {
            width: 3456,
            height: 2234,
        },
        pad: PadSize {
            width: 1600,
            height: 1140,
        },
    };
    let key_msg = StreamMessage::Key(KeyEvent::Down {
        usage: 0x04,
        at_us: 1_000,
    });
    let frame = sample_contact_frame(
        1,
        1_100,
        1,
        Some(Contact {
            id: 1,
            x: 1_000,
            y: 2_000,
        }),
    );
    (setup, key_msg, frame)
}

fn sample_contact_frame(
    seq: u32,
    at_us: u64,
    sent_keys: u32,
    contact: Option<Contact>,
) -> ContactFrame {
    let mut contacts = Contacts::new();
    if let Some(contact) = contact {
        let _ = contacts.try_push(contact);
    }
    ContactFrame {
        epoch: 1,
        seq,
        at_us,
        sent_keys,
        contacts,
        buttons: Buttons::EMPTY,
        keys_held: KeySet::new(),
    }
}

#[tokio::test]
async fn paired_session_exchanges_setup_keys_return_and_contacts() {
    let Some((mac, win)) = test_identities() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let Ok(mut server) = Server::bind(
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

    let win_key = win.public_key();
    let mac_key = mac.public_key();
    let server_task = tokio::spawn(async move {
        let Ok(mut srv) = server.accept().await else {
            return Err("accept failed");
        };
        if srv.peer_key() != Some(mac_key) {
            return Err("unexpected server peer_key");
        }
        let Ok(setup) = srv.recv_setup().await else {
            return Err("recv_setup failed");
        };
        let Ok(msg) = srv.recv_stream().await else {
            return Err("recv_stream failed");
        };
        let Ok(frame) = srv.recv_contact_frame().await else {
            return Err("recv_contact_frame failed");
        };
        let ret = ReturnRequest {
            epoch: 1,
            edge_pos: 30_000,
        };
        if srv.send_return(&ret).await.is_err() {
            return Err("send_return failed");
        }
        Ok((server, srv, setup, msg, frame))
    });

    let peer = Peer { addr, key: win_key };
    let Ok(Ok(mut client)) = timeout(Duration::from_secs(5), connect(&mac, &peer)).await else {
        assert_eq!("client connect failed", "");
        return;
    };
    assert_eq!(client.peer_key(), Some(win_key));

    let (setup, key_msg, frame) = sample_setup_and_input();
    assert_eq!(
        client.send_setup(&setup).await.err().map(|e| e.to_string()),
        None
    );
    assert_eq!(
        client
            .send_stream(&key_msg)
            .await
            .err()
            .map(|e| e.to_string()),
        None
    );
    assert_eq!(
        client
            .send_contact_frame(&frame)
            .err()
            .map(|e| e.to_string()),
        None
    );
    assert_eq!(
        client.recv_return().await.ok(),
        Some(ReturnRequest {
            epoch: 1,
            edge_pos: 30_000,
        })
    );

    let Ok(Ok((server, srv, got_setup, got_msg, got_frame))) = server_task.await else {
        assert_eq!("server task failed", "");
        return;
    };
    assert_eq!(got_setup, setup);
    assert_eq!(got_msg, key_msg);
    assert_eq!(got_frame, frame);
    client.close();
    srv.close();
    server.close();
}

#[tokio::test]
async fn unknown_client_key_is_refused() {
    let Some((trusted_mac, win)) = test_identities() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let Ok(rogue) = Identity::ephemeral() else {
        assert_eq!("rogue identity failed", "");
        return;
    };
    let Ok(mut server) = Server::bind(
        localhost_any(),
        &win,
        &[trusted_mac.public_key()],
        SessionConfig::default(),
    ) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };

    let server_task = tokio::spawn(async move {
        let res = timeout(Duration::from_secs(3), server.accept()).await;
        (server, res)
    });
    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let client_res = timeout(Duration::from_secs(3), connect(&rogue, &peer)).await;
    assert!(matches!(
        client_res,
        Ok(Err(SessionError::Connection(_) | SessionError::Connect(_)))
    ));

    let trusted_res = timeout(Duration::from_secs(3), connect(&trusted_mac, &peer)).await;
    let Ok(Ok(trusted_client)) = trusted_res else {
        assert_eq!("trusted client failed after rogue attempt", "");
        return;
    };
    let Ok((server, Ok(Ok(accepted)))) = server_task.await else {
        assert_eq!("server accept failed after rogue attempt", "");
        return;
    };
    assert_eq!(accepted.peer_key(), Some(trusted_mac.public_key()));
    trusted_client.close();
    accepted.close();
    server.close();
}

#[tokio::test]
async fn unknown_server_key_is_refused() {
    let Some((mac, win)) = test_identities() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let Ok(other) = Identity::ephemeral() else {
        assert_eq!("other identity failed", "");
        return;
    };
    let Ok(mut server) = Server::bind(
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

    let server_task = tokio::spawn(async move {
        let res = timeout(Duration::from_secs(3), server.accept()).await;
        (server, res)
    });
    let peer = Peer {
        addr,
        key: other.public_key(),
    };
    let client_res = timeout(Duration::from_secs(3), connect(&mac, &peer)).await;
    assert!(matches!(
        client_res,
        Ok(Err(SessionError::Connection(_) | SessionError::Connect(_)))
    ));
    let real_peer = Peer {
        addr,
        key: win.public_key(),
    };
    let Ok(Ok(trusted_client)) = timeout(Duration::from_secs(3), connect(&mac, &real_peer)).await
    else {
        assert_eq!("valid peer failed after mismatch check", "");
        return;
    };
    let Ok((server, Ok(Ok(accepted)))) = server_task.await else {
        assert_eq!("server accept failed", "");
        return;
    };
    trusted_client.close();
    accepted.close();
    server.close();
}

#[tokio::test]
async fn empty_trusted_list_is_rejected() {
    let Some((_mac, win)) = test_identities() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let err = accept(localhost_any(), &win, &[]).await.err();
    assert!(matches!(
        err,
        Some(SessionError::Identity(IdentityError::NoTrustedPeers))
    ));
}

async fn send_contact_step(
    proxy: &LossyUdpProxy,
    client: &Session,
    drop_count: usize,
    frame: &ContactFrame,
) {
    proxy
        .drop_client_to_server
        .store(drop_count, Ordering::Relaxed);
    assert_eq!(
        client
            .send_contact_frame(frame)
            .err()
            .map(|e| e.to_string()),
        None,
        "send_contact_frame should enqueue datagram"
    );
    sleep(Duration::from_millis(20)).await;
}

#[tokio::test]
async fn dropped_datagrams_still_converge_contacts() {
    let Some((mac, win)) = test_identities() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let Ok(mut server) = Server::bind(
        localhost_any(),
        &win,
        &[mac.public_key()],
        SessionConfig::default(),
    ) else {
        assert_eq!("server bind failed", "");
        return;
    };
    let Ok(server_addr) = server.local_addr() else {
        assert_eq!("local_addr failed", "");
        return;
    };
    let Some(proxy) = LossyUdpProxy::spawn(server_addr).await else {
        assert_eq!("proxy spawn failed", "");
        return;
    };

    let server_task = tokio::spawn(async move {
        let Ok(mut srv) = server.accept().await else {
            return Err("accept failed");
        };
        let mut receiver = ReceiverState::new();
        let _ = receiver.on_connect(1);
        let Ok(enter_msg) = srv.recv_stream().await else {
            return Err("recv enter failed");
        };
        let _ = receiver.on_stream(1, enter_msg, 1_000);

        while receiver.last_seq() < 4 {
            let Ok(frame_res) = timeout(Duration::from_secs(3), srv.recv_contact_frame()).await
            else {
                return Err("timeout waiting for contact frame");
            };
            let Ok(frame) = frame_res else {
                return Err("contact frame decode failed");
            };
            let _ = receiver.on_datagram(1, frame);
        }

        Ok((
            server,
            srv,
            receiver.last_seq(),
            receiver.contacts().is_empty(),
        ))
    });

    let peer = Peer {
        addr: proxy.listen_addr,
        key: win.public_key(),
    };
    let Ok(Ok(mut client)) = timeout(Duration::from_secs(5), connect(&mac, &peer)).await else {
        assert_eq!("connect failed", "");
        return;
    };

    assert_eq!(
        client
            .send_stream(&StreamMessage::Enter {
                epoch: 1,
                edge_pos: 0,
            })
            .await
            .err()
            .map(|e| e.to_string()),
        None
    );

    let touched = Some(Contact {
        id: 1,
        x: 1_000,
        y: 2_000,
    });
    send_contact_step(
        &proxy,
        &client,
        1,
        &sample_contact_frame(1, 100, 0, touched),
    )
    .await;
    send_contact_step(
        &proxy,
        &client,
        0,
        &sample_contact_frame(2, 200, 0, touched),
    )
    .await;
    send_contact_step(&proxy, &client, 1, &sample_contact_frame(3, 300, 0, None)).await;
    send_contact_step(&proxy, &client, 0, &sample_contact_frame(4, 308, 0, None)).await;

    let Ok(Ok((server, srv, last_seq, empty_contacts))) = server_task.await else {
        assert_eq!("server task failed", "");
        return;
    };
    assert_eq!(last_seq, 4);
    assert!(empty_contacts);
    client.close();
    srv.close();
    server.close();
}

#[tokio::test]
async fn bulk_transfer_roundtrips_under_rate_cap_with_low_priority() {
    let Some((mac, win)) = test_identities() else {
        assert_eq!("ephemeral identity failed", "");
        return;
    };
    let cfg = SessionConfig {
        bulk_rate_bytes_per_sec: 1024 * 1024,
        bulk_chunk_bytes: 32 * 1024,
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

    let server_task = tokio::spawn(async move {
        let Ok(srv) = server.accept().await else {
            return Err("accept failed");
        };
        let parts = srv.split();
        let Ok(bulk_rx) = parts.contacts.accept_bulk().await else {
            return Err("accept_bulk failed");
        };
        let Ok(bytes) = bulk_rx.read_all().await else {
            return Err("read_all failed");
        };
        Ok(bytes)
    });

    let peer = Peer {
        addr,
        key: win.public_key(),
    };
    let Ok(Ok(client)) = timeout(
        Duration::from_secs(5),
        connect_with_config(&mac, &peer, cfg),
    )
    .await
    else {
        assert_eq!("connect failed", "");
        return;
    };
    let payload = vec![0x5a_u8; 64 * 1024];
    let parts = client.split();
    let Ok(bulk_tx) = parts.contacts.open_bulk_sender().await else {
        assert_eq!("open_bulk_sender failed", "");
        return;
    };
    assert_eq!(
        bulk_tx
            .send_all(&payload)
            .await
            .err()
            .map(|e| e.to_string()),
        None
    );

    let Ok(Ok(got)) = server_task.await else {
        assert_eq!("server task failed", "");
        return;
    };
    assert_eq!(got, payload);
}
