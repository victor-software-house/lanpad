use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::process::Command as ProcessCommand;
use std::str::FromStr as _;

use lanpad::cli::{
    CliError, Command, IdentityArgs, LaunchdAction, RecvArgs, ServiceAction, default_bind_addr,
    default_data_dir, default_plist_path, help_text, parse_args,
};
use lanpad::keymap::KeymapMode;
use lanpad::platform::{
    ClickpadButtonTransition, ClickpadState, DEFAULT_TOUCHPAD_HEIGHT_HIMETRIC,
    DEFAULT_TOUCHPAD_WIDTH_HIMETRIC, TOUCHPAD_SCALE_ENV, parse_touchpad_scale, quote_windows_arg,
    scale_touchpad_himetric,
};
use lanpad::protocol::{Buttons, PadSize, Screen};
use lanpad::session::{PeerEntry, PeerStore, PublicKey};
use lanpad::topology::Edge;

use crate::common::TestDir;

#[test]
fn parses_help_version_and_identity() {
    assert_eq!(parse_args(Vec::<&str>::new()), Ok(Command::Help));
    assert_eq!(parse_args(["--help"]), Ok(Command::Help));
    assert_eq!(parse_args(["--version"]), Ok(Command::Version));

    assert_eq!(
        parse_args(["identity", "--dir", "/tmp/id", "--out", "/tmp/fp.txt"]),
        Ok(Command::Identity(IdentityArgs {
            dir: Some(PathBuf::from("/tmp/id")),
            out: Some(PathBuf::from("/tmp/fp.txt")),
        }))
    );

    let help = help_text();
    let lines: Vec<&str> = help.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some("lanpad - Use a Mac keyboard and trackpad on a Windows computer")
    );
    assert_eq!(lines.len(), 8);
    assert_eq!(
        default_bind_addr(),
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 24809))
    );
    assert!(default_data_dir().to_string_lossy().contains("lanpad"));
    assert!(
        default_plist_path("dev.vsh.lanpad.sender")
            .to_string_lossy()
            .ends_with("dev.vsh.lanpad.sender.plist")
    );
}

#[test]
fn parses_send_recv_service_and_launchd() {
    let key = PublicKey::from_str(
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    )
    .ok();
    let Some(expected_key) = key else {
        assert_eq!("valid key parse", "");
        return;
    };

    let send = parse_args([
        "send",
        "vitim",
        "--key",
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "--edge",
        "right",
        "--keymap",
        "raw",
        "--identity-dir",
        "/tmp/id",
        "--peers-file",
        "/tmp/peers.txt",
    ]);
    assert!(matches!(
        send,
        Ok(Command::Send(ref args))
            if args.target == "vitim"
                && args.key == Some(expected_key)
                && args.edge == Some(Edge::Right)
                && args.keymap == Some(KeymapMode::Raw)
    ));

    let recv = parse_args([
        "recv",
        "--bind",
        "127.0.0.1:24900",
        "--return-edge",
        "left",
        "--identity-dir",
        "/tmp/r-id",
        "--allow-file",
        "/tmp/allow.txt",
        "--log-file",
        "/tmp/recv.log",
    ]);
    assert_eq!(
        recv,
        Ok(Command::Recv(RecvArgs {
            bind: Some(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::LOCALHOST,
                24900
            ))),
            return_edge: Edge::Left,
            identity_dir: Some(PathBuf::from("/tmp/r-id")),
            allow_file: Some(PathBuf::from("/tmp/allow.txt")),
            log_file: Some(PathBuf::from("/tmp/recv.log")),
        }))
    );

    let svc = parse_args(["service", "install", "--return-edge", "bottom"]);
    assert!(matches!(
        svc,
        Ok(Command::Service(ref args))
            if args.action == ServiceAction::Install && args.recv.return_edge == Edge::Bottom
    ));
    assert!(matches!(
        parse_args(["service", "uninstall"]),
        Ok(Command::Service(ref args)) if args.action == ServiceAction::Uninstall
    ));
    assert!(matches!(
        parse_args(["service", "run"]),
        Ok(Command::Service(ref args)) if args.action == ServiceAction::Run
    ));

    let launchd_print = parse_args([
        "launchd",
        "print",
        "vitim",
        "--edge",
        "top",
        "--keymap",
        "smart",
        "--bin",
        "/usr/local/bin/lanpad",
        "--plist",
        "/tmp/p.plist",
        "--label",
        "custom.label",
    ]);
    assert!(matches!(
        launchd_print,
        Ok(Command::Launchd(ref args))
            if args.action == LaunchdAction::Print
                && args.target.as_deref() == Some("vitim")
                && args.label.as_deref() == Some("custom.label")
    ));
    assert!(matches!(
        parse_args(["launchd", "uninstall"]),
        Ok(Command::Launchd(ref args)) if args.action == LaunchdAction::Uninstall
    ));
}

#[test]
fn rejects_invalid_commands_flags_and_missing_values() {
    let unknown = parse_args(["bogus"]);
    assert!(matches!(unknown, Err(CliError::UnknownCommand(_))));
    if let Err(err) = unknown {
        assert!(err.to_string().contains("bogus"));
    }

    let bad_flag = parse_args(["identity", "--nope"]);
    assert!(matches!(bad_flag, Err(CliError::UnknownFlag(_))));
    if let Err(err) = bad_flag {
        assert!(err.to_string().contains("--nope"));
    }

    let missing_send = parse_args(["send"]);
    assert!(matches!(missing_send, Err(CliError::Missing(_))));
    if let Err(err) = missing_send {
        assert!(err.to_string().contains("send target"));
    }

    let bad_key = parse_args(["send", "vitim", "--key", "not-a-key"]);
    assert!(matches!(bad_key, Err(CliError::Key(_))));
    if let Err(err) = bad_key {
        assert!(err.to_string().contains("invalid key"));
    }

    let bad_addr = parse_args(["recv", "--bind", "not-an-addr"]);
    assert!(matches!(bad_addr, Err(CliError::Addr(_))));

    let missing_svc = parse_args(["service"]);
    assert!(matches!(missing_svc, Err(CliError::Missing(_))));

    let missing_launchd_target = parse_args(["launchd", "install"]);
    assert!(matches!(missing_launchd_target, Err(CliError::Missing(_))));

    let extra = parse_args(["identity", "extra"]);
    assert!(matches!(extra, Err(CliError::UnexpectedArg(_))));
}

#[test]
fn binary_handles_help_version_identity_launchd_and_errors() {
    let bin = env!("CARGO_BIN_EXE_lanpad");
    let help_out = ProcessCommand::new(bin).arg("--help").output().ok();
    let Some(help_out) = help_out else {
        assert_eq!("run --help", "");
        return;
    };
    assert!(help_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&help_out.stdout).trim(),
        help_text()
    );

    let ver_out = ProcessCommand::new(bin).arg("--version").output().ok();
    assert!(ver_out.is_some_and(|o| o.status.success()));

    let dir = TestDir::new("cli-bin");
    let id_dir = dir.path().join("id");
    let fp_out = dir.path().join("fp.txt");
    let id_out = ProcessCommand::new(bin)
        .args(["identity", "--dir"])
        .arg(&id_dir)
        .arg("--out")
        .arg(&fp_out)
        .output()
        .ok();
    assert!(id_out.is_some_and(|o| o.status.success()));
    let fp_disk = dir.read_string("fp.txt").unwrap_or_default();
    assert_eq!(
        PublicKey::from_str(&fp_disk).err().map(|e| e.to_string()),
        None
    );

    let plist_path = dir.path().join("sender.plist");
    let launchd_print = ProcessCommand::new(bin)
        .args(["launchd", "print", "vitim", "--bin", "/usr/bin/lanpad"])
        .output()
        .ok();
    assert!(launchd_print.is_some_and(|o| o.status.success()));

    let launchd_install = ProcessCommand::new(bin)
        .args(["launchd", "install", "vitim", "--plist"])
        .arg(&plist_path)
        .output()
        .ok();
    assert!(launchd_install.is_some_and(|o| o.status.success()));

    let launchd_rm = ProcessCommand::new(bin)
        .args(["launchd", "uninstall", "--plist"])
        .arg(&plist_path)
        .output()
        .ok();
    assert!(launchd_rm.is_some_and(|o| o.status.success()));

    let bad = ProcessCommand::new(bin).arg("bogus").output().ok();
    assert!(bad.is_some_and(|o| !o.status.success()));

    let missing_rm = ProcessCommand::new(bin)
        .args(["launchd", "uninstall", "--plist"])
        .arg(dir.path().join("absent.plist"))
        .output()
        .ok();
    assert!(missing_rm.is_some_and(|o| o.status.success()));

    let missing_send = ProcessCommand::new(bin)
        .args(["send", "missing-host", "--identity-dir"])
        .arg(&id_dir)
        .arg("--peers-file")
        .arg(dir.path().join("peers.txt"))
        .output()
        .ok();
    assert!(missing_send.is_some_and(|o| !o.status.success()));
}

#[test]
fn binary_exercises_send_recv_service_and_windows_quoting() {
    let bin = env!("CARGO_BIN_EXE_lanpad");
    let dir = TestDir::new("cli-extra");
    let id_dir = dir.path().join("id");
    let peers_file = dir.path().join("peers.txt");
    let allow_file = dir.path().join("allowed.txt");
    let key = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let Ok(parsed_key) = PublicKey::from_str(key) else {
        assert_eq!("valid key", "");
        return;
    };

    let entry = PeerEntry {
        name: "win-box".to_owned(),
        addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 24809)),
        key: parsed_key,
        edge: Edge::Top,
    };
    assert_eq!(
        PeerStore::upsert(&peers_file, entry)
            .err()
            .map(|e| e.to_string()),
        None
    );

    let send_stored = ProcessCommand::new(bin)
        .args(["send", "win-box", "--identity-dir"])
        .arg(&id_dir)
        .arg("--peers-file")
        .arg(&peers_file)
        .output()
        .ok();
    assert!(send_stored.is_some_and(|o| !o.status.success()));

    let send_ip = ProcessCommand::new(bin)
        .args(["send", "127.0.0.1", "--key", key, "--identity-dir"])
        .arg(&id_dir)
        .arg("--peers-file")
        .arg(&peers_file)
        .output()
        .ok();
    assert!(send_ip.is_some_and(|o| !o.status.success()));

    let send_host = ProcessCommand::new(bin)
        .args(["send", "localhost", "--key", key, "--identity-dir"])
        .arg(&id_dir)
        .arg("--peers-file")
        .arg(&peers_file)
        .output()
        .ok();
    assert!(send_host.is_some_and(|o| !o.status.success()));

    let recv_out = ProcessCommand::new(bin)
        .args(["recv", "--identity-dir"])
        .arg(&id_dir)
        .arg("--allow-file")
        .arg(&allow_file)
        .output()
        .ok();
    assert!(recv_out.is_some_and(|o| !o.status.success()));

    let svc_out = ProcessCommand::new(bin)
        .args(["service", "install"])
        .output()
        .ok();
    assert!(svc_out.is_some_and(|o| !o.status.success()));

    assert_eq!(quote_windows_arg("plain"), "plain");
    assert_eq!(quote_windows_arg(""), r#""""#);
    assert_eq!(quote_windows_arg(r"C:\My Dir\"), r#""C:\My Dir\\""#);
    assert_eq!(quote_windows_arg(r#"a\b"c"#), r#""a\b\"c""#);
    assert_eq!(quote_windows_arg(r#"a\\"b"#), r#""a\\\\\"b""#);

    if let Err(err) = Edge::from_str("x") {
        assert_ne!(CliError::from(err).to_string(), "");
    }
    if let Err(err) = KeymapMode::from_str("x") {
        assert_ne!(CliError::from(err).to_string(), "");
    }
    if let Err(err) = SocketAddr::from_str("bad") {
        assert_ne!(CliError::from(err).to_string(), "");
    }
}

#[test]
fn scales_touchpad_himetric_for_high_dpi_and_overrides() {
    assert_eq!(TOUCHPAD_SCALE_ENV, "LANPAD_TOUCHPAD_SCALE");
    assert_eq!(parse_touchpad_scale("1.5"), Some(1.5));
    assert_eq!(parse_touchpad_scale(" 1.0 "), Some(1.0));
    assert_eq!(parse_touchpad_scale("0.25"), Some(0.25));
    assert_eq!(parse_touchpad_scale("4.0"), Some(4.0));
    assert_eq!(parse_touchpad_scale("0.2"), None);
    assert_eq!(parse_touchpad_scale("4.5"), None);
    assert_eq!(parse_touchpad_scale("0"), None);
    assert_eq!(parse_touchpad_scale("-1.0"), None);
    assert_eq!(parse_touchpad_scale("NaN"), None);
    assert_eq!(parse_touchpad_scale("inf"), None);
    assert_eq!(parse_touchpad_scale("bad"), None);

    let mac_pad = PadSize {
        width: 1300,
        height: 820,
    };
    let mac_screen = Screen {
        width: 1728,
        height: 1117,
    };
    let win_4k = Screen {
        width: 3840,
        height: 2160,
    };
    let win_1080p = Screen {
        width: 1920,
        height: 1080,
    };
    let win_720p = Screen {
        width: 1280,
        height: 720,
    };

    let (w4k, h4k) = scale_touchpad_himetric(mac_pad, mac_screen, win_4k, None);
    assert_eq!((w4k, h4k), (27_836, 17_558));

    let (w1080, h1080) = scale_touchpad_himetric(mac_pad, mac_screen, win_1080p, None);
    assert_eq!((w1080, h1080), (13_918, 8_779));

    let (w720, h720) = scale_touchpad_himetric(mac_pad, mac_screen, win_720p, None);
    assert_eq!((w720, h720), (13_000, 8_200));

    assert_eq!(
        scale_touchpad_himetric(mac_pad, mac_screen, win_4k, Some(1.0)),
        (13_000, 8_200)
    );
    assert_eq!(
        scale_touchpad_himetric(mac_pad, mac_screen, win_4k, Some(f64::NAN)),
        (13_000, 8_200)
    );
    assert_eq!(
        scale_touchpad_himetric(mac_pad, mac_screen, win_4k, Some(10.0)),
        (52_000, 32_800)
    );
    assert_eq!(
        scale_touchpad_himetric(
            PadSize {
                width: 0,
                height: 0,
            },
            Screen {
                width: 0,
                height: 0,
            },
            win_4k,
            None,
        ),
        (
            DEFAULT_TOUCHPAD_WIDTH_HIMETRIC,
            DEFAULT_TOUCHPAD_HEIGHT_HIMETRIC,
        )
    );
    assert_eq!(
        scale_touchpad_himetric(
            PadSize {
                width: 30_000,
                height: 10,
            },
            mac_screen,
            win_4k,
            Some(4.0),
        ),
        (65_000, 1_000)
    );
}

#[test]
fn clickpad_state_tracks_button_transitions_and_primary_contact() {
    let mut state = ClickpadState::new();

    // One finger touches down without a click.
    assert_eq!(
        state.update(&[3], Buttons::EMPTY),
        (false, ClickpadButtonTransition::None, Some(3))
    );

    // Pressing down sends a down event.
    assert_eq!(
        state.update(&[3], Buttons::LEFT),
        (true, ClickpadButtonTransition::FirstButtonDown, Some(3))
    );

    // Dragging while held sends no new change.
    assert_eq!(
        state.update(&[3], Buttons::LEFT),
        (true, ClickpadButtonTransition::None, Some(3))
    );

    // A second finger keeps the first one active.
    assert_eq!(
        state.update(&[3, 7], Buttons::LEFT),
        (true, ClickpadButtonTransition::None, Some(3))
    );

    // Letting go sends an up event.
    assert_eq!(
        state.update(&[3, 7], Buttons::EMPTY),
        (false, ClickpadButtonTransition::FirstButtonUp, Some(3))
    );

    // Lifting the first finger moves focus to the next one.
    assert_eq!(
        state.update(&[7], Buttons::EMPTY),
        (false, ClickpadButtonTransition::None, Some(7))
    );

    // A two-finger click presses the same pad switch.
    assert_eq!(
        state.update(&[7, 9], Buttons::RIGHT),
        (true, ClickpadButtonTransition::FirstButtonDown, Some(7))
    );

    // Lifting all fingers while pressed ends the click.
    assert_eq!(
        state.update(&[], Buttons::RIGHT),
        (false, ClickpadButtonTransition::FirstButtonUp, Some(7))
    );
    assert_eq!(
        state.update(&[], Buttons::EMPTY),
        (false, ClickpadButtonTransition::None, None)
    );

    // Full reset clears any held click.
    assert_eq!(
        state.update(&[2], Buttons::LEFT),
        (true, ClickpadButtonTransition::FirstButtonDown, Some(2))
    );
    assert_eq!(
        state.release_all(),
        (ClickpadButtonTransition::FirstButtonUp, Some(2))
    );
    assert_eq!(state.release_all(), (ClickpadButtonTransition::None, None));
}
