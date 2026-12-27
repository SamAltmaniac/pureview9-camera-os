use anyhow::{anyhow, bail, Context, Result};
use chrono::Local;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

// ── PV9S v1 Binary Protocol (24-byte Big-Endian Header, matches Pv9sProtocol.kt) ──

pub const PV9S_MAGIC: &[u8; 4] = b"PV9S";
pub const PV9S_VERSION: u8 = 1;
pub const PV9S_HEADER_SIZE: usize = 24;
pub const PV9S_MAX_PAYLOAD: usize = 256 * 1024 * 1024;

pub const TYPE_VIDEO_CONFIG: u8 = 1;
pub const TYPE_VIDEO_FRAME: u8 = 2;
pub const TYPE_RAW_DNG: u8 = 3;
pub const TYPE_GYRO_BATCH: u8 = 4;
pub const TYPE_META_JSON: u8 = 5;
pub const TYPE_LIGHT_LRI: u8 = 6;

pub const FLAG_KEYFRAME: u8 = 1 << 0;
pub const FLAG_HEVC: u8 = 1 << 1;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Pv9sPacket {
    pub ptype: u8,
    pub stream_id: u8,
    pub flags: u8,
    pub timestamp_ns: u64,
    pub sequence: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
pub enum ReadPacketError {
    IdleTimeout,
    Other(anyhow::Error),
}

impl std::fmt::Display for ReadPacketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IdleTimeout => write!(f, "pv9s idle timeout"),
            Self::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ReadPacketError {}

/// Reads one 24-byte framed PV9S packet from any `Read`.
pub fn read_pv9s_packet<R: Read>(r: &mut R) -> Result<Pv9sPacket> {
    let mut hdr = [0u8; PV9S_HEADER_SIZE];
    r.read_exact(&mut hdr)?;
    let (ptype, stream_id, flags, timestamp_ns, payload_len, sequence) = parse_pv9s_header(&hdr)?;
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        r.read_exact(&mut payload)?;
    }
    Ok(Pv9sPacket {
        ptype,
        stream_id,
        flags,
        timestamp_ns,
        sequence,
        payload,
    })
}

/// Reads one PV9S packet from a `TcpStream` with:
/// - `idle_timeout` before byte 0 (returns `ReadPacketError::IdleTimeout` safely when 0 bytes consumed),
/// - per-chunk 30s deadline refresh on progress so 72–150 MB 5-camera `.lri` payloads never time out mid-transfer.
pub fn read_pv9s_packet_tcp(
    stream: &mut TcpStream,
    idle_timeout: Duration,
) -> std::result::Result<Pv9sPacket, ReadPacketError> {
    let mut hdr = [0u8; PV9S_HEADER_SIZE];
    let _ = stream.set_read_timeout(Some(idle_timeout));
    match stream.read(&mut hdr[..1]) {
        Ok(0) => return Err(ReadPacketError::Other(anyhow!("PV9S stream closed (EOF)"))),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
            return Err(ReadPacketError::IdleTimeout);
        }
        Err(e) => return Err(ReadPacketError::Other(e.into())),
    }

    // Once byte 0 arrived, finish the 24-byte header with a generous 30s timeout.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    stream
        .read_exact(&mut hdr[1..])
        .map_err(|e| ReadPacketError::Other(e.into()))?;

    let (ptype, stream_id, flags, timestamp_ns, payload_len, sequence) =
        parse_pv9s_header(&hdr).map_err(ReadPacketError::Other)?;

    let mut payload = vec![0u8; payload_len];
    let mut off = 0usize;
    while off < payload_len {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let end = (off + 256 * 1024).min(payload_len);
        match stream.read(&mut payload[off..end]) {
            Ok(0) => {
                return Err(ReadPacketError::Other(anyhow!(
                    "PV9S stream EOF mid-payload ({off}/{payload_len} bytes)"
                )));
            }
            Ok(n) => off += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(ReadPacketError::Other(e.into())),
        }
    }

    Ok(Pv9sPacket {
        ptype,
        stream_id,
        flags,
        timestamp_ns,
        sequence,
        payload,
    })
}

fn parse_pv9s_header(hdr: &[u8; PV9S_HEADER_SIZE]) -> Result<(u8, u8, u8, u64, usize, u32)> {
    if &hdr[0..4] != PV9S_MAGIC {
        bail!("invalid PV9S magic: {:?}", &hdr[0..4]);
    }
    if hdr[4] != PV9S_VERSION {
        bail!("unsupported PV9S version: {}", hdr[4]);
    }
    let ptype = hdr[5];
    let stream_id = hdr[6];
    let flags = hdr[7];
    let timestamp_ns = u64::from_be_bytes(hdr[8..16].try_into().unwrap());
    let payload_len = u32::from_be_bytes(hdr[16..20].try_into().unwrap()) as usize;
    let sequence = u32::from_be_bytes(hdr[20..24].try_into().unwrap());
    if payload_len > PV9S_MAX_PAYLOAD {
        bail!("payload too large: {payload_len}");
    }
    Ok((ptype, stream_id, flags, timestamp_ns, payload_len, sequence))
}

// ── Transport Profiles & Unified Recording Presets ───────────────────────────

#[derive(Debug, Clone)]
pub struct TransportProfile {
    pub id: String,
    pub usb: bool,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32, // Mbps
    pub adaptive: bool,
}

pub const PROFILE_ORDER: &[&str] = &["usb-studio", "usb-1080p60", "wifi-5g", "wifi-safe"];

pub fn get_transport_profile(id: &str) -> Option<TransportProfile> {
    Some(match id {
        "usb-studio" => TransportProfile {
            id: "usb-studio".into(),
            usb: true,
            codec: "hevc".into(),
            width: 3840,
            height: 2160,
            fps: 30,
            bitrate: 100,
            adaptive: false,
        },
        "usb-1080p60" => TransportProfile {
            id: "usb-1080p60".into(),
            usb: true,
            codec: "hevc".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate: 80,
            adaptive: false,
        },
        "wifi-5g" => TransportProfile {
            id: "wifi-5g".into(),
            usb: false,
            codec: "hevc".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate: 28,
            adaptive: true,
        },
        "wifi-safe" => TransportProfile {
            id: "wifi-safe".into(),
            usb: false,
            codec: "hevc".into(),
            width: 1280,
            height: 720,
            fps: 30,
            bitrate: 10,
            adaptive: true,
        },
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct RecordingPreset {
    pub id: &'static str,
    pub transport: &'static str,
    pub blackout: bool,
    pub raw_offload: bool,
    pub eis: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub label: &'static str,
}

pub const REC_PRESETS: &[RecordingPreset] = &[
    RecordingPreset {
        id: "cinema-4k-gyro",
        transport: "usb-studio",
        blackout: true,
        raw_offload: true,
        eis: false,
        width: 0,
        height: 0,
        fps: 0,
        bitrate: 0,
        label: "4K30 Cinema (Gyroflow)",
    },
    RecordingPreset {
        id: "webcam-1080p60-eis",
        transport: "usb-1080p60",
        blackout: true,
        raw_offload: false,
        eis: true,
        width: 0,
        height: 0,
        fps: 0,
        bitrate: 0,
        label: "1080p60 Webcam (EIS)",
    },
    RecordingPreset {
        id: "handheld-wifi-eis",
        transport: "wifi-5g",
        blackout: false,
        raw_offload: false,
        eis: true,
        width: 0,
        height: 0,
        fps: 0,
        bitrate: 0,
        label: "5GHz Handheld (EIS)",
    },
    RecordingPreset {
        id: "scanner-5cam-3d",
        transport: "usb-studio",
        blackout: false,
        raw_offload: true,
        eis: false,
        width: 0,
        height: 0,
        fps: 0,
        bitrate: 0,
        label: "5-Cam 3D Scanner",
    },
    RecordingPreset {
        id: "monochrome-raw-studio",
        transport: "usb-studio",
        blackout: false,
        raw_offload: true,
        eis: false,
        width: 0,
        height: 0,
        fps: 0,
        bitrate: 0,
        label: "Fine-Art 3x Mono",
    },
    RecordingPreset {
        id: "lowlight-longrange",
        transport: "wifi-safe",
        blackout: false,
        raw_offload: false,
        eis: false,
        width: 0,
        height: 0,
        fps: 0,
        bitrate: 0,
        label: "Low-Light / Safe RF",
    },
    RecordingPreset {
        id: "security-night-close",
        transport: "usb-studio",
        blackout: true,
        raw_offload: true,
        eis: false,
        width: 1920,
        height: 1080,
        fps: 24,
        bitrate: 18,
        label: "Night Security / Blair Witch (Close)",
    },
    RecordingPreset {
        id: "lowlight-close-stealth",
        transport: "usb-studio",
        blackout: true,
        raw_offload: true,
        eis: false,
        width: 1920,
        height: 1080,
        fps: 24,
        bitrate: 35,
        label: "Low-Light Close Stealth (HQ)",
    },
];

pub fn get_recording_preset(id: &str) -> Option<RecordingPreset> {
    REC_PRESETS.iter().copied().find(|p| p.id == id)
}

// ── ADB Forwarding & Zero-Bloat HTTP/1.1 Client + LAN Reverse Proxy ──────────

fn pick_free_local_port() -> Result<u16> {
    let ln = TcpListener::bind("127.0.0.1:0")?;
    Ok(ln.local_addr()?.port())
}

pub fn adb_forward_with_fallback(
    preferred_local: u16,
    remote_port: u16,
    log_fn: &dyn Fn(String),
) -> Result<u16> {
    let out = Command::new("adb")
        .args([
            "forward",
            &format!("tcp:{preferred_local}"),
            &format!("tcp:{remote_port}"),
        ])
        .output()
        .context("Failed to execute adb")?;
    if out.status.success() {
        return Ok(preferred_local);
    }
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if combined.contains("Address already in use") {
        let alt = pick_free_local_port()?;
        let out2 = Command::new("adb")
            .args([
                "forward",
                &format!("tcp:{alt}"),
                &format!("tcp:{remote_port}"),
            ])
            .output()
            .context("Failed to execute adb fallback")?;
        if out2.status.success() {
            log_fn(format!(
                "PORT {preferred_local} BUSY :: FORWARDED localhost:{alt} -> phone:{remote_port}"
            ));
            return Ok(alt);
        }
        let combined2 = format!(
            "{}{}",
            String::from_utf8_lossy(&out2.stdout),
            String::from_utf8_lossy(&out2.stderr)
        );
        bail!("adb forward failed: {}", combined2.trim());
    }
    bail!("adb forward failed: {}", combined.trim());
}

/// Checks if the PureView9 Camera Appliance HTTP control server is reachable over
/// the forwarded USB-C port; if the socket returns empty EOF (e.g. phone screen was
/// asleep or the app wasn't open), automatically wakes & launches `au.pureview.appliance`
/// via ADB and waits briefly for `:8080` to come online.
pub fn ensure_appliance_ready_adb(control_port: u16, log_fn: &dyn Fn(String)) -> bool {
    if http_json("127.0.0.1", control_port, "GET", "/api/status", None).is_ok() {
        return true;
    }
    log_fn("PHONE APPLIANCE IDLE :: WAKING & LAUNCHING au.pureview.appliance...".into());
    let _ = Command::new("adb")
        .args(["shell", "input", "keyevent", "KEYCODE_WAKEUP"])
        .output();
    let _ = Command::new("adb")
        .args([
            "shell",
            "am",
            "start",
            "-n",
            "au.pureview.appliance/.ui.MainActivity",
        ])
        .output();
    for _ in 0..15 {
        thread::sleep(Duration::from_millis(300));
        if http_json("127.0.0.1", control_port, "GET", "/api/status", None).is_ok() {
            log_fn("PHONE APPLIANCE ONLINE :: au.pureview.appliance READY".into());
            return true;
        }
    }
    log_fn(
        "APPLIANCE DID NOT ANSWER ON :8080 :: Unlock phone & open PureView9 Camera Appliance"
            .into(),
    );
    false
}

/// Pure-std HTTP/1.1 JSON client for talking to phone control API (`:8080`).
pub fn http_json(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    payload: Option<&Value>,
) -> Result<Value> {
    let addr = format!("{host}:{port}");
    let mut sock = TcpStream::connect_timeout(
        &addr
            .parse()
            .or_else(|_| {
                std::net::ToSocketAddrs::to_socket_addrs(&addr)?
                    .next()
                    .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "resolve failed"))
            })
            .with_context(|| format!("Invalid address {addr}"))?,
        Duration::from_secs(4),
    )?;
    let _ = sock.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = sock.set_write_timeout(Some(Duration::from_secs(4)));

    let body_bytes = match payload {
        Some(v) => serde_json::to_vec(v)?,
        None => Vec::new(),
    };

    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n"
    );
    if payload.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body_bytes.len()
        ));
    }
    req.push_str("\r\n");

    sock.write_all(req.as_bytes())?;
    if !body_bytes.is_empty() {
        sock.write_all(&body_bytes)?;
    }
    sock.flush()?;

    let mut raw = Vec::new();
    sock.read_to_end(&mut raw)?;
    if raw.is_empty() {
        bail!(
            "Empty HTTP response (EOF) from {host}:{port} — ensure PureView9 Camera Appliance is unlocked & running on the phone"
        );
    }
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("Malformed HTTP response (no header terminator)")?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let status_line = head.lines().next().unwrap_or("");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    if status_code >= 400 {
        bail!("HTTP {status_code}: {status_line}");
    }

    let body = &raw[sep + 4..];
    let decoded = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked(body)
    } else {
        body.to_vec()
    };
    let val: Value = serde_json::from_slice(&decoded)?;
    Ok(val)
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
        let len_str = String::from_utf8_lossy(&data[..pos]);
        let size = usize::from_str_radix(len_str.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        data = &data[pos + 2..];
        if size == 0 || size > data.len() {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    out
}

/// Lightweight LAN reverse proxy (`0.0.0.0:listen_port` -> `target_host:target_port`)
/// for Apple Watch & iPhone remote control, intercepting `/watch/toggle-rec` locally.
pub struct RemoteProxyHandle {
    stop: Arc<AtomicBool>,
}

impl RemoteProxyHandle {
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn start_remote_proxy(
    listen_port: u16,
    target_host: String,
    target_port: u16,
    log_fn: Arc<dyn Fn(String) + Send + Sync>,
    on_toggle_clip: Arc<dyn Fn() -> (bool, String) + Send + Sync>,
) -> Result<RemoteProxyHandle> {
    let listener = TcpListener::bind(("0.0.0.0", listen_port))
        .with_context(|| format!("Failed to bind remote bridge on 0.0.0.0:{listen_port}"))?;
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();

    log_fn(format!(
        "WATCH/PHONE BRIDGE ONLINE :: http://0.0.0.0:{listen_port}/remote"
    ));

    thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((client, _)) => {
                    let th = target_host.clone();
                    let toggle = on_toggle_clip.clone();
                    thread::spawn(move || {
                        let _ = handle_proxy_client(client, &th, target_port, &*toggle);
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
    });

    Ok(RemoteProxyHandle { stop })
}

fn handle_proxy_client(
    mut client: TcpStream,
    target_host: &str,
    target_port: u16,
    on_toggle_clip: &(dyn Fn() -> (bool, String) + Send + Sync),
) -> Result<()> {
    let _ = client.set_nonblocking(false);
    let _ = client.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = BufReader::new(client.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let raw_target = parts[1];
    let path_only = raw_target.split('?').next().unwrap_or(raw_target);

    let mut headers = Vec::new();
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if let Some((k, v)) = trimmed.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            if kl == "content-length" {
                content_len = v.trim().parse().unwrap_or(0);
            }
            if kl != "host" && kl != "connection" {
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }

    let mut req_body = vec![0u8; content_len.min(16 * 1024 * 1024)];
    if !req_body.is_empty() {
        reader.read_exact(&mut req_body)?;
    }

    // Intercept Apple Watch clip toggle directly on host!
    if path_only == "/watch/toggle-rec" {
        let (started, info) = on_toggle_clip();
        let state = if started { "REC STARTED" } else { "REC STOPPED" };
        let body = format!("{state} | {info}");
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = client.write_all(resp.as_bytes());
        return Ok(());
    }

    // Proxy upstream to phone HTTP server
    let upstream_addr = format!("{target_host}:{target_port}");
    let mut upstream = match TcpStream::connect(&upstream_addr) {
        Ok(s) => s,
        Err(e) => {
            let body = format!("Proxy error: {e}");
            let resp = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = client.write_all(resp.as_bytes());
            return Ok(());
        }
    };
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = upstream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut fwd = format!("{method} {raw_target} HTTP/1.1\r\nHost: {upstream_addr}\r\nConnection: close\r\n");
    for (k, v) in &headers {
        fwd.push_str(&format!("{k}: {v}\r\n"));
    }
    fwd.push_str("\r\n");
    upstream.write_all(fwd.as_bytes())?;
    if !req_body.is_empty() {
        upstream.write_all(&req_body)?;
    }
    upstream.flush()?;

    let _ = io::copy(&mut upstream, &mut client);
    Ok(())
}

pub fn open_browser_url(target_url: &str) -> Result<()> {
    Command::new("xdg-open")
        .arg(target_url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Failed to launch xdg-open")?;
    Ok(())
}

// ── Child Process Sinks & Recording / RAW / LRI / Pose Manager ───────────────

struct ChildSink {
    cmd: Child,
    stdin: Option<ChildStdin>,
}

impl ChildSink {
    fn spawn(program: &str, args: &[&str]) -> Result<Self> {
        let mut cmd = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("Failed to spawn {program}"))?;
        let stdin = cmd.stdin.take();
        Ok(Self { cmd, stdin })
    }

    fn write(&mut self, data: &[u8]) {
        if let Some(stdin) = self.stdin.as_mut() {
            let _ = stdin.write_all(data);
        }
    }

    fn close(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.cmd.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(30));
        }
        let _ = self.cmd.kill();
        let _ = self.cmd.wait();
    }
}

struct SinkInner {
    codec: String,
    hwdec: String,
    enable_monitor: bool,
    v4l2_device: String,
    record_dir: String,
    raw_out_dir: String,
    log_fn: Arc<dyn Fn(String) + Send + Sync>,

    monitor: Option<ChildSink>,
    v4l2: Option<ChildSink>,
    recorder: Option<ChildSink>,
    gyro_writer: Option<BufWriter<File>>,
    started: bool,

    csd_cache: Vec<u8>,
    rec_armed: bool,
    recording: bool,
    rec_start: Option<Instant>,
    last_mkv: String,
    clip_count: usize,
}

impl SinkInner {
    fn lavf_fmt(&self) -> &'static str {
        if self.codec == "hevc" {
            "hevc"
        } else {
            "h264"
        }
    }

    fn start_live_sinks(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let lavf = self.lavf_fmt();

        if self.enable_monitor && self.monitor.is_none() {
            let hw_flag = format!("--hwdec={}", self.hwdec);
            let fmt_flag = format!("--demuxer-lavf-format={lavf}");
            let args = [
                "--no-terminal",
                &hw_flag,
                "--profile=low-latency",
                "--untimed",
                "--no-cache",
                "--cache-pause=no",
                &fmt_flag,
                "--title=PureView 9 Studio Monitor (RTX NVDEC)",
                "-",
            ];
            match ChildSink::spawn("mpv", &args) {
                Ok(mut sink) => {
                    if !self.csd_cache.is_empty() {
                        sink.write(&self.csd_cache);
                    }
                    self.monitor = Some(sink);
                    (self.log_fn)(format!(
                        "RTX NVDEC MONITOR ONLINE :: mpv ({} / {})",
                        self.hwdec,
                        lavf.to_ascii_uppercase()
                    ));
                }
                Err(e) => (self.log_fn)(format!("ERR MPV LAUNCH: {e}")),
            }
        }

        if !self.v4l2_device.is_empty() && self.v4l2.is_none() {
            let mut args: Vec<&str> = vec!["-hide_banner", "-loglevel", "error"];
            if self.hwdec == "nvdec" || self.hwdec == "cuda" {
                args.extend(["-hwaccel", "cuda"]);
            }
            args.extend([
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-f",
                lavf,
                "-i",
                "pipe:0",
                "-vf",
                "format=yuv420p",
                "-f",
                "v4l2",
                &self.v4l2_device,
            ]);
            match ChildSink::spawn("ffmpeg", &args) {
                Ok(mut sink) => {
                    if !self.csd_cache.is_empty() {
                        sink.write(&self.csd_cache);
                    }
                    self.v4l2 = Some(sink);
                    (self.log_fn)(format!("V4L2 WEBCAM ONLINE -> {}", self.v4l2_device));
                }
                Err(e) => (self.log_fn)(format!("ERR V4L2 LAUNCH: {e}")),
            }
        }
    }

    fn begin_recorder(&mut self) {
        let dir = if self.record_dir.is_empty() {
            "./StudioCaptures"
        } else {
            &self.record_dir
        };
        let _ = fs::create_dir_all(dir);
        let lavf = self.lavf_fmt();
        let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let mkv_path = Path::new(dir).join(format!("PV9_{stamp}.mkv"));
        let gcsv_path = Path::new(dir).join(format!("PV9_{stamp}.gcsv"));
        let mkv_str = mkv_path.display().to_string();

        let args = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-use_wallclock_as_timestamps",
            "1",
            "-fflags",
            "+genpts",
            "-f",
            lavf,
            "-i",
            "pipe:0",
            "-c:v",
            "copy",
            &mkv_str,
        ];
        match ChildSink::spawn("ffmpeg", &args) {
            Ok(mut sink) => {
                if !self.csd_cache.is_empty() {
                    sink.write(&self.csd_cache);
                }
                self.recorder = Some(sink);
                self.last_mkv = mkv_path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| mkv_str.clone());
                self.recording = true;
                self.rec_armed = false;
                self.rec_start = Some(Instant::now());
                self.clip_count += 1;
                (self.log_fn)(format!("ARCHIVE STARTED -> {mkv_str}"));

                if let Ok(f) = File::create(&gcsv_path) {
                    let mut bw = BufWriter::new(f);
                    let _ = bw.write_all(
                        b"GYROFLOW IMU LOG\nversion,1.3\nid,Nokia_9_PureView_AOP_sprout\n\
                          orientation,XYZ\ntscale,0.000000001\ngscale,1.0\nascale,1.0\nt,gx,gy,gz,ax,ay,az\n",
                    );
                    let _ = bw.flush();
                    self.gyro_writer = Some(bw);
                }
            }
            Err(e) => {
                (self.log_fn)(format!("ERR RECORDER: {e}"));
                self.rec_armed = false;
            }
        }
    }
}

pub struct SinkManager {
    inner: Mutex<SinkInner>,
}

impl SinkManager {
    pub fn new(
        codec: String,
        hwdec: String,
        enable_monitor: bool,
        v4l2_device: String,
        record_dir: String,
        raw_out_dir: String,
        log_fn: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        if !record_dir.is_empty() {
            let _ = fs::create_dir_all(&record_dir);
        }
        if !raw_out_dir.is_empty() {
            let _ = fs::create_dir_all(&raw_out_dir);
        }
        Self {
            inner: Mutex::new(SinkInner {
                codec,
                hwdec,
                enable_monitor,
                v4l2_device,
                record_dir,
                raw_out_dir,
                log_fn,
                monitor: None,
                v4l2: None,
                recorder: None,
                gyro_writer: None,
                started: false,
                csd_cache: Vec::new(),
                rec_armed: false,
                recording: false,
                rec_start: None,
                last_mkv: String::new(),
                clip_count: 0,
            }),
        }
    }

    pub fn set_codec(&self, codec: &str) {
        if codec == "hevc" || codec == "h264" {
            if let Ok(mut g) = self.inner.lock() {
                g.codec = codec.to_string();
            }
        }
    }

    pub fn start_recording(&self) {
        let mut g = self.inner.lock().unwrap();
        if g.recording || g.rec_armed {
            return;
        }
        g.rec_armed = true;
        (g.log_fn)("ARCHIVE ARMED :: SYNCING NEXT KEYFRAME...".into());
    }

    pub fn stop_recording(&self) {
        let (rec, mut gw, dur, name, log_fn) = {
            let mut g = self.inner.lock().unwrap();
            g.rec_armed = false;
            if !g.recording && g.recorder.is_none() {
                return;
            }
            let dur = g.rec_start.map(|t| t.elapsed()).unwrap_or_default();
            let name = g.last_mkv.clone();
            g.recording = false;
            (g.recorder.take(), g.gyro_writer.take(), dur, name, g.log_fn.clone())
        };
        if let Some(r) = rec {
            r.close();
        }
        if let Some(ref mut w) = gw {
            let _ = w.flush();
        }
        log_fn(format!("ARCHIVE FINALIZED -> {} ({}s)", name, dur.as_secs()));
    }

    pub fn toggle_recording(&self) -> bool {
        let active = {
            let g = self.inner.lock().unwrap();
            g.recording || g.rec_armed
        };
        if active {
            self.stop_recording();
            false
        } else {
            self.start_recording();
            true
        }
    }

    pub fn recording_status(&self) -> (bool, bool, Duration, String, usize) {
        let g = self.inner.lock().unwrap();
        let elapsed = if g.recording {
            g.rec_start.map(|t| t.elapsed()).unwrap_or_default()
        } else {
            Duration::ZERO
        };
        (g.recording, g.rec_armed, elapsed, g.last_mkv.clone(), g.clip_count)
    }

    pub fn toggle_monitor(&self) -> bool {
        let (mon_to_close, enabled, log_fn) = {
            let mut g = self.inner.lock().unwrap();
            g.enable_monitor = !g.enable_monitor;
            let to_close = if !g.enable_monitor {
                g.monitor.take()
            } else {
                if g.started {
                    g.started = false;
                }
                None
            };
            (to_close, g.enable_monitor, g.log_fn.clone())
        };
        if let Some(m) = mon_to_close {
            m.close();
            log_fn("RTX NVDEC MONITOR -> CLOSED".into());
        } else if enabled {
            log_fn("RTX NVDEC MONITOR -> ARMED".into());
        }
        enabled
    }

    pub fn write_video_config(&self, csd: &[u8]) {
        let mut g = self.inner.lock().unwrap();
        g.csd_cache = csd.to_vec();
        g.start_live_sinks();
        if let Some(m) = g.monitor.as_mut() {
            m.write(csd);
        }
        if let Some(v) = g.v4l2.as_mut() {
            v.write(csd);
        }
        if g.recording {
            if let Some(r) = g.recorder.as_mut() {
                r.write(csd);
            }
        }
    }

    pub fn write_video_frame(&self, data: &[u8], is_keyframe: bool) {
        let mut g = self.inner.lock().unwrap();
        g.start_live_sinks();
        if let Some(m) = g.monitor.as_mut() {
            m.write(data);
        }
        if let Some(v) = g.v4l2.as_mut() {
            v.write(data);
        }
        if g.rec_armed && is_keyframe {
            g.begin_recorder();
        }
        if g.recording {
            if let Some(r) = g.recorder.as_mut() {
                r.write(data);
            }
        }
    }

    pub fn write_gyro(&self, csv_bytes: &[u8]) {
        let mut g = self.inner.lock().unwrap();
        if g.recording {
            if let Some(w) = g.gyro_writer.as_mut() {
                let _ = w.write_all(csv_bytes);
                let _ = w.flush();
            }
        }
    }

    fn save_atomic_media(&self, bytes: &[u8], name: &str, log_label: &str) -> Result<String> {
        let (dir, log_fn) = {
            let g = self.inner.lock().unwrap();
            let d = if g.raw_out_dir.is_empty() {
                "./StudioCaptures/raw".to_string()
            } else {
                g.raw_out_dir.clone()
            };
            (PathBuf::from(d), g.log_fn.clone())
        };
        fs::create_dir_all(&dir)?;
        let final_path = dir.join(name);
        let tmp_path = dir.join(format!(".{name}.tmp"));
        fs::write(&tmp_path, bytes)?;
        fs::rename(&tmp_path, &final_path)?;
        let mb = bytes.len() as f64 / (1024.0 * 1024.0);
        log_fn(format!("{log_label} ({mb:.2} MB) -> {name}"));
        Ok(name.to_string())
    }

    pub fn save_raw_dng(&self, dng_bytes: &[u8], timestamp_ns: u64) -> Result<String> {
        let stamp = Local::now().format("%Y%m%d_%H%M%S_%3f").to_string();
        let name = format!("PV9_{stamp}_{timestamp_ns}.dng");
        self.save_atomic_media(dng_bytes, &name, "RAW16 DNG SAVED")
    }

    pub fn save_light_lri(&self, lri_bytes: &[u8], timestamp_ns: u64) -> Result<String> {
        let stamp = Local::now().format("%Y%m%d_%H%M%S_%3f").to_string();
        let name = format!("PV9_5CAM_{stamp}_{timestamp_ns}.lri");
        self.save_atomic_media(lri_bytes, &name, "5-CAM LIGHT .LRI CAPTURED")
    }

    pub fn save_pose_sidecar(&self, media_name: &str, pose: Option<&Value>) {
        let Some(pose) = pose else {
            return;
        };
        if media_name.is_empty() || pose.is_null() {
            return;
        }
        let dir = {
            let g = self.inner.lock().unwrap();
            if g.raw_out_dir.is_empty() {
                "./StudioCaptures/raw".to_string()
            } else {
                g.raw_out_dir.clone()
            }
        };
        let _ = fs::create_dir_all(&dir);
        if let Ok(txt) = serde_json::to_string_pretty(pose) {
            let _ = fs::write(Path::new(&dir).join(format!("{media_name}.pose.json")), txt);
        }
    }

    pub fn close(&self) {
        let (mon, v4l, rec, mut gw) = {
            let mut g = self.inner.lock().unwrap();
            g.started = false;
            g.recording = false;
            g.rec_armed = false;
            (
                g.monitor.take(),
                g.v4l2.take(),
                g.recorder.take(),
                g.gyro_writer.take(),
            )
        };
        if let Some(m) = mon {
            m.close();
        }
        if let Some(v) = v4l {
            v.close();
        }
        if let Some(r) = rec {
            r.close();
        }
        if let Some(ref mut w) = gw {
            let _ = w.flush();
        }
    }
}
