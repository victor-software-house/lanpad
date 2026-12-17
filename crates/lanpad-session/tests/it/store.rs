use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::str::FromStr as _;

use lanpad_protocol::topology::Edge;
use lanpad_session::{
    AllowedPeers, Identity, PeerEntry, PeerStore, PublicKey, StoreError, write_fingerprint,
};

use crate::common::ScratchDir;

#[test]
fn allowed_peers_loads_dedups_and_writes_fingerprint() {
    let Ok(id_a) = Identity::ephemeral() else {
        assert_eq!("ephemeral a", "");
        return;
    };
    let Ok(id_b) = Identity::ephemeral() else {
        assert_eq!("ephemeral b", "");
        return;
    };
    let scratch = ScratchDir::new("allowed-peers", &id_a);
    let allow_path = scratch.path().join("allowed-peers.txt");

    assert_eq!(AllowedPeers::load(&allow_path).ok(), Some(Vec::new()));

    let added_a = AllowedPeers::add(&allow_path, id_a.public_key());
    assert_eq!(added_a.ok(), Some(true));
    let added_dup = AllowedPeers::add(&allow_path, id_a.public_key());
    assert_eq!(added_dup.ok(), Some(false));
    let added_b = AllowedPeers::add(&allow_path, id_b.public_key());
    assert_eq!(added_b.ok(), Some(true));

    let mut loaded = AllowedPeers::load(&allow_path).unwrap_or_default();
    loaded.sort_by_key(ToString::to_string);
    let mut expected_keys = vec![id_a.public_key(), id_b.public_key()];
    expected_keys.sort_by_key(ToString::to_string);
    assert_eq!(loaded, expected_keys);

    let key_line = id_a.public_key().to_string();
    let lines = [
        String::from("# comment"),
        String::new(),
        key_line,
        String::new(),
    ];
    let comments = lines.join("\n");
    assert_eq!(
        scratch
            .write_text("with-comments.txt", &comments)
            .err()
            .map(|e| e.to_string()),
        None
    );
    let parsed = AllowedPeers::load(&scratch.path().join("with-comments.txt")).unwrap_or_default();
    assert_eq!(parsed, vec![id_a.public_key()]);

    let fp_path = scratch.path().join("nested/fingerprint.txt");
    assert_eq!(
        write_fingerprint(&fp_path, &id_a.public_key())
            .err()
            .map(|e| e.to_string()),
        None
    );
    let fp_text = scratch
        .read_text("nested/fingerprint.txt")
        .unwrap_or_default();
    assert_eq!(fp_text.trim(), id_a.public_key().to_string());
    assert_eq!(PublicKey::from_str(&fp_text).ok(), Some(id_a.public_key()));
}

#[test]
fn peer_store_upserts_finds_removes_and_rejects_malformed() {
    let Ok(id_a) = Identity::ephemeral() else {
        assert_eq!("ephemeral a", "");
        return;
    };
    let Ok(id_b) = Identity::ephemeral() else {
        assert_eq!("ephemeral b", "");
        return;
    };
    let scratch = ScratchDir::new("peer-store", &id_a);
    let peers_path = scratch.path().join("peers.txt");
    assert_eq!(PeerStore::load(&peers_path).ok(), Some(Vec::new()));

    let entry_a = PeerEntry {
        name: "vitim".to_owned(),
        addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 4), 24809)),
        key: id_a.public_key(),
        edge: Edge::Top,
    };
    let entry_b = PeerEntry {
        name: "vitim".to_owned(),
        addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 5), 24809)),
        key: id_b.public_key(),
        edge: Edge::Right,
    };

    assert_eq!(
        PeerStore::upsert(&peers_path, entry_a)
            .err()
            .map(|e| e.to_string()),
        None
    );
    assert_eq!(
        PeerStore::upsert(&peers_path, entry_b.clone())
            .err()
            .map(|e| e.to_string()),
        None
    );

    let by_name = PeerStore::find(&peers_path, "vitim").ok().flatten();
    assert_eq!(by_name, Some(entry_b.clone()));
    let by_addr = PeerStore::find(&peers_path, "198.51.100.5:24809")
        .ok()
        .flatten();
    assert_eq!(by_addr, Some(entry_b));

    assert_eq!(PeerStore::remove(&peers_path, "missing").ok(), Some(false));
    assert_eq!(PeerStore::remove(&peers_path, "vitim").ok(), Some(true));
    assert_eq!(PeerStore::load(&peers_path).ok(), Some(Vec::new()));

    assert_eq!(
        scratch
            .write_text("bad-addr.txt", "vitim\n")
            .err()
            .map(|e| e.to_string()),
        None
    );
    assert!(matches!(
        PeerStore::load(&scratch.path().join("bad-addr.txt")),
        Err(StoreError::MalformedLine { line: 1, reason: _ })
    ));

    assert_eq!(
        scratch
            .write_text("bad-key.txt", "vitim 127.0.0.1:24809\n")
            .err()
            .map(|e| e.to_string()),
        None
    );
    assert!(matches!(
        PeerStore::load(&scratch.path().join("bad-key.txt")),
        Err(StoreError::MalformedLine { line: 1, reason: _ })
    ));

    assert_eq!(
        scratch
            .write_text(
                "extra.txt",
                &format!("vitim 127.0.0.1:24809 {} top extra\n", id_a.public_key())
            )
            .err()
            .map(|e| e.to_string()),
        None
    );
    assert!(matches!(
        PeerStore::load(&scratch.path().join("extra.txt")),
        Err(StoreError::MalformedLine { line: 1, reason: _ })
    ));
}
