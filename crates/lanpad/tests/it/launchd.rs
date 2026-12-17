use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;

use lanpad::cli::ServiceAction;
use lanpad::keymap::KeymapMode;
use lanpad::launchd::{DEFAULT_LABEL, LaunchdConfig, remove_plist, render_plist, write_plist};
use lanpad::platform::{PlatformError, run_receiver, run_sender, run_service};
use lanpad::session::driver::shutdown_channel;
use lanpad::session::{Identity, Peer};
use lanpad::topology::Edge;

use crate::common::TestDir;

#[test]
fn renders_writes_escapes_and_removes_launchd_plist() {
    let cfg = LaunchdConfig {
        label: DEFAULT_LABEL.to_owned(),
        binary: PathBuf::from("/usr/local/bin/lanpad"),
        target: "vitim&friends<1>".to_owned(),
        edge: Edge::Top,
        keymap: KeymapMode::SmartMac,
        log_dir: PathBuf::from("/tmp/lanpad-logs"),
    };
    let xml = render_plist(&cfg);
    let expected = TestDir::read_fixture("sender.plist").unwrap_or_default();
    assert_eq!(xml, expected);

    let dir = TestDir::new("launchd");
    let plist_path = dir.path().join("agents/dev.vsh.lanpad.sender.plist");

    assert_eq!(
        write_plist(&plist_path, &cfg).err().map(|e| e.to_string()),
        None
    );
    let on_disk = dir
        .read_string("agents/dev.vsh.lanpad.sender.plist")
        .unwrap_or_default();
    assert_eq!(on_disk, xml);

    assert_eq!(remove_plist(&plist_path).ok(), Some(true));
    assert_eq!(remove_plist(&plist_path).ok(), Some(false));
}

#[cfg(target_os = "linux")]
#[test]
fn non_target_platform_runners_report_unsupported() {
    let Ok(id) = Identity::ephemeral() else {
        assert_eq!("ephemeral identity", "");
        return;
    };
    let (shut_tx, _shut_rx) = shutdown_channel();
    let peer = Peer {
        addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 24809)),
        key: id.public_key(),
    };

    let send_res = run_sender(
        id.clone(),
        peer,
        Edge::Top,
        KeymapMode::SmartMac,
        shut_tx.clone(),
    );
    assert!(matches!(
        send_res,
        Err(PlatformError::UnsupportedPlatform(_))
    ));
    if let Err(err) = send_res {
        assert!(err.to_string().contains("macOS"));
    }

    let recv_res = run_receiver(
        id,
        Vec::new(),
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 24809)),
        Edge::Bottom,
        shut_tx,
    );
    assert!(matches!(
        recv_res,
        Err(PlatformError::UnsupportedPlatform(_))
    ));

    let svc_res = run_service(ServiceAction::Install, &[]);
    assert!(matches!(
        svc_res,
        Err(PlatformError::UnsupportedPlatform(_))
    ));
}
