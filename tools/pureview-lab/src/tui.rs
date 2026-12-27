use crate::pv9s::{
    adb_forward_with_fallback, ensure_appliance_ready_adb, get_recording_preset,
    get_transport_profile, http_json, open_browser_url, read_pv9s_packet_tcp, start_remote_proxy,
    ReadPacketError, RemoteProxyHandle, SinkManager, TransportProfile, FLAG_HEVC, FLAG_KEYFRAME,
    PROFILE_ORDER, PV9S_HEADER_SIZE, REC_PRESETS, TYPE_GYRO_BATCH, TYPE_LIGHT_LRI, TYPE_META_JSON,
    TYPE_RAW_DNG, TYPE_VIDEO_CONFIG, TYPE_VIDEO_FRAME,
};
use anyhow::{bail, Result};
use chrono::Local;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph},
    Frame, Terminal,
};
use serde_json::{json, Value};
use std::io;
use std::net::TcpStream;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, RwLock,
};
use std::thread;
use std::time::{Duration, Instant};

// ── Night City / Cyberpunk Truecolor Palette ─────────────────────────────────

const COL_CYAN: Color = Color::Rgb(0, 240, 255);
const COL_MAGENTA: Color = Color::Rgb(255, 0, 110);
const COL_YELLOW: Color = Color::Rgb(255, 230, 0);
const COL_GREEN: Color = Color::Rgb(0, 255, 159);
const COL_RED: Color = Color::Rgb(255, 42, 85);
const COL_VIOLET: Color = Color::Rgb(189, 0, 255);
const COL_DIM: Color = Color::Rgb(108, 122, 137);
const COL_WHITE: Color = Color::Rgb(238, 244, 255);
const COL_BG_DARK: Color = Color::Rgb(11, 14, 23);
const COL_AMBER: Color = Color::Rgb(255, 158, 0);

const SPARK_CHARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const ISO_CYCLE: &[i64] = &[0, 100, 200, 400, 800, 1600, 3200];
const SHUTTER_OPTS: &[(&str, i64)] = &[
    ("AUTO", 0),
    ("1/1000", 1_000_000),
    ("1/250", 4_000_000),
    ("1/60", 16_666_667),
    ("1/30", 33_333_333),
    ("1/15", 66_666_667),
    ("1/4s", 250_000_000),
    ("1s", 1_000_000_000),
];
const ENGINE_CYCLE: &[&str] = &["LIGHT_5CAM_DIRECT", "FAST_CAMERA2_PRO", "HYBRID_STOCK_5CAM"];
const ASIC_PRESET_CYCLE: &[&str] = &["FUSION_5CAM", "MONO_3CAM", "DEPTH_1200", "NONE"];

// ── CLI Configuration & Shared Studio State ──────────────────────────────────

#[derive(Debug, Clone)]
pub struct TuiConfig {
    pub preset: Option<String>,
    pub eis: bool,
    pub profile: String,
    pub usb: bool,
    pub host: String,
    pub port: u16,
    pub control_port: u16,
    pub codec: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub no_auto_start: bool,
    pub auto_record: bool,
    pub blackout: bool,
    pub raw_offload: bool,
    pub hwdec: String,
    pub no_monitor: bool,
    pub v4l2: String,
    pub record_dir: String,
    pub raw_out_dir: String,
    pub remote_port: u16,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            preset: None,
            eis: false,
            profile: "usb-studio".into(),
            usb: false,
            host: String::new(),
            port: 9095,
            control_port: 8080,
            codec: None,
            width: 0,
            height: 0,
            fps: 0,
            bitrate: 0,
            no_auto_start: false,
            auto_record: false,
            blackout: false,
            raw_offload: false,
            hwdec: "nvdec".into(),
            no_monitor: false,
            v4l2: String::new(),
            record_dir: String::new(),
            raw_out_dir: "./StudioCaptures/raw".into(),
            remote_port: 8088,
        }
    }
}

pub struct StateInner {
    pub prof: TransportProfile,
    pub use_usb: bool,
    pub host: String,
    pub stream_port: u16,
    pub control_port: u16,
    pub streaming: bool,
    pub blackout: bool,
    pub raw_offload: bool,
    pub monitor_on: bool,
    pub connected: bool,
    pub video_frames: u64,
    pub raw_saved: u64,
    pub lri_saved: u64,
    pub total_bytes: u64,
    pub current_mbps: f64,
    pub current_fps: f64,
    pub mbps_history: Vec<f64>,
    pub logs: Vec<String>,
    pub status_json: Value,
    pub last_scan_pose: Option<Value>,
    pub last_sample_t: Instant,
    pub last_bytes: u64,
    pub last_frames: u64,
}

pub struct StudioState {
    pub cfg: TuiConfig,
    pub inner: RwLock<StateInner>,
    pub sinks: Mutex<Option<Arc<SinkManager>>>,
    proxy: Mutex<Option<RemoteProxyHandle>>,
    stop: AtomicBool,
}

impl StudioState {
    pub fn new(mut cfg: TuiConfig) -> Result<Arc<Self>> {
        if let Some(pid) = cfg.preset.clone() {
            let Some(rp) = get_recording_preset(&pid) else {
                let names: Vec<&str> = REC_PRESETS.iter().map(|p| p.id).collect();
                bail!("Unknown --preset {:?} (choose: {})", pid, names.join(", "));
            };
            cfg.profile = rp.transport.to_string();
            if !cfg.blackout {
                cfg.blackout = rp.blackout;
            }
            if !cfg.raw_offload {
                cfg.raw_offload = rp.raw_offload;
            }
            if !cfg.eis {
                cfg.eis = rp.eis;
            }
            if cfg.width == 0 && rp.width > 0 {
                cfg.width = rp.width;
            }
            if cfg.height == 0 && rp.height > 0 {
                cfg.height = rp.height;
            }
            if cfg.fps == 0 && rp.fps > 0 {
                cfg.fps = rp.fps;
            }
            if cfg.bitrate == 0 && rp.bitrate > 0 {
                cfg.bitrate = rp.bitrate;
            }
        }

        let Some(mut prof) = get_transport_profile(&cfg.profile) else {
            bail!(
                "Unknown profile {:?} (choose: {})",
                cfg.profile,
                PROFILE_ORDER.join(", ")
            );
        };
        if !prof.usb && !cfg.usb && cfg.host.is_empty() {
            bail!("Profile {:?} requires --host <phone-ip>", cfg.profile);
        }

        let use_usb = cfg.usb || (prof.usb && cfg.host.is_empty());
        let host = if cfg.host.is_empty() && use_usb {
            "127.0.0.1".to_string()
        } else {
            cfg.host.clone()
        };
        if let Some(c) = &cfg.codec {
            prof.codec = c.clone();
        }
        if cfg.width > 0 {
            prof.width = cfg.width;
        }
        if cfg.height > 0 {
            prof.height = cfg.height;
        }
        if cfg.fps > 0 {
            prof.fps = cfg.fps;
        }
        if cfg.bitrate > 0 {
            prof.bitrate = cfg.bitrate;
        }

        let streaming = !cfg.no_auto_start;
        let blackout = cfg.blackout;
        let raw_offload = cfg.raw_offload;
        let monitor_on = !cfg.no_monitor;
        let stream_port = cfg.port;
        let control_port = cfg.control_port;

        Ok(Arc::new(Self {
            cfg,
            inner: RwLock::new(StateInner {
                prof,
                use_usb,
                host,
                stream_port,
                control_port,
                streaming,
                blackout,
                raw_offload,
                monitor_on,
                connected: false,
                video_frames: 0,
                raw_saved: 0,
                lri_saved: 0,
                total_bytes: 0,
                current_mbps: 0.0,
                current_fps: 0.0,
                mbps_history: vec![0.0; 48],
                logs: Vec::with_capacity(200),
                status_json: json!({}),
                last_scan_pose: None,
                last_sample_t: Instant::now(),
                last_bytes: 0,
                last_frames: 0,
            }),
            sinks: Mutex::new(None),
            proxy: Mutex::new(None),
            stop: AtomicBool::new(false),
        }))
    }

    pub fn log(&self, msg: impl AsRef<str>) {
        let line = format!("[{}] {}", Local::now().format("%H:%M:%S"), msg.as_ref());
        let mut g = self.inner.write().unwrap();
        g.logs.push(line);
        if g.logs.len() > 200 {
            let excess = g.logs.len() - 200;
            g.logs.drain(0..excess);
        }
    }

    fn control_endpoint(&self) -> (String, u16) {
        let g = self.inner.read().unwrap();
        (g.host.clone(), g.control_port)
    }

    fn get_sinks(&self) -> Option<Arc<SinkManager>> {
        self.sinks.lock().unwrap().clone()
    }

    pub fn start(self: &Arc<Self>) {
        let use_usb = self.inner.read().unwrap().use_usb;
        if use_usb {
            let log_ref = |m: String| self.log(m);
            let sp_res = adb_forward_with_fallback(self.cfg.port, self.cfg.port, &log_ref);
            let cp_res =
                adb_forward_with_fallback(self.cfg.control_port, self.cfg.control_port, &log_ref);
            let mut ok_sp = None;
            let mut ok_cp = None;
            match sp_res {
                Ok(sp) => {
                    self.inner.write().unwrap().stream_port = sp;
                    ok_sp = Some(sp);
                }
                Err(e) => self.log(format!("ADB STREAM ERR: {e}")),
            }
            match cp_res {
                Ok(cp) => {
                    self.inner.write().unwrap().control_port = cp;
                    ok_cp = Some(cp);
                }
                Err(e) => self.log(format!("ADB CTRL ERR: {e}")),
            }
            if let (Some(sp), Some(cp)) = (ok_sp, ok_cp) {
                self.log(format!("USB-C TUNNEL LOCKED :: :{sp} (PV9S) / :{cp} (CTRL)"));
                ensure_appliance_ready_adb(cp, &log_ref);
            }
        }

        let (codec, mon_on) = {
            let g = self.inner.read().unwrap();
            (g.prof.codec.clone(), g.monitor_on)
        };
        let state_for_log = self.clone();
        let log_cb: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |m| state_for_log.log(m));
        let sinks = Arc::new(SinkManager::new(
            codec,
            self.cfg.hwdec.clone(),
            mon_on,
            self.cfg.v4l2.clone(),
            self.cfg.record_dir.clone(),
            self.cfg.raw_out_dir.clone(),
            log_cb.clone(),
        ));
        *self.sinks.lock().unwrap() = Some(sinks.clone());

        if self.cfg.auto_record {
            sinks.start_recording();
        }

        if self.cfg.remote_port > 0 {
            let (h, cp) = self.control_endpoint();
            let state_toggle = self.clone();
            let toggle_cb: Arc<dyn Fn() -> (bool, String) + Send + Sync> = Arc::new(move || {
                state_toggle.toggle_clip_record();
                if let Some(sk) = state_toggle.get_sinks() {
                    let (rec, armed, elapsed, fname, _) = sk.recording_status();
                    if rec || armed {
                        return (true, format!("CLIP {fname}"));
                    }
                    return (false, format!("SAVED {} ({})", fname, format_duration_clock(elapsed)));
                }
                (false, "NO SINKS".into())
            });
            match start_remote_proxy(self.cfg.remote_port, h, cp, log_cb, toggle_cb) {
                Ok(handle) => *self.proxy.lock().unwrap() = Some(handle),
                Err(e) => self.log(format!("REMOTE BRIDGE ERR: {e}")),
            }
        }

        // Serialized startup configuration (preset/EIS before tether start — zero race!)
        {
            let st = self.clone();
            thread::spawn(move || {
                if let Some(pid) = st.cfg.preset.clone() {
                    st.apply_recording_preset(&pid);
                } else if st.cfg.eis {
                    st.patch_setting(json!({"videoStabilization": true}), "IN-CAM EIS ON");
                }
                let want_live = st.inner.read().unwrap().streaming || st.cfg.auto_record;
                if want_live {
                    st.apply_tether(true);
                }
            });
        }

        // Background PV9S receiver loop
        {
            let st = self.clone();
            thread::spawn(move || st.stream_loop());
        }

        // Background 1 Hz telemetry poller
        {
            let st = self.clone();
            thread::spawn(move || st.poll_loop());
        }
    }

    pub fn apply_tether(&self, want_stream: bool) {
        let (p, blk, raw) = {
            let mut g = self.inner.write().unwrap();
            g.streaming = want_stream;
            (g.prof.clone(), g.blackout, g.raw_offload)
        };
        let (host, port) = self.control_endpoint();
        let payload = json!({
            "profile": p.id,
            "videoStreaming": want_stream,
            "codec": p.codec,
            "width": p.width,
            "height": p.height,
            "fps": p.fps,
            "bitrateMbps": p.bitrate,
            "adaptiveBitrate": p.adaptive,
            "rawOffloadOnly": raw,
            "oledBlackout": blk,
        });
        if let Err(e) = http_json(&host, port, "POST", "/api/tether", Some(&payload)) {
            self.log(format!("CTRL ERR /api/tether: {e}"));
            return;
        }
        let mode = if want_stream { "LIVE" } else { "STANDBY" };
        self.log(format!(
            "SENSOR-HEAD -> {} [{} {}x{}@{} {}M]",
            mode, p.id, p.width, p.height, p.fps, p.bitrate
        ));
    }

    pub fn fire_shutter(&self) {
        let (host, port) = self.control_endpoint();
        if let Err(e) = http_json(&host, port, "POST", "/api/capture", Some(&json!({}))) {
            self.log(format!("SHUTTER ERR: {e}"));
            return;
        }
        self.log("SHUTTER TRIGGERED -> CAPTURE REQUEST SENT");
    }

    pub fn toggle_clip_record(&self) {
        let Some(sk) = self.get_sinks() else {
            return;
        };
        let started = sk.toggle_recording();
        if started {
            let is_live = self.inner.read().unwrap().streaming;
            if !is_live {
                self.apply_tether(true);
            }
        }
    }

    pub fn toggle_uplink(&self) {
        let cur = self.inner.read().unwrap().streaming;
        if cur {
            if let Some(sk) = self.get_sinks() {
                sk.stop_recording();
            }
        }
        self.apply_tether(!cur);
    }

    pub fn toggle_blackout(&self) {
        let (blk, cur) = {
            let mut g = self.inner.write().unwrap();
            g.blackout = !g.blackout;
            (g.blackout, g.streaming)
        };
        self.apply_tether(cur);
        if blk {
            self.log("OLED BLACKOUT -> ENGAGED (0W COOL MODE)");
        } else {
            self.log("OLED BLACKOUT -> AWAKE");
        }
    }

    pub fn toggle_raw_offload(&self) {
        let (raw, cur) = {
            let mut g = self.inner.write().unwrap();
            g.raw_offload = !g.raw_offload;
            (g.raw_offload, g.streaming)
        };
        self.apply_tether(cur);
        if raw {
            self.log("RAW16 TARGET -> HOST NVME (0B PHONE STORAGE)");
        } else {
            self.log("RAW16 TARGET -> PHONE DISK");
        }
    }

    pub fn toggle_monitor(&self) {
        if let Some(sk) = self.get_sinks() {
            let on = sk.toggle_monitor();
            self.inner.write().unwrap().monitor_on = on;
        }
    }

    pub fn cycle_profile(&self) {
        let cur = {
            let mut g = self.inner.write().unwrap();
            let idx = PROFILE_ORDER
                .iter()
                .position(|&id| id == g.prof.id)
                .unwrap_or(0);
            let next_id = PROFILE_ORDER[(idx + 1) % PROFILE_ORDER.len()];
            if let Some(tp) = get_transport_profile(next_id) {
                g.prof = tp;
            }
            g.streaming
        };
        self.apply_tether(cur);
    }

    fn patch_setting(&self, patch: Value, label: &str) {
        let (host, port) = self.control_endpoint();
        match http_json(&host, port, "POST", "/api/settings", Some(&patch)) {
            Ok(resp) => {
                self.log(format!("CAM CTRL -> {label}"));
                if let Some(st) = resp.get("settings") {
                    if let Some(obj) = self.inner.write().unwrap().status_json.as_object_mut() {
                        obj.insert("settings".into(), st.clone());
                    }
                }
            }
            Err(e) => self.log(format!("SETTINGS ERR: {e}")),
        }
    }

    fn get_nested(&self, k1: &str, k2: &str) -> Value {
        let g = self.inner.read().unwrap();
        g.status_json
            .get(k1)
            .and_then(|v| v.get(k2))
            .cloned()
            .unwrap_or(Value::Null)
    }

    pub fn cycle_iso(&self) {
        let cur = self.get_nested("settings", "manualIso").as_i64().unwrap_or(0);
        let idx = ISO_CYCLE.iter().position(|&v| v == cur).unwrap_or(0);
        let nxt = ISO_CYCLE[(idx + 1) % ISO_CYCLE.len()];
        let (val, lbl) = if nxt > 0 {
            (json!(nxt), format!("ISO {nxt}"))
        } else {
            (Value::Null, "ISO AUTO".into())
        };
        self.patch_setting(json!({"manualIso": val}), &lbl);
    }

    pub fn cycle_shutter(&self) {
        let cur = self
            .get_nested("settings", "manualExposureNs")
            .as_i64()
            .unwrap_or(0);
        let idx = SHUTTER_OPTS.iter().position(|&(_, ns)| ns == cur).unwrap_or(0);
        let (lbl, ns) = SHUTTER_OPTS[(idx + 1) % SHUTTER_OPTS.len()];
        let val = if ns > 0 { json!(ns) } else { Value::Null };
        self.patch_setting(json!({"manualExposureNs": val}), &format!("SHUTTER {lbl}"));
    }

    pub fn cycle_engine(&self) {
        let cur = self
            .get_nested("settings", "engineMode")
            .as_str()
            .unwrap_or(ENGINE_CYCLE[0])
            .to_string();
        let idx = ENGINE_CYCLE.iter().position(|&v| v == cur).unwrap_or(0);
        let nxt = ENGINE_CYCLE[(idx + 1) % ENGINE_CYCLE.len()];
        self.patch_setting(json!({"engineMode": nxt}), &format!("ENGINE {nxt}"));
    }

    pub fn cycle_asic_preset(&self) {
        let cur = self
            .get_nested("settings", "lightPreset")
            .as_str()
            .unwrap_or(ASIC_PRESET_CYCLE[0])
            .to_string();
        let idx = ASIC_PRESET_CYCLE.iter().position(|&v| v == cur).unwrap_or(0);
        let nxt = ASIC_PRESET_CYCLE[(idx + 1) % ASIC_PRESET_CYCLE.len()];
        self.patch_setting(json!({"lightPreset": nxt}), &format!("ASIC PRESET {nxt}"));
    }

    pub fn toggle_eis(&self) {
        let cur = self
            .get_nested("settings", "videoStabilization")
            .as_bool()
            .unwrap_or(false);
        let next = !cur;
        let lbl = if next {
            "EIS ON (IN-CAM STABILIZED)"
        } else {
            "EIS OFF (CLEAN GYROFLOW .GCSV)"
        };
        self.patch_setting(json!({"videoStabilization": next}), lbl);
    }

    pub fn toggle_torch(&self) {
        let cur = self
            .get_nested("settings", "torchEnabled")
            .as_bool()
            .unwrap_or(false);
        let next = !cur;
        let lbl = if next {
            "TORCH LED ON (CLOSE ILLUM)"
        } else {
            "TORCH LED OFF"
        };
        self.patch_setting(json!({"torchEnabled": next}), lbl);
    }

    pub fn toggle_mono(&self) {
        let cur = self
            .get_nested("settings", "monochromeMode")
            .as_bool()
            .unwrap_or(false);
        let next = !cur;
        let lbl = if next {
            "NIGHT B&W MONO ISP MODE"
        } else {
            "COLOR ISP MODE"
        };
        self.patch_setting(json!({"monochromeMode": next}), lbl);
    }

    pub fn apply_recording_preset(&self, preset_id: &str) {
        let Some(rp) = get_recording_preset(preset_id) else {
            return;
        };
        let (host, port) = self.control_endpoint();
        match http_json(
            &host,
            port,
            "POST",
            "/api/preset",
            Some(&json!({"preset": preset_id})),
        ) {
            Ok(resp) => {
                let mut g = self.inner.write().unwrap();
                if let Some(mut tp) = get_transport_profile(rp.transport) {
                    if rp.width > 0 {
                        tp.width = rp.width;
                    }
                    if rp.height > 0 {
                        tp.height = rp.height;
                    }
                    if rp.fps > 0 {
                        tp.fps = rp.fps;
                    }
                    if rp.bitrate > 0 {
                        tp.bitrate = rp.bitrate;
                    }
                    g.prof = tp;
                }
                g.blackout = rp.blackout;
                g.raw_offload = rp.raw_offload;
                if let Some(obj) = g.status_json.as_object_mut() {
                    if let Some(st) = resp.get("settings") {
                        obj.insert("settings".into(), st.clone());
                    }
                    if let Some(th) = resp.get("tether") {
                        obj.insert("tether".into(), th.clone());
                    }
                }
                drop(g);
                self.log(format!("RECORDING PRESET -> {} ({})", preset_id, rp.label));
            }
            Err(e) => self.log(format!("PRESET ERR: {e}")),
        }
    }

    pub fn cycle_recording_preset(&self) {
        let cur = self
            .get_nested("settings", "activePreset")
            .as_str()
            .unwrap_or("")
            .to_string();
        let next_idx = REC_PRESETS
            .iter()
            .position(|p| p.id == cur)
            .map(|i| (i + 1) % REC_PRESETS.len())
            .unwrap_or(0);
        self.apply_recording_preset(REC_PRESETS[next_idx].id);
    }

    pub fn zero_scan_sensors(&self) {
        let (host, port) = self.control_endpoint();
        let payload = json!({
            "zeroAltitude": true,
            "zeroMagneticBaseline": true,
        });
        match http_json(&host, port, "POST", "/api/sensors/config", Some(&payload)) {
            Ok(resp) => {
                if let Some(obj) = self.inner.write().unwrap().status_json.as_object_mut() {
                    obj.insert("sensors".into(), resp);
                }
                self.log("3D SCAN SENSORS ZEROED :: ΔALT=0.0m // MAG BASELINE LOCKED");
            }
            Err(e) => self.log(format!("SENSOR ZERO ERR: {e}")),
        }
    }

    pub fn launch_five_cam(&self) {
        let (host, port) = self.control_endpoint();
        if let Err(e) = http_json(&host, port, "POST", "/api/launch-5cam", Some(&json!({}))) {
            self.log(format!("5-CAM LAUNCH ERR: {e}"));
            return;
        }
        self.log("5-CAM ENGINE LAUNCHED :: LRI INTERCEPTOR ARMED");
    }

    pub fn open_web_ui(&self) {
        let (host, cp) = self.control_endpoint();
        let target = if self.cfg.remote_port > 0 {
            format!("http://127.0.0.1:{}", self.cfg.remote_port)
        } else {
            format!("http://{host}:{cp}")
        };
        match open_browser_url(&target) {
            Ok(_) => self.log(format!("WEB STUDIO -> {target}")),
            Err(e) => self.log(format!("WEB OPEN ERR: {e}")),
        }
    }

    fn current_pose_snapshot(&self) -> Option<Value> {
        let g = self.inner.read().unwrap();
        if let Some(sp) = &g.last_scan_pose {
            return Some(sp.clone());
        }
        g.status_json.get("sensors").cloned()
    }

    fn poll_loop(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(1));
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let (host, port) = self.control_endpoint();
            let polled = http_json(&host, port, "GET", "/api/status", None).ok();
            let now = Instant::now();
            let mut g = self.inner.write().unwrap();
            if let Some(st) = polled {
                g.status_json = st;
            }
            let dt = now.duration_since(g.last_sample_t).as_secs_f64().max(0.2);
            let d_bytes = g.total_bytes.saturating_sub(g.last_bytes);
            let d_frames = g.video_frames.saturating_sub(g.last_frames);
            let mbps = (d_bytes as f64 * 8.0) / (dt * 1_000_000.0);
            g.current_mbps = mbps;
            g.current_fps = d_frames as f64 / dt;
            if !g.mbps_history.is_empty() {
                g.mbps_history.remove(0);
            }
            g.mbps_history.push(mbps);
            g.last_sample_t = now;
            g.last_bytes = g.total_bytes;
            g.last_frames = g.video_frames;
        }
    }

    fn stream_loop(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            let (host, sport) = {
                let g = self.inner.read().unwrap();
                (g.host.clone(), g.stream_port)
            };
            let addr = format!("{host}:{sport}");
            let Ok(sock_addr) = std::net::ToSocketAddrs::to_socket_addrs(&addr)
                .ok()
                .and_then(|mut it| it.next())
                .ok_or(())
            else {
                thread::sleep(Duration::from_millis(1500));
                continue;
            };

            let mut conn = match TcpStream::connect_timeout(&sock_addr, Duration::from_secs(4)) {
                Ok(c) => c,
                Err(e) => {
                    self.log(format!("LINK RETRY ({addr}) :: {e}"));
                    for _ in 0..15 {
                        if self.stop.load(Ordering::Relaxed) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    continue;
                }
            };
            let _ = conn.set_nodelay(true);
            self.inner.write().unwrap().connected = true;
            self.log(format!("PV9S LINK LOCKED -> {addr}"));

            let sinks = self.get_sinks();
            while !self.stop.load(Ordering::Relaxed) {
                let pkt = match read_pv9s_packet_tcp(&mut conn, Duration::from_secs(5)) {
                    Ok(p) => p,
                    Err(ReadPacketError::IdleTimeout) => continue,
                    Err(ReadPacketError::Other(e)) => {
                        if !self.stop.load(Ordering::Relaxed) {
                            self.log(format!("PV9S LINK INTERRUPTED :: {e}"));
                        }
                        break;
                    }
                };

                self.inner.write().unwrap().total_bytes += (PV9S_HEADER_SIZE + pkt.payload.len()) as u64;

                match pkt.ptype {
                    TYPE_META_JSON => {
                        if let Ok(meta) = serde_json::from_slice::<Value>(&pkt.payload) {
                            if let Some(codec) = meta.get("codec").and_then(|v| v.as_str()) {
                                if let Some(sk) = &sinks {
                                    sk.set_codec(codec);
                                }
                            }
                            if let Some(sp) = meta.get("scanPose") {
                                self.inner.write().unwrap().last_scan_pose = Some(sp.clone());
                            } else if let Some(msg) = meta.get("status").and_then(|v| v.as_str()) {
                                self.log(format!("HAL :: {msg}"));
                            } else if let Some(prof) = meta.get("profile").and_then(|v| v.as_str()) {
                                self.log(format!(
                                    "STREAM :: {} {} {}x{}@{}",
                                    prof,
                                    meta.get("codec")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_ascii_uppercase(),
                                    meta.get("width").and_then(|v| v.as_u64()).unwrap_or(0),
                                    meta.get("height").and_then(|v| v.as_u64()).unwrap_or(0),
                                    meta.get("fps").and_then(|v| v.as_u64()).unwrap_or(0),
                                ));
                            }
                        }
                    }
                    TYPE_VIDEO_CONFIG => {
                        if let Some(sk) = &sinks {
                            if (pkt.flags & FLAG_HEVC) != 0 {
                                sk.set_codec("hevc");
                            } else {
                                sk.set_codec("h264");
                            }
                            sk.write_video_config(&pkt.payload);
                        }
                    }
                    TYPE_VIDEO_FRAME => {
                        if let Some(sk) = &sinks {
                            sk.write_video_frame(&pkt.payload, (pkt.flags & FLAG_KEYFRAME) != 0);
                        }
                        self.inner.write().unwrap().video_frames += 1;
                    }
                    TYPE_GYRO_BATCH => {
                        if let Some(sk) = &sinks {
                            sk.write_gyro(&pkt.payload);
                        }
                    }
                    TYPE_RAW_DNG => {
                        if let Some(sk) = &sinks {
                            match sk.save_raw_dng(&pkt.payload, pkt.timestamp_ns) {
                                Ok(name) => {
                                    sk.save_pose_sidecar(&name, self.current_pose_snapshot().as_ref());
                                    self.inner.write().unwrap().raw_saved += 1;
                                }
                                Err(e) => self.log(format!("RAW DNG SAVE ERR: {e}")),
                            }
                        }
                    }
                    TYPE_LIGHT_LRI => {
                        if let Some(sk) = &sinks {
                            match sk.save_light_lri(&pkt.payload, pkt.timestamp_ns) {
                                Ok(name) => {
                                    sk.save_pose_sidecar(&name, self.current_pose_snapshot().as_ref());
                                    self.inner.write().unwrap().lri_saved += 1;
                                }
                                Err(e) => self.log(format!("5-CAM LRI SAVE ERR: {e}")),
                            }
                        }
                    }
                    _ => {}
                }
            }

            self.inner.write().unwrap().connected = false;
            for _ in 0..15 {
                if self.stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(sk) = self.get_sinks() {
            sk.close();
        }
        if let Some(p) = self.proxy.lock().unwrap().take() {
            p.shutdown();
        }
        let (host, port) = self.control_endpoint();
        let _ = http_json(
            &host,
            port,
            "POST",
            "/api/tether",
            Some(&json!({"videoStreaming": false, "oledBlackout": false})),
        );
    }
}

// ── Formatting & Waveform Helpers ────────────────────────────────────────────

pub fn format_duration_clock(d: Duration) -> String {
    let total = d.as_secs();
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        (total % 3600) / 60,
        total % 60
    )
}

fn trunc_text(s: &str, max_len: usize) -> String {
    if max_len == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_len {
        return s.to_string();
    }
    if max_len == 1 {
        return chars[0].to_string();
    }
    let mut out: String = chars[..max_len - 1].iter().collect();
    out.push('…');
    out
}

fn format_shutter(ns: i64) -> String {
    if ns <= 0 {
        return "AUTO".into();
    }
    if ns >= 900_000_000 {
        return format!("{:.1}s", ns as f64 / 1e9);
    }
    let denom = ((1e9 / ns as f64).round() as i64).max(1);
    format!("1/{denom}")
}

fn format_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", n as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn make_bar(ratio: f64, width: usize) -> String {
    let r = ratio.clamp(0.0, 1.0);
    let filled = (r * width as f64).round() as usize;
    let empty = width.saturating_sub(filled);
    format!("{}{}", "█".repeat(filled), "░".repeat(empty))
}

fn make_waveform_3row(vals: &[f64], max_val: f64, width: usize) -> (String, String, String) {
    let mv = max_val.max(1.0);
    let start = vals.len().saturating_sub(width);
    let slice = &vals[start..];
    let pad = width.saturating_sub(slice.len());
    let mut top = String::with_capacity(width * 3);
    let mut mid = String::with_capacity(width * 3);
    let mut bot = String::with_capacity(width * 3);
    for _ in 0..pad {
        top.push(' ');
        mid.push(' ');
        bot.push('▁');
    }
    for &v in slice {
        let r = (v / mv).clamp(0.0, 1.0);
        let lvl = (r * 24.0).round() as usize;
        let b = lvl.min(8);
        let m = lvl.saturating_sub(8).min(8);
        let t = lvl.saturating_sub(16).min(8);
        bot.push(if b == 0 { '▁' } else { SPARK_CHARS[b] });
        mid.push(SPARK_CHARS[m]);
        top.push(SPARK_CHARS[t]);
    }
    (top, mid, bot)
}

fn make_sparkline(vals: &[f64], max_val: f64, width: usize) -> String {
    let mv = max_val.max(1.0);
    let start = vals.len().saturating_sub(width);
    let slice = &vals[start..];
    let pad = width.saturating_sub(slice.len());
    let mut out = String::with_capacity(width * 3);
    for _ in 0..pad {
        out.push(' ');
    }
    for &v in slice {
        let r = (v / mv).clamp(0.0, 1.0);
        let idx = (r * (SPARK_CHARS.len() - 1) as f64).round() as usize;
        out.push(SPARK_CHARS[idx]);
    }
    out
}

// ── Responsive Ratatui Cyberpunk Renderer (XMonad-Ready) ─────────────────────

pub fn draw_ui(f: &mut Frame, state: &StudioState, tick: u64, pulse_until: u64) {
    let area = f.area();
    let w = area.width as usize;
    let h = area.height as usize;

    if w < 36 || h < 10 {
        let msg = Paragraph::new(Line::from(Span::styled(
            format!("AOP-09 // RESIZE TILE ({w}x{h})"),
            Style::default().fg(COL_YELLOW).add_modifier(Modifier::BOLD),
        )));
        f.render_widget(msg, area);
        return;
    }

    let snap = state.inner.read().unwrap();
    let connected = snap.connected;
    let cur_mbps = snap.current_mbps;
    let cur_fps = snap.current_fps;
    let v_frames = snap.video_frames;
    let raw_saved = snap.raw_saved;
    let tot_bytes = snap.total_bytes;
    let prof = snap.prof.clone();
    let use_usb = snap.use_usb;
    let host = snap.host.clone();
    let s_port = snap.stream_port;
    let blk_local = snap.blackout;
    let raw_local = snap.raw_offload;
    let mon_on = snap.monitor_on;
    let hist = snap.mbps_history.clone();
    let logs = snap.logs.clone();
    let st = snap.status_json.clone();
    drop(snap);

    let (is_rec, is_armed, rec_elapsed, last_mkv, clip_count) = state
        .get_sinks()
        .map(|s| s.recording_status())
        .unwrap_or((false, false, Duration::ZERO, String::new(), 0));

    let tether = st.get("tether");
    let health = st.get("health");
    let cam = st.get("settings");
    let sensors = st.get("sensors");

    let live = tether
        .and_then(|t| t.get("videoStreaming"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let firing = tick <= pulse_until;
    let pulse_glyph = ["◉", "◎", "●", "◎"][((tick / 2) % 4) as usize];
    let scan_glyph = ["◢", "◣", "◤", "◥"][((tick / 2) % 4) as usize];
    let rec_dot = if (tick / 4) % 2 == 1 { "○" } else { "●" };

    let narrow = w < 96;
    let compact_h = h < 24;
    let footer_h: u16 = if h < 18 { 1 } else { 2 };

    // Calculate panel heights cleanly for XMonad splits
    let left_content_lines: u16 = if compact_h {
        6
    } else if sensors.and_then(|s| s.as_object()).map(|m| !m.is_empty()).unwrap_or(false) {
        10
    } else {
        8
    };
    let right_content_lines: u16 = if compact_h { 7 } else { 9 };
    let pane_h_wide = left_content_lines.max(right_content_lines) + 2;
    let main_h = if narrow {
        (left_content_lines + 2) + (right_content_lines + 2)
    } else {
        pane_h_wide
    };
    let rem_h = area.height.saturating_sub(2 + main_h + footer_h);
    let show_logs = rem_h >= 4;

    let mut root_constraints = vec![Constraint::Length(1), Constraint::Length(1)];
    if show_logs {
        root_constraints.push(Constraint::Length(main_h));
        root_constraints.push(Constraint::Min(4));
    } else {
        root_constraints.push(Constraint::Min(4));
    }
    root_constraints.push(Constraint::Length(footer_h));

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints(root_constraints)
        .split(area);

    // ── HEADER ───────────────────────────────────────────────────────────────
    let title_str = if w < 54 {
        " AOP-09 "
    } else if w < 86 {
        " AOP-09 // BEHOLDER "
    } else {
        " AOP-09 // BEHOLDER ARRAY :: TELEMETRY DECK "
    };
    let mut hdr_spans = vec![Span::styled(
        title_str,
        Style::default()
            .fg(COL_BG_DARK)
            .bg(COL_CYAN)
            .add_modifier(Modifier::BOLD),
    )];
    let mut used_w = title_str.chars().count();

    if is_rec {
        let s = format!(" {} {} ", rec_dot, format_duration_clock(rec_elapsed));
        used_w += 1 + s.chars().count();
        hdr_spans.push(Span::raw(" "));
        hdr_spans.push(Span::styled(
            s,
            Style::default()
                .fg(COL_WHITE)
                .bg(COL_RED)
                .add_modifier(Modifier::BOLD),
        ));
    } else if is_armed {
        let s = format!(" {scan_glyph} IDR ");
        used_w += 1 + s.chars().count();
        hdr_spans.push(Span::raw(" "));
        hdr_spans.push(Span::styled(
            s,
            Style::default()
                .fg(COL_BG_DARK)
                .bg(COL_AMBER)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let link_span = if w >= 66 {
        if connected {
            Some(Span::styled(
                format!(" {pulse_glyph} SYNC "),
                Style::default().fg(COL_GREEN).add_modifier(Modifier::BOLD),
            ))
        } else {
            Some(Span::styled(
                format!(" {scan_glyph} SCAN "),
                Style::default().fg(COL_YELLOW).add_modifier(Modifier::BOLD),
            ))
        }
    } else {
        None
    };
    let link_w = link_span.as_ref().map(|s| s.content.chars().count()).unwrap_or(0);
    let clock_str = format!(" {} ", Local::now().format("%H:%M:%S"));
    let clock_w = clock_str.chars().count();
    let gap = w.saturating_sub(used_w + link_w + clock_w).max(1);
    hdr_spans.push(Span::raw(" ".repeat(gap)));
    if let Some(ls) = link_span {
        hdr_spans.push(ls);
    }
    hdr_spans.push(Span::styled(
        clock_str,
        Style::default()
            .fg(COL_BG_DARK)
            .bg(COL_MAGENTA)
            .add_modifier(Modifier::BOLD),
    ));
    f.render_widget(Paragraph::new(Line::from(hdr_spans)), root[0]);

    // ── SUBHEADER ────────────────────────────────────────────────────────────
    let xport = if use_usb {
        format!("USB-3.1 :{s_port}")
    } else {
        format!("RF-5G {host}:{s_port}")
    };
    let bridge_txt = if state.cfg.remote_port > 0 {
        format!("BUS :{}", state.cfg.remote_port)
    } else {
        "BRIDGE OFF".into()
    };
    let sub_line = Line::from(vec![
        Span::styled(
            format!("LINK {xport}"),
            Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" // ", Style::default().fg(COL_DIM)),
        Span::styled(
            prof.id.to_ascii_uppercase(),
            Style::default().fg(COL_YELLOW).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" // ", Style::default().fg(COL_DIM)),
        Span::styled(
            bridge_txt,
            Style::default().fg(COL_MAGENTA).add_modifier(Modifier::BOLD),
        ),
    ]);
    f.render_widget(Paragraph::new(sub_line), root[1]);

    // ── MAIN PANES (WIDE 2-COL vs NARROW STACKED) ────────────────────────────
    let (left_rect, right_rect): (Rect, Rect) = if narrow {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(right_content_lines + 2),
                Constraint::Min(left_content_lines + 2),
            ])
            .split(root[2]);
        (chunks[1], chunks[0])
    } else {
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(root[2]);
        (chunks[0], chunks[1])
    };

    let inner_left = left_rect.width.saturating_sub(4) as usize;
    let inner_right = right_rect.width.saturating_sub(4) as usize;

    // ── LEFT PANE: SENSOR ARRAY // LUX CAPACITOR ─────────────────────────────
    let eng_lbl = trunc_text(
        cam.and_then(|c| c.get("engineLabel").or_else(|| c.get("engineMode")))
            .and_then(|v| v.as_str())
            .unwrap_or("5-NODE FUSION"),
        inner_left.saturating_sub(28).max(10),
    );
    let pre_lbl = trunc_text(
        cam.and_then(|c| c.get("lightPresetLabel").or_else(|| c.get("lightPreset")))
            .and_then(|v| v.as_str())
            .unwrap_or("LUX-5"),
        inner_left.saturating_sub(28).max(10),
    );
    let iso_val = cam
        .and_then(|c| c.get("manualIso"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let iso_str = if iso_val > 0 {
        iso_val.to_string()
    } else {
        "AUTO".into()
    };
    let exp_str = format_shutter(
        cam.and_then(|c| c.get("manualExposureNs"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
    );

    let bat = health
        .and_then(|h| h.get("batteryPercent"))
        .and_then(|v| v.as_i64())
        .unwrap_or(-1);
    let pwr = health
        .and_then(|h| h.get("powerSource"))
        .and_then(|v| v.as_str())
        .unwrap_or("--");
    let (bat_ratio, bat_str) = if bat >= 0 {
        (bat as f64 / 100.0, format!("{bat}% {pwr}"))
    } else {
        (0.0, "--%".into())
    };
    let bat_col = if bat >= 0 && bat <= 15 {
        COL_RED
    } else if bat >= 0 && bat < 40 {
        COL_YELLOW
    } else {
        COL_GREEN
    };

    let temp_c = health
        .and_then(|h| h.get("tempC"))
        .and_then(|v| v.as_f64())
        .unwrap_or(-1.0);
    let (temp_ratio, temp_str, temp_col) = if temp_c >= 0.0 {
        let r = (temp_c - 20.0) / 35.0;
        if temp_c >= 45.0 {
            (r, format!("{temp_c:.1}°C CRIT"), COL_RED)
        } else if temp_c >= 41.0 {
            (r, format!("{temp_c:.1}°C WARN"), COL_YELLOW)
        } else {
            (r, format!("{temp_c:.1}°C NOM"), COL_CYAN)
        }
    } else {
        (0.0, "--.-°C".into(), COL_CYAN)
    };

    let blk_on = tether
        .and_then(|t| t.get("oledBlackout"))
        .and_then(|v| v.as_bool())
        .unwrap_or(blk_local);
    let raw_only = tether
        .and_then(|t| t.get("rawOffloadOnly"))
        .and_then(|v| v.as_bool())
        .unwrap_or(raw_local);

    let (n_col, core_col) = if firing {
        (COL_YELLOW, COL_GREEN)
    } else if is_rec {
        (COL_RED, COL_YELLOW)
    } else if live {
        (COL_GREEN, COL_CYAN)
    } else {
        (COL_CYAN, COL_MAGENTA)
    };
    let node_glyph = if firing {
        "★"
    } else if is_rec {
        "◈"
    } else {
        "◆"
    };
    let n_st = Style::default().fg(n_col).add_modifier(Modifier::BOLD);
    let c_st = Style::default().fg(core_col).add_modifier(Modifier::BOLD);
    let dim_st = Style::default().fg(COL_DIM);
    let val_st = Style::default().fg(COL_WHITE).add_modifier(Modifier::BOLD);

    let bar_w = inner_left.saturating_sub(24).clamp(6, 14);
    let mut left_lines: Vec<Line> = vec![Line::from(Span::styled(
        "▸ SENSOR ARRAY // LUX CAPACITOR",
        Style::default().fg(COL_MAGENTA).add_modifier(Modifier::BOLD),
    ))];
    if inner_left >= 44 && !compact_h {
        left_lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("[{node_glyph} M1]"), n_st),
            Span::styled("───", dim_st),
            Span::styled(format!("[{node_glyph} M2]"), n_st),
            Span::raw("  "),
            Span::styled("CORE ", dim_st),
            Span::styled(eng_lbl, Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD)),
        ]));
        left_lines.push(Line::from(vec![
            Span::raw("    "),
            Span::styled("╲ ", dim_st),
            Span::styled(format!("({pulse_glyph} LUX)"), c_st),
            Span::styled(" ╱    ", dim_st),
            Span::styled("MATX ", dim_st),
            Span::styled(pre_lbl, Style::default().fg(COL_MAGENTA).add_modifier(Modifier::BOLD)),
        ]));
        left_lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("[{node_glyph} R1]"), n_st),
            Span::styled("─", dim_st),
            Span::styled(format!("[{node_glyph} M3]"), n_st),
            Span::styled("─", dim_st),
            Span::styled(format!("[{node_glyph} R2]"), n_st),
            Span::raw("  "),
            Span::styled("GAIN ", dim_st),
            Span::styled(format!("{iso_str} // {exp_str}"), val_st),
        ]));
        left_lines.push(Line::raw(""));
    } else {
        left_lines.push(Line::from(vec![
            Span::styled(format!("[{node_glyph} M1 M2 M3 R1 R2] "), n_st),
            Span::styled(format!("({pulse_glyph} LUX)"), c_st),
        ]));
        left_lines.push(Line::from(vec![
            Span::styled("GAIN ", dim_st),
            Span::styled(format!("{iso_str} // {exp_str}  "), val_st),
            Span::styled(pre_lbl, Style::default().fg(COL_MAGENTA).add_modifier(Modifier::BOLD)),
        ]));
    }

    let eis_on = cam
        .and_then(|c| c.get("videoStabilization"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mono_on = cam
        .and_then(|c| c.get("monochromeMode"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let torch_on = cam
        .and_then(|c| c.get("torchEnabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    left_lines.push(Line::from(vec![
        Span::styled("CELL ", dim_st),
        Span::styled(
            format!("[{}] {}", make_bar(bat_ratio, bar_w), bat_str),
            Style::default().fg(bat_col).add_modifier(Modifier::BOLD),
        ),
    ]));
    left_lines.push(Line::from(vec![
        Span::styled("TEMP ", dim_st),
        Span::styled(
            format!("[{}] {}", make_bar(temp_ratio, bar_w), temp_str),
            Style::default().fg(temp_col).add_modifier(Modifier::BOLD),
        ),
    ]));

    let mut status_row = vec![
        Span::styled("OLED ", dim_st),
        if blk_on {
            Span::styled("DARK 0W", Style::default().fg(COL_GREEN).add_modifier(Modifier::BOLD))
        } else {
            Span::styled("ACTIVE", Style::default().fg(COL_YELLOW).add_modifier(Modifier::BOLD))
        },
        Span::styled("  SINK ", dim_st),
        if raw_only {
            Span::styled(
                format!("NVME({raw_saved})"),
                Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(
                format!(
                    "LOCAL({})",
                    st.get("mediaCount").and_then(|v| v.as_u64()).unwrap_or(0)
                ),
                val_st,
            )
        },
        Span::styled("  STAB ", dim_st),
        if eis_on {
            Span::styled("EIS", Style::default().fg(COL_GREEN).add_modifier(Modifier::BOLD))
        } else {
            Span::styled("GYRO", Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD))
        },
    ];
    if mono_on {
        status_row.push(Span::raw(" "));
        status_row.push(Span::styled(
            "B&W",
            Style::default().fg(COL_MAGENTA).add_modifier(Modifier::BOLD),
        ));
    }
    if torch_on {
        status_row.push(Span::raw(" "));
        status_row.push(Span::styled(
            "LED",
            Style::default().fg(COL_YELLOW).add_modifier(Modifier::BOLD),
        ));
    }
    left_lines.push(Line::from(status_row));

    if !compact_h {
        if let Some(sm) = sensors.and_then(|s| s.as_object()) {
            if !sm.is_empty() {
                let hdg = sm.get("headingDeg").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let pitch = sm.get("pitchDeg").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let roll = sm.get("rollDeg").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let d_alt = sm.get("deltaAltitudeM").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let lux = sm.get("lux").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let mag_d = sm.get("magDeltaUt").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let mag_slot = sm
                    .get("magAccessorySlot")
                    .and_then(|v| v.as_str())
                    .unwrap_or("NONE");
                let still = sm
                    .get("isStationary")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                left_lines.push(Line::from(vec![
                    Span::styled("POSE ", dim_st),
                    Span::styled(
                        format!("{:03.0}° P{:+.0}° R{:+.0}° ", hdg, pitch, roll),
                        val_st,
                    ),
                    if still {
                        Span::styled("LOCK", Style::default().fg(COL_GREEN).add_modifier(Modifier::BOLD))
                    } else {
                        Span::styled("MOV", dim_st)
                    },
                ]));
                left_lines.push(Line::from(vec![
                    Span::styled("3D   ", dim_st),
                    Span::styled(
                        format!("Δ{:+.1}m ", d_alt),
                        Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("{lux:.0}lx "), val_st),
                    Span::styled(
                        format!("M+{mag_d:.0}µT"),
                        Style::default()
                            .fg(if mag_slot != "NONE" { COL_YELLOW } else { COL_CYAN })
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
        }
    }

    let left_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(if is_rec { COL_AMBER } else { COL_CYAN }));
    f.render_widget(Paragraph::new(left_lines).block(left_block), left_rect);

    // ── RIGHT PANE: OPTICAL UPLINK // NVDEC-2000 ─────────────────────────────
    let stream_badge = if is_rec {
        Line::from(Span::styled(
            format!(
                "{} ARCHIVING {} {}x{}@{} [{}]",
                rec_dot,
                prof.codec.to_ascii_uppercase(),
                prof.width,
                prof.height,
                prof.fps,
                format_duration_clock(rec_elapsed)
            ),
            Style::default().fg(COL_RED).add_modifier(Modifier::BOLD),
        ))
    } else if is_armed {
        Line::from(Span::styled(
            format!("{scan_glyph} ARCHIVE ARMED :: SYNCING IDR"),
            Style::default().fg(COL_YELLOW).add_modifier(Modifier::BOLD),
        ))
    } else if live {
        Line::from(Span::styled(
            format!(
                "{} LIVE {} {}x{}@{} (STANDBY)",
                pulse_glyph,
                prof.codec.to_ascii_uppercase(),
                prof.width,
                prof.height,
                prof.fps
            ),
            Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled("○ IDLE — [U] UPLINK / [R] REC", dim_st))
    };

    let drops = tether
        .and_then(|t| t.get("droppedVideoFrames"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let rel_q = tether
        .and_then(|t| t.get("reliableQueueDepth"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let tgt_mbps = tether
        .and_then(|t| t.get("currentBitrateMbps"))
        .and_then(|v| v.as_u64())
        .unwrap_or(prof.bitrate as u64);

    let wave_w = inner_right.saturating_sub(2).max(16);
    let wave_max = (prof.bitrate as f64 * 1.1).max(15.0);
    let (w_top, w_mid, w_bot) = make_waveform_3row(&hist, wave_max, wave_w);
    let (wt_col, wm_col, wb_col, r_border) = if is_rec {
        (COL_YELLOW, COL_RED, COL_MAGENTA, COL_RED)
    } else {
        (COL_CYAN, COL_MAGENTA, COL_VIOLET, COL_MAGENTA)
    };

    let led = |on: bool, lbl: &'static str, col: Color| -> Span<'static> {
        if on {
            Span::styled(
                format!("●{lbl} "),
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(format!("○{lbl} "), dim_st)
        }
    };

    let mkv_line = if is_rec {
        Line::from(vec![
            Span::styled("CLIP ", dim_st),
            Span::styled(
                trunc_text(
                    &format!("● {} ({})", last_mkv, format_duration_clock(rec_elapsed)),
                    inner_right.saturating_sub(6),
                ),
                Style::default().fg(COL_RED).add_modifier(Modifier::BOLD),
            ),
        ])
    } else if !last_mkv.is_empty() {
        Line::from(vec![
            Span::styled("CLIP ", dim_st),
            Span::styled(
                trunc_text(
                    &format!("✓ {} (#{})", last_mkv, clip_count),
                    inner_right.saturating_sub(6),
                ),
                Style::default().fg(COL_GREEN).add_modifier(Modifier::BOLD),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled("CLIP ", dim_st),
            Span::styled("STANDBY — [R] TO RECORD", dim_st),
        ])
    };

    let mut right_lines = vec![
        Line::from(Span::styled(
            "▸ OPTICAL UPLINK // NVDEC-2000",
            Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD),
        )),
        stream_badge,
        Line::from(vec![
            Span::styled("FLOW ", dim_st),
            Span::styled(
                format!("{cur_mbps:.1}M"),
                Style::default().fg(COL_GREEN).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("/{tgt_mbps}M "), dim_st),
            Span::styled(format!("{cur_fps:.0}Hz "), val_st),
            if drops > 0 {
                Span::styled(
                    format!("{drops} DROP"),
                    Style::default().fg(COL_RED).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    "0 LOSS",
                    Style::default().fg(COL_GREEN).add_modifier(Modifier::BOLD),
                )
            },
        ]),
        Line::from(vec![
            Span::styled("DATA ", dim_st),
            Span::styled(
                format!("{v_frames} pkts // {} // Q:{rel_q}", format_bytes(tot_bytes)),
                Style::default().fg(COL_CYAN).add_modifier(Modifier::BOLD),
            ),
        ]),
    ];
    if compact_h {
        right_lines.push(Line::from(Span::styled(
            make_sparkline(&hist, wave_max, wave_w),
            Style::default().fg(wm_col).add_modifier(Modifier::BOLD),
        )));
    } else {
        right_lines.push(Line::from(Span::styled(
            w_top,
            Style::default().fg(wt_col).add_modifier(Modifier::BOLD),
        )));
        right_lines.push(Line::from(Span::styled(
            w_mid,
            Style::default().fg(wm_col).add_modifier(Modifier::BOLD),
        )));
        right_lines.push(Line::from(Span::styled(
            w_bot,
            Style::default().fg(wb_col).add_modifier(Modifier::BOLD),
        )));
    }
    right_lines.push(Line::from(vec![
        led(mon_on, "NVDEC", COL_GREEN),
        led(is_rec, "REC", COL_RED),
        led(!state.cfg.raw_out_dir.is_empty(), "NVME", COL_CYAN),
        led(!state.cfg.v4l2.is_empty(), "V4L2", COL_GREEN),
        led(state.cfg.remote_port > 0, "BRG", COL_MAGENTA),
    ]));
    right_lines.push(mkv_line);

    let right_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(r_border));
    f.render_widget(Paragraph::new(right_lines).block(right_block), right_rect);

    // ── SYSTEM BUS LOG STREAM ────────────────────────────────────────────────
    if show_logs {
        let log_rect = root[3];
        let cap = log_rect.height.saturating_sub(3).max(1) as usize;
        let start = logs.len().saturating_sub(cap);
        let mut log_lines = vec![Line::from(Span::styled(
            "▸ SYSTEM BUS // EVENT STREAM",
            Style::default().fg(COL_YELLOW).add_modifier(Modifier::BOLD),
        ))];
        let max_lw = log_rect.width.saturating_sub(4).max(10) as usize;
        for line in &logs[start..] {
            let t = trunc_text(line, max_lw);
            let col = if line.contains("ARCHIVE STARTED") || line.contains("ERR") || line.contains("FAIL") {
                COL_RED
            } else if line.contains("ARCHIVE FINALIZED")
                || line.contains("RAW16")
                || line.contains("SHUTTER")
                || line.contains("5-CAM LIGHT")
            {
                COL_GREEN
            } else if line.contains("HAL ::") || line.contains("ASIC") {
                COL_MAGENTA
            } else if line.contains("LOCKED")
                || line.contains("ONLINE")
                || line.contains("LIVE")
                || line.contains("WEB STUDIO")
            {
                COL_CYAN
            } else {
                COL_WHITE
            };
            log_lines.push(Line::from(Span::styled(
                t,
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )));
        }
        let log_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(if is_rec { COL_RED } else { COL_VIOLET }));
        f.render_widget(Paragraph::new(log_lines).block(log_block), log_rect);
    }

    // ── FOOTER KEYCAP BAR ────────────────────────────────────────────────────
    let footer_rect = *root.last().unwrap();
    let kc_yel = Style::default()
        .fg(COL_BG_DARK)
        .bg(COL_YELLOW)
        .add_modifier(Modifier::BOLD);
    let kc_cyn = Style::default()
        .fg(COL_BG_DARK)
        .bg(COL_CYAN)
        .add_modifier(Modifier::BOLD);
    let kc_rec = if is_rec || is_armed {
        Style::default()
            .fg(COL_WHITE)
            .bg(COL_RED)
            .add_modifier(Modifier::BOLD)
    } else {
        kc_yel
    };
    let rec_lbl = if is_rec || is_armed { " STOP " } else { " REC " };

    let k1 = Line::from(vec![
        Span::styled(" R ", kc_rec),
        Span::raw(rec_lbl),
        Span::styled(" SPC ", kc_yel),
        Span::raw(" PULSE "),
        Span::styled(" U ", kc_yel),
        Span::raw(" LINK "),
        Span::styled(" B ", kc_yel),
        Span::raw(" DARK "),
        Span::styled(" M ", kc_yel),
        Span::raw(" MON "),
        Span::styled(" W ", kc_yel),
        Span::raw(" WEB "),
        Span::styled(" P ", kc_yel),
        Span::raw(" BUS "),
    ]);
    let k2 = Line::from(vec![
        Span::styled(" L ", kc_cyn),
        Span::raw(" 5CAM "),
        Span::styled(" Z ", kc_cyn),
        Span::raw(" ZERO "),
        Span::styled(" V ", kc_cyn),
        Span::raw(" EIS "),
        Span::styled(" T ", kc_cyn),
        Span::raw(" LED "),
        Span::styled(" N ", kc_cyn),
        Span::raw(" B&W "),
        Span::styled(" X ", kc_cyn),
        Span::raw(" MODE "),
        Span::styled(" O ", kc_cyn),
        Span::raw(" NVME "),
        Span::styled(" I ", kc_cyn),
        Span::raw(" GAIN "),
        Span::styled(" S ", kc_cyn),
        Span::raw(" GATE "),
        Span::styled(" E ", kc_cyn),
        Span::raw(" CORE "),
        Span::styled(" A ", kc_cyn),
        Span::raw(" MATX "),
        Span::styled(" Q ", kc_cyn),
        Span::raw(" HALT"),
    ]);

    let footer_lines = if footer_h == 1 { vec![k1] } else { vec![k1, k2] };
    f.render_widget(Paragraph::new(footer_lines), footer_rect);
}

// ── Terminal RAII Guard & Event Loop ─────────────────────────────────────────

struct TermGuard;

impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

pub fn run_tui(cfg: TuiConfig) -> Result<()> {
    let state = StudioState::new(cfg)?;
    state.start();

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let _guard = TermGuard;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut tick: u64 = 0;
    let mut pulse_until: u64 = 0;
    let tick_rate = Duration::from_millis(150);
    let mut last_tick = Instant::now();

    loop {
        terminal.draw(|f| draw_ui(f, &state, tick, pulse_until))?;

        let timeout = tick_rate
            .checked_sub(last_tick.elapsed())
            .unwrap_or(Duration::ZERO);
        if event::poll(timeout)? {
            match event::read()? {
                Event::Resize(_, _) => {
                    // Instant redraw on XMonad tile resize!
                }
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c')
                    {
                        break;
                    }
                    match key.code {
                        KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => break,
                        KeyCode::Char(' ') => {
                            pulse_until = tick + 10;
                            let st = state.clone();
                            thread::spawn(move || st.fire_shutter());
                        }
                        KeyCode::Char('r') | KeyCode::Char('R') => {
                            let st = state.clone();
                            thread::spawn(move || st.toggle_clip_record());
                        }
                        KeyCode::Char('u') | KeyCode::Char('U') => {
                            let st = state.clone();
                            thread::spawn(move || st.toggle_uplink());
                        }
                        KeyCode::Char('w') | KeyCode::Char('W') => {
                            let st = state.clone();
                            thread::spawn(move || st.open_web_ui());
                        }
                        KeyCode::Char('l') | KeyCode::Char('L') => {
                            let st = state.clone();
                            thread::spawn(move || st.launch_five_cam());
                        }
                        KeyCode::Char('b') | KeyCode::Char('B') => {
                            let st = state.clone();
                            thread::spawn(move || st.toggle_blackout());
                        }
                        KeyCode::Char('o') | KeyCode::Char('O') => {
                            let st = state.clone();
                            thread::spawn(move || st.toggle_raw_offload());
                        }
                        KeyCode::Char('m') | KeyCode::Char('M') => {
                            state.toggle_monitor();
                        }
                        KeyCode::Char('p') | KeyCode::Char('P') => {
                            let st = state.clone();
                            thread::spawn(move || st.cycle_profile());
                        }
                        KeyCode::Char('i') | KeyCode::Char('I') => {
                            let st = state.clone();
                            thread::spawn(move || st.cycle_iso());
                        }
                        KeyCode::Char('s') | KeyCode::Char('S') => {
                            let st = state.clone();
                            thread::spawn(move || st.cycle_shutter());
                        }
                        KeyCode::Char('e') | KeyCode::Char('E') => {
                            let st = state.clone();
                            thread::spawn(move || st.cycle_engine());
                        }
                        KeyCode::Char('a') | KeyCode::Char('A') => {
                            let st = state.clone();
                            thread::spawn(move || st.cycle_asic_preset());
                        }
                        KeyCode::Char('v') | KeyCode::Char('V') => {
                            let st = state.clone();
                            thread::spawn(move || st.toggle_eis());
                        }
                        KeyCode::Char('t') | KeyCode::Char('T') => {
                            let st = state.clone();
                            thread::spawn(move || st.toggle_torch());
                        }
                        KeyCode::Char('n') | KeyCode::Char('N') => {
                            let st = state.clone();
                            thread::spawn(move || st.toggle_mono());
                        }
                        KeyCode::Char('x') | KeyCode::Char('X') => {
                            let st = state.clone();
                            thread::spawn(move || st.cycle_recording_preset());
                        }
                        KeyCode::Char('z') | KeyCode::Char('Z') => {
                            let st = state.clone();
                            thread::spawn(move || st.zero_scan_sensors());
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if last_tick.elapsed() >= tick_rate {
            tick += 1;
            last_tick = Instant::now();
        }
    }

    drop(_guard);
    state.shutdown();
    Ok(())
}
