use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, io};

use lanpad_session::Identity;
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

#[derive(Debug)]
pub(crate) struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    pub(crate) fn new(label: &str, id: &Identity) -> Self {
        let hex: String = id.public_key().to_string();
        let suffix = hex.split(':').nth(1).unwrap_or("tmp");
        let path = env::temp_dir().join(format!("lanpad-test-{label}-{suffix}"));
        let _ = fs::remove_dir_all(&path);
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn write_text(&self, name: &str, text: &str) -> Result<(), io::Error> {
        fs::create_dir_all(&self.path)?;
        fs::write(self.path.join(name), text)
    }

    pub(crate) fn read_text(&self, name: &str) -> Result<String, io::Error> {
        fs::read_to_string(self.path.join(name))
    }

    pub(crate) fn remove_private_key(&self) -> Result<(), io::Error> {
        fs::remove_file(self.path.join("identity.key.der"))
    }

    pub(crate) fn remove_cert(&self) -> Result<(), io::Error> {
        fs::remove_file(self.path.join("identity.crt.der"))
    }

    #[cfg(unix)]
    pub(crate) fn make_loose_private_key(&self) -> Result<(), io::Error> {
        use std::os::unix::fs::PermissionsExt as _;

        let key_path = self.path.join("identity.key.der");
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644))?;
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn private_key_mode(&self) -> Result<u32, io::Error> {
        use std::os::unix::fs::PermissionsExt as _;

        let meta = fs::metadata(self.path.join("identity.key.der"))?;
        Ok(meta.permissions().mode() & 0o777)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub(crate) fn localhost_any() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
}

#[derive(Debug)]
pub(crate) struct LossyUdpProxy {
    pub(crate) listen_addr: SocketAddr,
    pub(crate) drop_client_to_server: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for LossyUdpProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LossyUdpProxy {
    pub(crate) async fn spawn(server_addr: SocketAddr) -> Option<Self> {
        let client_facing = UdpSocket::bind(localhost_any()).await.ok()?;
        let server_facing = UdpSocket::bind(localhost_any()).await.ok()?;
        let listen_addr = client_facing.local_addr().ok()?;
        server_facing.connect(server_addr).await.ok()?;

        let drop_client_to_server = Arc::new(AtomicUsize::new(0));
        let drop_counter = Arc::clone(&drop_client_to_server);
        let task = tokio::spawn(async move {
            let mut client_addr: Option<SocketAddr> = None;
            let mut c_buf = [0_u8; 4096];
            let mut s_buf = [0_u8; 4096];
            loop {
                tokio::select! {
                    Ok((len, src)) = client_facing.recv_from(&mut c_buf) => {
                        client_addr = Some(src);
                        let drop = drop_counter
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |rem| {
                                rem.checked_sub(1)
                            })
                            .is_ok();
                        if !drop {
                            let _ = server_facing.send(&c_buf[..len]).await;
                        }
                    }
                    Ok(len) = server_facing.recv(&mut s_buf) => {
                        if let Some(addr) = client_addr {
                            let _ = client_facing.send_to(&s_buf[..len], addr).await;
                        }
                    }
                    else => break,
                }
            }
        });

        Some(Self {
            listen_addr,
            drop_client_to_server,
            task,
        })
    }
}
