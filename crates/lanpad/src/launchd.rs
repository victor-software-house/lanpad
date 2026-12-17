//! Build and install macOS `LaunchAgent` property lists.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use lanpad_protocol::keymap::KeymapMode;
use lanpad_protocol::topology::Edge;

/// Default `LaunchAgent` label for the macOS `lanpad` sender agent.
pub const DEFAULT_LABEL: &str = "dev.vsh.lanpad.sender";

/// Settings written to a macOS `LaunchAgent` `.plist` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchdConfig {
    /// Job label stored under `Label`.
    pub label: String,
    /// Path to the `lanpad` executable.
    pub binary: PathBuf,
    /// Target Windows peer host name or socket address.
    pub target: String,
    /// Shared display edge crossing to Windows.
    pub edge: Edge,
    /// Keyboard modifier translation mode.
    pub keymap: KeymapMode,
    /// Directory that stores stdout and stderr logs.
    pub log_dir: PathBuf,
}

/// Builds an XML property list string from `config`.
#[must_use]
pub fn render_plist(config: &LaunchdConfig) -> String {
    let stdout_log = config.log_dir.join("lanpad-sender.out.log");
    let stderr_log = config.log_dir.join("lanpad-sender.err.log");
    let args = [
        config.binary.to_string_lossy().into_owned(),
        "send".to_owned(),
        config.target.clone(),
        "--edge".to_owned(),
        config.edge.as_str().to_owned(),
        "--keymap".to_owned(),
        config.keymap.as_str().to_owned(),
    ];

    let mut lines = vec![
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_owned(),
        r#"<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">"#.to_owned(),
        r#"<plist version="1.0">"#.to_owned(),
        "<dict>".to_owned(),
        "  <key>Label</key>".to_owned(),
        format!("  <string>{}</string>", xml_escape(&config.label)),
        "  <key>ProgramArguments</key>".to_owned(),
        "  <array>".to_owned(),
    ];
    for arg in &args {
        lines.push(format!("    <string>{}</string>", xml_escape(arg)));
    }
    lines.extend([
        "  </array>".to_owned(),
        "  <key>RunAtLoad</key>".to_owned(),
        "  <true/>".to_owned(),
        "  <key>KeepAlive</key>".to_owned(),
        "  <true/>".to_owned(),
        "  <key>ProcessType</key>".to_owned(),
        "  <string>Interactive</string>".to_owned(),
        "  <key>StandardOutPath</key>".to_owned(),
        format!(
            "  <string>{}</string>",
            xml_escape(&stdout_log.to_string_lossy())
        ),
        "  <key>StandardErrorPath</key>".to_owned(),
        format!(
            "  <string>{}</string>",
            xml_escape(&stderr_log.to_string_lossy())
        ),
        "</dict>".to_owned(),
        "</plist>".to_owned(),
    ]);
    let mut rendered = lines.join("\n");
    rendered.push('\n');
    rendered
}

/// Writes the `LaunchAgent` property list atomically to `path`.
///
/// # Errors
///
/// Returns [`io::Error`] if directory creation or file rename fails.
pub fn write_plist(path: &Path, config: &LaunchdConfig) -> Result<(), io::Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = path.file_name().map_or_else(
        || "launchd.plist.tmp".into(),
        |n| {
            let mut s = n.to_os_string();
            s.push(".tmp");
            s
        },
    );
    let tmp = path.with_file_name(tmp_name);
    if let Err(err) = fs::remove_file(&tmp)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(err);
    }
    let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
    file.write_all(render_plist(config).as_bytes())?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Removes the `LaunchAgent` property list at `path` if it exists.
///
/// # Errors
///
/// Returns [`io::Error`] if deleting an existing file fails.
pub fn remove_plist(path: &Path) -> Result<bool, io::Error> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}
