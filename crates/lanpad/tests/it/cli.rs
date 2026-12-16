use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::process::Command as ProcessCommand;
use std::str::FromStr as _;

use lanpad::cli::{
    CliError, Command, IdentityArgs, LaunchdAction, RecvArgs, ServiceAction, default_bind_addr,
    default_data_dir, default_plist_path, help_text, parse_args,
};
use lanpad::keymap::KeymapMode;
use lanpad::session::PublicKey;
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
}
