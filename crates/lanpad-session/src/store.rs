//! Persistent peer key allowlist, paired host registry, and fingerprint I/O.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::net::{AddrParseError, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use lanpad_protocol::topology::{Edge, InvalidEdge};
use thiserror::Error;

use crate::identity::{IdentityError, PublicKey};

/// Error returned when reading or writing `lanpad` peer stores fails.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Filesystem input/output failure.
    #[error("store i/o error: {0}")]
    Io(#[from] io::Error),
    /// Invalid peer public key entry.
    #[error("invalid public key: {0}")]
    Identity(#[from] IdentityError),
    /// Invalid socket address in peer table.
    #[error("invalid peer address: {0}")]
    Addr(#[from] AddrParseError),
    /// Invalid display edge in peer table.
    #[error("invalid edge: {0}")]
    Edge(#[from] InvalidEdge),
    /// Malformed line in a peer registry file.
    #[error("malformed peer entry on line {line}: {reason}")]
    MalformedLine {
        /// One-based line number in the file.
        line: usize,
        /// Explanation of the parse failure.
        reason: &'static str,
    },
}

/// Persistent allowlist of pinned peer public keys (`allowed-peers.txt`).
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowedPeers;

impl AllowedPeers {
    /// Reads all unique keys from `path`, returning an empty list if absent.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if reading or parsing any entry fails.
    pub fn load(path: &Path) -> Result<Vec<PublicKey>, StoreError> {
        let content = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(StoreError::Io(err)),
        };
        let mut keys = BTreeSet::new();
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            keys.insert(PublicKey::from_str(line)?);
        }
        Ok(keys.into_iter().collect())
    }

    /// Writes `keys` atomically to `path` after sorting and deduplicating.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Io`] if directory creation or writing fails.
    pub fn save(path: &Path, keys: &[PublicKey]) -> Result<(), StoreError> {
        let unique: BTreeSet<PublicKey> = keys.iter().copied().collect();
        let mut out = String::new();
        for key in unique {
            let _ = writeln!(out, "{key}");
        }
        write_atomic(path, out.as_bytes())
    }

    /// Inserts `key` into `path` if absent, returning `true` when added.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if loading or saving the allowlist fails.
    pub fn add(path: &Path, key: PublicKey) -> Result<bool, StoreError> {
        let mut keys = Self::load(path)?;
        if keys.contains(&key) {
            return Ok(false);
        }
        keys.push(key);
        Self::save(path, &keys)?;
        Ok(true)
    }
}

/// Paired peer metadata stored on the Mac sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerEntry {
    /// Short host name or alias passed to `lanpad send`.
    pub name: String,
    /// Socket address of the remote receiver.
    pub addr: SocketAddr,
    /// Pinned certificate fingerprint of the receiver.
    pub key: PublicKey,
    /// Mac display edge crossing to this peer.
    pub edge: Edge,
}

/// Persistent table of paired Windows receivers (`peers.txt`).
#[derive(Debug, Clone, Copy, Default)]
pub struct PeerStore;

impl PeerStore {
    /// Reads all paired peers from `path`, returning an empty list if absent.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if reading or parsing any entry fails.
    pub fn load(path: &Path) -> Result<Vec<PeerEntry>, StoreError> {
        let content = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(StoreError::Io(err)),
        };
        let mut entries = Vec::new();
        for (idx, raw_line) in content.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            entries.push(parse_peer_line(idx.saturating_add(1), line)?);
        }
        Ok(entries)
    }

    /// Writes `peers` atomically to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Io`] if creating parent directories or writing
    /// fails.
    pub fn save(path: &Path, peers: &[PeerEntry]) -> Result<(), StoreError> {
        let mut out = String::new();
        for peer in peers {
            let _ = writeln!(
                out,
                "{} {} {} {}",
                peer.name, peer.addr, peer.key, peer.edge
            );
        }
        write_atomic(path, out.as_bytes())
    }

    /// Inserts or replaces a peer matching `entry.name` in `path`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if loading or saving the peer table fails.
    pub fn upsert(path: &Path, entry: PeerEntry) -> Result<(), StoreError> {
        let mut peers = Self::load(path)?;
        if let Some(existing) = peers.iter_mut().find(|peer| peer.name == entry.name) {
            *existing = entry;
        } else {
            peers.push(entry);
        }
        Self::save(path, &peers)
    }

    /// Looks up a paired peer by `name` or socket address string in `path`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if reading or parsing `path` fails.
    pub fn find(path: &Path, target: &str) -> Result<Option<PeerEntry>, StoreError> {
        let peers = Self::load(path)?;
        Ok(peers
            .into_iter()
            .find(|peer| peer.name == target || peer.addr.to_string() == target))
    }

    /// Removes any peer matching `name` from `path`, returning `true` when
    /// removed.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if loading or saving the peer table fails.
    pub fn remove(path: &Path, name: &str) -> Result<bool, StoreError> {
        let mut peers = Self::load(path)?;
        let before = peers.len();
        peers.retain(|peer| peer.name != name);
        if peers.len() == before {
            return Ok(false);
        }
        Self::save(path, &peers)?;
        Ok(true)
    }
}

/// Writes `key` as a single fingerprint line (`sha256:...`) to `path`.
///
/// # Errors
///
/// Returns [`StoreError::Io`] if directory creation or atomic write fails.
pub fn write_fingerprint(path: &Path, key: &PublicKey) -> Result<(), StoreError> {
    let mut text = key.to_string();
    text.push('\n');
    write_atomic(path, text.as_bytes())
}

fn parse_peer_line(line_num: usize, line: &str) -> Result<PeerEntry, StoreError> {
    let mut parts = line.split_whitespace();
    let Some(name) = parts.next() else {
        return Err(StoreError::MalformedLine {
            line: line_num,
            reason: "missing host name",
        });
    };
    let Some(raw_addr) = parts.next() else {
        return Err(StoreError::MalformedLine {
            line: line_num,
            reason: "missing socket address",
        });
    };
    let Some(raw_key) = parts.next() else {
        return Err(StoreError::MalformedLine {
            line: line_num,
            reason: "missing public key",
        });
    };
    let raw_edge = parts.next().unwrap_or("top");
    if parts.next().is_some() {
        return Err(StoreError::MalformedLine {
            line: line_num,
            reason: "unexpected trailing tokens",
        });
    }
    Ok(PeerEntry {
        name: name.to_owned(),
        addr: SocketAddr::from_str(raw_addr)?,
        key: PublicKey::from_str(raw_key)?,
        edge: Edge::from_str(raw_edge)?,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path_for(path);
    if let Err(err) = fs::remove_file(&tmp)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(StoreError::Io(err));
    }
    let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
    file.write_all(bytes)?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let mut file_name = path
        .file_name()
        .map_or_else(|| "store".into(), ToOwned::to_owned);
    file_name.push(".tmp");
    path.with_file_name(file_name)
}
