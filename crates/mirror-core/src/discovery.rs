use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::os::fd::AsRawFd;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::watch;

pub const DISCOVERY_PORT: u16 = 41819;
const MAGIC_PREFIX: &[u8] = b"MM1-BEACON:";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanBeacon {
    pub host_id: String,
    pub hostname: String,
    pub coordinator_url: String,
    pub repos: Vec<String>,
    pub timestamp: i64,
}

pub fn local_hostname() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if rc == 0 {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..len]).trim().to_string();
        if !name.is_empty() {
            return name;
        }
    }
    "unknown-host".to_string()
}

pub fn encode_beacon(beacon: &LanBeacon) -> Result<Vec<u8>> {
    let mut out = Vec::from(MAGIC_PREFIX);
    out.extend_from_slice(&serde_json::to_vec(beacon)?);
    Ok(out)
}

pub fn decode_beacon(packet: &[u8]) -> Option<LanBeacon> {
    let payload = packet.strip_prefix(MAGIC_PREFIX)?;
    serde_json::from_slice(payload).ok()
}

pub async fn run_beacon<F>(
    host_id: String,
    coordinator_url: String,
    repos_fn: F,
    mut shutdown: watch::Receiver<bool>,
) where
    F: Fn() -> Vec<String> + Send + Sync + 'static,
{
    let Ok(socket) = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))).await else {
        return;
    };
    let _ = socket.set_broadcast(true);
    let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, DISCOVERY_PORT));
    let hostname = local_hostname();
    let mut ticker = tokio::time::interval(Duration::from_secs(3));
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    return;
                }
            }
            _ = ticker.tick() => {
                let beacon = LanBeacon {
                    host_id: host_id.clone(),
                    hostname: hostname.clone(),
                    coordinator_url: coordinator_url.clone(),
                    repos: repos_fn(),
                    timestamp: Utc::now().timestamp(),
                };
                if let Ok(bytes) = encode_beacon(&beacon) {
                    let _ = socket.send_to(&bytes, target).await;
                }
            }
        }
    }
}

pub async fn scan_lan(timeout: Duration) -> Result<Vec<LanBeacon>> {
    let std_sock = std::net::UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::UNSPECIFIED,
        DISCOVERY_PORT,
    )))?;
    #[cfg(unix)]
    unsafe {
        let opt: libc::c_int = 1;
        let _ = libc::setsockopt(
            std_sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            &opt as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        #[cfg(target_os = "macos")]
        let _ = libc::setsockopt(
            std_sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_REUSEPORT,
            &opt as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
    std_sock.set_nonblocking(true)?;
    let socket = UdpSocket::from_std(std_sock)?;
    let mut found: BTreeMap<String, LanBeacon> = BTreeMap::new();
    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, _addr))) => {
                if let Some(beacon) = decode_beacon(&buf[..len]) {
                    found.insert(beacon.coordinator_url.clone(), beacon);
                }
            }
            _ => break,
        }
    }
    Ok(found.into_values().collect())
}
