use crate::pv9s::{
    adb_forward_with_fallback, ensure_appliance_ready_adb, get_recording_preset,
    get_transport_profile, http_json, read_pv9s_packet_tcp, start_remote_proxy, ReadPacketError,
    SinkManager, FLAG_HEVC, FLAG_KEYFRAME, PROFILE_ORDER, PV9S_HEADER_SIZE, REC_PRESETS,
    TYPE_GYRO_BATCH, TYPE_LIGHT_LRI, TYPE_META_JSON, TYPE_RAW_DNG, TYPE_VIDEO_CONFIG,
    TYPE_VIDEO_FRAME,
};
use anyhow::{bail, Context, Result};
use chrono::Local;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

// ── Headless Studio Receiver (`pureview-stream-rx` parity) ───────────────────

#[derive(Debug, Clone)]
pub struct StreamRxConfig {
    pub preset: Option<String>,
    pub eis: bool,
    pub profile: String,
    pub usb: bool,
    pub host: Option<String>,
    pub port: u16,
    pub control_port: u16,
    pub codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub bitrate: Option<u32>,
    pub no_auto_start: bool,
    pub blackout: bool,
    pub raw_offload: bool,
    pub reconnect: bool,
    pub hwdec: String,
    pub no_monitor: bool,
    pub v4l2: Option<String>,
    pub record: Option<PathBuf>,
    pub raw_out: Option<PathBuf>,
    pub remote_port: u16,
}

pub fn run_stream_rx(mut cfg: StreamRxConfig) -> Result<()> {
    if let Some(pid) = cfg.preset.clone() {
        let Some(rp) = get_recording_preset(&pid) else {
            let names: Vec<&str> = REC_PRESETS.iter().map(|p| p.id).collect();
            bail!("Unknown --preset {:?} (choose: {})", pid, names.join(", "));
        };
        cfg.profile = rp.transport.to_string();
        cfg.blackout = cfg.blackout || rp.blackout;
        cfg.raw_offload = cfg.raw_offload || rp.raw_offload;
        cfg.eis = cfg.eis || rp.eis;
        if cfg.width.is_none() && rp.width > 0 {
            cfg.width = Some(rp.width);
        }
        if cfg.height.is_none() && rp.height > 0 {
            cfg.height = Some(rp.height);
        }
        if cfg.fps.is_none() && rp.fps > 0 {
            cfg.fps = Some(rp.fps);
        }
        if cfg.bitrate.is_none() && rp.bitrate > 0 {
            cfg.bitrate = Some(rp.bitrate);
        }
    }

    let Some(prof) = get_transport_profile(&cfg.profile) else {
        bail!(
            "Unknown profile {:?} (choose: {})",
            cfg.profile,
            PROFILE_ORDER.join(", ")
        );
    };

    let use_usb = cfg.usb || (prof.usb && cfg.host.is_none());
    let host = match cfg.host.clone() {
        Some(h) if !h.is_empty() => h,
        _ if use_usb => "127.0.0.1".to_string(),
        _ => bail!(
            "[ERROR] Profile '{}' requires --host <phone-wifi-ip> (shown in the phone's Wi-Fi badge).",
            cfg.profile
        ),
    };

    let codec = cfg.codec.clone().unwrap_or_else(|| prof.codec.clone());
    let width = cfg.width.unwrap_or(prof.width);
    let height = cfg.height.unwrap_or(prof.height);
    let fps = cfg.fps.unwrap_or(prof.fps);
    let bitrate = cfg.bitrate.unwrap_or(prof.bitrate);
    let adaptive = prof.adaptive;

    println!(
        "[*] Preset: {} | Profile: {} | EIS: {} | Transport: {} | {} {}x{}@{} {} Mbps (adaptive={})",
        cfg.preset.as_deref().unwrap_or("custom"),
        cfg.profile,
        if cfg.eis { "ON" } else { "OFF (Gyroflow)" },
        if use_usb {
            "USB-C (adb forward)".to_string()
        } else {
            format!("Wi-Fi ({host})")
        },
        codec.to_ascii_uppercase(),
        width,
        height,
        fps,
        bitrate,
        adaptive
    );

    let log_cb: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|m| println!("[+] {m}"));
    let mut stream_port = cfg.port;
    let mut control_port = cfg.control_port;
    if use_usb {
        stream_port = adb_forward_with_fallback(cfg.port, cfg.port, &*log_cb)?;
        control_port = adb_forward_with_fallback(cfg.control_port, cfg.control_port, &*log_cb)?;
        println!(
            "[+] USB-C ADB tunnel ready: localhost:{stream_port} (PV9S) & localhost:{control_port} (Control)"
        );
        ensure_appliance_ready_adb(control_port, &*log_cb);
    }

    let sinks = Arc::new(SinkManager::new(
        codec.clone(),
        cfg.hwdec.clone(),
        !cfg.no_monitor,
        cfg.v4l2.clone().unwrap_or_default(),
        cfg.record
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        cfg.raw_out
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        log_cb.clone(),
    ));

    // Headless stream-rx automatically records whenever --record is supplied
    if cfg.record.is_some() {
        sinks.start_recording();
    }

    let remote_proxy = if cfg.remote_port > 0 {
        let sk = sinks.clone();
        let toggle_cb: Arc<dyn Fn() -> (bool, String) + Send + Sync> = Arc::new(move || {
            let started = sk.toggle_recording();
            let (_, _, _, fname, _) = sk.recording_status();
            (started, format!("CLIP {fname}"))
        });
        Some(start_remote_proxy(
            cfg.remote_port,
            host.clone(),
            control_port,
            log_cb.clone(),
            toggle_cb,
        )?)
    } else {
        None
    };

    let mut auto_started = false;
    if !cfg.no_auto_start {
        if let Some(pid) = &cfg.preset {
            let _ = http_json(
                &host,
                control_port,
                "POST",
                "/api/preset",
                Some(&json!({"preset": pid})),
            );
        } else if cfg.eis {
            let _ = http_json(
                &host,
                control_port,
                "POST",
                "/api/settings",
                Some(&json!({"videoStabilization": true})),
            );
        }
        let ctrl = json!({
            "profile": cfg.profile,
            "videoStreaming": true,
            "codec": codec,
            "width": width,
            "height": height,
            "fps": fps,
            "bitrateMbps": bitrate,
            "adaptiveBitrate": adaptive,
            "rawOffloadOnly": cfg.raw_offload,
            "oledBlackout": cfg.blackout,
        });
        match http_json(&host, control_port, "POST", "/api/tether", Some(&ctrl)) {
            Ok(resp) => {
                auto_started = true;
                println!("[+] Phone sensor-head configured: {resp}");
            }
            Err(e) => eprintln!("[!] Control request to /api/tether failed: {e}"),
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone());
    let _ = signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone());

    let mut video_frames = 0u64;
    let mut total_bytes = 0u64;
    let mut last_seq: Option<u32> = None;
    let mut seq_gaps = 0u64;
    let mut last_pose: Option<Value> = None;
    let t0 = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        let addr = format!("{host}:{stream_port}");
        println!("[*] Connecting to PV9S stream at {addr}...");
        let sock_res = std::net::ToSocketAddrs::to_socket_addrs(&addr)
            .ok()
            .and_then(|mut it| it.next())
            .ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, "address resolution failed"))
            .and_then(|sa| TcpStream::connect_timeout(&sa, Duration::from_secs(10)));

        match sock_res {
            Ok(mut sock) => {
                let _ = sock.set_nodelay(true);
                println!("[+] Connected! Receiving PV9S frames (Ctrl+C to stop)...");
                while !stop.load(Ordering::Relaxed) {
                    let pkt = match read_pv9s_packet_tcp(&mut sock, Duration::from_secs(2)) {
                        Ok(p) => p,
                        Err(ReadPacketError::IdleTimeout) => continue,
                        Err(ReadPacketError::Other(e)) => {
                            if !stop.load(Ordering::Relaxed) {
                                eprintln!("[!] Stream interrupted: {e}");
                            }
                            break;
                        }
                    };
                    if let Some(prev) = last_seq {
                        if pkt.sequence > prev + 1 {
                            seq_gaps += (pkt.sequence - prev - 1) as u64;
                        }
                    }
                    last_seq = Some(pkt.sequence);
                    total_bytes += (PV9S_HEADER_SIZE + pkt.payload.len()) as u64;

                    match pkt.ptype {
                        TYPE_META_JSON => {
                            if let Ok(meta) = serde_json::from_slice::<Value>(&pkt.payload) {
                                if let Some(c) = meta.get("codec").and_then(|v| v.as_str()) {
                                    sinks.set_codec(c);
                                }
                                if let Some(sp) = meta.get("scanPose") {
                                    last_pose = Some(sp.clone());
                                } else {
                                    println!("[i] Stream meta: {meta}");
                                }
                            }
                        }
                        TYPE_VIDEO_CONFIG => {
                            sinks.set_codec(if (pkt.flags & FLAG_HEVC) != 0 { "hevc" } else { "h264" });
                            sinks.write_video_config(&pkt.payload);
                        }
                        TYPE_VIDEO_FRAME => {
                            sinks.write_video_frame(&pkt.payload, (pkt.flags & FLAG_KEYFRAME) != 0);
                            video_frames += 1;
                            if video_frames % 150 == 0 {
                                let elapsed = t0.elapsed().as_secs_f64().max(0.001);
                                let mbps = (total_bytes as f64 * 8.0) / (elapsed * 1_000_000.0);
                                let fps_est = video_frames as f64 / elapsed;
                                println!(
                                    "[~] {video_frames} frames | {fps_est:.1} fps | {mbps:.1} Mbps | seq_gaps={seq_gaps}"
                                );
                            }
                        }
                        TYPE_GYRO_BATCH => sinks.write_gyro(&pkt.payload),
                        TYPE_RAW_DNG => {
                            if let Ok(name) = sinks.save_raw_dng(&pkt.payload, pkt.timestamp_ns) {
                                sinks.save_pose_sidecar(&name, last_pose.as_ref());
                            }
                        }
                        TYPE_LIGHT_LRI => {
                            if let Ok(name) = sinks.save_light_lri(&pkt.payload, pkt.timestamp_ns) {
                                sinks.save_pose_sidecar(&name, last_pose.as_ref());
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(e) => eprintln!("[!] Connection interrupted: {e}"),
        }

        if !cfg.reconnect || stop.load(Ordering::Relaxed) {
            break;
        }
        println!("[*] Reconnecting in 1.5s...");
        for _ in 0..15 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if use_usb && !stop.load(Ordering::Relaxed) {
            if let Ok(sp) = adb_forward_with_fallback(cfg.port, cfg.port, &*log_cb) {
                stream_port = sp;
            }
            if let Ok(cp) = adb_forward_with_fallback(cfg.control_port, cfg.control_port, &*log_cb) {
                control_port = cp;
            }
        }
    }

    sinks.close();
    if let Some(rp) = remote_proxy {
        rp.shutdown();
    }
    if auto_started {
        println!("[*] Waking phone OLED and stopping remote encoder...");
        let _ = http_json(
            &host,
            control_port,
            "POST",
            "/api/tether",
            Some(&json!({"videoStreaming": false, "oledBlackout": false})),
        );
    }
    Ok(())
}

// ── Wi-Fi DNG/JPEG HTTP Receiver (`pureview-dng-receiver` parity) ────────────

/// Compact, zero-dependency FIPS 180-4 SHA-256 streaming hasher.
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    pub fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(Self::K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    pub fn finalize_hex(mut self) -> String {
        let bits = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        self.h.iter().map(|v| format!("{v:08x}")).collect()
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn sanitize_filename(raw: &str) -> String {
    let decoded = percent_decode(raw);
    let base = Path::new(decoded.trim())
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        format!("capture_{}.bin", Local::now().format("%Y%m%d_%H%M%S"))
    } else {
        cleaned
    }
}

fn detect_lan_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            Ok(s.local_addr()?.ip().to_string())
        })
        .unwrap_or_else(|_| "127.0.0.1".into())
}

pub struct DngReceiverHandle {
    pub local_port: u16,
    stop: Arc<AtomicBool>,
}

impl DngReceiverHandle {
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn start_dng_receiver_server(
    output_dir: PathBuf,
    host: &str,
    port: u16,
    token: Option<String>,
) -> Result<DngReceiverHandle> {
    fs::create_dir_all(&output_dir)?;
    let listener = TcpListener::bind((host, port))
        .with_context(|| format!("Failed to bind DNG receiver on {host}:{port}"))?;
    let local_port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();
    let token_arc = Arc::new(token);

    thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let dir = output_dir.clone();
                    let tok = token_arc.clone();
                    thread::spawn(move || {
                        let _ = handle_dng_upload_client(stream, &dir, tok.as_deref());
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
    });

    Ok(DngReceiverHandle { local_port, stop })
}

fn handle_dng_upload_client(
    mut stream: TcpStream,
    dest_root: &Path,
    auth_token: Option<&str>,
) -> Result<()> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    let mut content_len: usize = 0;
    let mut auth_hdr = String::new();
    let mut token_hdr = String::new();
    let mut x_filename = String::new();

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if let Some((k, v)) = trimmed.split_once(':') {
            let val = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_len = val.parse().unwrap_or(0),
                "authorization" => auth_hdr = val.to_string(),
                "x-appliance-token" => token_hdr = val.to_string(),
                "x-filename" => x_filename = val.to_string(),
                _ => {}
            }
        }
    }

    let send_json = |s: &mut TcpStream, code: u16, reason: &str, body: &str| {
        let resp = format!(
            "HTTP/1.1 {code} {reason}\r\nServer: PureViewDNGReceiver/1.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = s.write_all(resp.as_bytes());
        let _ = s.flush();
    };

    if method == "GET" {
        send_json(
            &mut stream,
            200,
            "OK",
            "{\"status\":\"ok\",\"service\":\"PureView9 DNG Receiver\"}\n",
        );
        return Ok(());
    }

    if method != "PUT" && method != "POST" {
        send_json(&mut stream, 405, "Method Not Allowed", "{\"error\":\"method_not_allowed\"}\n");
        return Ok(());
    }

    if let Some(expected) = auth_token {
        let bearer = format!("Bearer {expected}");
        if auth_hdr != bearer && token_hdr != expected {
            send_json(&mut stream, 401, "Unauthorized", "{\"error\":\"unauthorized\"}\n");
            return Ok(());
        }
    }

    if content_len == 0 {
        send_json(&mut stream, 400, "Bad Request", "{\"error\":\"empty_body\"}\n");
        return Ok(());
    }

    let path_tail = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let raw_name = if !x_filename.is_empty() {
        x_filename.as_str()
    } else if !path_tail.is_empty() && path_tail != "upload" {
        path_tail
    } else {
        ""
    };
    let filename = sanitize_filename(raw_name);

    let day_dir = dest_root.join(Local::now().format("%Y-%m-%d").to_string());
    fs::create_dir_all(&day_dir)?;
    let mut out_path = day_dir.join(&filename);
    if out_path.exists() {
        let stem = out_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "capture".into());
        let ext = out_path
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        let mut idx = 1usize;
        while day_dir.join(format!("{stem}_{idx}{ext}")).exists() {
            idx += 1;
        }
        out_path = day_dir.join(format!("{stem}_{idx}{ext}"));
    }

    let tmp_path = out_path.with_file_name(format!(
        "{}.part",
        out_path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let mut hasher = Sha256::new();
    let mut remaining = content_len;
    let mut buf = [0u8; 65536];
    {
        let mut out_file = File::create(&tmp_path)?;
        while remaining > 0 {
            let want = remaining.min(buf.len());
            let n = reader.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            out_file.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            remaining -= n;
        }
        out_file.flush()?;
    }

    fs::rename(&tmp_path, &out_path)?;
    let digest = hasher.finalize_hex();
    let written = content_len - remaining;
    let mb = written as f64 / (1024.0 * 1024.0);
    println!(
        "[+] Saved {} ({:.2} MB | sha256={}...)",
        out_path.display(),
        mb,
        &digest[..12]
    );

    let saved_name = out_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(filename);
    let body = format!(
        "{{\"saved\":\"{saved_name}\",\"bytes\":{written},\"sha256\":\"{digest}\"}}\n"
    );
    send_json(&mut stream, 201, "Created", &body);
    Ok(())
}

pub fn run_dng_receiver(
    output_dir: PathBuf,
    host: String,
    port: u16,
    token: Option<String>,
) -> Result<()> {
    fs::create_dir_all(&output_dir)?;
    let abs_dir = fs::canonicalize(&output_dir).unwrap_or_else(|_| output_dir.clone());
    let lan_ip = detect_lan_ip();
    let handle = start_dng_receiver_server(output_dir, &host, port, token)?;

    println!("======================================================================");
    println!(" PureView9 Wi-Fi DNG/JPEG Receiver listening on {host}:{}", handle.local_port);
    println!(" Destination: {}", abs_dir.display());
    println!(" Phone Auto-Upload URL: http://{lan_ip}:{}/upload", handle.local_port);
    println!("======================================================================");

    let stop = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone());
    let _ = signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone());

    while !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100));
    }
    println!("\n[*] Shutting down receiver.");
    handle.shutdown();
    Ok(())
}
