//! Cross Control: Local wireless web remote & queue controller.
//!
//! Starts a background HTTP and WebSocket server on the local LAN (default port 7474)
//! with 4-digit PIN pairing. Mobile devices on the same Wi-Fi can scan a QR code or
//! visit `http://<ip>:7474` to control playback, track scrubbing, volume, queue
//! navigation, and track liking in real time.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

/// Default port for BitChord Connect.
pub const DEFAULT_PORT: u16 = 7474;

/// A single track entry in the live Cross Control queue snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectQueueItem {
    pub index: usize,
    pub title: String,
    pub artist: String,
    pub current: bool,
}

/// Commands dispatched from mobile web remotes to BitChord PC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ConnectCmd {
    TogglePlay,
    Next,
    Prev,
    Seek { position_secs: f32 },
    SetVolume { volume: f32 },
    ToggleMute,
    ToggleLike,
    ToggleShuffle,
    ToggleRepeat,
    PlayQueueIndex { index: usize },
    RemoveQueueIndex { index: usize },
    ClearQueue,
}

/// Real-time player state broadcast to connected mobile clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectPlayerState {
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
    pub position_secs: f32,
    pub duration_secs: f32,
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    pub liked: bool,
    pub shuffle: bool,
    pub repeat: bool,
    #[serde(default)]
    pub queue: Vec<ConnectQueueItem>,
}

impl Default for ConnectPlayerState {
    fn default() -> Self {
        Self {
            playing: false,
            title: "Nothing playing".into(),
            artist: "BitChord".into(),
            album: None,
            cover_url: None,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: 1.0,
            muted: false,
            liked: false,
            shuffle: false,
            repeat: false,
            queue: Vec::new(),
        }
    }
}

/// Cross Control background server handle.
pub struct ConnectServer {
    cmd_rx: Receiver<ConnectCmd>,
    state_tx: broadcast::Sender<ConnectPlayerState>,
    running: Arc<AtomicBool>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    client_count: Arc<AtomicUsize>,
    latest_state: Arc<std::sync::RwLock<ConnectPlayerState>>,
    lan_ip: IpAddr,
    port: u16,
    url: String,
    pin: String,
}

impl ConnectServer {
    /// Attempt to determine the machine's primary LAN IP.
    pub fn get_local_ip() -> Option<IpAddr> {
        let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect("8.8.8.8:80").ok()?;
        let ip = socket.local_addr().ok()?.ip();
        if ip.is_loopback() || ip.is_unspecified() {
            None
        } else {
            Some(ip)
        }
    }

    /// Start the BitChord Connect server on the specified port.
    pub fn start(port: u16) -> Option<Self> {
        let addr = SocketAddr::from(([0, 0, 0, 0], port));
        let std_listener = std::net::TcpListener::bind(addr).ok()?;
        std_listener.set_nonblocking(true).ok()?;

        let lan_ip = Self::get_local_ip().unwrap_or(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
        let pin = generate_pin();
        let url = format!("http://{lan_ip}:{port}/?pin={pin}");
        let rate_limiter = Arc::new(PinRateLimiter::default());
        let tokens = Arc::new(std::sync::RwLock::new(std::collections::HashMap::<String, std::time::Instant>::new()));

        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (state_tx, _) = broadcast::channel(32);
        let running = Arc::new(AtomicBool::new(true));
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let client_count = Arc::new(AtomicUsize::new(0));

        let srv_running = Arc::clone(&running);
        let srv_clients = Arc::clone(&client_count);
        let srv_state_tx = state_tx.clone();
        let srv_latest_state = Arc::new(std::sync::RwLock::new(ConnectPlayerState::default()));
        let srv_latest_writer = Arc::clone(&srv_latest_state);
        let srv_latest_for_thread = Arc::clone(&srv_latest_state);

        // Keep latest state cached for immediate delivery to freshly connected clients.
        let mut cache_rx = state_tx.subscribe();
        std::thread::Builder::new()
            .name("connect-cache".into())
            .spawn(move || {
                loop {
                    match cache_rx.blocking_recv() {
                        Ok(st) => {
                            if let Ok(mut lock) = srv_latest_writer.write() {
                                *lock = st;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            })
            .ok();

        let log_url = url.clone();
        let srv_pin = Arc::new(pin.clone());
        let srv_pin_for_thread = Arc::clone(&srv_pin);
        let srv_rl = Arc::clone(&rate_limiter);
        let srv_tokens = Arc::clone(&tokens);
        let serve = async move {
            let listener = match TcpListener::from_std(std_listener) {
                Ok(l) => l,
                Err(e) => {
                    log::error!("failed to convert std listener for BitChord Connect: {e}");
                    return;
                }
            };
            log::info!("BitChord Connect running at {log_url}");

            while srv_running.load(Ordering::Relaxed) {
                let (stream, peer) = tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    res = listener.accept() => match res {
                        Ok(res) => res,
                        Err(e) => {
                            if !srv_running.load(Ordering::Relaxed) {
                                break;
                            }
                            log::debug!("accept error in connect: {e}");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    }
                };

                let srv_running_conn = Arc::clone(&srv_running);
                let cmd_tx_conn = cmd_tx.clone();
                let state_tx_conn = srv_state_tx.clone();
                let client_count_conn = Arc::clone(&srv_clients);
                let latest_state_conn = Arc::clone(&srv_latest_for_thread);
                let pin_conn = Arc::clone(&srv_pin_for_thread);
                let rl_conn = Arc::clone(&srv_rl);
                let tokens_conn = Arc::clone(&srv_tokens);

                tokio::spawn(async move {
                    handle_connection(
                        stream,
                        peer,
                        srv_running_conn,
                        cmd_tx_conn,
                        state_tx_conn,
                        client_count_conn,
                        latest_state_conn,
                        pin_conn,
                        rl_conn,
                        tokens_conn,
                    )
                    .await;
                });
            }
        };
        if let Some(handle) = crate::backend::runtime_handle() {
            handle.spawn(serve);
        } else {
            std::thread::Builder::new()
                .name("bitchord-cross-control".into())
                .spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                        rt.block_on(serve);
                    }
                })
                .ok();
        }

        let mdns_running = Arc::clone(&running);
        if let IpAddr::V4(v4) = lan_ip
            && !v4.is_loopback()
        {
            mdns::spawn(mdns_running, v4, port);
        }

        Some(Self {
            cmd_rx,
            state_tx,
            running,
            shutdown_tx,
            client_count,
            latest_state: srv_latest_state,
            lan_ip,
            port,
            url,
            pin,
        })
    }

    pub fn cmd_rx(&self) -> &Receiver<ConnectCmd> {
        &self.cmd_rx
    }

    pub fn send_state(&self, state: ConnectPlayerState) {
        if let Ok(mut lock) = self.latest_state.write() {
            *lock = state.clone();
        }
        let _ = self.state_tx.send(state);
    }

    pub fn client_count(&self) -> usize {
        self.client_count.load(Ordering::Relaxed)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn lan_ip(&self) -> IpAddr {
        self.lan_ip
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// Generate an egui-compatible ColorImage texture representing the QR code for pairing.
    pub fn qr_image(&self) -> Option<egui::ColorImage> {
        generate_qr_image(&self.url)
    }
}

impl Drop for ConnectServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.running.store(false, Ordering::Relaxed);
    }
}

/// Generates an egui::ColorImage QR code for a given URL string.
pub fn generate_qr_image(url: &str) -> Option<egui::ColorImage> {
    use qrcode::{Color, QrCode};
    let code = QrCode::new(url.as_bytes()).ok()?;
    let width = code.width();
    let border = 2; // quiet zone in pixels
    let total_size = width + border * 2;
    let mut pixels = vec![egui::Color32::WHITE; total_size * total_size];

    let colors = code.to_colors();
    for y in 0..width {
        for x in 0..width {
            let color = match colors[y * width + x] {
                Color::Dark => egui::Color32::from_rgb(18, 18, 24),
                Color::Light => egui::Color32::WHITE,
            };
            pixels[(y + border) * total_size + (x + border)] = color;
        }
    }

    Some(egui::ColorImage::new([total_size, total_size], pixels))
}

fn query_param<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    let query = path.split_once('?')?.1;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

pub(crate) fn csprng_bytes(buf: &mut [u8]) {
    #[cfg(windows)]
    {
        use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
        let status = unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if status.is_ok() {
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
    // Last-resort fallback only if OS CSPRNG is somehow unavailable
    use std::hash::{BuildHasher, Hasher};
    for chunk in buf.chunks_mut(8) {
        let w = std::collections::hash_map::RandomState::new().build_hasher().finish().to_le_bytes();
        chunk.copy_from_slice(&w[..chunk.len()]);
    }
}

fn generate_pin() -> String {
    let mut b = [0u8; 4];
    csprng_bytes(&mut b);
    let n = u32::from_le_bytes(b);
    format!("{:04}", 1000 + (n % 9000))
}

fn generate_bearer_token() -> String {
    let mut b = [0u8; 32];
    csprng_bytes(&mut b);
    let mut out = String::with_capacity(64);
    for byte in b {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

const MAX_HEADER_BYTES: usize = 16 * 1024;
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct PinRateLimiter {
    attempts: std::sync::Mutex<std::collections::HashMap<IpAddr, (u32, std::time::Instant)>>,
}

impl PinRateLimiter {
    const MAX_FAILURES: u32 = 5;
    const WINDOW: Duration = Duration::from_secs(60);
    const MAX_TRACKED_IPS: usize = 256;

    fn is_blocked(&self, ip: IpAddr) -> bool {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(count, since)) = map.get(&ip) {
            if since.elapsed() >= Self::WINDOW {
                map.remove(&ip);
                return false;
            }
            return count >= Self::MAX_FAILURES;
        }
        false
    }

    fn record_failure(&self, ip: IpAddr) {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= Self::MAX_TRACKED_IPS {
            map.retain(|_, (_, since)| since.elapsed() < Self::WINDOW);
            if map.len() >= Self::MAX_TRACKED_IPS
                && let Some(oldest) = map.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| *k)
            {
                map.remove(&oldest);
            }
        }
        let entry = map.entry(ip).or_insert((0, std::time::Instant::now()));
        if entry.1.elapsed() >= Self::WINDOW {
            *entry = (1, std::time::Instant::now());
        } else {
            entry.0 = entry.0.saturating_add(1);
        }
    }

    fn clear(&self, ip: IpAddr) {
        self.attempts.lock().unwrap_or_else(|e| e.into_inner()).remove(&ip);
    }
}

const TOKEN_TTL: Duration = Duration::from_secs(24 * 3600);
const MAX_TOKENS: usize = 64;

fn token_valid(tokens: &std::sync::RwLock<std::collections::HashMap<String, std::time::Instant>>, tok: &str) -> bool {
    let map = tokens.read().unwrap_or_else(|e| e.into_inner());
    map.get(tok).is_some_and(|t| t.elapsed() < TOKEN_TTL)
}

fn store_token(tokens: &std::sync::RwLock<std::collections::HashMap<String, std::time::Instant>>, tok: String) {
    let mut map = tokens.write().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, t| t.elapsed() < TOKEN_TTL);
    if map.len() >= MAX_TOKENS
        && let Some(oldest) = map.iter().min_by_key(|(_, t)| *t).map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
    map.insert(tok, std::time::Instant::now());
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let header_block = head.split("\r\n\r\n").next().or_else(|| head.split("\n\n").next()).unwrap_or(head);
    header_block.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn ws_origin_allowed(head: &str) -> bool {
    let Some(origin) = header_value(head, "origin") else {
        // Non-browser clients (e.g. native mobile) omit Origin.
        return true;
    };
    let Some(host) = header_value(head, "host") else {
        return false;
    };
    url::Url::parse(origin).ok().is_some_and(|u| {
        let Some(oh) = u.host_str() else { return false };
        let origin_host_port = match u.port() {
            Some(p) => format!("{oh}:{p}"),
            None => match u.scheme() {
                "https" => format!("{oh}:443"),
                "http" => format!("{oh}:80"),
                _ => oh.to_owned(),
            },
        };
        origin_host_port.eq_ignore_ascii_case(host)
    })
}

fn has_ws_upgrade_header(head: &str) -> bool {
    header_value(head, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    running: Arc<AtomicBool>,
    cmd_tx: Sender<ConnectCmd>,
    state_tx: broadcast::Sender<ConnectPlayerState>,
    client_count: Arc<AtomicUsize>,
    latest_state: Arc<std::sync::RwLock<ConnectPlayerState>>,
    pin: Arc<String>,
    rate_limiter: Arc<PinRateLimiter>,
    tokens: Arc<std::sync::RwLock<std::collections::HashMap<String, std::time::Instant>>>,
) {
    let mut peek_buf = vec![0u8; MAX_HEADER_BYTES];
    let mut n = 0;
    let mut prev_n = 0;
    let mut backoff_ms = 25u64;
    let peek_res = tokio::time::timeout(REQUEST_DEADLINE, async {
        loop {
            if stream.readable().await.is_err() {
                break;
            }
            match stream.peek(&mut peek_buf).await {
                Ok(bytes) if bytes > 0 => {
                    n = bytes;
                    let s = String::from_utf8_lossy(&peek_buf[..n]);
                    if s.contains("\r\n\r\n") || s.contains("\n\n") || n >= MAX_HEADER_BYTES {
                        break;
                    }
                    if bytes == prev_n {
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        backoff_ms = (backoff_ms * 2).min(200);
                    } else {
                        backoff_ms = 25;
                    }
                    prev_n = bytes;
                }
                _ => break,
            }
        }
    })
    .await;
    if peek_res.is_err() || n == 0 {
        return;
    }
    let peek_str = String::from_utf8_lossy(&peek_buf[..n]);

    let is_ws = has_ws_upgrade_header(&peek_str);

    if is_ws {
        if !ws_origin_allowed(&peek_str) {
            let mut drain = [0u8; 4096];
            while stream.try_read(&mut drain).unwrap_or(0) > 0 {}
            let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
            return;
        }
        let req_path = peek_str
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        if rate_limiter.is_blocked(peer.ip()) {
            let mut drain = [0u8; 4096];
            while stream.try_read(&mut drain).unwrap_or(0) > 0 {}
            let resp = "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
            return;
        }
        let bearer = header_value(&peek_str, "authorization")
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .map(str::trim);
        let token_ok = bearer.is_some_and(|t| token_valid(&tokens, t))
            || query_param(req_path, "token").is_some_and(|t| token_valid(&tokens, t));
        let pin_ok = query_param(req_path, "pin") == Some(pin.as_str());
        if !token_ok && !pin_ok {
            rate_limiter.record_failure(peer.ip());
            let mut drain = [0u8; 4096];
            while stream.try_read(&mut drain).unwrap_or(0) > 0 {}
            let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
            return;
        }
        rate_limiter.clear(peer.ip());
        match tokio_tungstenite::accept_async(stream).await {
            Ok(ws_stream) => {
                client_count.fetch_add(1, Ordering::Relaxed);
                log::debug!("Cross Control: mobile peer {peer} connected via WS");
                handle_ws_client(ws_stream, running, cmd_tx, state_tx, latest_state).await;
                client_count.fetch_sub(1, Ordering::Relaxed);
                log::debug!("Cross Control: mobile peer {peer} disconnected");
            }
            Err(e) => {
                log::debug!("WebSocket handshake failed with {peer}: {e}");
            }
        }
    } else {
        // Handle regular HTTP GET/POST requests under a shared deadline.
        let _ = tokio::time::timeout(
            REQUEST_DEADLINE,
            handle_http_client(&mut stream, peer.ip(), &peek_str, cmd_tx, latest_state, &pin, &rate_limiter, &tokens),
        )
        .await;
    }
}

async fn handle_ws_client(
    ws_stream: tokio_tungstenite::WebSocketStream<TcpStream>,
    running: Arc<AtomicBool>,
    cmd_tx: Sender<ConnectCmd>,
    state_tx: broadcast::Sender<ConnectPlayerState>,
    latest_state: Arc<std::sync::RwLock<ConnectPlayerState>>,
) {
    let (mut ws_sink, mut ws_source) = ws_stream.split();
    let mut state_rx = state_tx.subscribe();

    // Send initial state immediately.
    let init_state = latest_state.read().map(|l| l.clone()).unwrap_or_default();
    if let Ok(json) = serde_json::to_string(&init_state) {
        let _ = ws_sink.send(Message::Text(json.into())).await;
    }

    loop {
        if !running.load(Ordering::Relaxed) {
            break;
        }

        tokio::select! {
            msg = ws_source.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(cmd) = serde_json::from_str::<ConnectCmd>(&text) {
                            let _ = cmd_tx.send(cmd);
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = ws_sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
            res = state_rx.recv() => {
                match res {
                    Ok(state) => {
                        if let Ok(json) = serde_json::to_string(&state)
                            && ws_sink.send(Message::Text(json.into())).await.is_err() {
                                break;
                            }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_http_client(
    stream: &mut TcpStream,
    peer_ip: IpAddr,
    peek_str: &str,
    cmd_tx: Sender<ConnectCmd>,
    latest_state: Arc<std::sync::RwLock<ConnectPlayerState>>,
    pin: &str,
    rate_limiter: &PinRateLimiter,
    tokens: &std::sync::RwLock<std::collections::HashMap<String, std::time::Instant>>,
) {
    let mut lines = peek_str.lines();
    let first_line = lines.next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    let route = path.split('?').next().unwrap_or("/");

    let bearer = peek_str
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("authorization").then(|| v.trim())
        })
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim);

    let check_pin = |path: &str| -> Result<(), String> {
        if rate_limiter.is_blocked(peer_ip) {
            let resp = "{\"error\":\"too many failed attempts, try again later\"}";
            return Err(format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp.len(),
                resp
            ));
        }
        if query_param(path, "pin") != Some(pin) {
            rate_limiter.record_failure(peer_ip);
            let resp = "{\"error\":\"invalid pin\"}";
            return Err(format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp.len(),
                resp
            ));
        }
        rate_limiter.clear(peer_ip);
        Ok(())
    };

    let check_auth = |path: &str| -> Result<(), String> {
        let token_ok = bearer
            .or_else(|| query_param(path, "token"))
            .is_some_and(|t| token_valid(tokens, t));
        if token_ok {
            return Ok(());
        }
        check_pin(path)
    };

    let response = match (method, route) {
        ("GET", "/") | ("GET", "/index.html") => {
            let html = INDEX_HTML;
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                html.len(),
                html
            )
        }
        ("GET", "/manifest.json") => {
            let manifest = MANIFEST_JSON;
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/manifest+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                manifest.len(),
                manifest
            )
        }
        ("POST", "/connect/pair") | ("GET", "/api/auth") => {
            let body = peek_str.split_once("\r\n\r\n").or_else(|| peek_str.split_once("\n\n")).map(|(_, b)| b).unwrap_or("");
            let body_pin = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("pin").and_then(|p| p.as_str()).map(str::to_owned));
            let pin_result = if let Some(bp) = body_pin {
                if rate_limiter.is_blocked(peer_ip) {
                    Err("HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned())
                } else if bp == *pin {
                    rate_limiter.clear(peer_ip);
                    Ok(())
                } else {
                    rate_limiter.record_failure(peer_ip);
                    Err("HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned())
                }
            } else {
                check_pin(path)
            };
            match pin_result {
                Ok(()) => {
                    let tok = generate_bearer_token();
                    store_token(tokens, tok.clone());
                    let resp = format!("{{\"ok\":true,\"token\":\"{tok}\"}}");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    )
                }
                Err(err_resp) => err_resp,
            }
        }
        ("GET", "/api/state") => match check_auth(path) {
            Err(err_resp) => err_resp,
            Ok(()) => {
                let state = latest_state.read().map(|l| l.clone()).unwrap_or_default();
                let json = serde_json::to_string(&state).unwrap_or_else(|_| "{}".into());
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json.len(),
                    json
                )
            }
        },
        ("POST", "/api/cmd") => match check_auth(path) {
            Err(err_resp) => err_resp,
            Ok(()) => {
                let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
                let params: std::collections::HashMap<_, _> = query
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .map(|(k, v)| (k.to_ascii_lowercase(), v))
                    .collect();

                let action = params.get("action").copied().unwrap_or("");
                let handled = match action {
                    "toggle" | "toggle_play" => {
                        let _ = cmd_tx.send(ConnectCmd::TogglePlay);
                        true
                    }
                    "next" => {
                        let _ = cmd_tx.send(ConnectCmd::Next);
                        true
                    }
                    "prev" => {
                        let _ = cmd_tx.send(ConnectCmd::Prev);
                        true
                    }
                    "seek" => {
                        let pos_str = params.get("pos").or_else(|| params.get("position_secs"));
                        if let Some(pos) = pos_str.and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()) {
                            let _ = cmd_tx.send(ConnectCmd::Seek { position_secs: pos });
                            true
                        } else {
                            false
                        }
                    }
                    "volume" | "set_volume" => {
                        let vol_str = params.get("val").or_else(|| params.get("volume"));
                        if let Some(vol) = vol_str.and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()) {
                            let _ = cmd_tx.send(ConnectCmd::SetVolume { volume: vol });
                            true
                        } else {
                            false
                        }
                    }
                    "mute" | "toggle_mute" => {
                        let _ = cmd_tx.send(ConnectCmd::ToggleMute);
                        true
                    }
                    "like" | "toggle_like" => {
                        let _ = cmd_tx.send(ConnectCmd::ToggleLike);
                        true
                    }
                    "shuffle" | "toggle_shuffle" => {
                        let _ = cmd_tx.send(ConnectCmd::ToggleShuffle);
                        true
                    }
                    "repeat" | "toggle_repeat" => {
                        let _ = cmd_tx.send(ConnectCmd::ToggleRepeat);
                        true
                    }
                    "play_queue_index" => {
                        if let Some(index) = params.get("index").and_then(|v| v.parse::<usize>().ok()) {
                            let _ = cmd_tx.send(ConnectCmd::PlayQueueIndex { index });
                            true
                        } else {
                            false
                        }
                    }
                    "remove_queue_index" => {
                        if let Some(index) = params.get("index").and_then(|v| v.parse::<usize>().ok()) {
                            let _ = cmd_tx.send(ConnectCmd::RemoveQueueIndex { index });
                            true
                        } else {
                            false
                        }
                    }
                    "clear_queue" => {
                        let _ = cmd_tx.send(ConnectCmd::ClearQueue);
                        true
                    }
                    _ => false,
                };

                if handled {
                    let resp = "{\"ok\":true}";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    )
                } else {
                    let resp = "{\"error\":\"unsupported action\"}";
                    format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    )
                }
            }
        },
        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
    };

    // Drain the peeked HTTP request from the socket receive buffer so closing the
    // connection sends a clean TCP FIN instead of a Windows Winsock TCP RST.
    let mut drain = vec![0u8; peek_str.len().min(MAX_HEADER_BYTES)];
    let _ = stream.read(&mut drain).await;
    let mut extra = [0u8; 1024];
    while stream.try_read(&mut extra).unwrap_or(0) > 0 {}

    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

const MANIFEST_JSON: &str = r###"{
  "name": "BitChord Cross Control",
  "short_name": "Cross Control",
  "start_url": "/",
  "display": "standalone",
  "background_color": "#09090b",
  "theme_color": "#9333ea"
}"###;

const INDEX_HTML: &str = r###"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0, maximum-scale=1.0, user-scalable=no, viewport-fit=cover">
  <meta name="apple-mobile-web-app-capable" content="yes">
  <meta name="apple-mobile-web-app-status-bar-style" content="black-translucent">
  <meta name="theme-color" content="#09090b">
  <title>BitChord Cross Control</title>
  <link rel="manifest" href="/manifest.json">
  <style>
    :root {
      --bg: #09090b;
      --card-bg: rgba(24, 24, 27, 0.75);
      --card-border: rgba(255, 255, 255, 0.1);
      --accent: #a855f7;
      --accent-glow: rgba(168, 85, 247, 0.35);
      --text: #f4f4f5;
      --text-dim: #a1a1aa;
      --text-faint: #71717a;
      --liked: #f43f5e;
      --liked-glow: rgba(244, 63, 94, 0.4);
    }
    * {
      box-sizing: border-box;
      margin: 0;
      padding: 0;
      -webkit-tap-highlight-color: transparent;
      user-select: none;
      -webkit-user-select: none;
    }
    body {
      background: var(--bg);
      color: var(--text);
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
      min-height: 100vh;
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: space-between;
      padding: env(safe-area-inset-top, 16px) 20px env(safe-area-inset-bottom, 24px) 20px;
      overflow-x: hidden;
    }
    .header {
      width: 100%;
      max-width: 420px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      padding: 12px 4px;
    }
    .brand {
      display: flex;
      align-items: center;
      gap: 8px;
      font-weight: 700;
      font-size: 1.1rem;
      letter-spacing: -0.3px;
    }
    .brand svg {
      width: 22px;
      height: 22px;
      fill: var(--accent);
    }
    .badge {
      display: flex;
      align-items: center;
      gap: 6px;
      font-size: 0.75rem;
      padding: 4px 10px;
      border-radius: 999px;
      background: rgba(255, 255, 255, 0.06);
      border: 1px solid var(--card-border);
      color: var(--text-dim);
    }
    .badge-dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: #10b981;
      box-shadow: 0 0 8px #10b981;
    }
    .badge.offline .badge-dot {
      background: #f59e0b;
      box-shadow: 0 0 8px #f59e0b;
    }
    .player-card {
      width: 100%;
      max-width: 420px;
      display: flex;
      flex-direction: column;
      align-items: center;
      gap: 20px;
      padding: 10px 0;
    }
    .art-container {
      position: relative;
      width: 280px;
      height: 280px;
      max-width: 75vw;
      max-height: 75vw;
      border-radius: 20px;
      overflow: hidden;
      background: #18181b;
      box-shadow: 0 16px 36px rgba(0, 0, 0, 0.5), 0 0 30px var(--accent-glow);
      transition: box-shadow 0.3s ease, transform 0.2s ease;
    }
    .art-container img {
      width: 100%;
      height: 100%;
      object-fit: cover;
      display: block;
    }
    .art-fallback {
      width: 100%;
      height: 100%;
      display: flex;
      align-items: center;
      justify-content: center;
      background: linear-gradient(135deg, #18181b 0%, #27272a 100%);
    }
    .art-fallback svg {
      width: 64px;
      height: 64px;
      fill: #52525b;
    }
    .track-meta {
      width: 100%;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      padding: 0 4px;
    }
    .track-titles {
      overflow: hidden;
      display: flex;
      flex-direction: column;
      gap: 4px;
    }
    .track-title {
      font-size: 1.35rem;
      font-weight: 700;
      letter-spacing: -0.4px;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .track-artist {
      font-size: 1rem;
      color: var(--text-dim);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .like-btn {
      background: transparent;
      border: none;
      outline: none;
      cursor: pointer;
      padding: 8px;
      display: flex;
      align-items: center;
      justify-content: center;
      color: var(--text-dim);
      transition: transform 0.15s cubic-bezier(0.175, 0.885, 0.32, 1.275), color 0.2s ease;
    }
    .like-btn:active {
      transform: scale(0.85);
    }
    .like-btn svg {
      width: 28px;
      height: 28px;
      fill: none;
      stroke: currentColor;
      stroke-width: 2.2;
      transition: all 0.2s ease;
    }
    .like-btn.liked {
      color: var(--liked);
    }
    .like-btn.liked svg {
      fill: var(--liked);
      filter: drop-shadow(0 0 10px var(--liked-glow));
    }
    .scrub-container {
      width: 100%;
      display: flex;
      flex-direction: column;
      gap: 6px;
    }
    .scrub-bar {
      position: relative;
      width: 100%;
      height: 16px;
      display: flex;
      align-items: center;
      cursor: pointer;
      touch-action: none;
    }
    .scrub-track {
      position: absolute;
      left: 0;
      right: 0;
      height: 6px;
      border-radius: 999px;
      background: rgba(255, 255, 255, 0.12);
      overflow: hidden;
    }
    .scrub-fill {
      position: absolute;
      left: 0;
      top: 0;
      bottom: 0;
      width: 0%;
      background: linear-gradient(90deg, var(--accent), #d946ef);
      border-radius: 999px;
    }
    .scrub-thumb {
      position: absolute;
      top: 50%;
      left: 0%;
      width: 14px;
      height: 14px;
      border-radius: 50%;
      background: #ffffff;
      transform: translate(-50%, -50%);
      box-shadow: 0 0 10px rgba(0, 0, 0, 0.6);
      transition: transform 0.1s ease;
    }
    .scrub-bar:active .scrub-thumb {
      transform: translate(-50%, -50%) scale(1.3);
    }
    .time-row {
      display: flex;
      justify-content: space-between;
      font-size: 0.8rem;
      color: var(--text-faint);
      font-variant-numeric: tabular-nums;
    }
    .controls-row {
      width: 100%;
      display: flex;
      align-items: center;
      justify-content: space-between;
      padding: 6px 0;
    }
    .ctrl-btn {
      background: transparent;
      border: none;
      outline: none;
      cursor: pointer;
      color: var(--text);
      display: flex;
      align-items: center;
      justify-content: center;
      width: 48px;
      height: 48px;
      border-radius: 50%;
      transition: transform 0.1s ease, color 0.15s ease, background 0.15s ease;
    }
    .ctrl-btn:active {
      transform: scale(0.88);
      background: rgba(255, 255, 255, 0.08);
    }
    .ctrl-btn svg {
      width: 24px;
      height: 24px;
      fill: currentColor;
    }
    .ctrl-btn.active {
      color: var(--accent);
    }
    .play-btn {
      width: 68px;
      height: 68px;
      background: linear-gradient(135deg, #a855f7 0%, #ec4899 100%);
      color: #ffffff;
      box-shadow: 0 8px 24px var(--accent-glow);
    }
    .play-btn:active {
      transform: scale(0.92);
      box-shadow: 0 4px 12px var(--accent-glow);
    }
    .play-btn svg {
      width: 30px;
      height: 30px;
    }
    .volume-container {
      width: 100%;
      max-width: 420px;
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 10px 16px;
      background: var(--card-bg);
      border: 1px solid var(--card-border);
      border-radius: 16px;
      backdrop-filter: blur(16px);
      -webkit-backdrop-filter: blur(16px);
    }
    .vol-icon {
      color: var(--text-dim);
      display: flex;
      align-items: center;
      cursor: pointer;
    }
    .vol-icon svg {
      width: 20px;
      height: 20px;
      fill: currentColor;
    }
    .vol-slider {
      flex: 1;
      -webkit-appearance: none;
      appearance: none;
      height: 6px;
      border-radius: 999px;
      background: rgba(255, 255, 255, 0.14);
      outline: none;
    }
    .vol-slider::-webkit-slider-thumb {
      -webkit-appearance: none;
      width: 16px;
      height: 16px;
      border-radius: 50%;
      background: #ffffff;
      cursor: pointer;
      box-shadow: 0 0 6px rgba(0,0,0,0.5);
    }
    .vol-slider::-moz-range-thumb {
      width: 16px;
      height: 16px;
      border-radius: 50%;
      background: #ffffff;
      cursor: pointer;
      border: none;
    }
    .queue-card {
      width: 100%;
      max-width: 420px;
      margin-top: 12px;
      background: var(--card-bg);
      border: 1px solid var(--card-border);
      border-radius: 16px;
      padding: 12px 14px;
      backdrop-filter: blur(16px);
      -webkit-backdrop-filter: blur(16px);
    }
    .queue-header {
      display: flex;
      justify-content: space-between;
      align-items: center;
      margin-bottom: 8px;
      font-size: 0.82rem;
      font-weight: 700;
      text-transform: uppercase;
      letter-spacing: 0.06em;
      color: var(--text-dim);
    }
    .queue-list {
      max-height: 220px;
      overflow-y: auto;
      display: flex;
      flex-direction: column;
      gap: 4px;
    }
    .queue-row {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      padding: 8px 10px;
      border-radius: 10px;
      cursor: pointer;
      transition: background 0.15s ease;
    }
    .queue-row:hover {
      background: rgba(255, 255, 255, 0.06);
    }
    .queue-row.current {
      background: rgba(168, 85, 247, 0.16);
      border: 1px solid rgba(168, 85, 247, 0.35);
    }
    .queue-meta {
      min-width: 0;
      flex: 1;
    }
    .queue-title {
      font-size: 0.9rem;
      font-weight: 600;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .queue-artist {
      font-size: 0.76rem;
      color: var(--text-dim);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .queue-rm {
      background: transparent;
      border: none;
      color: var(--text-dim);
      font-size: 1rem;
      padding: 4px 8px;
      cursor: pointer;
    }
    .pin-overlay {
      position: fixed;
      inset: 0;
      background: rgba(9, 9, 11, 0.92);
      backdrop-filter: blur(20px);
      display: none;
      align-items: center;
      justify-content: center;
      z-index: 50;
      padding: 24px;
    }
    .pin-overlay.open {
      display: flex;
    }
    .pin-box {
      width: 100%;
      max-width: 320px;
      background: #141418;
      border: 1px solid rgba(255, 255, 255, 0.12);
      border-radius: 20px;
      padding: 24px;
      text-align: center;
    }
    .pin-input {
      width: 100%;
      margin: 14px 0 10px;
      padding: 12px;
      border-radius: 12px;
      border: 1px solid rgba(255, 255, 255, 0.16);
      background: rgba(255, 255, 255, 0.06);
      color: #fff;
      font-size: 1.4rem;
      letter-spacing: 0.35em;
      text-align: center;
      outline: none;
    }
    .pin-btn {
      width: 100%;
      padding: 12px;
      border-radius: 12px;
      border: none;
      background: linear-gradient(135deg, #a855f7 0%, #ec4899 100%);
      color: #fff;
      font-weight: 700;
      font-size: 0.95rem;
      cursor: pointer;
    }
    .pin-err {
      color: #f87171;
      font-size: 0.8rem;
      min-height: 18px;
      margin-top: 8px;
    }
  </style>
</head>
<body>

  <header class="header">
    <div class="brand">
      <svg viewBox="0 0 24 24"><path d="M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z"/></svg>
      <span>Cross Control</span>
    </div>
    <div id="conn-badge" class="badge">
      <div class="badge-dot"></div>
      <span id="conn-text">Connected</span>
    </div>
  </header>

  <main class="player-card">
    <div class="art-container">
      <img id="cover-img" src="" alt="Album Art" style="display: none;">
      <div id="cover-fallback" class="art-fallback">
        <svg viewBox="0 0 24 24"><path d="M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z"/></svg>
      </div>
    </div>

    <div class="track-meta">
      <div class="track-titles">
        <div id="track-title" class="track-title">Cross Control</div>
        <div id="track-artist" class="track-artist">Ready to play</div>
      </div>
      <button id="like-btn" class="like-btn" aria-label="Like song">
        <svg viewBox="0 0 24 24"><path d="M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35z"/></svg>
      </button>
    </div>

    <div class="scrub-container">
      <div id="scrub-bar" class="scrub-bar">
        <div class="scrub-track">
          <div id="scrub-fill" class="scrub-fill"></div>
        </div>
        <div id="scrub-thumb" class="scrub-thumb"></div>
      </div>
      <div class="time-row">
        <span id="time-cur">0:00</span>
        <span id="time-dur">0:00</span>
      </div>
    </div>

    <div class="controls-row">
      <button id="shuffle-btn" class="ctrl-btn" aria-label="Shuffle">
        <svg viewBox="0 0 24 24"><path d="M10.59 9.17L5.41 4 4 5.41l5.17 5.17 1.42-1.41zM14.5 4l2.04 2.04L4 18.59 5.41 20 17.96 7.46 20 9.5V4h-5.5zm.33 9.41l-1.41 1.41 3.13 3.13L14.5 20H20v-5.5l-2.04 2.04-3.13-3.13z"/></svg>
      </button>

      <button id="prev-btn" class="ctrl-btn" aria-label="Previous">
        <svg viewBox="0 0 24 24"><path d="M6 6h2v12H6zm3.5 6l8.5 6V6z"/></svg>
      </button>

      <button id="play-btn" class="ctrl-btn play-btn" aria-label="Play or Pause">
        <svg id="play-icon" viewBox="0 0 24 24"><path d="M8 5v14l11-7z"/></svg>
        <svg id="pause-icon" viewBox="0 0 24 24" style="display: none;"><path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z"/></svg>
      </button>

      <button id="next-btn" class="ctrl-btn" aria-label="Next">
        <svg viewBox="0 0 24 24"><path d="M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z"/></svg>
      </button>

      <button id="repeat-btn" class="ctrl-btn" aria-label="Repeat">
        <svg viewBox="0 0 24 24"><path d="M7 7h10v3l4-4-4-4v3H5v6h2V7zm10 10H7v-3l-4 4 4 4v-3h12v-6h-2v4z"/></svg>
      </button>
    </div>
  </main>

  <footer class="volume-container">
    <div id="mute-btn" class="vol-icon">
      <svg id="vol-high" viewBox="0 0 24 24"><path d="M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z"/></svg>
    </div>
    <input id="vol-slider" class="vol-slider" type="range" min="0" max="1" step="0.01" value="1">
  </footer>

  <section class="queue-card" id="queue-card" style="display: none;">
    <div class="queue-header">
      <span>Up Next</span>
      <span id="queue-count">0 tracks</span>
    </div>
    <div id="queue-list" class="queue-list"></div>
  </section>

  <div id="pin-overlay" class="pin-overlay">
    <div class="pin-box">
      <h2 style="font-size:1.15rem;margin-bottom:6px;">Pair Cross Control</h2>
      <p style="font-size:0.84rem;color:#a1a1aa;">Enter the 4-digit pairing PIN shown on your PC.</p>
      <input id="pin-input" class="pin-input" type="tel" maxlength="4" inputmode="numeric" placeholder="••••">
      <button id="pin-submit" class="pin-btn">Connect</button>
      <div id="pin-err" class="pin-err"></div>
    </div>
  </div>

  <script>
    let ws = null;
    const urlParams = new URLSearchParams(window.location.search);
    let pairingPin = urlParams.get('pin') || sessionStorage.getItem('cc_pin') || '';
    if (pairingPin) sessionStorage.setItem('cc_pin', pairingPin);
    let state = {
      playing: false,
      title: "Cross Control",
      artist: "Ready to play",
      album: null,
      cover_url: null,
      position_secs: 0,
      duration_secs: 0,
      volume: 1.0,
      liked: false,
      shuffle: false,
      repeat: false,
      queue: []
    };
    let lastStateTime = performance.now();
    let isScrubbing = false;
    let scrubFraction = 0;

    const haptic = () => { if (window.navigator?.vibrate) window.navigator.vibrate(10); };

    function formatTime(secs) {
      if (!secs || isNaN(secs) || secs < 0) return "0:00";
      const m = Math.floor(secs / 60);
      const s = Math.floor(secs % 60);
      return `${m}:${s < 10 ? '0' : ''}${s}`;
    }

    function renderState() {
      document.getElementById('track-title').textContent = state.title || "Nothing playing";
      document.getElementById('track-artist').textContent = state.artist || "BitChord";

      const coverImg = document.getElementById('cover-img');
      const coverFallback = document.getElementById('cover-fallback');
      if (state.cover_url) {
        coverImg.src = state.cover_url;
        coverImg.style.display = 'block';
        coverFallback.style.display = 'none';
      } else {
        coverImg.style.display = 'none';
        coverFallback.style.display = 'flex';
      }

      document.getElementById('play-icon').style.display = state.playing ? 'none' : 'block';
      document.getElementById('pause-icon').style.display = state.playing ? 'block' : 'none';

      const likeBtn = document.getElementById('like-btn');
      if (state.liked) likeBtn.classList.add('liked');
      else likeBtn.classList.remove('liked');

      const shuffleBtn = document.getElementById('shuffle-btn');
      if (state.shuffle) shuffleBtn.classList.add('active');
      else shuffleBtn.classList.remove('active');

      const repeatBtn = document.getElementById('repeat-btn');
      if (state.repeat) repeatBtn.classList.add('active');
      else repeatBtn.classList.remove('active');

      if (!isScrubbing) {
        updateProgressUI(state.position_secs, state.duration_secs);
      }

      document.getElementById('vol-slider').value = state.muted ? 0 : state.volume;
      document.getElementById('mute-btn').style.opacity = state.muted ? '0.45' : '1';
    }

    function updateProgressUI(pos, dur) {
      document.getElementById('time-cur').textContent = formatTime(pos);
      document.getElementById('time-dur').textContent = formatTime(dur);
      const pct = (dur > 0) ? Math.min(100, Math.max(0, (pos / dur) * 100)) : 0;
      document.getElementById('scrub-fill').style.width = pct + '%';
      document.getElementById('scrub-thumb').style.left = pct + '%';
    }

    function smoothProgressLoop() {
      if (state.playing && !isScrubbing && state.duration_secs > 0) {
        const now = performance.now();
        const delta = (now - lastStateTime) / 1000;
        const interpPos = Math.min(state.duration_secs, state.position_secs + delta);
        updateProgressUI(interpPos, state.duration_secs);
      }
      requestAnimationFrame(smoothProgressLoop);
    }
    requestAnimationFrame(smoothProgressLoop);

    function renderQueue() {
      const card = document.getElementById('queue-card');
      const list = document.getElementById('queue-list');
      const count = document.getElementById('queue-count');
      const items = Array.isArray(state.queue) ? state.queue : [];
      if (!items.length) {
        card.style.display = 'none';
        return;
      }
      card.style.display = 'block';
      count.textContent = `${items.length} track${items.length === 1 ? '' : 's'}`;
      list.innerHTML = '';
      for (const item of items) {
        const row = document.createElement('div');
        row.className = 'queue-row' + (item.current ? ' current' : '');
        const meta = document.createElement('div');
        meta.className = 'queue-meta';
        const title = document.createElement('div');
        title.className = 'queue-title';
        title.textContent = item.title;
        const artist = document.createElement('div');
        artist.className = 'queue-artist';
        artist.textContent = item.artist;
        meta.appendChild(title);
        meta.appendChild(artist);
        row.appendChild(meta);
        const rm = document.createElement('button');
        rm.className = 'queue-rm';
        rm.textContent = '×';
        rm.onclick = (ev) => {
          ev.stopPropagation();
          sendCmd({ cmd: 'remove_queue_index', index: item.index });
        };
        row.appendChild(rm);
        row.onclick = () => sendCmd({ cmd: 'play_queue_index', index: item.index });
        list.appendChild(row);
      }
    }

    function sendCmd(cmdObj) {
      haptic();
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify(cmdObj));
      } else {
        // Fallback to HTTP
        let act = cmdObj.cmd;
        let mut url = `/api/cmd?action=${act}`;
        if (!bearerToken && pairingPin) url += `&pin=${encodeURIComponent(pairingPin)}`;
        if (cmdObj.position_secs !== undefined) url += `&pos=${cmdObj.position_secs}`;
        if (cmdObj.volume !== undefined) url += `&val=${cmdObj.volume}`;
        if (cmdObj.index !== undefined) url += `&index=${cmdObj.index}`;
        const headers = bearerToken ? { 'Authorization': `Bearer ${bearerToken}` } : {};
        fetch(url, { method: 'POST', headers }).catch(() => {});
      }
    }

    function showPinPrompt(errMsg) {
      const ov = document.getElementById('pin-overlay');
      const err = document.getElementById('pin-err');
      ov.classList.add('open');
      err.textContent = errMsg || '';
    }

    let bearerToken = sessionStorage.getItem('cc_token') || '';
    async function ensureToken() {
      if (bearerToken) return true;
      if (!pairingPin) return false;
      try {
        const res = await fetch('/connect/pair', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ pin: pairingPin }),
        });
        if (!res.ok) return false;
        const data = await res.json();
        if (data && data.token) {
          bearerToken = data.token;
          sessionStorage.setItem('cc_token', bearerToken);
          return true;
        }
      } catch (_) {}
      return false;
    }

    async function connectWs() {
      if (!bearerToken && !pairingPin) {
        showPinPrompt('');
        return;
      }
      if (!bearerToken) {
        await ensureToken();
      }
      const badge = document.getElementById('conn-badge');
      const badgeText = document.getElementById('conn-text');
      const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      const authQ = bearerToken ? `token=${encodeURIComponent(bearerToken)}` : `pin=${encodeURIComponent(pairingPin)}`;
      ws = new WebSocket(`${proto}//${window.location.host}/ws?${authQ}`);

      ws.onopen = () => {
        document.getElementById('pin-overlay').classList.remove('open');
        badge.classList.remove('offline');
        badgeText.textContent = 'Connected';
      };

      ws.onmessage = (e) => {
        try {
          const newState = JSON.parse(e.data);
          state = { ...state, ...newState };
          lastStateTime = performance.now();
          renderState();
          renderQueue();
        } catch (_) {}
      };

      ws.onclose = () => {
        badge.classList.add('offline');
        badgeText.textContent = 'Reconnecting...';
        setTimeout(connectWs, 2000);
      };

      ws.onerror = () => {
        ws.close();
      };
    }

    // Touch & scrub bar handlers
    const scrubBar = document.getElementById('scrub-bar');
    function handleScrub(e) {
      const rect = scrubBar.getBoundingClientRect();
      const clientX = e.touches ? e.touches[0].clientX : e.clientX;
      scrubFraction = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
      const pos = scrubFraction * (state.duration_secs || 0);
      updateProgressUI(pos, state.duration_secs);
    }

    scrubBar.addEventListener('mousedown', (e) => {
      isScrubbing = true;
      handleScrub(e);
    });
    window.addEventListener('mousemove', (e) => {
      if (isScrubbing) handleScrub(e);
    });
    window.addEventListener('mouseup', () => {
      if (isScrubbing) {
        isScrubbing = false;
        const targetPos = scrubFraction * (state.duration_secs || 0);
        state.position_secs = targetPos;
        lastStateTime = performance.now();
        sendCmd({ cmd: 'seek', position_secs: targetPos });
      }
    });

    scrubBar.addEventListener('touchstart', (e) => {
      isScrubbing = true;
      handleScrub(e);
    }, { passive: true });
    window.addEventListener('touchmove', (e) => {
      if (isScrubbing) handleScrub(e);
    }, { passive: true });
    window.addEventListener('touchend', () => {
      if (isScrubbing) {
        isScrubbing = false;
        const targetPos = scrubFraction * (state.duration_secs || 0);
        state.position_secs = targetPos;
        lastStateTime = performance.now();
        sendCmd({ cmd: 'seek', position_secs: targetPos });
      }
    });

    // Control buttons
    document.getElementById('play-btn').onclick = () => sendCmd({ cmd: 'toggle_play' });
    document.getElementById('next-btn').onclick = () => sendCmd({ cmd: 'next' });
    document.getElementById('prev-btn').onclick = () => sendCmd({ cmd: 'prev' });
    document.getElementById('like-btn').onclick = () => sendCmd({ cmd: 'toggle_like' });
    document.getElementById('shuffle-btn').onclick = () => sendCmd({ cmd: 'toggle_shuffle' });
    document.getElementById('repeat-btn').onclick = () => sendCmd({ cmd: 'toggle_repeat' });

    // Volume
    const volSlider = document.getElementById('vol-slider');
    volSlider.oninput = (e) => {
      const val = parseFloat(e.target.value);
      state.volume = val;
      state.muted = val <= 0.001;
      sendCmd({ cmd: 'set_volume', volume: val });
    };
    document.getElementById('mute-btn').onclick = () => sendCmd({ cmd: 'toggle_mute' });

    document.getElementById('pin-submit').onclick = async () => {
      const val = document.getElementById('pin-input').value.trim();
      const err = document.getElementById('pin-err');
      err.textContent = '';
      try {
        const res = await fetch('/connect/pair', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ pin: val }),
        });
        if (res.status === 429) {
          err.textContent = 'Too many attempts — wait 60s';
          return;
        }
        if (!res.ok) {
          err.textContent = 'Invalid 4-digit PIN';
          return;
        }
        const data = await res.json();
        pairingPin = val;
        bearerToken = (data && data.token) ? data.token : '';
        sessionStorage.setItem('cc_pin', val);
        if (bearerToken) sessionStorage.setItem('cc_token', bearerToken);
        document.getElementById('pin-overlay').classList.remove('open');
        connectWs();
      } catch (_) {
        err.textContent = 'Could not reach PC';
      }
    };

    connectWs();
    renderState();
    renderQueue();
  </script>
</body>
</html>
"###;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_qr_code_generation() {
        let qr = generate_qr_image("http://192.168.1.100:7474");
        assert!(qr.is_some());
        let img = qr.unwrap();
        assert!(img.size[0] > 0);
        assert_eq!(img.size[0], img.size[1]);
        assert_eq!(img.pixels.len(), img.size[0] * img.size[1]);
    }

    #[test]
    fn test_command_serialization() {
        let cmd = ConnectCmd::Seek {
            position_secs: 42.5,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(json.contains("seek"));
        assert!(json.contains("42.5"));

        let parsed: ConnectCmd = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, cmd);

        let mute_cmd = ConnectCmd::ToggleMute;
        let mute_json = serde_json::to_string(&mute_cmd).unwrap();
        assert_eq!(mute_json, r#"{"cmd":"toggle_mute"}"#);
        let parsed_mute: ConnectCmd = serde_json::from_str(&mute_json).unwrap();
        assert_eq!(mute_cmd, parsed_mute);
    }

    #[test]
    fn test_mdns_announcement_packet_encodes_records() {
        let ip = Ipv4Addr::new(192, 168, 1, 42);
        let pkt = mdns::build_announcement(ip, 7474, 120);
        // Header: ID=0, Flags=0x8400 (QR=1, AA=1), QDCOUNT=0, ANCOUNT=4
        assert!(pkt.len() > 40);
        assert_eq!(&pkt[2..4], &[0x84, 0x00]);
        assert_eq!(u16::from_be_bytes([pkt[4], pkt[5]]), 0);
        assert_eq!(u16::from_be_bytes([pkt[6], pkt[7]]), 4);
        // Contains service label, TXT key, port 7474 (0x1D32), and IPv4 octets
        assert!(pkt.windows(17).any(|w| w == b"_bitchord-connect"));
        assert!(pkt.windows(3).any(|w| w == b"v=1"));
        assert!(pkt.windows(2).any(|w| w == 7474u16.to_be_bytes()));
        assert!(pkt.ends_with(&[192, 168, 1, 42]));
    }

    #[test]
    fn test_mdns_goodbye_uses_zero_ttl() {
        let pkt = mdns::build_announcement(Ipv4Addr::new(10, 0, 0, 5), 7474, 0);
        assert!(pkt.windows(4).any(|w| w == [0, 0, 0, 0]));
    }

    #[test]
    fn test_mdns_query_matching() {
        let mut query = vec![
            0x00, 0x00, // ID
            0x00, 0x00, // Standard query
            0x00, 0x01, // QDCOUNT = 1
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        mdns::write_qname(&mut query, mdns::SERVICE_TYPE);
        query.extend_from_slice(&12u16.to_be_bytes()); // PTR
        query.extend_from_slice(&1u16.to_be_bytes()); // IN
        assert!(mdns::matches_query(&query));

        let mut other = vec![
            0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        mdns::write_qname(&mut other, "_googlecast._tcp.local.");
        other.extend_from_slice(&12u16.to_be_bytes());
        other.extend_from_slice(&1u16.to_be_bytes());
        assert!(!mdns::matches_query(&other));

        // Truncated / malformed packets must never panic
        assert!(!mdns::matches_query(&[]));
        assert!(!mdns::matches_query(&[0u8; 12]));
    }
}

/// Pure-std mDNS / DNS-SD announcer & responder for `_bitchord-connect._tcp.local.`.
mod mdns {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    pub(super) const SERVICE_TYPE: &str = "_bitchord-connect._tcp.local.";
    const DNSSD_META: &str = "_services._dns-sd._udp.local.";
    const INSTANCE_NAME: &str = "BitChord PC._bitchord-connect._tcp.local.";
    const HOST_NAME: &str = "bitchord-pc.local.";
    const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
    const MDNS_PORT: u16 = 5353;

    pub(super) fn spawn(running: Arc<AtomicBool>, lan_ip: Ipv4Addr, port: u16) {
        let _ = std::thread::Builder::new()
            .name("bitchord-mdns".into())
            .spawn(move || run(running, lan_ip, port));
    }

    fn bind_socket(lan_ip: Ipv4Addr) -> Option<(UdpSocket, bool)> {
        let (sock, bound_5353) = match crate::mobile_connect::bind_mdns_reusable(MDNS_PORT) {
            Some(s) => (s, true),
            None => (UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).ok()?, false),
        };
        let _ = sock.set_multicast_loop_v4(true);
        let _ = sock.set_multicast_ttl_v4(255);
        // Pin egress to the actual LAN interface so WSL2/Hyper-V/Docker/VPN adapters
        // do not swallow mDNS announcements on multi-NIC Windows PCs.
        crate::mobile_connect::set_multicast_if_v4(&sock, &lan_ip);
        let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
        if bound_5353 && sock.join_multicast_v4(&MDNS_ADDR, &lan_ip).is_err() {
            let _ = sock.join_multicast_v4(&MDNS_ADDR, &Ipv4Addr::UNSPECIFIED);
        }
        Some((sock, bound_5353))
    }

    fn run(running: Arc<AtomicBool>, lan_ip: Ipv4Addr, port: u16) {
        let Some((sock, bound_5353)) = bind_socket(lan_ip) else {
            return;
        };
        let mcast = SocketAddr::V4(SocketAddrV4::new(MDNS_ADDR, MDNS_PORT));
        let announce = build_announcement(lan_ip, port, 120);

        // Initial announcement burst
        let _ = sock.send_to(&announce, mcast);
        std::thread::sleep(Duration::from_millis(250));
        if running.load(Ordering::Relaxed) {
            let _ = sock.send_to(&announce, mcast);
        }

        let mut last_announce = Instant::now();
        let mut buf = [0u8; 1500];
        while running.load(Ordering::Relaxed) {
            if bound_5353 {
                if let Ok((len, peer)) = sock.recv_from(&mut buf)
                    && matches_query(&buf[..len])
                {
                    let _ = sock.send_to(&announce, mcast);
                    // Also reply directly to the querier for Android NsdManager / QU queries
                    // and Wi-Fi routers that filter multicast traffic.
                    if !peer.ip().is_loopback() {
                        let _ = sock.send_to(&announce, peer);
                    }
                    last_announce = Instant::now();
                }
            } else {
                std::thread::sleep(Duration::from_millis(500));
            }
            if last_announce.elapsed() >= Duration::from_secs(15) {
                let _ = sock.send_to(&announce, mcast);
                last_announce = Instant::now();
            }
        }

        // Goodbye packet (TTL = 0)
        let goodbye = build_announcement(lan_ip, port, 0);
        let _ = sock.send_to(&goodbye, mcast);
    }

    pub(super) fn write_qname(out: &mut Vec<u8>, name: &str) {
        for label in name.trim_end_matches('.').split('.') {
            let bytes = label.as_bytes();
            if bytes.is_empty() || bytes.len() > 63 {
                continue;
            }
            out.push(bytes.len() as u8);
            out.extend_from_slice(bytes);
        }
        out.push(0);
    }

    fn write_rr_header(out: &mut Vec<u8>, name: &str, rtype: u16, rclass: u16, ttl: u32, rdlen: u16) {
        write_qname(out, name);
        out.extend_from_slice(&rtype.to_be_bytes());
        out.extend_from_slice(&rclass.to_be_bytes());
        out.extend_from_slice(&ttl.to_be_bytes());
        out.extend_from_slice(&rdlen.to_be_bytes());
    }

    pub(super) fn build_announcement(lan_ip: Ipv4Addr, port: u16, ttl: u32) -> Vec<u8> {
        let mut pkt = Vec::with_capacity(256);
        // DNS Header: ID=0, Flags=0x8400 (Response + Authoritative), QD=0, AN=4, NS=0, AR=0
        pkt.extend_from_slice(&[0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00]);

        // 1. PTR: _bitchord-connect._tcp.local. -> BitChord PC._bitchord-connect._tcp.local.
        let mut ptr_rdata = Vec::new();
        write_qname(&mut ptr_rdata, INSTANCE_NAME);
        write_rr_header(&mut pkt, SERVICE_TYPE, 12, 0x0001, ttl, ptr_rdata.len() as u16);
        pkt.extend_from_slice(&ptr_rdata);

        // 2. SRV: BitChord PC._bitchord-connect._tcp.local. -> port + bitchord-pc.local.
        let mut srv_rdata = Vec::new();
        srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // priority
        srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // weight
        srv_rdata.extend_from_slice(&port.to_be_bytes());
        write_qname(&mut srv_rdata, HOST_NAME);
        write_rr_header(&mut pkt, INSTANCE_NAME, 33, 0x8001, ttl, srv_rdata.len() as u16);
        pkt.extend_from_slice(&srv_rdata);

        // 3. TXT: v=1, proto=bitchord-connect-v1, path=/connect/pair
        let mut txt_rdata = Vec::new();
        for entry in ["v=1", "proto=bitchord-connect-v1", "path=/connect/pair"] {
            txt_rdata.push(entry.len() as u8);
            txt_rdata.extend_from_slice(entry.as_bytes());
        }
        write_rr_header(&mut pkt, INSTANCE_NAME, 16, 0x8001, ttl, txt_rdata.len() as u16);
        pkt.extend_from_slice(&txt_rdata);

        // 4. A: bitchord-pc.local. -> lan_ip
        write_rr_header(&mut pkt, HOST_NAME, 1, 0x8001, ttl, 4);
        pkt.extend_from_slice(&lan_ip.octets());

        pkt
    }

    pub(super) fn matches_query(pkt: &[u8]) -> bool {
        if pkt.len() < 12 || (pkt[2] & 0x80) != 0 {
            return false;
        }
        let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
        let mut pos = 12;
        for _ in 0..qdcount.min(32) {
            let Some((name, next)) = read_qname(pkt, pos) else {
                return false;
            };
            if next + 4 > pkt.len() {
                return false;
            }
            pos = next + 4; // skip QTYPE + QCLASS
            let lower = name.to_ascii_lowercase();
            if lower == SERVICE_TYPE.trim_end_matches('.')
                || lower == DNSSD_META.trim_end_matches('.')
                || lower == INSTANCE_NAME.trim_end_matches('.')
                || lower == HOST_NAME.trim_end_matches('.')
            {
                return true;
            }
        }
        false
    }

    fn read_qname(pkt: &[u8], start: usize) -> Option<(String, usize)> {
        let mut labels = Vec::new();
        let mut pos = start;
        let mut jumped = false;
        let mut end_pos = start;
        let mut steps = 0usize;

        while pos < pkt.len() && steps < 64 {
            steps += 1;
            let len = pkt[pos];
            if len == 0 {
                if !jumped {
                    end_pos = pos + 1;
                }
                return Some((labels.join("."), end_pos));
            }
            if (len & 0xC0) == 0xC0 {
                if pos + 1 >= pkt.len() {
                    return None;
                }
                if !jumped {
                    end_pos = pos + 2;
                    jumped = true;
                }
                let offset = (((len & 0x3F) as usize) << 8) | (pkt[pos + 1] as usize);
                if offset >= pkt.len() {
                    return None;
                }
                pos = offset;
                continue;
            }
            let label_len = len as usize;
            pos += 1;
            if pos + label_len > pkt.len() {
                return None;
            }
            labels.push(String::from_utf8_lossy(&pkt[pos..pos + label_len]).into_owned());
            pos += label_len;
        }
        None
    }
}
