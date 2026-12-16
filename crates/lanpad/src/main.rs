//! Entry point for the `lanpad` tool.

use std::env;
use std::error::Error;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs as _};
use std::path::PathBuf;
use std::process::ExitCode;

use lanpad::cli::{
    Command, IdentityArgs, LaunchdAction, LaunchdArgs, RecvArgs, SendArgs, ServiceArgs,
    default_bind_addr, default_data_dir, default_plist_path, help_text, parse_args,
};
use lanpad::keymap::KeymapMode;
use lanpad::launchd::{DEFAULT_LABEL, LaunchdConfig, remove_plist, render_plist, write_plist};
use lanpad::platform::{run_receiver, run_sender, run_service};
use lanpad::session::driver::shutdown_channel;
use lanpad::session::{AllowedPeers, DEFAULT_PORT, Identity, Peer, PeerStore, write_fingerprint};
use lanpad::topology::Edge;

fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    match run(&raw_args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("lanpad: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(raw_args: &[String]) -> Result<(), Box<dyn Error>> {
    match parse_args(raw_args)? {
        Command::Help => {
            println!("{}", help_text());
            Ok(())
        }
        Command::Version => {
            println!("lanpad {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Identity(args) => exec_identity(&args),
        Command::Send(args) => exec_send(&args),
        Command::Recv(args) => exec_recv(&args),
        Command::Service(args) => exec_service(&args, &raw_args[2..]),
        Command::Launchd(args) => exec_launchd(&args),
    }
}

fn exec_identity(args: &IdentityArgs) -> Result<(), Box<dyn Error>> {
    let dir = args.dir.clone().unwrap_or_else(default_data_dir);
    let identity = Identity::load_or_create(&dir)?;
    let key = identity.public_key();
    if let Some(out) = &args.out {
        write_fingerprint(out, &key)?;
    }
    println!("{key}");
    Ok(())
}

fn exec_send(args: &SendArgs) -> Result<(), Box<dyn Error>> {
    let data_dir = args.identity_dir.clone().unwrap_or_else(default_data_dir);
    let peers_path = args
        .peers_file
        .clone()
        .unwrap_or_else(|| data_dir.join("peers.txt"));
    let identity = Identity::load_or_create(&data_dir)?;

    let stored = PeerStore::find(&peers_path, &args.target)?;
    let (raw_addr, peer_key, stored_edge) = if let Some(entry) = stored {
        (
            entry.addr.to_string(),
            args.key.unwrap_or(entry.key),
            Some(entry.edge),
        )
    } else {
        let Some(key) = args.key else {
            return Err(format!(
                "peer '{}' not found in {}; pass --key or pair first",
                args.target,
                peers_path.display()
            )
            .into());
        };
        (args.target.clone(), key, None)
    };

    let addr = resolve_peer_addr(&raw_addr)?;
    let shared_edge = args.edge.or(stored_edge).unwrap_or(Edge::Top);
    let keymap = args.keymap.unwrap_or(KeymapMode::SmartMac);
    let (shut_tx, _shut_rx) = shutdown_channel();
    run_sender(
        identity,
        Peer {
            addr,
            key: peer_key,
        },
        shared_edge,
        keymap,
        shut_tx,
    )?;
    Ok(())
}

fn exec_recv(args: &RecvArgs) -> Result<(), Box<dyn Error>> {
    let data_dir = args.identity_dir.clone().unwrap_or_else(default_data_dir);
    let allow_file = args
        .allow_file
        .clone()
        .unwrap_or_else(|| data_dir.join("allowed-peers.txt"));
    let identity = Identity::load_or_create(&data_dir)?;
    let trusted = AllowedPeers::load(&allow_file)?;
    let bind_addr = args.bind.unwrap_or_else(default_bind_addr);
    let (shut_tx, _shut_rx) = shutdown_channel();
    run_receiver(identity, trusted, bind_addr, args.return_edge, shut_tx)?;
    Ok(())
}

fn exec_service(args: &ServiceArgs, forward_args: &[String]) -> Result<(), Box<dyn Error>> {
    run_service(args.action, forward_args)?;
    Ok(())
}

fn exec_launchd(args: &LaunchdArgs) -> Result<(), Box<dyn Error>> {
    let label = args
        .label
        .clone()
        .unwrap_or_else(|| DEFAULT_LABEL.to_owned());
    let plist_path = args
        .plist
        .clone()
        .unwrap_or_else(|| default_plist_path(&label));
    if args.action == LaunchdAction::Uninstall {
        let removed = remove_plist(&plist_path)?;
        if removed {
            println!("removed {}", plist_path.display());
        } else {
            println!("no plist at {}", plist_path.display());
        }
        return Ok(());
    }

    let binary = args.bin.as_ref().map_or_else(
        || env::current_exe().unwrap_or_else(|_| PathBuf::from("lanpad")),
        Clone::clone,
    );
    let config = LaunchdConfig {
        label,
        binary,
        target: args.target.clone().unwrap_or_default(),
        edge: args.edge,
        keymap: args.keymap,
        log_dir: default_data_dir(),
    };
    match args.action {
        LaunchdAction::Print => print!("{}", render_plist(&config)),
        LaunchdAction::Install => {
            write_plist(&plist_path, &config)?;
            println!("wrote {}", plist_path.display());
        }
        LaunchdAction::Uninstall => {}
    }
    Ok(())
}

fn resolve_peer_addr(raw: &str) -> Result<SocketAddr, Box<dyn Error>> {
    if let Ok(sock) = raw.parse::<SocketAddr>() {
        return Ok(sock);
    }
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PORT));
    }
    let candidate =
        if raw.contains(':') { raw.to_owned() } else { format!("{raw}:{DEFAULT_PORT}") };
    let resolved = candidate
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| format!("could not resolve host '{raw}'"))?;
    Ok(resolved)
}
