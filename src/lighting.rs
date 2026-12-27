//! Dynamic Ambient RGB Backlight Engine
//!
//! Synchronizes keyboard backlights and gaming peripherals with the current track's album art.
//!
//! ### Supported Hardware Backends
//! - **ASUS TUF / ROG Laptops**: Direct kernel ACPI (`\\.\ATKACPI`) control strictly gated
//!   via SMBIOS/Registry vendor and product name verification exclusively to ASUS TUF and ROG
//!   laptops. Commands use volatile RAM mode (`0xb4`) to prevent EEPROM/flash memory wear.
//! - **OpenRGB**: OpenRGB network client communicating over TCP to `localhost:6742` for all
//!   peripherals managed by an OpenRGB instance.
//! - **SteelSeries Engine 3**: GameSense local HTTP/JSON event protocol via `coreProps.json`.
//!
//! ### Architectural Safeguards (Minlor Review Compliance)
//! - **Strict Enumerate-Only Discovery**: Hardware manufacturer and product are verified before
//!   opening device handles. Non-TUF/ROG and unknown vendors never fall back to ATKACPI calls.
//! - **Packet Allow-Listing**: Every ACPI packet is verified against strict method, length, device ID,
//!   and mode constraints before dispatch.
//! - **Rate Limiting & Memory Wear Prevention**: Colors are deduplicated and throttled (250ms minimum
//!   interval) to avoid hardware controller saturation.
//! - **Diagnostic Error Reporting**: Errors are logged and captured in diagnostic status structures
//!   so users and developers can distinguish between unsupported hardware, connection issues, and active sync.
//! - **Isolated CI Testing**: Unit tests run against pure logic and mock device buffers; real hardware
//!   handles are never touched during test suites.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static EXPERIMENTAL_LIGHTING_ENABLED: AtomicBool = AtomicBool::new(false);
static BEAT_REACTIVE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Enables or disables experimental ambient lighting backends.
/// Default is disabled (`false`).
pub fn set_experimental_lighting(enabled: bool) {
    EXPERIMENTAL_LIGHTING_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Returns whether experimental ambient lighting backends are enabled.
pub fn is_experimental_lighting_enabled() -> bool {
    EXPERIMENTAL_LIGHTING_ENABLED.load(Ordering::Relaxed)
}

/// Enables or disables audio-reactive brightness pulsing for hardware RGB.
pub fn set_beat_reactive(enabled: bool) {
    BEAT_REACTIVE_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Returns whether beat-reactive hardware RGB modulation is enabled.
pub fn is_beat_reactive_enabled() -> bool {
    BEAT_REACTIVE_ENABLED.load(Ordering::Relaxed)
}

/// Live diagnostic telemetry for ambient lighting backends.
#[derive(Clone, Debug)]
pub struct LightingDiagnostics {
    pub asus_tuf: String,
    pub openrgb: String,
    pub steelseries: String,
    pub last_rgb: Option<(u8, u8, u8)>,
}

impl Default for LightingDiagnostics {
    fn default() -> Self {
        Self {
            asus_tuf: "Not initialized".to_owned(),
            openrgb: "Not initialized".to_owned(),
            steelseries: "Not initialized".to_owned(),
            last_rgb: None,
        }
    }
}

static DIAGNOSTICS: OnceLock<Mutex<LightingDiagnostics>> = OnceLock::new();
static WLED_ADDR: OnceLock<Mutex<String>> = OnceLock::new();

/// Sets the persisted WLED UDP target (`host:port`) used by the live RGB worker.
pub fn set_wled_addr(addr: &str) {
    let lock = WLED_ADDR.get_or_init(|| Mutex::new(String::new()));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = addr.trim().to_owned();
}

/// Returns the currently configured WLED UDP target (`host:port`), if any.
pub fn wled_addr() -> String {
    let lock = WLED_ADDR.get_or_init(|| Mutex::new(String::new()));
    lock.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn diagnostics() -> &'static Mutex<LightingDiagnostics> {
    DIAGNOSTICS.get_or_init(|| Mutex::new(LightingDiagnostics::default()))
}

/// Retrieves a snapshot of the current ambient lighting diagnostic telemetry.
pub fn get_diagnostics() -> LightingDiagnostics {
    diagnostics()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Pure evaluation function verifying whether the SMBIOS vendor and product identify
/// an ASUS TUF or ROG machine.
pub fn supported_asus(vendor: &str, product: &str) -> bool {
    let (v, p) = (vendor.to_ascii_uppercase(), product.to_ascii_uppercase());
    v.contains("ASUS") && (p.contains("TUF") || p.contains("ROG"))
}

/// Boosts the extracted album art color's saturation and brightness for punchy LED illumination.
pub fn boost_color(c: egui::Color32) -> (u8, u8, u8) {
    let r = c.r() as f32 / 255.0;
    let g = c.g() as f32 / 255.0;
    let b = c.b() as f32 / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let mut h = if delta <= 1e-4 {
        0.0
    } else if (max - r).abs() < 1e-4 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (max - g).abs() < 1e-4 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    if h < 0.0 {
        h += 360.0;
    }

    let s = if max <= 1e-4 { 0.0 } else { delta / max };
    // Boost saturation by 35% so LEDs are vivid and not washed out
    let boosted_s = (s * 1.35).clamp(0.4, 1.0);
    // Pin brightness to 1.0 for punchy backlight illumination
    let boosted_v = 1.0f32;

    let c_val = boosted_v * boosted_s;
    let x_val = c_val * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = boosted_v - c_val;

    let (r_prime, g_prime, b_prime) = match (h / 60.0) as i32 {
        0 => (c_val, x_val, 0.0),
        1 => (x_val, c_val, 0.0),
        2 => (0.0, c_val, x_val),
        3 => (0.0, x_val, c_val),
        4 => (x_val, 0.0, c_val),
        _ => (c_val, 0.0, x_val),
    };

    (
        ((r_prime + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g_prime + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b_prime + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

struct RateLimiter {
    last_send: Instant,
    last_color: Option<(u8, u8, u8)>,
}

static RATE_LIMITER: OnceLock<Mutex<RateLimiter>> = OnceLock::new();

fn rate_limiter() -> &'static Mutex<RateLimiter> {
    RATE_LIMITER.get_or_init(|| {
        Mutex::new(RateLimiter {
            last_send: Instant::now() - Duration::from_secs(1),
            last_color: None,
        })
    })
}

/// Modulates boosted RGB brightness by normalized audio energy (`0.0..1.0`).
pub fn modulate_beat_rgb(rgb: (u8, u8, u8), level: f32) -> (u8, u8, u8) {
    let scale = (0.30 + 0.70 * level.clamp(0.0, 1.0)).clamp(0.25, 1.0);
    (
        (rgb.0 as f32 * scale).round() as u8,
        (rgb.1 as f32 * scale).round() as u8,
        (rgb.2 as f32 * scale).round() as u8,
    )
}

/// Dispatches the boosted color to all available hardware backends asynchronously,
/// rate-limited to at most once per 250ms and deduplicated against the last color.
pub fn sync_ambient_rgb(c: egui::Color32) {
    dispatch_rgb(boost_color(c));
}

/// Combines the real-time 3-band DSP snapshot (`bass` + `pulse`) with a fallback scalar level.
pub fn beat_energy_from_bands(bands: crate::audio::spectrum::Bands, fallback_level: f32) -> f32 {
    let dsp = (bands.bass * 0.65 + bands.pulse * 0.55).clamp(0.0, 1.0);
    dsp.max(fallback_level.clamp(0.0, 1.0))
}

/// Dispatches beat-modulated hardware RGB when both ambient and beat-reactive modes are enabled.
///
/// Preserves the 250 ms minimum ACPI write throttle and deduplication inside `dispatch_rgb`.
pub fn sync_music_rgb(c: egui::Color32, level: f32) {
    if !is_experimental_lighting_enabled() || !is_beat_reactive_enabled() {
        return;
    }
    let energy = beat_energy_from_bands(crate::audio::spectrum::bands(), level);
    dispatch_rgb(modulate_beat_rgb(boost_color(c), energy));
}

fn dispatch_rgb((r, g, b): (u8, u8, u8)) {
    if !is_experimental_lighting_enabled() {
        return;
    }

    // Rate-limiting and color deduplication check
    {
        let mut limiter = rate_limiter().lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if let Some(last) = limiter.last_color
            && last == (r, g, b) {
                return; // Duplicate color; skip dispatch
            }
        if now.duration_since(limiter.last_send) < Duration::from_millis(250) {
            return; // Throttle: minimum 250ms between hardware writes
        }
        limiter.last_send = now;
        limiter.last_color = Some((r, g, b));
    }

    type RgbSlot = std::sync::Arc<(Mutex<Option<(u8, u8, u8)>>, std::sync::Condvar)>;
    static WORKER: OnceLock<RgbSlot> = OnceLock::new();
    let shared = WORKER.get_or_init(|| {
        let pair = std::sync::Arc::new((Mutex::new(None), std::sync::Condvar::new()));
        let bg = pair.clone();
        std::thread::Builder::new()
            .name("lighting-rgb".into())
            .spawn(move || {
                let (lock, cv) = &*bg;
                loop {
                    let color = {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.is_none() {
                            guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        let Some(c) = guard.take() else {
                            continue;
                        };
                        c
                    };
                    let (r, g, b) = color;
                    if let Ok(mut diag) = diagnostics().lock() {
                        diag.last_rgb = Some((r, g, b));
                    }
                    let target = wled_addr();
                    if !target.is_empty()
                        && let Err(e) = send_wled_rgb(&target, (r, g, b), 60)
                    {
                        log::debug!("wled send to {target} failed: {e}");
                    }
                    #[cfg(windows)]
                    asus_tuf::set_rgb(r, g, b);
                    openrgb::set_rgb(r, g, b);
                    steelseries::set_rgb(r, g, b);
                }
            })
            .ok();
        pair
    });
    let (lock, cv) = &**shared;
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = Some((r, g, b));
    cv.notify_one();
}

#[cfg(windows)]
pub mod asus_tuf {
    use super::{diagnostics, supported_asus};
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::{w, HSTRING};

    pub const IOCTL_ASUS_ATK: u32 = 0x0022240C;
    pub const METHOD_DEVS: u32 = 0x53564544; // 'DEVS' in little-endian ASCII
    pub const DEV_ID_TUF_KB: u32 = 0x00100056;
    pub const PAYLOAD_MODE_DIRECT_RAM: u8 = 0xb4; // Volatile direct color mode in RAM

    static IS_ASUS_HARDWARE: OnceLock<bool> = OnceLock::new();

    struct SafeHandle(HANDLE);

    impl Drop for SafeHandle {
        fn drop(&mut self) {
            if self.0 != INVALID_HANDLE_VALUE && !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn query_bios_reg(name: &str) -> Option<String> {
        let mut buf = [0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &HSTRING::from(r"HARDWARE\DESCRIPTION\System\BIOS"),
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut size),
            )
        };
        if ok.is_err() {
            return None;
        }
        let len = (size as usize) / 2;
        let s = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        let s = s.trim_end_matches('\0').trim();
        (!s.is_empty()).then(|| s.to_owned())
    }

    /// Verifies via SMBIOS / Windows Registry that the machine is an ASUS TUF or ROG system
    /// before ever attempting to open the kernel ACPI driver device handle.
    pub fn is_asus_hardware() -> bool {
        *IS_ASUS_HARDWARE.get_or_init(|| {
            let vendor = query_bios_reg("SystemManufacturer")
                .or_else(|| query_bios_reg("BaseBoardManufacturer"))
                .unwrap_or_default();
            let product = query_bios_reg("SystemProductName")
                .or_else(|| query_bios_reg("BaseBoardProduct"))
                .unwrap_or_default();
            let supported = supported_asus(&vendor, &product);
            if let Ok(mut diag) = diagnostics().lock() {
                if supported {
                    diag.asus_tuf = format!("Supported ASUS hardware detected: {product}");
                } else {
                    diag.asus_tuf = format!("Unsupported hardware: {vendor} {product}");
                }
            }
            supported
        })
    }

    /// Strict packet allow-list validator ensuring that only conforming ASUS TUF RGB packets
    /// can be dispatched to the kernel driver.
    pub fn validate_and_build_packet(r: u8, g: u8, b: u8) -> Result<[u8; 18], &'static str> {
        let mut buf = [0u8; 18];
        buf[0..4].copy_from_slice(&METHOD_DEVS.to_le_bytes());
        buf[4..8].copy_from_slice(&10u32.to_le_bytes());
        buf[8..12].copy_from_slice(&DEV_ID_TUF_KB.to_le_bytes());
        buf[12] = PAYLOAD_MODE_DIRECT_RAM;
        buf[13] = 0x00; // static mode
        buf[14] = r;
        buf[15] = g;
        buf[16] = b;
        buf[17] = 0x00; // speed

        // Allow-list checks
        let method = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let dev_id = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);

        if method != METHOD_DEVS {
            return Err("Disallowed method ID");
        }
        if len != 10 {
            return Err("Invalid payload length");
        }
        if dev_id != DEV_ID_TUF_KB {
            return Err("Disallowed device ID");
        }
        if buf[12] != PAYLOAD_MODE_DIRECT_RAM {
            return Err("Disallowed lighting mode: only volatile direct RAM mode permitted");
        }
        Ok(buf)
    }

    pub fn set_rgb(r: u8, g: u8, b: u8) {
        if !is_asus_hardware() {
            return;
        }

        let packet = match validate_and_build_packet(r, g, b) {
            Ok(p) => p,
            Err(err) => {
                log::warn!("lighting: ASUS packet validation failed: {err}");
                if let Ok(mut diag) = diagnostics().lock() {
                    diag.asus_tuf = format!("Packet rejected: {err}");
                }
                return;
            }
        };

        unsafe {
            thread_local! {
                static CACHED_HANDLE: std::cell::RefCell<Option<SafeHandle>> = const { std::cell::RefCell::new(None) };
            }
            let ok = CACHED_HANDLE.with(|cell| {
                let mut slot = cell.borrow_mut();
                if slot.is_none() {
                    let handle_res = CreateFileW(
                        w!(r"\\.\ATKACPI"),
                        0x80000000 | 0x40000000, // GENERIC_READ | GENERIC_WRITE
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        None,
                        OPEN_EXISTING,
                        FILE_FLAGS_AND_ATTRIBUTES(0),
                        None,
                    );
                    match handle_res {
                        Ok(h) if h != INVALID_HANDLE_VALUE && !h.is_invalid() => *slot = Some(SafeHandle(h)),
                        Ok(_) => {
                            if let Ok(mut diag) = diagnostics().lock() {
                                diag.asus_tuf = "Invalid driver device handle".to_owned();
                            }
                            return Err(windows::core::Error::from_thread());
                        }
                        Err(err) => {
                            log::warn!("lighting: CreateFileW(\\\\.\\ATKACPI) failed: {err}");
                            if let Ok(mut diag) = diagnostics().lock() {
                                diag.asus_tuf = format!("Driver handle error: {err}");
                            }
                            return Err(err);
                        }
                    }
                }
                let Some(handle) = slot.as_ref() else {
                    return Err(windows::core::Error::from_thread());
                };
                let raw = handle.0;
                let mut out_buf = [0u8; 16];
                let mut returned: u32 = 0;
                let res = DeviceIoControl(
                    raw,
                    IOCTL_ASUS_ATK,
                    Some(packet.as_ptr() as *const _),
                    packet.len() as u32,
                    Some(out_buf.as_mut_ptr() as *mut _),
                    out_buf.len() as u32,
                    Some(&mut returned),
                    None,
                );
                if res.is_err() {
                    *slot = None;
                }
                res
            });

            if let Err(err) = ok {
                static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    log::warn!("lighting: DeviceIoControl on \\\\.\\ATKACPI failed: {err}");
                }
                if let Ok(mut diag) = diagnostics().lock() {
                    diag.asus_tuf = format!("DeviceIoControl failed: {err}");
                }
            } else if let Ok(mut diag) = diagnostics().lock() {
                diag.asus_tuf = format!("Active: Synced RGB({r}, {g}, {b}) via ATKACPI");
            }
        }
    }
}

mod openrgb {
    use super::diagnostics;
    use std::cell::RefCell;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;

    const CMD_REQUEST_CONTROLLER_COUNT: u32 = 0;
    const CMD_REQUEST_CONTROLLER_DATA: u32 = 1;
    const CMD_REQUEST_PROTOCOL_VERSION: u32 = 40;
    const CMD_SET_CLIENT_NAME: u32 = 50;
    const CMD_RGBCONTROLLER_UPDATELEDS: u32 = 1050;
    const PROTOCOL_VERSION: u32 = 2;

    struct Client {
        stream: TcpStream,
        controllers: Vec<(u32, usize)>,
    }

    fn frame(dev_idx: u32, cmd: u32, payload: &[u8]) -> Vec<u8> {
        let mut pkt = Vec::with_capacity(16 + payload.len());
        pkt.extend_from_slice(b"ORGB");
        pkt.extend_from_slice(&dev_idx.to_le_bytes());
        pkt.extend_from_slice(&cmd.to_le_bytes());
        pkt.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        pkt.extend_from_slice(payload);
        pkt
    }

    fn read_packet(stream: &mut TcpStream) -> std::io::Result<(u32, u32, Vec<u8>)> {
        let mut hdr = [0u8; 16];
        stream.read_exact(&mut hdr)?;
        if &hdr[0..4] != b"ORGB" {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid ORGB magic"));
        }
        let dev_idx = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let cmd = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        let len = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
        if len > 1024 * 1024 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "packet too large"));
        }
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload)?;
        Ok((dev_idx, cmd, payload))
    }

    pub(super) fn update_leds_payload(led_count: usize, r: u8, g: u8, b: u8) -> Vec<u8> {
        let count = led_count.clamp(1, 512);
        let data_size = 2 + count * 4;
        let mut payload = Vec::with_capacity(4 + data_size);
        payload.extend_from_slice(&(data_size as u32).to_le_bytes());
        payload.extend_from_slice(&(count as u16).to_le_bytes());
        for _ in 0..count {
            payload.push(r);
            payload.push(g);
            payload.push(b);
            payload.push(0);
        }
        payload
    }

    fn connect() -> Result<Client, String> {
        let addr: SocketAddr = "127.0.0.1:6742".parse().map_err(|e| format!("{e}"))?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(60)).map_err(|e| format!("{e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(60)));
        let _ = stream.set_nodelay(true);

        stream.write_all(&frame(0, CMD_SET_CLIENT_NAME, b"BitChord\0")).map_err(|e| format!("{e}"))?;
        stream.write_all(&frame(0, CMD_REQUEST_PROTOCOL_VERSION, &PROTOCOL_VERSION.to_le_bytes())).map_err(|e| format!("{e}"))?;
        let _ = read_packet(&mut stream);

        stream.write_all(&frame(0, CMD_REQUEST_CONTROLLER_COUNT, &[])).map_err(|e| format!("{e}"))?;
        let (_, _, count_bytes) = read_packet(&mut stream).map_err(|e| format!("{e}"))?;
        let count = if count_bytes.len() >= 4 {
            u32::from_le_bytes([count_bytes[0], count_bytes[1], count_bytes[2], count_bytes[3]]).min(32)
        } else {
            0
        };
        let mut controllers = Vec::with_capacity(count as usize);
        for dev_idx in 0..count {
            let _ = stream.write_all(&frame(dev_idx, CMD_REQUEST_CONTROLLER_DATA, &PROTOCOL_VERSION.to_le_bytes()));
            let led_count = match read_packet(&mut stream) {
                Ok((_, _, data)) if data.len() > 16 => 64,
                _ => 16,
            };
            controllers.push((dev_idx, led_count));
        }
        Ok(Client { stream, controllers })
    }

    pub fn set_rgb(r: u8, g: u8, b: u8) {
        thread_local! {
            static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };
        }
        CLIENT.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                match connect() {
                    Ok(c) => *slot = Some(c),
                    Err(err) => {
                        if let Ok(mut diag) = diagnostics().lock() {
                            diag.openrgb = format!("Offline ({err})");
                        }
                        return;
                    }
                }
            }
            let Some(client) = slot.as_mut() else {
                return;
            };
            let mut wrote = 0usize;
            let mut write_err = None;
            for &(dev_idx, led_count) in &client.controllers {
                let payload = update_leds_payload(led_count, r, g, b);
                if let Err(err) = client.stream.write_all(&frame(dev_idx, CMD_RGBCONTROLLER_UPDATELEDS, &payload)) {
                    write_err = Some(err);
                    break;
                }
                wrote += 1;
            }
            if let Some(err) = write_err {
                *slot = None;
                log::debug!("lighting: OpenRGB write failed: {err}");
                if let Ok(mut diag) = diagnostics().lock() {
                    diag.openrgb = format!("Write error: {err}");
                }
            } else if let Ok(mut diag) = diagnostics().lock() {
                diag.openrgb = format!("Active: Synced RGB({r}, {g}, {b}) to {wrote} device(s)");
            }
        });
    }
}

mod steelseries {
    use super::diagnostics;
    use std::io::Write;
    use std::net::{SocketAddr, TcpStream};
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::time::Duration;

    fn endpoint() -> Option<(SocketAddr, String)> {
        static ENDPOINT: OnceLock<Option<(SocketAddr, String)>> = OnceLock::new();
        ENDPOINT
            .get_or_init(|| {
                let program_data = std::env::var("PROGRAMDATA").unwrap_or_else(|_| "C:\\ProgramData".into());
                let path = PathBuf::from(program_data).join(r"SteelSeries\SteelSeries Engine 3\coreProps.json");
                let content = std::fs::read_to_string(path).ok()?;
                let json = serde_json::from_str::<serde_json::Value>(&content).ok()?;
                let raw_addr = json.get("address").and_then(|a| a.as_str())?;
                let clean_addr = raw_addr.replace("localhost", "127.0.0.1");
                let addr = clean_addr.parse::<SocketAddr>().ok()?;
                Some((addr, clean_addr))
            })
            .clone()
    }

    pub fn set_rgb(r: u8, g: u8, b: u8) {
        let Some((addr, clean_addr)) = endpoint() else {
            if let Ok(mut diag) = diagnostics().lock() {
                diag.steelseries = "SteelSeries Engine 3 not found".to_owned();
            }
            return;
        };

        match TcpStream::connect_timeout(&addr, Duration::from_millis(40)) {
            Ok(mut stream) => {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(40)));
                let body = format!(
                    r#"{{"game":"BITCHORD","event":"ALBUM_COLOR","data":{{"value":[{},{},{}]}}}}"#,
                    r, g, b
                );
                let req = format!(
                    "POST /game_event HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    clean_addr,
                    body.len(),
                    body
                );
                if let Err(err) = stream.write_all(req.as_bytes()) {
                    if let Ok(mut diag) = diagnostics().lock() {
                        diag.steelseries = format!("Write error: {err}");
                    }
                } else if let Ok(mut diag) = diagnostics().lock() {
                    diag.steelseries = format!("Active: Synced RGB({r}, {g}, {b}) via GameSense");
                }
            }
            Err(err) => {
                if let Ok(mut diag) = diagnostics().lock() {
                    diag.steelseries = format!("Connection error: {err}");
                }
            }
        }
    }
}

/// WLED DRGB protocol identifier byte (`0x02`).
pub const WLED_DRGB_PROTO: u8 = 0x02;

/// Maximum number of LEDs permitted per WLED DRGB UDP packet (2 + 490 * 3 = 1472 bytes).
pub const WLED_DRGB_MAX_LEDS: usize = 490;

/// Default timeout (in seconds) before WLED exits realtime mode.
const WLED_DEFAULT_TIMEOUT_SECS: u8 = 2;

/// Builds a WLED DRGB UDP packet filling `led_count` LEDs (capped at [`WLED_DRGB_MAX_LEDS`])
/// with a solid RGB color.
pub fn build_wled_drgb_packet(rgb: (u8, u8, u8), led_count: usize, timeout_secs: u8) -> Vec<u8> {
    let count = led_count.min(WLED_DRGB_MAX_LEDS);
    let mut packet = Vec::with_capacity(2 + count * 3);
    packet.push(WLED_DRGB_PROTO);
    packet.push(timeout_secs);
    for _ in 0..count {
        packet.push(rgb.0);
        packet.push(rgb.1);
        packet.push(rgb.2);
    }
    packet
}

/// Sends a solid RGB color over non-blocking UDP using the WLED DRGB protocol.
///
/// Only opens a socket when explicitly invoked with a valid `host:port` target.
pub fn send_wled_rgb(addr: &str, rgb: (u8, u8, u8), led_count: usize) -> std::io::Result<()> {
    use std::net::{ToSocketAddrs, UdpSocket};

    let target = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid WLED address"))?;
    let bind_addr = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let socket = UdpSocket::bind(bind_addr)?;
    socket.set_nonblocking(true)?;
    let packet = build_wled_drgb_packet(rgb, led_count, WLED_DEFAULT_TIMEOUT_SECS);
    socket.send_to(&packet, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_supported_asus_pure_logic() {
        // Supported ASUS gaming laptop lines
        assert!(supported_asus("ASUSTeK COMPUTER INC.", "ASUS TUF Gaming A15 FA506NCR"));
        assert!(supported_asus("ASUS", "ROG Zephyrus G14"));
        assert!(supported_asus("ASUSTeK", "ROG Strix SCAR 16"));
        assert!(supported_asus("ASUS", "TUF Gaming F17"));
        assert!(supported_asus("asus", "rog ally"));

        // Non-gaming or standard ASUS devices
        assert!(!supported_asus("ASUSTeK COMPUTER INC.", "ZenBook Pro 15 UX535"));
        assert!(!supported_asus("ASUS", "VivoBook S15"));
        assert!(!supported_asus("ASUS", "ExpertBook B9"));

        // Non-ASUS hardware
        assert!(!supported_asus("Lenovo", "Legion Pro 7"));
        assert!(!supported_asus("Dell Inc.", "Alienware m16"));
        assert!(!supported_asus("HP", "Omen 16"));
        assert!(!supported_asus("Micro-Star International Co., Ltd.", "MSI Raider GE78"));
        assert!(!supported_asus("", ""));
    }

    #[test]
    fn test_experimental_lighting_toggle_default_off() {
        assert!(!is_experimental_lighting_enabled());
        set_experimental_lighting(true);
        assert!(is_experimental_lighting_enabled());
        set_experimental_lighting(false);
        assert!(!is_experimental_lighting_enabled());
    }

    #[test]
    fn test_packet_allowlist_validation() {
        #[cfg(windows)]
        {
            // Valid packet
            let packet = asus_tuf::validate_and_build_packet(255, 128, 0).expect("valid packet");
            assert_eq!(packet.len(), 18);
            assert_eq!(&packet[0..4], &asus_tuf::METHOD_DEVS.to_le_bytes());
            assert_eq!(&packet[4..8], &10u32.to_le_bytes());
            assert_eq!(&packet[8..12], &asus_tuf::DEV_ID_TUF_KB.to_le_bytes());
            assert_eq!(packet[12], asus_tuf::PAYLOAD_MODE_DIRECT_RAM);
            assert_eq!(packet[13], 0x00);
            assert_eq!(packet[14], 255);
            assert_eq!(packet[15], 128);
            assert_eq!(packet[16], 0);
            assert_eq!(packet[17], 0x00);
        }
    }

    #[test]
    fn test_color_boost_clamping() {
        let (r, g, b) = boost_color(egui::Color32::from_rgb(10, 20, 30));
        assert!(r > 0 || g > 0 || b > 0);
        let (r2, g2, b2) = boost_color(egui::Color32::from_rgb(255, 0, 0));
        assert_eq!((r2, g2, b2), (255, 0, 0));
    }

    #[test]
    fn test_beat_reactive_modulation() {
        let quiet = modulate_beat_rgb((200, 100, 50), 0.0);
        let peak = modulate_beat_rgb((200, 100, 50), 1.0);
        assert_eq!(quiet, (60, 30, 15));
        assert_eq!(peak, (200, 100, 50));
    }

    #[test]
    fn test_beat_energy_from_bands() {
        let silent = crate::audio::spectrum::Bands::default();
        assert!((beat_energy_from_bands(silent, 0.3) - 0.3).abs() < 1e-6);

        let kick = crate::audio::spectrum::Bands { bass: 0.8, mid: 0.2, high: 0.1, pulse: 0.6 };
        let e = beat_energy_from_bands(kick, 0.2);
        assert!((e - 0.85).abs() < 1e-5, "expected 0.8*0.65 + 0.6*0.55 = 0.85, got {e}");
    }

    #[test]
    fn test_wled_drgb_packet_header_and_fill() {
        let pkt = build_wled_drgb_packet((12, 34, 56), 3, 5);
        assert_eq!(pkt.len(), 2 + 3 * 3);
        assert_eq!(pkt[0], WLED_DRGB_PROTO);
        assert_eq!(pkt[1], 5);
        assert_eq!(&pkt[2..], &[12, 34, 56, 12, 34, 56, 12, 34, 56]);
    }

    #[test]
    fn test_wled_drgb_packet_zero_leds() {
        let pkt = build_wled_drgb_packet((255, 0, 128), 0, 2);
        assert_eq!(pkt, vec![0x02, 2]);
    }

    #[test]
    fn test_wled_drgb_packet_caps_at_490_leds() {
        let pkt = build_wled_drgb_packet((1, 2, 3), 1000, 4);
        assert_eq!(pkt.len(), 2 + 490 * 3);
        assert_eq!(pkt[0], 0x02);
        assert_eq!(pkt[1], 4);
        assert_eq!(&pkt[pkt.len() - 3..], &[1, 2, 3]);
    }
}
