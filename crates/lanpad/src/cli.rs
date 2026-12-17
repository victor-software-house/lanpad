//! Command-line argument parsing and default paths for `lanpad`.

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::fmt::{self, Display, Formatter};
use std::net::{AddrParseError, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::str::FromStr as _;

use lanpad_protocol::keymap::{InvalidKeymapMode, KeymapMode};
use lanpad_protocol::topology::{Edge, InvalidEdge};
use lanpad_session::{DEFAULT_PORT, IdentityError, PublicKey};

/// Parsed top-level CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Print CLI usage text.
    Help,
    /// Print package version.
    Version,
    /// Print or export the local host's pinned certificate fingerprint.
    Identity(IdentityArgs),
    /// Run the Mac sender daemon targeting a paired Windows receiver.
    Send(SendArgs),
    /// Run the Windows receiver foreground listener.
    Recv(RecvArgs),
    /// Manage or run the Windows background service (`LanpadService`).
    Service(ServiceArgs),
    /// Print, install, or uninstall the macOS `LaunchAgent` plist.
    Launchd(LaunchdArgs),
}

/// Options for `lanpad identity`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IdentityArgs {
    /// Directory containing `identity.crt.der` and `identity.key.der`.
    pub dir: Option<PathBuf>,
    /// Optional output file where `sha256:...` is written.
    pub out: Option<PathBuf>,
}

/// Options for `lanpad send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendArgs {
    /// Target host name or `host:port` / `ip:port` socket address.
    pub target: String,
    /// Explicit receiver key overriding `peers.txt`.
    pub key: Option<PublicKey>,
    /// Shared display edge overriding `peers.txt` (`top` default).
    pub edge: Option<Edge>,
    /// Keyboard modifier translation mode (`smart` default).
    pub keymap: Option<KeymapMode>,
    /// Directory storing the Mac identity files.
    pub identity_dir: Option<PathBuf>,
    /// Paired hosts registry path (`peers.txt`).
    pub peers_file: Option<PathBuf>,
}

/// Options for `lanpad recv` and `lanpad service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecvArgs {
    /// Local UDP bind address (`0.0.0.0:24809` default).
    pub bind: Option<SocketAddr>,
    /// Windows screen edge that returns focus to the Mac (`bottom` default).
    pub return_edge: Edge,
    /// Directory storing the Windows identity files.
    pub identity_dir: Option<PathBuf>,
    /// Allowlist of trusted sender public keys (`allowed-peers.txt`).
    pub allow_file: Option<PathBuf>,
    /// Optional log file path for background service output.
    pub log_file: Option<PathBuf>,
}

impl Default for RecvArgs {
    fn default() -> Self {
        Self {
            bind: None,
            return_edge: Edge::Bottom,
            identity_dir: None,
            allow_file: None,
            log_file: None,
        }
    }
}

/// Action subcommands for `lanpad service`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    /// Register and start the Windows Service Control Manager (SCM) entry.
    Install,
    /// Stop and delete the Windows SCM service.
    Uninstall,
    /// Service entry point invoked by the Windows SCM.
    Run,
}

/// Options for `lanpad service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceArgs {
    /// Service lifecycle action to perform.
    pub action: ServiceAction,
    /// Receiver configuration used when installing or running.
    pub recv: RecvArgs,
}

/// Action subcommands for `lanpad launchd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchdAction {
    /// Print the rendered `LaunchAgent` property list to stdout.
    Print,
    /// Write the `LaunchAgent` property list to disk.
    Install,
    /// Remove the `LaunchAgent` property list from disk.
    Uninstall,
}

/// Options for `lanpad launchd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchdArgs {
    /// `LaunchAgent` action (`print`, `install`, or `uninstall`).
    pub action: LaunchdAction,
    /// Paired target name for `print` and `install`.
    pub target: Option<String>,
    /// Shared display edge (`top` default).
    pub edge: Edge,
    /// Modifier translation policy (`smart` default).
    pub keymap: KeymapMode,
    /// Override sender binary path inside `ProgramArguments`.
    pub bin: Option<PathBuf>,
    /// Override destination `.plist` path.
    pub plist: Option<PathBuf>,
    /// Override `LaunchAgent` job label.
    pub label: Option<String>,
}

/// Error returned when parsing CLI arguments fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    /// Missing required subcommand, argument, or flag value.
    Missing(&'static str),
    /// Unknown subcommand name.
    UnknownCommand(String),
    /// Unknown flag name.
    UnknownFlag(String),
    /// Unexpected extra positional argument.
    UnexpectedArg(String),
    /// Invalid public key value.
    Key(String),
    /// Invalid edge value.
    Edge(InvalidEdge),
    /// Invalid keymap mode value.
    Keymap(InvalidKeymapMode),
    /// Invalid socket address value.
    Addr(AddrParseError),
}

impl Display for CliError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(what) => write!(f, "missing {what}"),
            Self::UnknownCommand(cmd) => write!(f, "unknown command '{cmd}'"),
            Self::UnknownFlag(flag) => write!(f, "unknown flag '{flag}'"),
            Self::UnexpectedArg(arg) => write!(f, "unexpected argument '{arg}'"),
            Self::Key(msg) => write!(f, "invalid key: {msg}"),
            Self::Edge(err) => Display::fmt(err, f),
            Self::Keymap(err) => Display::fmt(err, f),
            Self::Addr(err) => write!(f, "invalid socket address: {err}"),
        }
    }
}

impl Error for CliError {}

impl From<IdentityError> for CliError {
    fn from(err: IdentityError) -> Self {
        Self::Key(err.to_string())
    }
}

impl From<InvalidEdge> for CliError {
    fn from(err: InvalidEdge) -> Self {
        Self::Edge(err)
    }
}

impl From<InvalidKeymapMode> for CliError {
    fn from(err: InvalidKeymapMode) -> Self {
        Self::Keymap(err)
    }
}

impl From<AddrParseError> for CliError {
    fn from(err: AddrParseError) -> Self {
        Self::Addr(err)
    }
}

const HELP_COMMANDS: &[(&str, &str)] = &[
    ("identity", "[--dir <path>] [--out <path>]"),
    (
        "send",
        "<target> [--key <sha256:...>] [--edge top|bottom|left|right] [--keymap smart|raw]",
    ),
    (
        "recv",
        "[--bind <ip:port>] [--return-edge <edge>] [--identity-dir <path>] [--allow-file <path>]",
    ),
    (
        "service",
        "<install|uninstall|run> [--bind <ip:port>] [--return-edge <edge>] [--identity-dir <path>] [--allow-file <path>] [--log-file <path>]",
    ),
    (
        "launchd",
        "<print|install|uninstall> [<target>] [--edge <edge>] [--keymap smart|raw] [--bin <path>] [--plist <path>] [--label <label>]",
    ),
];

/// Returns short usage text for `lanpad`.
#[must_use]
pub fn help_text() -> String {
    let mut lines = vec![
        String::from("lanpad - Use a Mac keyboard and trackpad on a Windows computer"),
        String::new(),
        String::from("USAGE:"),
    ];
    for (cmd, usage) in HELP_COMMANDS {
        lines.push(format!("  lanpad {cmd} {usage}"));
    }
    lines.join("\n")
}

/// Default UDP socket address bound by `recv` and `service`.
#[must_use]
pub const fn default_bind_addr() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, DEFAULT_PORT))
}

/// Returns the platform-appropriate state directory for keys and peer tables.
#[must_use]
pub fn default_data_dir() -> PathBuf {
    if cfg!(windows) {
        if let Some(base) = env::var_os("ProgramData") {
            return PathBuf::from(base).join("lanpad");
        }
        return PathBuf::from(r"C:\ProgramData\lanpad");
    }
    if cfg!(target_os = "macos")
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home).join("Library/Application Support/lanpad");
    }
    if let Some(state) = env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(state).join("lanpad");
    }
    if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home).join(".local/state/lanpad");
    }
    PathBuf::from(".lanpad")
}

/// Returns the default macOS `LaunchAgent` `.plist` destination path.
#[must_use]
pub fn default_plist_path(label: &str) -> PathBuf {
    let file_name = format!("{label}.plist");
    if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home)
            .join("Library/LaunchAgents")
            .join(file_name);
    }
    PathBuf::from(file_name)
}

/// Parses command-line arguments starting from argv\[1\].
///
/// # Errors
///
/// Returns [`CliError`] if the command is missing or any flag/value is invalid.
pub fn parse_args<I, S>(args: I) -> Result<Command, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let raw: Vec<String> = args
        .into_iter()
        .map(|s| s.into().to_string_lossy().into_owned())
        .collect();
    let Some(first) = raw.first() else {
        return Ok(Command::Help);
    };
    match first.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" => Ok(Command::Version),
        "identity" => parse_identity(&raw[1..]).map(Command::Identity),
        "send" => parse_send(&raw[1..]).map(Command::Send),
        "recv" => parse_recv(&raw[1..]).map(Command::Recv),
        "service" => parse_service(&raw[1..]).map(Command::Service),
        "launchd" => parse_launchd(&raw[1..]).map(Command::Launchd),
        other => Err(CliError::UnknownCommand(other.to_owned())),
    }
}

fn take_flag_arg<'a>(
    args: &'a [String],
    idx: &mut usize,
    flag: &'static str,
) -> Result<&'a str, CliError> {
    let next_idx = idx.saturating_add(1);
    let Some(val) = args.get(next_idx) else {
        return Err(CliError::Missing(flag));
    };
    *idx = next_idx;
    Ok(val.as_str())
}

fn parse_identity(args: &[String]) -> Result<IdentityArgs, CliError> {
    let mut out = IdentityArgs::default();
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--dir" => out.dir = Some(PathBuf::from(take_flag_arg(args, &mut idx, "--dir value")?)),
            "--out" => out.out = Some(PathBuf::from(take_flag_arg(args, &mut idx, "--out value")?)),
            flag if flag.starts_with('-') => return Err(CliError::UnknownFlag(flag.to_owned())),
            extra => return Err(CliError::UnexpectedArg(extra.to_owned())),
        }
        idx = idx.saturating_add(1);
    }
    Ok(out)
}

fn parse_send(args: &[String]) -> Result<SendArgs, CliError> {
    let mut target: Option<String> = None;
    let mut key: Option<PublicKey> = None;
    let mut edge: Option<Edge> = None;
    let mut keymap: Option<KeymapMode> = None;
    let mut identity_dir: Option<PathBuf> = None;
    let mut peers_file: Option<PathBuf> = None;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--key" => {
                key = Some(PublicKey::from_str(take_flag_arg(
                    args,
                    &mut idx,
                    "--key value",
                )?)?);
            }
            "--edge" => {
                edge = Some(Edge::from_str(take_flag_arg(
                    args,
                    &mut idx,
                    "--edge value",
                )?)?);
            }
            "--keymap" => {
                keymap = Some(KeymapMode::from_str(take_flag_arg(
                    args,
                    &mut idx,
                    "--keymap value",
                )?)?);
            }
            "--identity-dir" => {
                identity_dir = Some(PathBuf::from(take_flag_arg(
                    args,
                    &mut idx,
                    "--identity-dir value",
                )?));
            }
            "--peers-file" => {
                peers_file = Some(PathBuf::from(take_flag_arg(
                    args,
                    &mut idx,
                    "--peers-file value",
                )?));
            }
            flag if flag.starts_with('-') => return Err(CliError::UnknownFlag(flag.to_owned())),
            pos if target.is_none() => target = Some(pos.to_owned()),
            extra => return Err(CliError::UnexpectedArg(extra.to_owned())),
        }
        idx = idx.saturating_add(1);
    }

    let Some(target) = target else {
        return Err(CliError::Missing("send target"));
    };
    Ok(SendArgs {
        target,
        key,
        edge,
        keymap,
        identity_dir,
        peers_file,
    })
}

fn parse_recv(args: &[String]) -> Result<RecvArgs, CliError> {
    let mut out = RecvArgs::default();
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--bind" => {
                out.bind = Some(SocketAddr::from_str(take_flag_arg(
                    args,
                    &mut idx,
                    "--bind value",
                )?)?);
            }
            "--return-edge" => {
                out.return_edge =
                    Edge::from_str(take_flag_arg(args, &mut idx, "--return-edge value")?)?;
            }
            "--identity-dir" => {
                out.identity_dir = Some(PathBuf::from(take_flag_arg(
                    args,
                    &mut idx,
                    "--identity-dir value",
                )?));
            }
            "--allow-file" => {
                out.allow_file = Some(PathBuf::from(take_flag_arg(
                    args,
                    &mut idx,
                    "--allow-file value",
                )?));
            }
            "--log-file" => {
                out.log_file = Some(PathBuf::from(take_flag_arg(
                    args,
                    &mut idx,
                    "--log-file value",
                )?));
            }
            flag if flag.starts_with('-') => return Err(CliError::UnknownFlag(flag.to_owned())),
            extra => return Err(CliError::UnexpectedArg(extra.to_owned())),
        }
        idx = idx.saturating_add(1);
    }
    Ok(out)
}

fn parse_service(args: &[String]) -> Result<ServiceArgs, CliError> {
    let Some(sub) = args.first() else {
        return Err(CliError::Missing("service action (install|uninstall|run)"));
    };
    let action = match sub.as_str() {
        "install" => ServiceAction::Install,
        "uninstall" => ServiceAction::Uninstall,
        "run" => ServiceAction::Run,
        other => return Err(CliError::UnknownCommand(other.to_owned())),
    };
    let recv = parse_recv(&args[1..])?;
    Ok(ServiceArgs { action, recv })
}

fn parse_launchd(args: &[String]) -> Result<LaunchdArgs, CliError> {
    let Some(sub) = args.first() else {
        return Err(CliError::Missing(
            "launchd action (print|install|uninstall)",
        ));
    };
    let action = match sub.as_str() {
        "print" => LaunchdAction::Print,
        "install" => LaunchdAction::Install,
        "uninstall" => LaunchdAction::Uninstall,
        other => return Err(CliError::UnknownCommand(other.to_owned())),
    };

    let mut target: Option<String> = None;
    let mut edge = Edge::Top;
    let mut keymap = KeymapMode::SmartMac;
    let mut bin: Option<PathBuf> = None;
    let mut plist: Option<PathBuf> = None;
    let mut label: Option<String> = None;

    let mut idx = 1;
    while idx < args.len() {
        match args[idx].as_str() {
            "--edge" => edge = Edge::from_str(take_flag_arg(args, &mut idx, "--edge value")?)?,
            "--keymap" => {
                keymap = KeymapMode::from_str(take_flag_arg(args, &mut idx, "--keymap value")?)?;
            }
            "--bin" => bin = Some(PathBuf::from(take_flag_arg(args, &mut idx, "--bin value")?)),
            "--plist" => {
                plist = Some(PathBuf::from(take_flag_arg(
                    args,
                    &mut idx,
                    "--plist value",
                )?));
            }
            "--label" => label = Some(take_flag_arg(args, &mut idx, "--label value")?.to_owned()),
            flag if flag.starts_with('-') => return Err(CliError::UnknownFlag(flag.to_owned())),
            pos if target.is_none() => target = Some(pos.to_owned()),
            extra => return Err(CliError::UnexpectedArg(extra.to_owned())),
        }
        idx = idx.saturating_add(1);
    }

    if matches!(action, LaunchdAction::Print | LaunchdAction::Install) && target.is_none() {
        return Err(CliError::Missing("launchd target"));
    }

    Ok(LaunchdArgs {
        action,
        target,
        edge,
        keymap,
        bin,
        plist,
        label,
    })
}
