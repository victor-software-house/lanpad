mod sha256;

use std::fmt::{Debug, Display, Formatter, Result as FmtResult};
use std::path::Path;
use std::str::FromStr;
use std::{fs, io};

use rcgen::{CertificateParams, KeyPair, PKCS_ED25519};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use thiserror::Error;

const CERT_FILE_NAME: &str = "identity.crt.der";
const KEY_FILE_NAME: &str = "identity.key.der";
const KEY_PREFIX: &str = "sha256:";

/// Error returned while loading, creating, or parsing peer identities.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// Filesystem I/O failure.
    #[error("identity i/o error: {0}")]
    Io(#[from] io::Error),
    /// Ed25519 key or certificate generation failure.
    #[error("certificate generation error: {0}")]
    CertGen(#[from] rcgen::Error),
    /// Malformed peer key string (`sha256:<64 hex>` expected).
    #[error("invalid peer public key '{0}'")]
    InvalidPublicKey(String),
    /// Trusted peer set was empty.
    #[error("at least one trusted peer key is required")]
    NoTrustedPeers,
}

/// Pinned Ed25519 certificate digest (`sha256:<64 hex chars>`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublicKey([u8; 32]);

impl PublicKey {
    /// Computes the SHA-256 fingerprint of a Distinguished Encoding Rules (DER)
    /// X.509 certificate.
    #[must_use]
    pub fn from_cert_der(der: &[u8]) -> Self {
        Self(sha256::digest(der))
    }

    /// Returns the raw 32-byte SHA-256 digest.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Display for PublicKey {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.write_str(KEY_PREFIX)?;
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl Debug for PublicKey {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "PublicKey({self})")
    }
}

impl FromStr for PublicKey {
    type Err = IdentityError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        let hex = trimmed
            .strip_prefix(KEY_PREFIX)
            .ok_or_else(|| IdentityError::InvalidPublicKey(trimmed.to_owned()))?;
        if hex.len() != 64 {
            return Err(IdentityError::InvalidPublicKey(trimmed.to_owned()));
        }
        let mut out = [0_u8; 32];
        for (slot, &pair) in out.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
            let hi = decode_hex_nibble(pair[0])
                .ok_or_else(|| IdentityError::InvalidPublicKey(trimmed.to_owned()))?;
            let lo = decode_hex_nibble(pair[1])
                .ok_or_else(|| IdentityError::InvalidPublicKey(trimmed.to_owned()))?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(out))
    }
}

const fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Persistent Ed25519 certificate and private key for one host.
#[derive(Clone)]
pub struct Identity {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

impl Debug for Identity {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("Identity")
            .field("public_key", &self.public_key())
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// Generates an in-memory Ed25519 identity without writing to disk.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityError::CertGen`] if key or certificate creation fails.
    pub fn ephemeral() -> Result<Self, IdentityError> {
        let key_pair = KeyPair::generate_for(&PKCS_ED25519)?;
        let params = CertificateParams::new(vec!["lanpad.local".to_owned()])?;
        let cert = params.self_signed(&key_pair)?;
        Ok(Self {
            cert_der: cert.der().to_vec(),
            key_der: key_pair.serialize_der(),
        })
    }

    /// Loads an existing identity from `dir`, or generates and stores one if
    /// missing.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityError`] if reading, generating, or writing fails.
    pub fn load_or_create(dir: &Path) -> Result<Self, IdentityError> {
        let cert_exists = dir.join(CERT_FILE_NAME).try_exists()?;
        let key_exists = dir.join(KEY_FILE_NAME).try_exists()?;
        match (cert_exists, key_exists) {
            (true, true) => Self::load(dir),
            (false, false) => {
                let identity = Self::ephemeral()?;
                identity.save(dir)?;
                Ok(identity)
            }
            _ => Err(IdentityError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete identity files in directory",
            ))),
        }
    }

    /// Loads a stored certificate and private key from `dir`.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityError::Io`] if either identity file cannot be read.
    pub fn load(dir: &Path) -> Result<Self, IdentityError> {
        let cert_der = fs::read(dir.join(CERT_FILE_NAME))?;
        let key_der = fs::read(dir.join(KEY_FILE_NAME))?;
        Ok(Self { cert_der, key_der })
    }

    /// Writes the certificate and private key to `dir`.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityError::Io`] if writing or setting permissions fails.
    pub fn save(&self, dir: &Path) -> Result<(), IdentityError> {
        fs::create_dir_all(dir)?;
        let key_path = dir.join(KEY_FILE_NAME);
        write_private_key(&key_path, &self.key_der)?;
        let cert_tmp = dir.join("identity.crt.der.tmp");
        fs::write(&cert_tmp, &self.cert_der)?;
        fs::rename(&cert_tmp, dir.join(CERT_FILE_NAME))?;
        Ok(())
    }

    /// Returns the pinned [`PublicKey`] fingerprint of this identity's
    /// certificate.
    #[must_use]
    pub fn public_key(&self) -> PublicKey {
        PublicKey::from_cert_der(&self.cert_der)
    }

    pub(crate) fn cert_der(&self) -> CertificateDer<'static> {
        CertificateDer::from(self.cert_der.clone())
    }

    pub(crate) fn private_key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()))
    }
}

#[cfg(unix)]
fn write_private_key(path: &Path, key_der: &[u8]) -> Result<(), io::Error> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let tmp_path = path.with_extension("der.tmp");
    if let Err(err) = fs::remove_file(&tmp_path)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(err);
    }
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp_path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(key_der)?;
    drop(file);
    fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private_key(path: &Path, key_der: &[u8]) -> Result<(), io::Error> {
    let tmp_path = path.with_extension("der.tmp");
    fs::write(&tmp_path, key_der)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}
