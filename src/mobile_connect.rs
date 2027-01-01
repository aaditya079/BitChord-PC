//! Native BitChord Mobile Connect (`_bitchord._tcp`, protocol v1).
//!
//! Discovers BitChord Mobile devices on the local LAN via mDNS, performs
//! P-256 ECDH + 6-digit code pairing (byte-compatible with `ConnectCrypto.kt`
//! and `TeamBitChord/BitChord-PC`), and exchanges AES-256-GCM sealed playback
//! state, queue, controls, and two-way Spotify-style handoffs (`Load` / `Release`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use crossbeam_channel::{Receiver, Sender};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;

pub const CONNECT_VERSION: u32 = 1;
pub const CONNECT_SERVICE: &str = "_bitchord._tcp.local.";
pub const CONNECT_DEFAULT_PORT: u16 = 47231;
pub const CONNECT_PATH: &str = "/connect";
pub const QUEUE_BEHIND: usize = 20;
pub const QUEUE_AHEAD: usize = 150;

// ---------------------------------------------------------------------------
// Wire Protocol (matches TeamBitChord/BitChord-PC/shared/src/connect/protocol.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    Off,
    All,
    One,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectTrack {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneState {
    pub active: bool,
    pub playing: bool,
    #[serde(default)]
    pub buffering: Option<bool>,
    #[serde(default)]
    pub ended: Option<bool>,
    #[serde(default)]
    pub track: Option<ConnectTrack>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: f32,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    #[serde(default)]
    pub rate: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneQueue {
    pub tracks: Vec<ConnectTrack>,
    pub index: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadPayload {
    pub tracks: Vec<ConnectTrack>,
    pub index: usize,
    pub position_ms: u64,
    pub playing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<RepeatMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shuffle: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlPayload {
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<RepeatMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shuffle: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autoplay: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Hello {
    t: String,
    v: u32,
    id: String,
    name: String,
    platform: String,
    form: String,
    app: String,
    nonce: String,
    #[serde(default)]
    known: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
struct WireHelloOrOffer {
    t: String,
    #[serde(default)]
    v: u32,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    nonce: String,
    #[serde(default)]
    known: Option<bool>,
    #[serde(default, rename = "pub")]
    pub_b64: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum SessionMsg {
    Ready {
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Error {
        code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    Ping {
        at: u64,
    },
    Pong {
        at: u64,
    },
    #[serde(rename_all = "camelCase")]
    State {
        active: bool,
        playing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buffering: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<ConnectTrack>,
        position_ms: u64,
        duration_ms: u64,
        volume: f32,
        repeat: RepeatMode,
        shuffle: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rate: Option<f32>,
    },
    Queue {
        tracks: Vec<ConnectTrack>,
        index: usize,
    },
    #[serde(rename_all = "camelCase")]
    Load {
        tracks: Vec<ConnectTrack>,
        index: usize,
        position_ms: u64,
        playing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<RepeatMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shuffle: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    Control {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volume: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<RepeatMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shuffle: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        autoplay: Option<bool>,
    },
    Release {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop: Option<bool>,
    },
    Device {
        name: String,
    },
    Favorite {
        id: String,
        liked: bool,
    },
}

// ---------------------------------------------------------------------------
// Cryptography (byte-identical to ConnectCrypto.kt & crypto.ts)
// ---------------------------------------------------------------------------

pub mod crypto {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    use hkdf::Hkdf;
    use hmac::{Hmac, Mac};
    use p256::ecdh::diffie_hellman;
    use p256::{PublicKey, SecretKey};
    use sha2::{Digest, Sha256};

    const PAIR_CONTEXT: &[u8] = b"bitchord-connect/v1 pair";
    const KEY_INFO: &[u8] = b"bitchord-connect/v1 key";
    const SESSION_INFO: &[u8] = b"bitchord-connect/v1 session";
    pub const NONCE_BYTES: usize = 16;
    const TAG_BYTES: usize = 16;

    pub fn random_bytes(buf: &mut [u8]) {
        #[cfg(windows)]
        {
            use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
            if unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok() {
                return;
            }
        }
        #[cfg(unix)]
        {
            use std::io::Read;
            if let Ok(mut f) = std::fs::File::open("/dev/urandom")
                && f.read_exact(buf).is_ok()
            {
                return;
            }
        }
        use std::hash::{BuildHasher, Hasher};
        for chunk in buf.chunks_mut(8) {
            let w = std::collections::hash_map::RandomState::new().build_hasher().finish().to_le_bytes();
            chunk.copy_from_slice(&w[..chunk.len()]);
        }
    }

    pub fn nonce() -> [u8; NONCE_BYTES] {
        let mut b = [0u8; NONCE_BYTES];
        random_bytes(&mut b);
        b
    }

    pub fn random_id() -> String {
        let mut b = [0u8; 12];
        random_bytes(&mut b);
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    pub fn generate_keypair() -> (SecretKey, [u8; 65]) {
        let mut raw = [0u8; 32];
        loop {
            random_bytes(&mut raw);
            if let Ok(sk) = SecretKey::from_slice(&raw) {
                let pt = sk.public_key().to_sec1_bytes();
                let mut out = [0u8; 65];
                out.copy_from_slice(&pt);
                return (sk, out);
            }
        }
    }

    pub fn keypair_from_bytes(priv_bytes: &[u8; 32]) -> Option<(SecretKey, [u8; 65])> {
        let sk = SecretKey::from_slice(priv_bytes).ok()?;
        let pt = sk.public_key().to_sec1_bytes();
        let mut out = [0u8; 65];
        out.copy_from_slice(&pt);
        Some((sk, out))
    }

    pub fn agree(sk: &SecretKey, peer_pub: &[u8]) -> Option<[u8; 32]> {
        if peer_pub.len() != 65 || peer_pub[0] != 0x04 {
            return None;
        }
        let pk = PublicKey::from_sec1_bytes(peer_pub).ok()?;
        let shared = diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine());
        let mut out = [0u8; 32];
        out.copy_from_slice(shared.raw_secret_bytes());
        Some(out)
    }

    pub fn transcript(
        client_id: &str,
        server_id: &str,
        client_nonce: &[u8],
        server_nonce: &[u8],
        client_pub: &[u8],
        server_pub: &[u8],
    ) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(PAIR_CONTEXT);
        h.update([0u8]);
        h.update(client_id.as_bytes());
        h.update([0u8]);
        h.update(server_id.as_bytes());
        h.update([0u8]);
        h.update(client_nonce);
        h.update(server_nonce);
        h.update(client_pub);
        h.update(server_pub);
        h.finalize().into()
    }

    pub fn pairing_code(shared: &[u8; 32], script: &[u8; 32]) -> String {
        let mut mac = <Hmac<Sha256> as hmac::Mac>::new_from_slice(shared).expect("HMAC takes any key length");
        mac.update(script);
        let digest = mac.finalize().into_bytes();
        let n = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) & 0x7fff_ffff;
        format!("{:06}", n % 1_000_000)
    }

    pub fn pairing_key(shared: &[u8; 32], script: &[u8; 32]) -> [u8; 32] {
        let hk = Hkdf::<Sha256>::new(Some(script), shared);
        let mut out = [0u8; 32];
        hk.expand(KEY_INFO, &mut out).expect("valid HKDF output len");
        out
    }

    pub fn session_keys(key: &[u8; 32], client_nonce: &[u8], server_nonce: &[u8]) -> ([u8; 32], [u8; 32]) {
        let mut salt = Vec::with_capacity(client_nonce.len() + server_nonce.len());
        salt.extend_from_slice(client_nonce);
        salt.extend_from_slice(server_nonce);
        let hk = Hkdf::<Sha256>::new(Some(&salt), key);
        let mut okm = [0u8; 64];
        hk.expand(SESSION_INFO, &mut okm).expect("valid HKDF output len");
        let mut c2s = [0u8; 32];
        let mut s2c = [0u8; 32];
        c2s.copy_from_slice(&okm[..32]);
        s2c.copy_from_slice(&okm[32..]);
        (c2s, s2c)
    }

    pub struct Channel {
        send_cipher: Aes256Gcm,
        recv_cipher: Aes256Gcm,
        sent: u64,
        received: u64,
    }

    impl Channel {
        pub fn new(send_key: &[u8; 32], recv_key: &[u8; 32]) -> Self {
            Self {
                send_cipher: Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(send_key)),
                recv_cipher: Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(recv_key)),
                sent: 0,
                received: 0,
            }
        }

        pub fn seal(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
            self.sent = self.sent.checked_add(1)?;
            let iv = counter_iv(self.sent);
            let body = self.send_cipher.encrypt(Nonce::from_slice(&iv), plain).ok()?;
            let mut out = Vec::with_capacity(8 + body.len());
            out.extend_from_slice(&self.sent.to_be_bytes());
            out.extend_from_slice(&body);
            Some(out)
        }

        pub fn open(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
            if frame.len() < 8 + TAG_BYTES {
                return None;
            }
            let counter = u64::from_be_bytes(frame[..8].try_into().ok()?);
            if counter <= self.received {
                return None;
            }
            let iv = counter_iv(counter);
            let plain = self.recv_cipher.decrypt(Nonce::from_slice(&iv), &frame[8..]).ok()?;
            self.received = counter;
            Some(plain)
        }
    }

    fn counter_iv(counter: u64) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[4..12].copy_from_slice(&counter.to_be_bytes());
        out
    }
}

// ---------------------------------------------------------------------------
// Public UI / App State & Events
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct DiscoveredPhone {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub paired: bool,
    pub connected: bool,
    pub state: Option<PhoneState>,
    pub queue: Option<PhoneQueue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingStatus {
    Connecting,
    WaitingCode(String),
    Paired,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct PairingView {
    pub device_name: String,
    pub status: PairingStatus,
}

#[derive(Clone, Default)]
pub struct MobileSnapshot {
    pub devices: Vec<DiscoveredPhone>,
    pub active_id: Option<String>,
    pub pairing: Option<PairingView>,
    /// When `true`, this PC has handed playback off to the active phone and acts as remote.
    pub remote_id: Option<String>,
}

pub enum MobileEvent {
    Connected(String),
    Load(LoadPayload),
    Control(ControlPayload),
    Release { stop: bool },
    Favorite { id: String, liked: bool },
    Toast(String),
}

/// Normalize wire control action aliases to their canonical name.
pub fn canonical_action(action: &str) -> &str {
    match action {
        "togglePlay" => "toggle",
        "previous" => "prev",
        "setVolume" => "volume",
        "cycleRepeat" => "repeat",
        "toggleShuffle" => "shuffle",
        "like" => "favorite",
        other => other,
    }
}

// ---------------------------------------------------------------------------
// NTP-style clock-offset estimator for multi-room PC <-> Phone playback
// ---------------------------------------------------------------------------

const DEFAULT_CLOCK_SAMPLES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClockSample {
    offset_ms: i64,
    rtt_ms: u64,
}

/// Pure NTP-style clock-offset estimator keeping the lowest-RTT samples.
///
/// Offset represents `remote_time_ms - local_time_ms`, so adding it to a local
/// timestamp estimates the peer's clock.
#[derive(Clone, Debug)]
pub struct ClockSync {
    max_samples: usize,
    samples: Vec<ClockSample>,
}

impl Default for ClockSync {
    fn default() -> Self {
        Self::new()
    }
}

impl ClockSync {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CLOCK_SAMPLES)
    }

    pub fn with_capacity(max_samples: usize) -> Self {
        Self {
            max_samples: max_samples.max(1),
            samples: Vec::new(),
        }
    }

    /// Record a ping/pong exchange:
    /// - `t0_ms`: local send timestamp
    /// - `t1_ms`: remote receive/reply timestamp
    /// - `t2_ms`: local receive timestamp
    pub fn record(&mut self, t0_ms: u64, t1_ms: u64, t2_ms: u64) {
        if t2_ms < t0_ms {
            return;
        }
        let rtt_ms = t2_ms - t0_ms;
        let t0 = t0_ms as i128;
        let t1 = t1_ms as i128;
        let t2 = t2_ms as i128;
        let offset = ((t1 - t0) + (t1 - t2)) / 2;
        let offset_ms = offset.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        self.samples.push(ClockSample { offset_ms, rtt_ms });
        self.samples.sort_by_key(|s| s.rtt_ms);
        self.samples.truncate(self.max_samples);
    }

    /// Estimated clock offset (`remote - local`) in milliseconds from the lowest-RTT sample.
    pub fn offset_ms(&self) -> Option<i64> {
        self.samples.first().map(|s| s.offset_ms)
    }

    /// Lowest observed round-trip time in milliseconds.
    pub fn min_rtt_ms(&self) -> Option<u64> {
        self.samples.first().map(|s| s.rtt_ms)
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn local_to_remote(&self, local_ms: u64) -> Option<u64> {
        let offset = self.offset_ms()? as i128;
        let rem = (local_ms as i128).saturating_add(offset);
        Some(rem.clamp(0, u64::MAX as i128) as u64)
    }

    pub fn remote_to_local(&self, remote_ms: u64) -> Option<u64> {
        let offset = self.offset_ms()? as i128;
        let loc = (remote_ms as i128).saturating_sub(offset);
        Some(loc.clamp(0, u64::MAX as i128) as u64)
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }
}

enum Cmd {
    PairDevice(String),
    PairManual(String),
    Disconnect,
    Forget(String),
    TransferToPhone {
        device_id: String,
        load: LoadPayload,
    },
    TakeBack,
    SendControl(ControlPayload),
    PublishState(PhoneState),
    PublishQueue(PhoneQueue),
    Rescan,
}

#[derive(Serialize, Deserialize, Default)]
struct SavedStore {
    own_id: String,
    #[serde(default)]
    keys: HashMap<String, SavedPeer>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedPeer {
    name: String,
    host: String,
    port: u16,
    key_b64: String,
}

pub struct MobileConnect {
    cmd_tx: Sender<Cmd>,
    event_rx: Receiver<MobileEvent>,
    snapshot: Arc<RwLock<MobileSnapshot>>,
    running: Arc<AtomicBool>,
}

impl MobileConnect {
    pub fn start(data_dir: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let snapshot = Arc::new(RwLock::new(MobileSnapshot::default()));
        let running = Arc::new(AtomicBool::new(true));

        let snap_bg = Arc::clone(&snapshot);
        let run_bg = Arc::clone(&running);
        let wake_arc: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let task = async move {
            run_manager(data_dir, cmd_rx, event_tx, snap_bg, run_bg, wake_arc).await;
        };
        if let Some(h) = crate::backend::runtime_handle() {
            h.spawn(task);
        } else {
            std::thread::Builder::new()
                .name("bitchord-mobile-connect".into())
                .spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                        rt.block_on(task);
                    }
                })
                .ok();
        }

        Self {
            cmd_tx,
            event_rx,
            snapshot,
            running,
        }
    }

    pub fn snapshot(&self) -> MobileSnapshot {
        self.snapshot.read().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn poll_event(&self) -> Option<MobileEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn pair_device(&self, id: String) {
        let _ = self.cmd_tx.send(Cmd::PairDevice(id));
    }

    pub fn pair_manual(&self, addr: String) {
        let _ = self.cmd_tx.send(Cmd::PairManual(addr));
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(Cmd::Disconnect);
    }

    pub fn forget(&self, id: String) {
        let _ = self.cmd_tx.send(Cmd::Forget(id));
    }

    pub fn transfer_to_phone(&self, device_id: String, load: LoadPayload) {
        let _ = self.cmd_tx.send(Cmd::TransferToPhone { device_id, load });
    }

    pub fn take_back(&self) {
        let _ = self.cmd_tx.send(Cmd::TakeBack);
    }

    pub fn send_control(&self, ctrl: ControlPayload) {
        let _ = self.cmd_tx.send(Cmd::SendControl(ctrl));
    }

    pub fn publish_state(&self, state: PhoneState) {
        let _ = self.cmd_tx.send(Cmd::PublishState(state));
    }

    pub fn publish_queue(&self, queue: PhoneQueue) {
        let _ = self.cmd_tx.send(Cmd::PublishQueue(queue));
    }

    pub fn rescan(&self) {
        let _ = self.cmd_tx.send(Cmd::Rescan);
    }
}

impl Drop for MobileConnect {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Background Manager & Handshake
// ---------------------------------------------------------------------------

struct ActiveLink {
    device_id: String,
    out_tx: tokio::sync::mpsc::UnboundedSender<SessionMsg>,
}

const VAULT_KEY: &str = "mobile connect";

fn load_store(data_dir: &Path) -> SavedStore {
    let legacy_path = data_dir.join("mobile_connect.json");
    let mut store: SavedStore = crate::vault::get(VAULT_KEY, data_dir)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .or_else(|| {
            let legacy: SavedStore = std::fs::read(&legacy_path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())?;
            save_store(data_dir, &legacy);
            let _ = std::fs::remove_file(&legacy_path);
            Some(legacy)
        })
        .unwrap_or_default();
    if store.own_id.is_empty() {
        store.own_id = format!("pc-{}", crypto::random_id());
        save_store(data_dir, &store);
    }
    store
}

fn save_store(data_dir: &Path, store: &SavedStore) {
    if let Ok(bytes) = serde_json::to_vec(store) {
        let _ = crate::vault::set(VAULT_KEY, data_dir, &bytes);
    }
}

fn default_gateways() -> Vec<String> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(res) = std::process::Command::new("ipconfig")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            && let Ok(text) = String::from_utf8(res.stdout)
        {
            let mut in_gw = false;
            for line in text.lines() {
                if let Some(rest) = line.split("Default Gateway").nth(1) {
                    in_gw = true;
                    if let Some((_, val)) = rest.split_once(':') {
                        let ip = val.trim();
                        if ip.parse::<Ipv4Addr>().is_ok() && !ip.starts_with("0.") && !out.contains(&ip.to_owned()) {
                            out.push(ip.to_owned());
                        }
                    }
                } else if in_gw {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.contains(':') && !trimmed.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '%') {
                        in_gw = false;
                    } else if trimmed.parse::<Ipv4Addr>().is_ok() && !trimmed.starts_with("0.") && !out.contains(&trimmed.to_owned()) {
                        out.push(trimmed.to_owned());
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(route) = std::fs::read_to_string("/proc/net/route") {
            for line in route.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 3 && cols[1] == "00000000" && let Ok(hex) = u32::from_str_radix(cols[2], 16) && hex != 0 {
                    let ip = Ipv4Addr::from(hex.to_be_bytes()).to_string();
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(res) = std::process::Command::new("route").args(["-n", "get", "default"]).output()
            && let Ok(text) = String::from_utf8(res.stdout)
        {
            for line in text.lines() {
                if let Some(gw) = line.trim().strip_prefix("gateway:") {
                    let ip = gw.trim();
                    if ip.parse::<Ipv4Addr>().is_ok() && !out.contains(&ip.to_owned()) {
                        out.push(ip.to_owned());
                    }
                }
            }
        }
    }
    out
}

async fn probe_gateway(host: String, port: u16, own_id: String, tx: crossbeam_channel::Sender<DiscoveredPhone>) {
    let url = format!("ws://{host}:{port}{CONNECT_PATH}");
    let Ok(Ok((mut ws, _))) = tokio::time::timeout(Duration::from_millis(900), tokio_tungstenite::connect_async(&url)).await else {
        return;
    };
    let nonce = base64::engine::general_purpose::STANDARD.encode(crypto::random_id().as_bytes());
    let hello = Hello {
        t: "hello".into(),
        v: CONNECT_VERSION,
        id: own_id,
        name: pc_name(),
        platform: std::env::consts::OS.into(),
        form: "desktop".into(),
        app: format!("BitChord-PC/{}", env!("CARGO_PKG_VERSION")),
        nonce,
        known: None,
    };
    if ws.send(Message::Text(serde_json::to_string(&hello).unwrap_or_default().into())).await.is_err() {
        return;
    }
    if let Ok(Some(Ok(Message::Text(txt)))) = tokio::time::timeout(Duration::from_millis(900), ws.next()).await
        && let Ok(back) = serde_json::from_str::<WireHelloOrOffer>(&txt)
        && back.t == "hello"
        && back.v == CONNECT_VERSION
        && !back.id.is_empty()
    {
        let _ = tx.send(DiscoveredPhone {
            id: back.id,
            name: if back.name.is_empty() { format!("BitChord ({host})") } else { back.name },
            host,
            port,
            paired: false,
            connected: false,
            state: None,
            queue: None,
        });
    }
    let _ = ws.close(None).await;
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "BitChord PC".to_owned())
}

async fn run_manager(
    data_dir: PathBuf,
    cmd_rx: Receiver<Cmd>,
    event_tx: Sender<MobileEvent>,
    snapshot: Arc<RwLock<MobileSnapshot>>,
    running: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mut store = load_store(&data_dir);
    let own_id = store.own_id.clone();

    let mut devices: HashMap<String, DiscoveredPhone> = HashMap::new();
    for (id, peer) in &store.keys {
        devices.insert(
            id.clone(),
            DiscoveredPhone {
                id: id.clone(),
                name: peer.name.clone(),
                host: peer.host.clone(),
                port: peer.port,
                paired: true,
                connected: false,
                state: None,
                queue: None,
            },
        );
    }

    let (mdns_tx, mdns_rx) = crossbeam_channel::unbounded::<DiscoveredPhone>();
    let mdns_run = Arc::clone(&running);
    let mdns_tx_bg = mdns_tx.clone();
    std::thread::Builder::new()
        .name("bitchord-mobile-mdns".into())
        .spawn(move || mdns_discover_loop(mdns_run, mdns_tx_bg))
        .ok();

    #[allow(clippy::large_enum_variant)]
    enum LinkEvt {
        PairingCode { name: String, code: String },
        Connected {
            id: String,
            name: String,
            host: String,
            port: u16,
            key: Option<[u8; 32]>,
            out_tx: tokio::sync::mpsc::UnboundedSender<SessionMsg>,
        },
        Msg { id: String, msg: SessionMsg },
        Closed { id: String, reason: String },
        Failed { name: String, err: String },
    }
    let (link_tx, mut link_rx) = tokio::sync::mpsc::unbounded_channel::<LinkEvt>();
    let mut active: Option<ActiveLink> = None;
    let mut pairing: Option<PairingView> = None;
    let mut remote_id: Option<String> = None;
    let mut last_auto_dial: HashMap<String, Instant> = HashMap::new();
    let mut last_gw_probe = Instant::now() - Duration::from_secs(60);

    let push_snap = |devices: &HashMap<String, DiscoveredPhone>,
                     active: &Option<ActiveLink>,
                     pairing: &Option<PairingView>,
                     remote_id: &Option<String>| {
        let mut list: Vec<DiscoveredPhone> = devices.values().cloned().collect();
        list.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.paired.cmp(&a.paired)).then(a.name.cmp(&b.name)));
        if let Ok(mut s) = snapshot.write() {
            s.devices = list;
            s.active_id = active.as_ref().map(|a| a.device_id.clone());
            s.pairing = pairing.clone();
            s.remote_id = remote_id.clone();
        }
        wake();
    };
    push_snap(&devices, &active, &pairing, &remote_id);

    let mut tick = tokio::time::interval(Duration::from_millis(120));
    while running.load(Ordering::Relaxed) {
        tokio::select! {
            _ = tick.tick() => {
                if active.is_none() && pairing.is_none() && last_gw_probe.elapsed() >= Duration::from_secs(12) {
                    last_gw_probe = Instant::now();
                    for gw in default_gateways() {
                        let tx = mdns_tx.clone();
                        let oid = own_id.clone();
                        tokio::spawn(probe_gateway(gw, CONNECT_DEFAULT_PORT, oid, tx));
                    }
                }
                while let Ok(d) = mdns_rx.try_recv() {
                    let entry = devices.entry(d.id.clone()).or_insert_with(|| d.clone());
                    entry.name = d.name;
                    entry.host = d.host.clone();
                    entry.port = d.port;
                    if let Some(saved) = store.keys.get_mut(&d.id) {
                        saved.host = d.host;
                        saved.port = d.port;
                    }
                    // Auto-resume paired devices discovered on LAN
                    if active.is_none()
                        && pairing.is_none()
                        && let Some(saved) = store.keys.get(&d.id)
                        && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(&saved.key_b64)
                        && let Ok(key) = <[u8; 32]>::try_from(raw.as_slice())
                        && last_auto_dial.get(&d.id).is_none_or(|t| t.elapsed() > Duration::from_secs(15))
                    {
                        last_auto_dial.insert(d.id.clone(), Instant::now());
                        let ltx = link_tx.clone();
                        let oid = own_id.clone();
                        let (host, port, name, did) = (entry.host.clone(), entry.port, entry.name.clone(), d.id.clone());
                        tokio::spawn(async move {
                            dial_and_run(host, port, oid, Some((did, key)), name, ltx).await;
                        });
                    }
                    push_snap(&devices, &active, &pairing, &remote_id);
                }

                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        Cmd::Rescan => {
                            last_gw_probe = Instant::now() - Duration::from_secs(60);
                            last_auto_dial.clear();
                        }
                        Cmd::PairDevice(id) => {
                            if let Some(d) = devices.get(&id).cloned() {
                                pairing = Some(PairingView { device_name: d.name.clone(), status: PairingStatus::Connecting });
                                push_snap(&devices, &active, &pairing, &remote_id);
                                let ltx = link_tx.clone();
                                let oid = own_id.clone();
                                tokio::spawn(async move {
                                    dial_and_run(d.host, d.port, oid, None, d.name, ltx).await;
                                });
                            }
                        }
                        Cmd::PairManual(addr) => {
                            let trimmed = addr.trim().trim_start_matches("ws://").trim_start_matches("http://");
                            let (host, port) = if let Some((h, p)) = trimmed.rsplit_once(':') {
                                (h.to_owned(), p.parse::<u16>().unwrap_or(CONNECT_DEFAULT_PORT))
                            } else {
                                (trimmed.to_owned(), CONNECT_DEFAULT_PORT)
                            };
                            if !host.is_empty() {
                                pairing = Some(PairingView { device_name: format!("{host}:{port}"), status: PairingStatus::Connecting });
                                push_snap(&devices, &active, &pairing, &remote_id);
                                let ltx = link_tx.clone();
                                let oid = own_id.clone();
                                let label = format!("{host}:{port}");
                                tokio::spawn(async move {
                                    dial_and_run(host, port, oid, None, label, ltx).await;
                                });
                            }
                        }
                        Cmd::Disconnect => {
                            active = None;
                            remote_id = None;
                            for d in devices.values_mut() {
                                d.connected = false;
                            }
                            push_snap(&devices, &active, &pairing, &remote_id);
                        }
                        Cmd::Forget(id) => {
                            store.keys.remove(&id);
                            save_store(&data_dir, &store);
                            if let Some(d) = devices.get_mut(&id) {
                                d.paired = false;
                                d.connected = false;
                            }
                            if active.as_ref().is_some_and(|a| a.device_id == id) {
                                active = None;
                                remote_id = None;
                            }
                            push_snap(&devices, &active, &pairing, &remote_id);
                        }
                        Cmd::TransferToPhone { device_id, load } => {
                            if let Some(act) = &active && act.device_id == device_id {
                                let _ = act.out_tx.send(SessionMsg::Load {
                                    tracks: load.tracks,
                                    index: load.index,
                                    position_ms: load.position_ms,
                                    playing: load.playing,
                                    repeat: load.repeat,
                                    shuffle: load.shuffle,
                                });
                                remote_id = Some(device_id);
                                push_snap(&devices, &active, &pairing, &remote_id);
                            }
                        }
                        Cmd::TakeBack => {
                            if let Some(act) = &active {
                                let _ = act.out_tx.send(SessionMsg::Release { stop: Some(true) });
                            }
                            remote_id = None;
                            push_snap(&devices, &active, &pairing, &remote_id);
                        }
                        Cmd::SendControl(c) => {
                            if let Some(act) = &active {
                                let _ = act.out_tx.send(SessionMsg::Control {
                                    action: canonical_action(&c.action).to_owned(),
                                    position_ms: c.position_ms,
                                    id: c.id,
                                    index: c.index,
                                    volume: c.volume,
                                    repeat: c.repeat,
                                    shuffle: c.shuffle,
                                    autoplay: c.autoplay,
                                });
                            }
                        }
                        Cmd::PublishState(st) => {
                            if let Some(act) = &active && remote_id.is_none() {
                                let _ = act.out_tx.send(SessionMsg::State {
                                    active: st.active,
                                    playing: st.playing,
                                    buffering: st.buffering,
                                    ended: st.ended,
                                    track: st.track,
                                    position_ms: st.position_ms,
                                    duration_ms: st.duration_ms,
                                    volume: st.volume,
                                    repeat: st.repeat,
                                    shuffle: st.shuffle,
                                    rate: st.rate,
                                });
                            }
                        }
                        Cmd::PublishQueue(q) => {
                            if let Some(act) = &active && remote_id.is_none() {
                                let _ = act.out_tx.send(SessionMsg::Queue { tracks: q.tracks, index: q.index });
                            }
                        }
                    }
                }
            }
            Some(evt) = link_rx.recv() => {
                match evt {
                    LinkEvt::PairingCode { name, code } => {
                        pairing = Some(PairingView { device_name: name, status: PairingStatus::WaitingCode(code) });
                        push_snap(&devices, &active, &pairing, &remote_id);
                    }
                    LinkEvt::Connected { id, name, host, port, key, out_tx } => {
                        if let Some(k) = key {
                            store.keys.insert(id.clone(), SavedPeer {
                                name: name.clone(),
                                host: host.clone(),
                                port,
                                key_b64: base64::engine::general_purpose::STANDARD.encode(k),
                            });
                            save_store(&data_dir, &store);
                        }
                        let entry = devices.entry(id.clone()).or_insert_with(|| DiscoveredPhone {
                            id: id.clone(),
                            name: name.clone(),
                            host,
                            port,
                            paired: true,
                            connected: true,
                            state: None,
                            queue: None,
                        });
                        entry.name = name.clone();
                        entry.paired = true;
                        entry.connected = true;
                        let connected_id = id.clone();
                        active = Some(ActiveLink { device_id: id, out_tx });
                        pairing = None;
                        push_snap(&devices, &active, &pairing, &remote_id);
                        let _ = event_tx.send(MobileEvent::Connected(connected_id));
                        let _ = event_tx.send(MobileEvent::Toast(format!("Connected to {name}")));
                    }
                    LinkEvt::Msg { id, msg } => {
                        match msg {
                            SessionMsg::State { active: a, playing, buffering, ended, track, position_ms, duration_ms, volume, repeat, shuffle, rate } => {
                                if let Some(d) = devices.get_mut(&id) {
                                    d.state = Some(PhoneState { active: a, playing, buffering, ended, track, position_ms, duration_ms, volume, repeat, shuffle, rate });
                                }
                                // Do not auto-latch remote_id when the phone merely happens to be playing
                                // on connect — otherwise PC silently drops every PublishState/PublishQueue
                                // frame and Mobile never recognizes PC playback. Only explicit
                                // TransferToPhone (Cmd::TransferToPhone) puts PC into remote mode.
                                if !a && remote_id.as_deref() == Some(id.as_str()) {
                                    remote_id = None;
                                }
                                push_snap(&devices, &active, &pairing, &remote_id);
                            }
                            SessionMsg::Queue { tracks, index } => {
                                if let Some(d) = devices.get_mut(&id) {
                                    d.queue = Some(PhoneQueue { tracks, index });
                                }
                                push_snap(&devices, &active, &pairing, &remote_id);
                            }
                            SessionMsg::Load { tracks, index, position_ms, playing, repeat, shuffle } => {
                                remote_id = None;
                                let _ = event_tx.send(MobileEvent::Load(LoadPayload { tracks, index, position_ms, playing, repeat, shuffle }));
                                push_snap(&devices, &active, &pairing, &remote_id);
                            }
                            SessionMsg::Control { action, position_ms, id: cid, index, volume, repeat, shuffle, autoplay } => {
                                let _ = event_tx.send(MobileEvent::Control(ControlPayload {
                                    action: canonical_action(&action).to_owned(),
                                    position_ms,
                                    id: cid,
                                    index,
                                    volume,
                                    repeat,
                                    shuffle,
                                    autoplay,
                                }));
                            }
                            SessionMsg::Release { stop } => {
                                if remote_id.as_deref() == Some(id.as_str()) {
                                    remote_id = None;
                                }
                                let _ = event_tx.send(MobileEvent::Release { stop: stop.unwrap_or(false) });
                                push_snap(&devices, &active, &pairing, &remote_id);
                            }
                            SessionMsg::Favorite { id: tid, liked } => {
                                let _ = event_tx.send(MobileEvent::Favorite { id: tid, liked });
                            }
                            SessionMsg::Device { name } => {
                                if let Some(d) = devices.get_mut(&id) {
                                    d.name = name;
                                }
                                push_snap(&devices, &active, &pairing, &remote_id);
                            }
                            _ => {}
                        }
                    }
                    LinkEvt::Closed { id, reason } => {
                        log::debug!("mobile connect {id} closed: {reason}");
                        if let Some(d) = devices.get_mut(&id) {
                            d.connected = false;
                        }
                        if active.as_ref().is_some_and(|a| a.device_id == id) {
                            active = None;
                            remote_id = None;
                        }
                        push_snap(&devices, &active, &pairing, &remote_id);
                    }
                    LinkEvt::Failed { name, err } => {
                        pairing = Some(PairingView { device_name: name, status: PairingStatus::Failed(err) });
                        push_snap(&devices, &active, &pairing, &remote_id);
                    }
                }
            }
        }
    }

    async fn dial_and_run(
        host: String,
        port: u16,
        own_id: String,
        resume_key: Option<(String, [u8; 32])>,
        label: String,
        tx: tokio::sync::mpsc::UnboundedSender<LinkEvt>,
    ) {
        let ws_url = if host.contains(':') {
            format!("ws://[{host}]:{port}{CONNECT_PATH}")
        } else {
            format!("ws://{host}:{port}{CONNECT_PATH}")
        };
        let Ok(Ok((mut ws, _))) = tokio::time::timeout(Duration::from_secs(4), tokio_tungstenite::connect_async(&ws_url)).await else {
            let _ = tx.send(LinkEvt::Failed { name: label, err: "Unreachable on LAN".into() });
            return;
        };

        let client_nonce = crypto::nonce();
        let hello = Hello {
            t: "hello".into(),
            v: CONNECT_VERSION,
            id: own_id.clone(),
            name: pc_name(),
            platform: std::env::consts::OS.into(),
            form: "desktop".into(),
            app: format!("BitChord-PC/{}", env!("CARGO_PKG_VERSION")),
            nonce: base64::engine::general_purpose::STANDARD.encode(client_nonce),
            known: None,
        };
        if ws.send(Message::Text(serde_json::to_string(&hello).unwrap_or_default().into())).await.is_err() {
            let _ = tx.send(LinkEvt::Failed { name: label, err: "Connection closed".into() });
            return;
        }

        let Ok(Some(Ok(Message::Text(back_txt)))) = tokio::time::timeout(Duration::from_secs(4), ws.next()).await else {
            let _ = tx.send(LinkEvt::Failed { name: label, err: "Timed out waiting for phone hello".into() });
            return;
        };
        let Ok(back) = serde_json::from_str::<WireHelloOrOffer>(&back_txt) else {
            let _ = tx.send(LinkEvt::Failed { name: label, err: "Invalid handshake".into() });
            return;
        };
        if back.t != "hello" || back.v != CONNECT_VERSION {
            let _ = tx.send(LinkEvt::Failed { name: label, err: back.message.unwrap_or_else(|| "Version mismatch".into()) });
            return;
        }
        let Ok(server_nonce) = base64::engine::general_purpose::STANDARD.decode(&back.nonce) else {
            let _ = tx.send(LinkEvt::Failed { name: label, err: "Bad phone nonce".into() });
            return;
        };
        let peer_id = back.id.clone();
        let peer_name = if back.name.is_empty() { label.clone() } else { back.name.clone() };

        let (mut channel, paired_key) = if let Some((_, key)) = resume_key.filter(|_| back.known == Some(true)) {
            let (c2s, s2c) = crypto::session_keys(&key, &client_nonce, &server_nonce);
            let mut ch = crypto::Channel::new(&c2s, &s2c);
            let ready = serde_json::to_vec(&SessionMsg::Ready { name: Some(pc_name()) }).unwrap_or_default();
            let Some(frame) = ch.seal(&ready) else { return };
            if ws.send(Message::Binary(frame.into())).await.is_err() {
                return;
            }
            let Ok(Some(Ok(Message::Binary(bin)))) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await else {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: "Unpaired or timed out".into() });
                return;
            };
            let Some(plain) = ch.open(&bin) else { return };
            if !matches!(serde_json::from_slice::<SessionMsg>(&plain), Ok(SessionMsg::Ready { .. })) {
                return;
            }
            (ch, None)
        } else {
            let (sk, client_pub) = crypto::generate_keypair();
            let offer = serde_json::json!({
                "t": "pair",
                "pub": base64::engine::general_purpose::STANDARD.encode(client_pub),
            });
            if ws.send(Message::Text(offer.to_string().into())).await.is_err() {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: "Pair offer failed".into() });
                return;
            }
            let Ok(Some(Ok(Message::Text(theirs_txt)))) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await else {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: "Phone didn't send key".into() });
                return;
            };
            let Ok(theirs) = serde_json::from_str::<WireHelloOrOffer>(&theirs_txt) else { return };
            if theirs.t != "pair" {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: theirs.message.or(theirs.code).unwrap_or_else(|| "Pair rejected".into()) });
                return;
            }
            let Some(pub_b64) = theirs.pub_b64 else { return };
            let Ok(server_pub) = base64::engine::general_purpose::STANDARD.decode(pub_b64) else { return };
            let Some(shared) = crypto::agree(&sk, &server_pub) else {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: "Invalid phone key".into() });
                return;
            };
            let script = crypto::transcript(&own_id, &peer_id, &client_nonce, &server_nonce, &client_pub, &server_pub);
            let code = crypto::pairing_code(&shared, &script);
            let _ = tx.send(LinkEvt::PairingCode { name: peer_name.clone(), code });

            let Ok(Some(Ok(Message::Binary(decided)))) = tokio::time::timeout(Duration::from_secs(95), ws.next()).await else {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: "Pairing declined or timed out".into() });
                return;
            };
            let key = crypto::pairing_key(&shared, &script);
            let (c2s, s2c) = crypto::session_keys(&key, &client_nonce, &server_nonce);
            let mut ch = crypto::Channel::new(&c2s, &s2c);
            let Some(plain) = ch.open(&decided) else {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: "Bad pairing frame".into() });
                return;
            };
            if !matches!(serde_json::from_slice::<SessionMsg>(&plain), Ok(SessionMsg::Ready { .. })) {
                let _ = tx.send(LinkEvt::Failed { name: peer_name, err: "Phone declined".into() });
                return;
            }
            let ready = serde_json::to_vec(&SessionMsg::Ready { name: Some(pc_name()) }).unwrap_or_default();
            let Some(frame) = ch.seal(&ready) else { return };
            if ws.send(Message::Binary(frame.into())).await.is_err() {
                return;
            }
            (ch, Some(key))
        };

        let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<SessionMsg>();
        let _ = tx.send(LinkEvt::Connected {
            id: peer_id.clone(),
            name: peer_name,
            host,
            port,
            key: paired_key,
            out_tx,
        });

        let now_ms = || -> u64 {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64)
        };
        let mut clock_sync = ClockSync::new();
        let mut ping_tick = tokio::time::interval(Duration::from_secs(10));
        ping_tick.tick().await; // skip immediate first tick

        let reason = loop {
            tokio::select! {
                _ = ping_tick.tick() => {
                    let at = now_ms();
                    if let Ok(json) = serde_json::to_vec(&SessionMsg::Ping { at })
                        && let Some(frame) = channel.seal(&json)
                        && ws.send(Message::Binary(frame.into())).await.is_err()
                    {
                        break "ping send error".to_owned();
                    }
                }
                Some(msg) = out_rx.recv() => {
                    if let Ok(json) = serde_json::to_vec(&msg)
                        && let Some(frame) = channel.seal(&json)
                        && ws.send(Message::Binary(frame.into())).await.is_err()
                    {
                        break "send error".to_owned();
                    }
                }
                incoming = ws.next() => match incoming {
                    Some(Ok(Message::Binary(bin))) => {
                        if let Some(plain) = channel.open(&bin)
                            && let Ok(msg) = serde_json::from_slice::<SessionMsg>(&plain)
                        {
                            if let SessionMsg::Ping { at } = msg {
                                if let Ok(json) = serde_json::to_vec(&SessionMsg::Pong { at })
                                    && let Some(frame) = channel.seal(&json)
                                    && ws.send(Message::Binary(frame.into())).await.is_err()
                                {
                                    break "pong send error".to_owned();
                                }
                                continue;
                            }
                            if let SessionMsg::Pong { at } = msg {
                                let t2 = now_ms();
                                clock_sync.record(at, (at + t2) / 2, t2);
                                log::debug!(
                                    "mobile connect clock sync: offset={:?}ms min_rtt={:?}ms",
                                    clock_sync.offset_ms(),
                                    clock_sync.min_rtt_ms()
                                );
                                continue;
                            }
                            let _ = tx.send(LinkEvt::Msg { id: peer_id.clone(), msg });
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break "closed".to_owned(),
                    Some(Err(e)) => break e.to_string(),
                    _ => {}
                }
            }
        };
        let _ = tx.send(LinkEvt::Closed { id: peer_id, reason });
    }
}

// ---------------------------------------------------------------------------
// Pure-std mDNS discovery for `_bitchord._tcp.local.`
// ---------------------------------------------------------------------------

/// Create a UDP socket bound to `port` with `SO_REUSEADDR` so mDNS port `5353`
/// can be shared cleanly with Windows DNS Client, Bonjour, and `connect.rs`.
#[cfg(windows)]
pub(crate) fn bind_mdns_reusable(port: u16) -> Option<UdpSocket> {
    use std::os::windows::io::FromRawSocket;
    unsafe extern "system" {
        fn socket(af: i32, sock_type: i32, protocol: i32) -> usize;
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const i8, optlen: i32) -> i32;
        fn bind(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
        fn closesocket(s: usize) -> i32;
    }
    #[repr(C)]
    struct SockAddrIn {
        family: u16,
        port: u16,
        addr: [u8; 4],
        zero: [u8; 8],
    }
    const AF_INET: i32 = 2;
    const SOCK_DGRAM: i32 = 2;
    const IPPROTO_UDP: i32 = 17;
    const SOL_SOCKET: i32 = 0xFFFF;
    const SO_REUSEADDR: i32 = 0x0004;
    const INVALID_SOCKET: usize = !0;

    unsafe {
        let s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
        if s == INVALID_SOCKET {
            return None;
        }
        let yes: i32 = 1;
        let _ = setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (&yes as *const i32).cast(), 4);
        let addr = SockAddrIn {
            family: AF_INET as u16,
            port: port.to_be(),
            addr: [0, 0, 0, 0],
            zero: [0; 8],
        };
        if bind(s, &addr, std::mem::size_of::<SockAddrIn>() as i32) != 0 {
            let _ = closesocket(s);
            return None;
        }
        Some(UdpSocket::from_raw_socket(s as std::os::windows::io::RawSocket))
    }
}

#[cfg(not(windows))]
pub(crate) fn bind_mdns_reusable(port: u16) -> Option<UdpSocket> {
    UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).ok()
}

/// Pin IPv4 multicast egress to `iface` on Windows so multi-NIC machines
/// (WSL2 / Hyper-V / Docker / VPN) send mDNS out the real Wi-Fi/Ethernet adapter.
#[cfg(windows)]
pub(crate) fn set_multicast_if_v4(sock: &UdpSocket, iface: &Ipv4Addr) {
    use std::os::windows::io::AsRawSocket;
    unsafe extern "system" {
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const i8, optlen: i32) -> i32;
    }
    const IPPROTO_IP: i32 = 0;
    const IP_MULTICAST_IF: i32 = 9;
    let octets = iface.octets();
    unsafe {
        let _ = setsockopt(sock.as_raw_socket() as usize, IPPROTO_IP, IP_MULTICAST_IF, octets.as_ptr().cast(), 4);
    }
}

#[cfg(not(windows))]
pub(crate) fn set_multicast_if_v4(_sock: &UdpSocket, _iface: &Ipv4Addr) {}

fn mdns_discover_loop(running: Arc<AtomicBool>, tx: Sender<DiscoveredPhone>) {
    let mdns_group = Ipv4Addr::new(224, 0, 0, 251);
    let mcast = SocketAddr::V4(SocketAddrV4::new(mdns_group, 5353));
    let query = crate::cast::build_ptr_query(CONNECT_SERVICE);
    // Detect the active LAN IPv4 so queries/joins use the real Wi-Fi/Ethernet NIC
    // instead of a Hyper-V/WSL2/Docker/VPN virtual adapter.
    let lan_ip = crate::connect::ConnectServer::get_local_ip().and_then(|ip| match ip {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    });

    // Ephemeral socket sends queries & receives unicast replies.
    let sock_query = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).ok();
    if let Some(s) = &sock_query {
        let _ = s.set_multicast_ttl_v4(255);
        if let Some(v4) = lan_ip {
            set_multicast_if_v4(s, &v4);
        }
        let _ = s.set_nonblocking(true);
    }

    // Shared port-5353 multicast listener receives unsolicited phone announcements
    // and multicast-only mDNS replies (the exact reason Windows previously missed phones).
    let sock_mcast = bind_mdns_reusable(5353);
    if let Some(s) = &sock_mcast {
        let _ = s.set_multicast_loop_v4(true);
        let _ = s.set_multicast_ttl_v4(255);
        if let Some(v4) = lan_ip {
            set_multicast_if_v4(s, &v4);
            if s.join_multicast_v4(&mdns_group, &v4).is_err() {
                let _ = s.join_multicast_v4(&mdns_group, &Ipv4Addr::UNSPECIFIED);
            }
        } else {
            let _ = s.join_multicast_v4(&mdns_group, &Ipv4Addr::UNSPECIFIED);
        }
        let _ = s.set_nonblocking(true);
    }

    if sock_query.is_none() && sock_mcast.is_none() {
        return;
    }

    let mut last_query = Instant::now() - Duration::from_secs(10);
    let mut buf = [0u8; 4096];
    while running.load(Ordering::Relaxed) {
        if last_query.elapsed() >= Duration::from_secs(4) {
            if let Some(s) = &sock_query {
                let _ = s.send_to(&query, mcast);
            }
            if let Some(s) = &sock_mcast {
                let _ = s.send_to(&query, mcast);
            }
            last_query = Instant::now();
        }
        let mut got_any = false;
        for sock in [sock_mcast.as_ref(), sock_query.as_ref()].into_iter().flatten() {
            while let Ok((len, peer)) = sock.recv_from(&mut buf) {
                got_any = true;
                if let Some(d) = parse_bitchord_mdns(&buf[..len], peer.ip()) {
                    let _ = tx.send(d);
                }
            }
        }
        if !got_any {
            std::thread::sleep(Duration::from_millis(120));
        }
    }
}

fn read_dns_name(pkt: &[u8], mut off: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut end_off = None;
    let mut jumps = 0;
    while off < pkt.len() {
        let len = pkt[off];
        if len == 0 {
            if end_off.is_none() {
                end_off = Some(off + 1);
            }
            return Some((labels.join("."), end_off?));
        }
        if (len & 0xC0) == 0xC0 {
            if off + 1 >= pkt.len() || jumps >= 8 {
                return None;
            }
            if end_off.is_none() {
                end_off = Some(off + 2);
            }
            off = (((len & 0x3F) as usize) << 8) | (pkt[off + 1] as usize);
            jumps += 1;
            continue;
        }
        let l = len as usize;
        off += 1;
        if off + l > pkt.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&pkt[off..off + l]).into_owned());
        off += l;
    }
    None
}

pub(crate) fn parse_bitchord_mdns(pkt: &[u8], peer_ip: IpAddr) -> Option<DiscoveredPhone> {
    if pkt.len() < 12 || (pkt[2] & 0x80) == 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let rr_total = u16::from_be_bytes([pkt[6], pkt[7]]) as usize
        + u16::from_be_bytes([pkt[8], pkt[9]]) as usize
        + u16::from_be_bytes([pkt[10], pkt[11]]) as usize;
    let mut off = 12usize;
    for _ in 0..qdcount {
        let (_, next) = read_dns_name(pkt, off)?;
        off = next.checked_add(4)?;
        if off > pkt.len() {
            return None;
        }
    }

    let mut is_bitchord = false;
    let mut port = CONNECT_DEFAULT_PORT;
    let mut id = None::<String>;
    let mut name = None::<String>;

    for _ in 0..rr_total {
        let (rr_name, after_name) = read_dns_name(pkt, off)?;
        if after_name + 10 > pkt.len() {
            break;
        }
        let rtype = u16::from_be_bytes([pkt[after_name], pkt[after_name + 1]]);
        let rdlen = u16::from_be_bytes([pkt[after_name + 8], pkt[after_name + 9]]) as usize;
        let rdata_start = after_name + 10;
        let rdata_end = rdata_start.checked_add(rdlen)?;
        if rdata_end > pkt.len() {
            break;
        }
        if rr_name.to_ascii_lowercase().contains("_bitchord._tcp") {
            is_bitchord = true;
        }
        let rdata = &pkt[rdata_start..rdata_end];
        match rtype {
            12 => {
                if let Some((ptr_target, _)) = read_dns_name(pkt, rdata_start)
                    && ptr_target.to_ascii_lowercase().contains("_bitchord._tcp")
                {
                    is_bitchord = true;
                }
            }
            33 if rdlen >= 6 => {
                port = u16::from_be_bytes([rdata[4], rdata[5]]);
            }
            16 => {
                let mut pos = 0usize;
                while pos < rdata.len() {
                    let tlen = rdata[pos] as usize;
                    pos += 1;
                    if pos + tlen > rdata.len() {
                        break;
                    }
                    let kv = std::str::from_utf8(&rdata[pos..pos + tlen]).unwrap_or_default();
                    pos += tlen;
                    if let Some((k, v)) = kv.split_once('=') {
                        let val = v.trim();
                        if val.is_empty() {
                            continue;
                        }
                        match k.trim() {
                            "id" => id = Some(val.chars().take(64).collect()),
                            "name" | "n" => name = Some(val.chars().take(64).collect()),
                            "port" => {
                                if let Ok(p) = val.parse::<u16>() {
                                    port = p;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        off = rdata_end;
    }

    if !is_bitchord {
        return None;
    }
    let host = peer_ip.to_string();
    Some(DiscoveredPhone {
        id: id.unwrap_or_else(|| host.clone()),
        name: name.unwrap_or_else(|| format!("BitChord Mobile ({host})")),
        host,
        port,
        paired: false,
        connected: false,
        state: None,
        queue: None,
    })
}

#[cfg(test)]
mod tests {
    use super::crypto::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn to_hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn matches_team_bitchord_connect_crypto_vector() {
        let client_priv: [u8; 32] = hex(&"11".repeat(32)).try_into().unwrap();
        let server_priv: [u8; 32] = hex(&"22".repeat(32)).try_into().unwrap();
        let (client_sk, client_pub) = keypair_from_bytes(&client_priv).unwrap();
        let (server_sk, server_pub) = keypair_from_bytes(&server_priv).unwrap();
        let client_nonce = hex("000102030405060708090a0b0c0d0e0f");
        let server_nonce = hex("101112131415161718191a1b1c1d1e1f");

        assert_eq!(
            to_hex(&client_pub),
            "040217e617f0b6443928278f96999e69a23a4f2c152bdf6d6cdf66e5b80282d4ed194a7debcb97712d2dda3ca85aa8765a56f45fc758599652f2897c65306e5794"
        );
        let shared = agree(&client_sk, &server_pub).unwrap();
        assert_eq!(shared, agree(&server_sk, &client_pub).unwrap());
        assert_eq!(
            to_hex(&shared),
            "ccfc261f58193c98ca4ad4a53bbac6f0ee29bc4d48438090446908622ca79af6"
        );

        let script = transcript("pc-1", "phone-1", &client_nonce, &server_nonce, &client_pub, &server_pub);
        assert_eq!(
            to_hex(&script),
            "917f3df64a233368e3e6fd15c9a0299a88097a7e5f5c85373af37c212eb2cecd"
        );
        assert_eq!(pairing_code(&shared, &script), "015679");

        let key = pairing_key(&shared, &script);
        assert_eq!(
            to_hex(&key),
            "4395c41fe2edb50476682d294cc441beb83c3721cb756b86afe3a516db84d6bb"
        );
        let (c2s, s2c) = session_keys(&key, &client_nonce, &server_nonce);
        assert_eq!(
            to_hex(&c2s),
            "5a1cc364da8fec0cff7e5e1e14bab99412c950ea5b07f52ebad3144feed8c4cd"
        );
        assert_eq!(
            to_hex(&s2c),
            "5e0773202f352971f0ee9669dadf26d312e69dcb487e563f048af3bf45471565"
        );

        let mut pc = Channel::new(&c2s, &s2c);
        let frame = pc.seal(br#"{"t":"ready"}"#).unwrap();
        assert_eq!(
            to_hex(&frame),
            "0000000000000001127adc3851297a36a8a24bdb9988b8f379cba30a0503bff86b86cd81b0"
        );

        let mut phone = Channel::new(&s2c, &c2s);
        assert_eq!(phone.open(&frame).unwrap(), br#"{"t":"ready"}"#);
        assert!(phone.open(&frame).is_none(), "replay frame must be rejected");
    }

    #[test]
    fn session_messages_match_official_wire_format() {
        let state = super::SessionMsg::State {
            active: true,
            playing: true,
            buffering: Some(false),
            ended: Some(false),
            track: Some(super::ConnectTrack {
                id: "dQw4w9WgXcQ".into(),
                title: "Never Gonna Give You Up".into(),
                artist: Some("Rick Astley".into()),
                artist_id: None,
                album: None,
                album_id: None,
                duration_ms: Some(213_000),
                thumbnail: Some("https://example.com/art.jpg".into()),
                explicit: None,
                video: None,
            }),
            position_ms: 12_345,
            duration_ms: 213_000,
            volume: 0.8,
            repeat: super::RepeatMode::Off,
            shuffle: false,
            rate: Some(1.0),
        };
        let v: serde_json::Value = serde_json::to_value(&state).unwrap();
        assert_eq!(v["t"], "state");
        assert_eq!(v["active"], true);
        assert_eq!(v["playing"], true);
        assert_eq!(v["buffering"], false);
        assert_eq!(v["ended"], false);
        assert_eq!(v["positionMs"], 12_345);
        assert_eq!(v["durationMs"], 213_000);
        assert_eq!(v["repeat"], "off");
        assert_eq!(v["shuffle"], false);
        assert_eq!(v["track"]["id"], "dQw4w9WgXcQ");
        assert_eq!(v["track"]["durationMs"], 213_000);

        let pong: serde_json::Value = serde_json::to_value(super::SessionMsg::Pong { at: 42 }).unwrap();
        assert_eq!(pong["t"], "pong");
        assert_eq!(pong["at"], 42);
    }

    #[test]
    fn clock_sync_computes_offset_and_keeps_lowest_rtt() {
        let mut sync = super::ClockSync::with_capacity(3);
        assert_eq!(sync.offset_ms(), None);
        assert_eq!(sync.min_rtt_ms(), None);
        assert_eq!(sync.sample_count(), 0);

        // Remote is +500ms ahead, RTT = 40ms.
        sync.record(1_000, 1_520, 1_040);
        assert_eq!(sync.offset_ms(), Some(500));
        assert_eq!(sync.min_rtt_ms(), Some(40));
        assert_eq!(sync.local_to_remote(2_000), Some(2_500));
        assert_eq!(sync.remote_to_local(2_500), Some(2_000));

        // Higher-RTT noisy sample should not replace the lowest-RTT best estimate.
        sync.record(2_000, 2_900, 2_200);
        assert_eq!(sync.min_rtt_ms(), Some(40));
        assert_eq!(sync.offset_ms(), Some(500));

        // Lower-RTT sample (+480ms ahead, RTT = 10ms) becomes the new best estimate.
        sync.record(3_000, 3_485, 3_010);
        assert_eq!(sync.min_rtt_ms(), Some(10));
        assert_eq!(sync.offset_ms(), Some(480));

        // Capacity stays bounded at 3 and evicts the highest-RTT sample.
        sync.record(4_000, 4_490, 4_020);
        assert_eq!(sync.sample_count(), 3);
        assert_eq!(sync.min_rtt_ms(), Some(10));

        // Negative offset (remote behind local by 250ms, RTT = 4ms).
        sync.record(5_000, 4_752, 5_004);
        assert_eq!(sync.offset_ms(), Some(-250));
        assert_eq!(sync.min_rtt_ms(), Some(4));
        assert_eq!(sync.local_to_remote(1_000), Some(750));
        assert_eq!(sync.remote_to_local(750), Some(1_000));

        // Invalid sample with t2 < t0 is ignored.
        sync.record(6_000, 6_000, 5_999);
        assert_eq!(sync.offset_ms(), Some(-250));
        assert_eq!(sync.min_rtt_ms(), Some(4));

        sync.reset();
        assert_eq!(sync.sample_count(), 0);
        assert_eq!(sync.offset_ms(), None);
    }
}
