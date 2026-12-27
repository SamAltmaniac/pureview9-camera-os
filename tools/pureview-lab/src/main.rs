mod companion;
mod dng;
mod gpu;
mod gyro;
mod lri;
mod optics_lab;
mod pv9s;
mod scan_merge;
mod stereo3d;
mod superres_hdr;
mod tui;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "pureview-lab",
    version,
    about = "100% Free Native Rust + wgpu (Vulkan Compute) Unified Studio Suite for Nokia 9 PureView"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Headless PV9S USB-C / 5GHz Wi-Fi Studio Receiver (NVDEC / v4l2loopback / MKV+Gyroflow / RAW DNG & LRI)
    #[command(name = "stream-rx")]
    StreamRx {
        /// Unified multi-axis recording profile
        #[arg(long)]
        preset: Option<String>,
        /// Enable on-phone Camera2 electronic video stabilization (keep off for Gyroflow .gcsv)
        #[arg(long)]
        eis: bool,
        /// Transport profile: usb-studio, usb-1080p60, wifi-5g, wifi-safe
        #[arg(long, default_value = "usb-studio")]
        profile: String,
        /// Force USB-C adb forward
        #[arg(long)]
        usb: bool,
        /// Phone IP for wifi-* profiles
        #[arg(long)]
        host: Option<String>,
        /// PV9S binary stream port
        #[arg(long, default_value_t = 9095)]
        port: u16,
        /// HTTP control port
        #[arg(long, default_value_t = 8080)]
        control_port: u16,
        /// Override profile codec (hevc | h264)
        #[arg(long)]
        codec: Option<String>,
        /// Override profile width
        #[arg(long)]
        width: Option<u32>,
        /// Override profile height
        #[arg(long)]
        height: Option<u32>,
        /// Override profile FPS
        #[arg(long)]
        fps: Option<u32>,
        /// Override profile bitrate in Mbps
        #[arg(long)]
        bitrate: Option<u32>,
        /// Do not call POST /api/tether automatically
        #[arg(long)]
        no_auto_start: bool,
        /// Engage pure-black OLED blackout on phone to minimize heat
        #[arg(long)]
        blackout: bool,
        /// Stream RAW16 DNG captures directly to laptop (0B phone storage)
        #[arg(long)]
        raw_offload: bool,
        /// Automatically reconnect if Wi-Fi blips or USB cable is bumped
        #[arg(long)]
        reconnect: bool,
        /// mpv/ffmpeg hardware decode backend
        #[arg(long, default_value = "nvdec")]
        hwdec: String,
        /// Disable live mpv monitor window
        #[arg(long)]
        no_monitor: bool,
        /// Optional v4l2loopback device (e.g. /dev/video10) for OBS/webcam
        #[arg(long)]
        v4l2: Option<String>,
        /// Directory to record zero-reencode .mkv + Gyroflow .gcsv
        #[arg(long)]
        record: Option<PathBuf>,
        /// Directory to save incoming RAW16 .dng & 5-cam .lri frames
        #[arg(long)]
        raw_out: Option<PathBuf>,
        /// Optional LAN HTTP proxy port (e.g. 8088) for Apple Watch / iPhone
        #[arg(long, default_value_t = 0)]
        remote_port: u16,
    },

    /// Desktop / NAS Wi-Fi Auto-Upload HTTP/WebDAV Receiver for RAW DNG & JPEG
    #[command(name = "dng-receiver")]
    DngReceiver {
        /// Folder to store incoming DNG/JPEG captures
        output_dir: PathBuf,
        /// Bind address
        #[arg(long, default_value = "0.0.0.0")]
        host: String,
        /// Listen port
        #[arg(long, default_value_t = 9090)]
        port: u16,
        /// Optional bearer / X-Appliance-Token secret required from phone
        #[arg(long)]
        token: Option<String>,
    },

    /// Cyberpunk Sci-Fi Telemetry Deck & RTX NVDEC Studio Controller (Ratatui, XMonad-responsive)
    Tui {
        /// Unified recording profile: cinema-4k-gyro, webcam-1080p60-eis, handheld-wifi-eis, scanner-5cam-3d, monochrome-raw-studio, lowlight-longrange, security-night-close, lowlight-close-stealth
        #[arg(long)]
        preset: Option<String>,
        /// Enable on-phone Camera2 electronic video stabilization (keep off for Gyroflow)
        #[arg(long)]
        eis: bool,
        /// Transport profile: usb-studio, usb-1080p60, wifi-5g, wifi-safe
        #[arg(long, default_value = "usb-studio")]
        profile: String,
        /// Force USB-C adb forward
        #[arg(long)]
        usb: bool,
        /// Phone IP for wifi-* profiles
        #[arg(long, default_value = "")]
        host: String,
        /// PV9S stream port
        #[arg(long, default_value_t = 9095)]
        port: u16,
        /// Phone HTTP control port
        #[arg(long, default_value_t = 8080)]
        control_port: u16,
        /// Override codec: hevc or h264
        #[arg(long)]
        codec: Option<String>,
        /// Override width
        #[arg(long, default_value_t = 0)]
        width: u32,
        /// Override height
        #[arg(long, default_value_t = 0)]
        height: u32,
        /// Override FPS
        #[arg(long, default_value_t = 0)]
        fps: u32,
        /// Override bitrate in Mbps
        #[arg(long, default_value_t = 0)]
        bitrate: u32,
        /// Do not auto-start video stream
        #[arg(long)]
        no_auto_start: bool,
        /// Start MKV+Gyroflow clip recording immediately on boot
        #[arg(long)]
        auto_record: bool,
        /// Start with phone OLED blackout enabled
        #[arg(long)]
        blackout: bool,
        /// Stream RAW16 DNG straight to NVMe (0B phone storage)
        #[arg(long)]
        raw_offload: bool,
        /// mpv/ffmpeg hardware decode backend
        #[arg(long, default_value = "nvdec")]
        hwdec: String,
        /// Start without launching mpv monitor
        #[arg(long)]
        no_monitor: bool,
        /// Optional v4l2loopback device (e.g. /dev/video10)
        #[arg(long, default_value = "")]
        v4l2: String,
        /// Directory for zero-reencode .mkv + Gyroflow .gcsv
        #[arg(long, default_value = "")]
        record: String,
        /// Directory for incoming RAW16 .dng & 5-cam .lri
        #[arg(long, default_value = "./StudioCaptures/raw")]
        raw_out: String,
        /// LAN bridge port for Apple Watch / iPhone (0=off)
        #[arg(long, default_value_t = 8088)]
        remote_port: u16,
    },
    /// Inspect Nokia 9 PureView Light .lri (LELR) 5-camera raw container structure
    Inspect {
        /// Path to .lri file
        lri_file: PathBuf,
        /// Emit JSON report
        #[arg(long)]
        json: bool,
        /// Optional directory to extract .pb header blobs
        #[arg(long)]
        dump_headers: Option<PathBuf>,
    },

    /// Unpack a 5-camera .lri into 5x 16-bit Adobe DNGs, previews, contact sheet, and calibration.json
    Unpack {
        /// Path to .lri file
        lri_file: PathBuf,
        /// Output directory (default: <lri_stem>_unpacked next to the .lri)
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Skip writing 16-bit .dng files
        #[arg(long)]
        no_dng: bool,
        /// Skip preview PNGs & contact_sheet.png
        #[arg(long)]
        no_preview: bool,
        /// Also save compressed uint16 raw_stack.npz
        #[arg(long)]
        save_npz: bool,
        /// Do not apply sensor hflip/vflip flags
        #[arg(long)]
        no_flip: bool,
    },

    /// 5-Camera Vulkan GPU / Rayon CPU 3D Scanner (Metric Depth, Binary PLY, Normals, 5-Sensor L-RGB Fusion)
    #[command(name = "3d")]
    Lab3d {
        /// Path to a .lri file OR its _unpacked directory
        input_path: PathBuf,
        /// Output directory
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Compute backend: auto | gpu | wgpu | cuda | cpu
        #[arg(long, default_value = "auto")]
        device: String,
        /// Stereo plane-sweep working width in px
        #[arg(long, default_value_t = 800)]
        stereo_width: usize,
        /// Number of inverse-depth planes
        #[arg(long, default_value_t = 64)]
        planes: usize,
        /// Near depth plane in mm
        #[arg(long, default_value_t = 150.0)]
        min_depth_mm: f64,
        /// Far depth plane in mm
        #[arg(long, default_value_t = 5000.0)]
        max_depth_mm: f64,
        /// ZNCC patch window size (odd int)
        #[arg(long, default_value_t = 7)]
        window: usize,
        /// Min confidence [0..1] for 3D point cloud export
        #[arg(long, default_value_t = 0.08)]
        conf_thresh: f32,
        /// Coordinate units for pointcloud.ply (mm | m)
        #[arg(long, default_value = "mm")]
        units: String,
    },

    /// Auto-Stabilizer (Built-in 100% Free Vulkan/CPU 200Hz .gcsv Gyro + Factory Lens Profile + Gyroflow/vidstab)
    Stabilize {
        /// Input .mkv/.mp4 clip(s) to stabilize
        clips: Vec<PathBuf>,
        /// Output file path (single clip) or directory
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Stabilization engine: auto | gyro | gyroflow | vidstab
        #[arg(long, default_value = "auto")]
        engine: String,
        /// Explicit .gcsv IMU sidecar (defaults to <clip>.gcsv)
        #[arg(long)]
        gcsv: Option<PathBuf>,
        /// Optional calibration.json from pureview-lri-unpack
        #[arg(long)]
        calibration: Option<PathBuf>,
        /// Warp backend for built-in gyro engine: auto | gpu | wgpu | cpu
        #[arg(long, default_value = "auto")]
        device: String,
        /// Gyro SLERP smoothness [0.05..0.99]
        #[arg(long, default_value_t = 0.5)]
        smoothness: f64,
        /// FFmpeg vidstab smoothing window in frames
        #[arg(long, default_value_t = 18)]
        vidstab_smoothing: u32,
        /// Border safety zoom factor for built-in gyro engine
        #[arg(long, default_value_t = 1.12)]
        zoom: f64,
        /// Gyroflow max dynamic zoom percent
        #[arg(long, default_value_t = 125.0)]
        zoom_limit: f64,
        /// Enable gravity horizon lock
        #[arg(long)]
        horizon_lock: bool,
        /// Write factory Nokia 9 Gyroflow lens profile JSON and exit
        #[arg(long)]
        export_lens_profile: Option<PathBuf>,
        /// Resolution for --export-lens-profile
        #[arg(long, default_value = "3840x2160")]
        profile_res: String,
        /// FPS for --export-lens-profile
        #[arg(long, default_value_t = 30.0)]
        profile_fps: f64,
        /// Disable NVIDIA NVDEC hardware decode
        #[arg(long)]
        no_hwdec: bool,
        /// Print commands without executing
        #[arg(long)]
        dry_run: bool,
    },

    /// Real-Time Vulkan GPU / CPU Live Gyro Stabilizer for PV9S Streams
    #[command(name = "live-stab")]
    LiveStab {
        /// PV9S host (default: 127.0.0.1 via adb forward)
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// PV9S port
        #[arg(long, default_value_t = 9095)]
        port: u16,
        /// Run adb forward tcp:PORT tcp:PORT before connecting
        #[arg(long)]
        adb: bool,
        /// Incoming PV9S codec (hevc | h264)
        #[arg(long, default_value = "hevc")]
        codec: String,
        /// Working/output width
        #[arg(long, default_value_t = 1920)]
        width: usize,
        /// Working/output height
        #[arg(long, default_value_t = 1080)]
        height: usize,
        /// Output FPS
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// Warp backend: auto | gpu | wgpu | cpu
        #[arg(long, default_value = "auto")]
        device: String,
        /// Lookahead buffer frames (~66ms @ 30fps)
        #[arg(long, default_value_t = 2)]
        buffer_frames: usize,
        /// SLERP gyro smoothing [0.05..0.99]
        #[arg(long, default_value_t = 0.88)]
        smoothness: f64,
        /// Border safety zoom factor
        #[arg(long, default_value_t = 1.12)]
        zoom: f64,
        /// Enable gravity-based live horizon leveling
        #[arg(long)]
        horizon_lock: bool,
        /// Optional calibration.json for exact unit intrinsics
        #[arg(long)]
        calibration: Option<PathBuf>,
        /// Output to v4l2loopback device (e.g. /dev/video10)
        #[arg(long)]
        v4l2: Option<String>,
        /// Open low-latency mpv preview window
        #[arg(long)]
        preview: bool,
        /// Record stabilized output to .mkv
        #[arg(long)]
        record: Option<PathBuf>,
        /// Disable NVIDIA NVDEC decode
        #[arg(long)]
        no_hwdec: bool,
    },

    /// Multi-Station 3D Scanner Merger (IMU/Barometer/Turntable Pose Seed + Trimmed Point-to-Plane ICP + Voxel Fusion + 3DGS transforms.json)
    #[command(name = "scan-merge")]
    ScanMerge {
        /// Two or more *_3d/ scan station folders or raw .lri capture files
        inputs: Vec<PathBuf>,
        /// Output directory for merged_cloud.ply, transforms.json, and merge_report.json
        #[arg(short, long, default_value = "./MergedScan")]
        out: PathBuf,
        /// Final voxel fusion resolution in millimeters
        #[arg(long, default_value_t = 1.5)]
        voxel_mm: f32,
        /// Initial coarse ICP correspondence search radius in millimeters
        #[arg(long, default_value_t = 35.0)]
        max_corr_mm: f32,
        /// Total ICP iterations across coarse-to-fine stages
        #[arg(long, default_value_t = 45)]
        icp_iters: usize,
        /// Optional turntable rotation step per shot in degrees (overrides IMU prior)
        #[arg(long)]
        turntable_step_deg: Option<f64>,
        /// Disable 9-DOF IMU / barometer pose seeding (start from centroid alignment only)
        #[arg(long)]
        no_imu_prior: bool,
        /// Statistical outlier removal neighbor count (0 disables SOR)
        #[arg(long, default_value_t = 12)]
        sor_k: usize,
        /// Statistical outlier removal sigma threshold
        #[arg(long, default_value_t = 2.0)]
        sor_std: f32,
        /// Stereo width when auto-processing raw .lri inputs
        #[arg(long, default_value_t = 1000)]
        stereo_width: usize,
        /// Depth planes when auto-processing raw .lri inputs
        #[arg(long, default_value_t = 72)]
        planes: usize,
        /// Force CPU-only stereo if auto-processing raw .lri inputs
        #[arg(long)]
        cpu_only: bool,
    },

    /// 3-Sensor Monochrome Super-Resolution (27–48 MP B&W) + 16-bit Linear DNG/TIFF & 32-bit Float PFM L-RGB Master
    #[command(name = "superres")]
    SuperRes {
        /// Input .lri file, *_unpacked/ dir, or *_3d/ dir
        input: PathBuf,
        /// Optional output directory
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Super-resolution scale factor (1.5 = ~27.4 MP, 2.0 = ~48.6 MP)
        #[arg(long, default_value_t = 1.5)]
        scale: f32,
        /// Micro-contrast unsharp amount (0.0 to 1.0)
        #[arg(long, default_value_t = 0.25)]
        sharpen: f32,
        /// Stereo width if auto-computing depth
        #[arg(long, default_value_t = 1000)]
        stereo_width: usize,
        /// Depth planes if auto-computing depth
        #[arg(long, default_value_t = 72)]
        planes: usize,
        /// Force CPU-only stereo if auto-computing depth
        #[arg(long)]
        cpu_only: bool,
    },

    /// Zero-Ghosting Single-Shot 5-Cam HDR (32-bit .hdr + ACES) & Multi-Shot L-RGB Astrophotography Stacker
    #[command(name = "hdr")]
    Hdr {
        /// One .lri (single-shot HDR) or 2+ .lri files (multi-shot sigma-clipped L-RGB astro stack)
        inputs: Vec<PathBuf>,
        /// Optional output directory
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Exposure compensation in EV stops for ACES tone-mapping
        #[arg(long, default_value_t = 0.0)]
        ev: f32,
        /// Sigma-clipping threshold for multi-shot astro stacking
        #[arg(long, default_value_t = 2.5)]
        sigma: f32,
        /// Stereo width if auto-computing depth
        #[arg(long, default_value_t = 800)]
        stereo_width: usize,
        /// Depth planes if auto-computing depth
        #[arg(long, default_value_t = 64)]
        planes: usize,
        /// Force CPU-only stereo if auto-computing depth
        #[arg(long)]
        cpu_only: bool,
    },

    /// Physically Accurate ~25mm Virtual-Aperture Bokeh, Post-Capture Refocus, Rack-Focus Sweep & 3D Normal Relighting
    #[command(name = "bokeh")]
    Bokeh {
        /// Input *_3d/ station folder or .lri file
        input: PathBuf,
        /// Optional output directory
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Focus plane distance in mm (defaults to scene median / AF focus)
        #[arg(long)]
        focus_mm: Option<f32>,
        /// Virtual aperture diameter in mm (25.0 mm matches Nokia 9's real 5-lens baseline)
        #[arg(long, default_value_t = 25.0)]
        aperture_mm: f32,
        /// Maximum Circle-of-Confusion blur radius in pixels
        #[arg(long, default_value_t = 28.0)]
        max_blur_px: f32,
        /// Optional rack-focus sweep frame count (e.g. 5 renders near-to-far sequence)
        #[arg(long, default_value_t = 0)]
        focus_sweep: usize,
        /// Optional 3D relight direction vector "x,y,z" (e.g. "0.6,-0.5,-0.7")
        #[arg(long)]
        relight_dir: Option<String>,
        /// 3D surface-normal relighting strength (0.0 to 2.0)
        #[arg(long, default_value_t = 0.45)]
        relight_strength: f32,
        /// Relight tint color "r,g,b" (e.g. "1.0,0.92,0.82" for warm tungsten)
        #[arg(long, default_value = "1.0,1.0,1.0")]
        relight_color: String,
        /// Stereo width if auto-computing depth
        #[arg(long, default_value_t = 1000)]
        stereo_width: usize,
        /// Depth planes if auto-computing depth
        #[arg(long, default_value_t = 72)]
        planes: usize,
        /// Force CPU-only stereo if auto-computing depth
        #[arg(long)]
        cpu_only: bool,
    },

    /// Clip-On Optical Filter Lab: Single-Shot Stokes Polarization (Glare Removal) & Zero-Bayer Multispectral / NDVI
    #[command(name = "filters")]
    Filters {
        /// Input .lri file, *_unpacked/ dir, or *_3d/ dir
        input: PathBuf,
        /// Optional output directory
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Filter mode: auto (uses Hall magAccessorySlot), polarize (0°/45°/90°), or multispectral (CIR/NDVI)
        #[arg(long, default_value = "auto")]
        mode: String,
        /// Stereo width if auto-computing depth
        #[arg(long, default_value_t = 800)]
        stereo_width: usize,
        /// Depth planes if auto-computing depth
        #[arg(long, default_value_t = 64)]
        planes: usize,
        /// Force CPU-only stereo if auto-computing depth
        #[arg(long)]
        cpu_only: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::StreamRx {
            preset,
            eis,
            profile,
            usb,
            host,
            port,
            control_port,
            codec,
            width,
            height,
            fps,
            bitrate,
            no_auto_start,
            blackout,
            raw_offload,
            reconnect,
            hwdec,
            no_monitor,
            v4l2,
            record,
            raw_out,
            remote_port,
        } => {
            companion::run_stream_rx(companion::StreamRxConfig {
                preset,
                eis,
                profile,
                usb,
                host,
                port,
                control_port,
                codec,
                width,
                height,
                fps,
                bitrate,
                no_auto_start,
                blackout,
                raw_offload,
                reconnect,
                hwdec,
                no_monitor,
                v4l2,
                record,
                raw_out,
                remote_port,
            })?;
        }

        Commands::DngReceiver {
            output_dir,
            host,
            port,
            token,
        } => {
            companion::run_dng_receiver(output_dir, host, port, token)?;
        }

        Commands::Tui {
            preset,
            eis,
            profile,
            usb,
            host,
            port,
            control_port,
            codec,
            width,
            height,
            fps,
            bitrate,
            no_auto_start,
            auto_record,
            blackout,
            raw_offload,
            hwdec,
            no_monitor,
            v4l2,
            record,
            raw_out,
            remote_port,
        } => {
            tui::run_tui(tui::TuiConfig {
                preset,
                eis,
                profile,
                usb,
                host,
                port,
                control_port,
                codec,
                width,
                height,
                fps,
                bitrate,
                no_auto_start,
                auto_record,
                blackout,
                raw_offload,
                hwdec,
                no_monitor,
                v4l2,
                record_dir: record,
                raw_out_dir: raw_out,
                remote_port,
            })?;
        }

        Commands::Inspect {
            lri_file,
            json,
            dump_headers,
        } => {
            if !lri_file.is_file() {
                bail!("[ERROR] File not found: {}", lri_file.display());
            }
            lri::run_inspect(&lri_file, json, dump_headers.as_deref())?;
        }

        Commands::Unpack {
            lri_file,
            out,
            no_dng,
            no_preview,
            save_npz,
            no_flip,
        } => {
            if !lri_file.is_file() {
                bail!("[ERROR] File not found: {}", lri_file.display());
            }
            let out_dir = out.unwrap_or_else(|| {
                let stem = lri_file.file_stem().unwrap_or_default().to_string_lossy();
                lri_file.with_file_name(format!("{stem}_unpacked"))
            });
            dng::unpack_lri(&lri_file, &out_dir, !no_dng, !no_preview, save_npz, !no_flip)?;
        }

        Commands::Lab3d {
            input_path,
            out,
            device,
            stereo_width,
            planes,
            min_depth_mm,
            max_depth_mm,
            window,
            conf_thresh,
            units,
        } => {
            if !input_path.exists() {
                bail!("[ERROR] Input not found: {}", input_path.display());
            }
            let cfg = stereo3d::Lri3dConfig {
                device,
                stereo_width,
                planes,
                min_depth_mm,
                max_depth_mm,
                window,
                conf_thresh,
                ply_units: units,
            };
            stereo3d::run_lri_3d_pipeline(&input_path, out.as_deref(), &cfg)?;
        }

        Commands::Stabilize {
            clips,
            out,
            engine,
            gcsv,
            calibration,
            device,
            smoothness,
            vidstab_smoothing,
            zoom,
            zoom_limit,
            horizon_lock,
            export_lens_profile,
            profile_res,
            profile_fps,
            no_hwdec,
            dry_run,
        } => {
            if let Some(prof_out) = &export_lens_profile {
                let (rw_s, rh_s) = profile_res
                    .to_ascii_lowercase()
                    .split_once('x')
                    .map(|(a, b)| (a.to_string(), b.to_string()))
                    .unwrap_or_else(|| ("3840".into(), "2160".into()));
                let rw: usize = rw_s.parse().unwrap_or(3840);
                let rh: usize = rh_s.parse().unwrap_or(2160);
                let prof = gyro::build_nokia9_gyroflow_lens_profile(
                    rw,
                    rh,
                    profile_fps,
                    calibration.as_deref(),
                    gyro::DEFAULT_READOUT_MS,
                );
                if let Some(parent) = prof_out.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent)?;
                    }
                }
                fs::write(prof_out, serde_json::to_string_pretty(&prof)?)?;
                println!(
                    "[+] Wrote factory Nokia 9 Gyroflow lens profile ({}x{}@{:.0}) -> {}",
                    rw,
                    rh,
                    profile_fps,
                    prof_out.display()
                );
                if clips.is_empty() {
                    return Ok(());
                }
            }

            if clips.is_empty() {
                bail!("Provide at least one clip path, or --export-lens-profile <file.json>.");
            }

            let filtered: Vec<PathBuf> = clips
                .iter()
                .filter(|c| {
                    !c.file_stem()
                        .map(|s| s.to_string_lossy().ends_with("_stab"))
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            if filtered.len() < clips.len() {
                println!(
                    "[i] Skipped {} already-stabilized (*_stab) file(s).",
                    clips.len() - filtered.len()
                );
            }

            let opts = gyro::StabilizeClipOpts {
                engine: &engine,
                gcsv_path: if filtered.len() == 1 { gcsv.as_deref() } else { None },
                calibration_json: calibration.as_deref(),
                device: &device,
                smoothness,
                vidstab_smoothing,
                zoom,
                zoom_limit,
                horizon_lock,
                no_hwdec,
                dry_run,
            };

            for clip in &filtered {
                let target = if let Some(o) = &out {
                    if filtered.len() == 1 && o.extension().is_some() {
                        Some(o.clone())
                    } else {
                        fs::create_dir_all(o)?;
                        let stem = clip.file_stem().unwrap_or_default().to_string_lossy();
                        Some(o.join(format!("{stem}_stab.mkv")))
                    }
                } else {
                    None
                };
                gyro::stabilize_clip(clip, target.as_deref(), &opts)?;
            }
        }

        Commands::LiveStab {
            host,
            port,
            adb,
            codec,
            width,
            height,
            fps,
            device,
            buffer_frames,
            smoothness,
            zoom,
            horizon_lock,
            calibration,
            v4l2,
            preview,
            record,
            no_hwdec,
        } => {
            let opts = gyro::LiveStabOpts {
                host,
                port,
                adb,
                codec,
                width,
                height,
                fps,
                device,
                buffer_frames,
                smoothness,
                zoom,
                horizon_lock,
                calibration,
                v4l2,
                preview,
                record,
                no_hwdec,
            };
            gyro::run_live_stabilizer(&opts)?;
        }

        Commands::ScanMerge {
            inputs,
            out,
            voxel_mm,
            max_corr_mm,
            icp_iters,
            turntable_step_deg,
            no_imu_prior,
            sor_k,
            sor_std,
            stereo_width,
            planes,
            cpu_only,
        } => {
            scan_merge::run_scan_merge(&scan_merge::ScanMergeConfig {
                inputs,
                out_dir: out,
                voxel_mm,
                max_corr_mm,
                icp_iters,
                turntable_step_deg,
                use_imu_prior: !no_imu_prior,
                sor_k,
                sor_std,
                stereo_width,
                planes,
                cpu_only,
            })?;
        }

        Commands::SuperRes {
            input,
            out,
            scale,
            sharpen,
            stereo_width,
            planes,
            cpu_only,
        } => {
            superres_hdr::run_superres(&superres_hdr::SuperResConfig {
                input,
                out_dir: out,
                scale,
                sharpen,
                stereo_width,
                planes,
                cpu_only,
            })?;
        }

        Commands::Hdr {
            inputs,
            out,
            ev,
            sigma,
            stereo_width,
            planes,
            cpu_only,
        } => {
            superres_hdr::run_hdr_astro(&superres_hdr::HdrAstroConfig {
                inputs,
                out_dir: out,
                exposure_ev: ev,
                sigma_clip: sigma,
                stereo_width,
                planes,
                cpu_only,
            })?;
        }

        Commands::Bokeh {
            input,
            out,
            focus_mm,
            aperture_mm,
            max_blur_px,
            focus_sweep,
            relight_dir,
            relight_strength,
            relight_color,
            stereo_width,
            planes,
            cpu_only,
        } => {
            let parse_vec3 = |s: &str, def: [f32; 3]| -> [f32; 3] {
                let parts: Vec<f32> = s
                    .split(',')
                    .filter_map(|p| p.trim().parse::<f32>().ok())
                    .collect();
                if parts.len() == 3 {
                    [parts[0], parts[1], parts[2]]
                } else {
                    def
                }
            };
            let rdir = relight_dir.map(|s| parse_vec3(&s, [0.5, -0.5, -0.7]));
            let rcol = parse_vec3(&relight_color, [1.0, 1.0, 1.0]);
            optics_lab::run_bokeh_relight(&optics_lab::BokehConfig {
                input,
                out_dir: out,
                focus_mm,
                aperture_mm,
                max_blur_px,
                focus_sweep,
                relight_dir: rdir,
                relight_strength,
                relight_color: rcol,
                stereo_width,
                planes,
                cpu_only,
            })?;
        }

        Commands::Filters {
            input,
            out,
            mode,
            stereo_width,
            planes,
            cpu_only,
        } => {
            optics_lab::run_filter_lab(&optics_lab::FilterLabConfig {
                input,
                out_dir: out,
                mode,
                stereo_width,
                planes,
                cpu_only,
            })?;
        }
    }
    Ok(())
}

// ── Comprehensive Parity & Physics Test Suite ────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn pb_varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
        out
    }

    fn pb_field_varint(fnum: u32, v: u64) -> Vec<u8> {
        let mut out = pb_varint(((fnum as u64) << 3) | 0);
        out.extend(pb_varint(v));
        out
    }

    fn pb_field_f32(fnum: u32, v: f32) -> Vec<u8> {
        let mut out = pb_varint(((fnum as u64) << 3) | 5);
        out.extend_from_slice(&v.to_le_bytes());
        out
    }

    fn pb_field_bytes(fnum: u32, data: &[u8]) -> Vec<u8> {
        let mut out = pb_varint(((fnum as u64) << 3) | 2);
        out.extend(pb_varint(data.len() as u64));
        out.extend_from_slice(data);
        out
    }

    fn pb_point2i(x: i32, y: i32) -> Vec<u8> {
        let mut b = pb_field_varint(1, x as u32 as u64);
        b.extend(pb_field_varint(2, y as u32 as u64));
        b
    }

    fn pb_mat3x3(m: [[f64; 3]; 3]) -> Vec<u8> {
        let mut b = Vec::new();
        let mut idx = 1u32;
        for row in m {
            for v in row {
                b.extend(pb_field_f32(idx, v as f32));
                idx += 1;
            }
        }
        b
    }

    fn pb_point3f(v: [f64; 3]) -> Vec<u8> {
        let mut b = pb_field_f32(1, v[0] as f32);
        b.extend(pb_field_f32(2, v[1] as f32));
        b.extend(pb_field_f32(3, v[2] as f32));
        b
    }

    fn pack_raw10_le(pixels: &[u16]) -> Vec<u8> {
        let mut out = Vec::with_capacity((pixels.len() / 4) * 5);
        for c in pixels.chunks_exact(4) {
            let (p0, p1, p2, p3) = (c[0] & 0x3FF, c[1] & 0x3FF, c[2] & 0x3FF, c[3] & 0x3FF);
            out.push((p0 & 0xFF) as u8);
            out.push((((p0 >> 8) & 0x03) | ((p1 & 0x3F) << 2)) as u8);
            out.push((((p1 >> 6) & 0x0F) | ((p2 & 0x0F) << 4)) as u8);
            out.push((((p2 >> 4) & 0x3F) | ((p3 & 0x03) << 6)) as u8);
            out.push(((p3 >> 2) & 0xFF) as u8);
        }
        out
    }

    fn make_lelr_block(raw_payload: &[u8], proto_hdr: &[u8], msg_type: u8) -> Vec<u8> {
        let hdr_off = lri::LELR_HEADER_SIZE as u64 + raw_payload.len() as u64;
        let combined = hdr_off + proto_hdr.len() as u64;
        let mut out = Vec::with_capacity(combined as usize);
        out.extend_from_slice(lri::LELR_MAGIC);
        out.extend_from_slice(&combined.to_le_bytes());
        out.extend_from_slice(&hdr_off.to_le_bytes());
        out.extend_from_slice(&(proto_hdr.len() as u32).to_le_bytes());
        out.push(msg_type);
        out.extend_from_slice(&[0u8; 7]);
        out.extend_from_slice(raw_payload);
        out.extend_from_slice(proto_hdr);
        out
    }

    #[test]
    fn test_wgsl_shaders_validate_with_naga() {
        for (name, src) in [
            ("plane_sweep.wgsl", gpu::PLANE_SWEEP_WGSL),
            ("homography_warp.wgsl", gpu::HOMOGRAPHY_WARP_WGSL),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("WGSL parse failed for {name}: {}", e.emit_to_string(src)));
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("WGSL validation failed for {name}: {e}"));
        }
    }

    #[test]
    fn test_synthetic_lri_inspect_unpack_dng_and_npz_roundtrip() {
        let td = std::env::temp_dir().join(format!("pv9_rust_test_lri_{}", std::process::id()));
        let _ = fs::remove_dir_all(&td);
        fs::create_dir_all(&td).unwrap();

        let (w, h) = (32usize, 24usize);
        let mut raw_a1 = vec![0u16; w * h];
        let mut raw_a2 = vec![0u16; w * h];
        for y in 0..h {
            for x in 0..w {
                raw_a1[y * w + x] = 64 + ((x * 23 + y * 17) % 900) as u16;
                raw_a2[y * w + x] = 64 + ((x * 13 + y * 29) % 850) as u16;
            }
        }
        let packed_a1 = pack_raw10_le(&raw_a1);
        let packed_a2 = pack_raw10_le(&raw_a2);
        let mut raw_blob = packed_a1.clone();
        let a2_off = lri::LELR_HEADER_SIZE + raw_blob.len();
        raw_blob.extend_from_slice(&packed_a2);

        let build_mod = |cid: u64, off: u64| {
            let mut surf = pb_field_bytes(1, &pb_point2i(0, 0));
            surf.extend(pb_field_bytes(2, &pb_point2i(w as i32, h as i32)));
            surf.extend(pb_field_varint(3, 7)); // RAW_PACKED_10BPP
            surf.extend(pb_field_varint(4, ((w / 4) * 5) as u64));
            surf.extend(pb_field_varint(5, off));
            let mut m = pb_field_varint(2, cid);
            m.extend(pb_field_varint(5, 1456));
            m.extend(pb_field_f32(7, 2.0));
            m.extend(pb_field_varint(8, 20_000_000));
            m.extend(pb_field_bytes(9, &surf));
            m
        };

        let mut hw = pb_field_bytes(5, b"Nokia");
        let mut c0 = pb_field_varint(1, 0);
        c0.extend(pb_field_varint(2, 4)); // IMX386 RGB
        let mut c1 = pb_field_varint(1, 1);
        c1.extend(pb_field_varint(2, 5)); // IMX386 MONO
        hw.extend(pb_field_bytes(1, &c0));
        hw.extend(pb_field_bytes(1, &c1));

        let mut lh = pb_field_varint(5, 0); // ref = A1
        lh.extend(pb_field_bytes(8, b"Nokia 9"));
        lh.extend(pb_field_bytes(12, &build_mod(0, lri::LELR_HEADER_SIZE as u64)));
        lh.extend(pb_field_bytes(12, &build_mod(1, a2_off as u64)));
        lh.extend(pb_field_bytes(18, &hw));

        // Calibration block with K + extrinsics in bundle[1]
        let k = [[3277.0, 0.0, 16.0], [0.0, 3277.0, 12.0], [0.0, 0.0, 1.0]];
        let eye = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let build_cal = |cid: u64, tx: f64| {
            let intr = pb_field_bytes(1, &pb_mat3x3(k));
            let mut b0 = pb_field_f32(1, 1000.0);
            b0.extend(pb_field_bytes(2, &intr));

            let mut can = pb_field_bytes(1, &pb_mat3x3(eye));
            can.extend(pb_field_bytes(2, &pb_point3f([tx, 0.0, 0.0])));
            let extr = pb_field_bytes(1, &can);
            let b1 = pb_field_bytes(3, &extr);

            let mut geo = pb_field_bytes(2, &b0);
            geo.extend(pb_field_bytes(2, &b1));

            let mut cc = pb_field_varint(1, 2); // D65
            cc.extend(pb_field_bytes(2, &pb_mat3x3(eye)));
            cc.extend(pb_field_bytes(3, &pb_mat3x3(eye)));
            cc.extend(pb_field_f32(4, 0.55));
            cc.extend(pb_field_f32(5, 0.65));

            let mut fc = pb_field_varint(1, cid);
            fc.extend(pb_field_bytes(2, &cc));
            fc.extend(pb_field_bytes(3, &geo));
            fc
        };
        lh.extend(pb_field_bytes(13, &build_cal(0, 0.0)));
        lh.extend(pb_field_bytes(13, &build_cal(1, -12.9)));

        let lri_path = td.join("synth.lri");
        fs::write(&lri_path, make_lelr_block(&raw_blob, &lh, 0)).unwrap();

        // 1. Inspect
        let rep = lri::inspect_lri(&lri_path, None).unwrap();
        assert_eq!(rep.block_count, 1);
        assert_eq!(rep.blocks[0].message_name.as_deref(), Some("LightHeader"));

        // 2. Unpack (DNG + preview + contact sheet + NPZ + calibration.json)
        let out_dir = td.join("unpacked");
        let doc = dng::unpack_lri(&lri_path, &out_dir, true, true, true, true).unwrap();
        assert_eq!(doc.frames.len(), 2);
        assert!(out_dir.join("A1_rgb_f00.dng").is_file());
        assert!(out_dir.join("A2_mono_f00.dng").is_file());
        assert!(out_dir.join("contact_sheet.png").is_file());
        assert!(out_dir.join("calibration.json").is_file());

        // Verify bit-exact RAW10 round-trip via NPZ
        let npz = dng::read_npz_u16(&out_dir.join("raw_stack.npz")).unwrap();
        assert_eq!(npz["A1_rgb_f00"].2, raw_a1);
        assert_eq!(npz["A2_mono_f00"].2, raw_a2);

        // Verify TIFF/DNG little-endian header ("II", 42)
        let dng_bytes = fs::read(out_dir.join("A1_rgb_f00.dng")).unwrap();
        assert_eq!(&dng_bytes[0..2], b"II");
        assert_eq!(u16::from_le_bytes([dng_bytes[2], dng_bytes[3]]), 42);

        let _ = fs::remove_dir_all(&td);
    }

    #[test]
    fn test_synthetic_5cam_3d_stereo_metric_depth_recovery() {
        let td = std::env::temp_dir().join(format!("pv9_rust_test_3d_{}", std::process::id()));
        let _ = fs::remove_dir_all(&td);
        let unpacked = td.join("synth_unpacked");
        fs::create_dir_all(&unpacked).unwrap();

        // Real Nokia 9 hexagonal camera centers (mm) scaled to 320x240 synthetic scene
        let (w, h) = (320usize, 240usize);
        let (fx, fy, cx, cy) = (260.0, 260.0, 160.0, 120.0);
        let k_full = [[fx, 0.0, cx], [0.0, fy, cy], [0.0, 0.0, 1.0]];
        let eye = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

        // True fronto-parallel textured slab at Z = 320.0 mm
        let z_true = 320.0f64;
        let tex = |x_mm: f64, y_mm: f64| -> f64 {
            let v = 0.5
                + 0.22 * (x_mm * 0.23).sin() * (y_mm * 0.19).cos()
                + 0.18 * ((x_mm + y_mm) * 0.37).sin()
                + 0.10 * ((x_mm * 0.61 - y_mm * 0.43).cos());
            v.clamp(0.05, 0.95)
        };

        let cams = [
            ("A1", false, [0.0, 0.0, 0.0]),
            ("A2", true, [-12.9, 0.0, 0.0]),
            ("A3", true, [12.9, 0.0, 0.0]),
            ("A4", true, [0.0, 22.33, 0.0]),
            ("A5", false, [-12.9, 11.16, 0.0]),
        ];

        let mut npz_map = std::collections::BTreeMap::new();
        let mut frames = Vec::new();
        let mut calibrations = std::collections::BTreeMap::new();

        for (idx, &(cid, is_mono, t_vec)) in cams.iter().enumerate() {
            let mut pix = vec![0u16; w * h];
            for y in 0..h {
                for x in 0..w {
                    // Pixel (x, y) in camera with extrinsics X_cam = X_world + t -> X_world = X_cam - t
                    let xw = (x as f64 - cx) * z_true / fx - t_vec[0];
                    let yw = (y as f64 - cy) * z_true / fy - t_vec[1];
                    let val = tex(xw, yw);
                    pix[y * w + x] = (64.0 + val * 900.0).round() as u16;
                }
            }
            let role = if is_mono { "mono" } else { "rgb" };
            let stem = format!("{cid}_{role}_f00");
            npz_map.insert(stem.clone(), (h, w, pix));
            frames.push(dng::ManifestFrame {
                index: idx,
                stem,
                camera_id: cid.into(),
                sensor_type: if is_mono { "SENSOR_IMX386_MONO".into() } else { "SENSOR_IMX386".into() },
                is_mono,
                frame_index: 0,
                width: w,
                height: h,
                format: "RAW_PACKED_10BPP".into(),
                exposure_ns: 20_000_000,
                analog_gain: 1.5,
                digital_gain: 1.0,
                lens_position: 2000,
                sensor_temp_c: Some(30),
                hflip: false,
                vflip: false,
                bayer_pattern: if is_mono { "MONO".into() } else { "RGGB".into() },
                disparity_focus_mm: Some(z_true),
                contrast_focus_mm: None,
                stats: dng::FrameStats {
                    min: 64,
                    max: 964,
                    mean: 500.0,
                    p99: 940.0,
                    black_level: 64,
                    white_level: 1023,
                    bayer: if is_mono { "MONO".into() } else { "RGGB".into() },
                },
                dng_file: None,
                preview_file: None,
            });
            calibrations.insert(
                cid.to_string(),
                lri::CameraCalibration {
                    camera_id: cid.into(),
                    color: vec![lri::ColorCal {
                        illuminant: "D65".into(),
                        forward_matrix: Some(eye),
                        color_matrix: Some(eye),
                        rg_ratio: Some(1.0),
                        bg_ratio: Some(1.0),
                    }],
                    geometry: Some(lri::GeometryCal {
                        focus_bundles: vec![lri::FocusBundle {
                            focus_distance_mm: Some(1000.0),
                            focus_hall_code: Some(2000.0),
                            k: Some(k_full),
                            rms_error: Some(0.1),
                            r: Some(eye),
                            t: Some(t_vec),
                            stereo_error: Some(0.1),
                            reprojection_error: Some(0.1),
                        }],
                        ..Default::default()
                    }),
                    has_vignetting_map: None,
                    vignetting_bytes: None,
                },
            );
        }

        dng::write_npz_u16(&unpacked.join("raw_stack.npz"), &npz_map).unwrap();
        let cal_doc = dng::CalibrationDoc {
            source_lri: String::new(),
            device_model: "Nokia 9 PureView".into(),
            manufacturer: "Nokia".into(),
            device_fw: "test".into(),
            asic_fw: "test".into(),
            focal_length_mm: Some(28),
            reference_camera: "A1".into(),
            tof_range_mm: Some(z_true),
            hw_sensors: Default::default(),
            frames,
            calibrations,
            contact_sheet: None,
        };
        fs::write(
            unpacked.join("calibration.json"),
            serde_json::to_string_pretty(&cal_doc).unwrap(),
        )
        .unwrap();

        let out_3d = td.join("out_3d");
        let cfg = stereo3d::Lri3dConfig {
            device: "auto".into(),
            stereo_width: 160,
            planes: 48,
            min_depth_mm: 150.0,
            max_depth_mm: 1500.0,
            window: 7,
            conf_thresh: 0.05,
            ply_units: "mm".into(),
        };
        let station = stereo3d::run_lri_3d_pipeline(&unpacked, Some(&out_3d), &cfg).unwrap();
        let err_mm = (station.median_confident_depth_mm - z_true).abs();
        assert!(
            err_mm < 15.0,
            "Expected recovered metric depth near {z_true}mm, got {}mm (err={err_mm}mm)",
            station.median_confident_depth_mm
        );
        assert!(station.pointcloud_points > 500);
        for fname in [
            "pointcloud.ply",
            "depth_mm.npy",
            "depth_16bit_mm.png",
            "depth_vis.png",
            "normals.png",
            "confidence.png",
            "fused_lrgb.png",
            "fused_mono3.png",
            "fusion_compare.png",
            "scan_station.json",
        ] {
            assert!(out_3d.join(fname).is_file(), "Missing output {fname}");
        }

        let _ = fs::remove_dir_all(&td);
    }

    #[test]
    fn test_gyroflow_lens_profile_and_200hz_shake_cancellation() {
        // 1. Lens profile 4K and 1080p scaling
        let p4k = gyro::build_nokia9_gyroflow_lens_profile(3840, 2160, 30.0, None, 14.5);
        let fx_4k = p4k["fisheye_params"]["camera_matrix"][0][0].as_f64().unwrap();
        assert!((fx_4k - 3121.021).abs() < 0.05, "Unexpected 4K fx={fx_4k}");

        let p1080 = gyro::build_nokia9_gyroflow_lens_profile(1920, 1080, 60.0, None, 14.5);
        let fx_1080 = p1080["fisheye_params"]["camera_matrix"][0][0].as_f64().unwrap();
        assert!((fx_1080 - fx_4k * 0.5).abs() < 0.05);

        // 2. Synthetic 200 Hz sinusoidal camera shake cancellation physics test
        let (w, h) = (160usize, 120usize);
        let mut base = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let v = ((x as f64 * 0.15).sin() * (y as f64 * 0.15).cos() * 120.0 + 128.0) as u8;
                let i = (y * w + x) * 3;
                base[i] = v;
                base[i + 1] = v;
                base[i + 2] = v;
            }
        }

        let mut stab = gyro::LiveGyroStabilizer::new(w, h, 0.90, 1.0, false, None);
        let mut warper = gyro::FrameWarper::new(w, h, "cpu");
        let freq_hz = 4.0f64;
        let amp_rad = 0.06f64;

        let mut shaky_mae = 0.0f64;
        let mut stab_mae = 0.0f64;
        let mut n_eval = 0usize;
        let mut shaky = vec![0u8; w * h * 3];
        let mut fixed = vec![0u8; w * h * 3];

        for k in 0..300 {
            let t = k as f64 / 200.0;
            let ts_ns = (t * 1e9) as i64;
            let theta = amp_rad * (2.0 * std::f64::consts::PI * freq_hz * t).sin();
            let omega_y = amp_rad * 2.0 * std::f64::consts::PI * freq_hz * (2.0 * std::f64::consts::PI * freq_hz * t).cos();
            // Camera yaw around cam_y corresponds to sensor gx = -omega_y
            stab.ingest_sample(ts_ns, -omega_y, 0.0, 0.0, 0.0, 9.81, 0.0);

            if k >= 100 && k % 10 == 0 {
                let q_cam = gyro::quat_from_rotvec([0.0, theta, 0.0]);
                let h_shaky = stereo3d::mat3_mul(
                    stereo3d::mat3_mul(stab.k, gyro::quat_to_rotmat(gyro::quat_conj(q_cam))),
                    stereo3d::mat3_inv(stab.k),
                );
                warper.warp_rgb24(&base, h_shaky, &mut shaky).unwrap();

                let h_corr = stab.correction_homography_for_frame(Some(ts_ns));
                warper.warp_rgb24(&shaky, h_corr, &mut fixed).unwrap();

                // Measure inner ROI MAE
                let (mut e_s, mut e_f, mut cnt) = (0.0, 0.0, 0.0);
                for y in 20..(h - 20) {
                    for x in 20..(w - 20) {
                        let i = (y * w + x) * 3;
                        e_s += (shaky[i] as f64 - base[i] as f64).abs();
                        e_f += (fixed[i] as f64 - base[i] as f64).abs();
                        cnt += 1.0;
                    }
                }
                shaky_mae += e_s / cnt;
                stab_mae += e_f / cnt;
                n_eval += 1;
            }
        }
        shaky_mae /= n_eval as f64;
        stab_mae /= n_eval as f64;
        assert!(
            stab_mae < shaky_mae * 0.30,
            "Gyro stabilization should cut shake MAE by >70% (shaky={shaky_mae:.2}, stab={stab_mae:.2})"
        );
    }

    #[test]
    fn test_pv9s_packet_and_gcsv_parser() {
        // Real 24-byte PV9S header round-trip (matches Pv9sProtocol.kt)
        let payload = b"1000000000,0.01,-0.02,0.03,0.1,9.8,0.2\n";
        let mut pkt = Vec::new();
        pkt.extend_from_slice(pv9s::PV9S_MAGIC);
        pkt.push(pv9s::PV9S_VERSION);
        pkt.push(pv9s::TYPE_GYRO_BATCH);
        pkt.push(0); // stream_id
        pkt.push(pv9s::FLAG_HEVC);
        pkt.extend_from_slice(&123456789u64.to_be_bytes());
        pkt.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        pkt.extend_from_slice(&7u32.to_be_bytes()); // sequence
        pkt.extend_from_slice(payload);

        let mut cur = Cursor::new(pkt);
        let parsed = pv9s::read_pv9s_packet(&mut cur).unwrap();
        assert_eq!(parsed.ptype, pv9s::TYPE_GYRO_BATCH);
        assert_eq!(parsed.flags, pv9s::FLAG_HEVC);
        assert_eq!(parsed.timestamp_ns, 123456789);
        assert_eq!(parsed.sequence, 7);
        assert_eq!(parsed.payload, payload);

        // GCSV header + rows
        let gcsv = "GYROFLOW IMU LOG\nversion,1.3\ntscale,0.000000001\ngscale,1.0\nascale,1.0\nt,gx,gy,gz,ax,ay,az\n1000000000,0.1,0.2,0.3,0,9.8,0\n1005000000,0.1,0.2,0.3,0,9.8,0\n";
        let samples = gyro::parse_gcsv_str(gcsv);
        assert_eq!(samples.len(), 2);
        assert!((samples[1].t_sec - samples[0].t_sec - 0.005).abs() < 1e-9);
    }

    #[test]
    fn test_tui_responsive_xmonad_layouts() {
        use ratatui::{backend::TestBackend, Terminal};

        let state = tui::StudioState::new(tui::TuiConfig {
            profile: "usb-studio".into(),
            port: 9095,
            remote_port: 8088,
            raw_out_dir: "./StudioCaptures/raw".into(),
            ..Default::default()
        })
        .unwrap();
        state.log("HAL :: Cam 0 ready (RAW16+PV9S LIVE)");
        state.log("ARCHIVE STARTED -> StudioCaptures/PV9_test.mkv");
        {
            let mut g = state.inner.write().unwrap();
            g.connected = true;
            g.status_json = serde_json::json!({
                "tether": {"videoStreaming": true, "oledBlackout": true, "rawOffloadOnly": true},
                "health": {"batteryPercent": 82, "powerSource": "USB", "tempC": 36.5},
                "settings": {"videoStabilization": false, "monochromeMode": true, "torchEnabled": true, "manualIso": 800},
                "sensors": {
                    "headingDeg": 142.0,
                    "pitchDeg": 1.5,
                    "rollDeg": -0.4,
                    "deltaAltitudeM": 0.3,
                    "lux": 420.0,
                    "magDeltaUt": 245.0,
                    "magAccessorySlot": "POS_Z",
                    "isStationary": true
                }
            });
        }

        let sizes = [
            ("ultrawide", 180u16, 45u16),
            ("standard", 104, 32),
            ("xmonad_right_tall", 72, 36),
            ("xmonad_narrow_stack", 52, 28),
            ("xmonad_short_split", 120, 16),
            ("tiny_guard", 30, 8),
        ];

        for (name, w, h) in sizes {
            let backend = TestBackend::new(w, h);
            let mut term = Terminal::new(backend).unwrap();
            term.draw(|f| tui::draw_ui(f, &state, 4, 0))
                .unwrap_or_else(|e| panic!("{name} ({w}x{h}) draw failed: {e}"));
            let buf = term.backend().buffer();
            let text: String = buf.content.iter().map(|c| c.symbol()).collect();
            assert!(
                text.contains("AOP-09"),
                "{name} ({w}x{h}): missing AOP-09 badge in rendered buffer"
            );
        }
    }

    #[test]
    fn test_pv9s_tcp_slow_large_lri_packet() {
        use std::io::Write;
        use std::net::{TcpListener, TcpStream};
        use std::time::Duration;

        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();

        let payload = [0x4Cu8, 0x45, 0x4C, 0x52, 0xAA, 0x55, 0x11, 0x22].repeat(64 * 1024); // 512 KB
        let expected = payload.clone();

        let srv = std::thread::spawn(move || {
            let (mut s, _) = ln.accept().unwrap();
            // Let client hit one clean IdleTimeout first (>40ms)
            std::thread::sleep(Duration::from_millis(80));

            let mut hdr = [0u8; pv9s::PV9S_HEADER_SIZE];
            hdr[0..4].copy_from_slice(pv9s::PV9S_MAGIC);
            hdr[4] = pv9s::PV9S_VERSION;
            hdr[5] = pv9s::TYPE_LIGHT_LRI;
            hdr[8..16].copy_from_slice(&123456789u64.to_be_bytes());
            hdr[16..20].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            hdr[20..24].copy_from_slice(&7u32.to_be_bytes());
            s.write_all(&hdr).unwrap();

            // Drip payload across 4 chunks spanning >100ms (> 40ms idle timeout!)
            for chunk in payload.chunks(payload.len() / 4) {
                std::thread::sleep(Duration::from_millis(30));
                s.write_all(chunk).unwrap();
            }
            s.flush().unwrap();
        });

        let mut cli = TcpStream::connect(addr).unwrap();
        // 1. Clean idle timeout when 0 bytes arrive
        match pv9s::read_pv9s_packet_tcp(&mut cli, Duration::from_millis(40)) {
            Err(pv9s::ReadPacketError::IdleTimeout) => {}
            other => panic!("Expected IdleTimeout, got {:?}", other),
        }

        // 2. Slow multi-chunk LRI packet must succeed intact
        let pkt = loop {
            match pv9s::read_pv9s_packet_tcp(&mut cli, Duration::from_millis(40)) {
                Ok(p) => break p,
                Err(pv9s::ReadPacketError::IdleTimeout) => continue,
                Err(e) => panic!("Slow LRI packet failed: {e}"),
            }
        };
        assert_eq!(pkt.ptype, pv9s::TYPE_LIGHT_LRI);
        assert_eq!(pkt.payload, expected);
        srv.join().unwrap();
    }

    #[test]
    fn test_remote_proxy_watch_toggle_rec_and_forwarding() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::Arc;

        // Mock upstream phone HTTP server returning JSON on /api/status
        let mock_ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_port = mock_ln.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = mock_ln.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let body = r#"{"ok":true,"mock":"nokia9"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        // Pick a free port for the remote proxy
        let proxy_port = {
            let tmp = TcpListener::bind("127.0.0.1:0").unwrap();
            tmp.local_addr().unwrap().port()
        };
        let handle = pv9s::start_remote_proxy(
            proxy_port,
            "127.0.0.1".into(),
            mock_port,
            Arc::new(|_| {}),
            Arc::new(|| (true, "CLIP PV9_test.mkv".into())),
        )
        .unwrap();

        // 1. Verify /watch/toggle-rec is intercepted locally
        let mut s1 = TcpStream::connect(("127.0.0.1", proxy_port)).unwrap();
        s1.write_all(b"GET /watch/toggle-rec HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut r1 = String::new();
        s1.read_to_string(&mut r1).unwrap();
        assert!(r1.contains("REC STARTED | CLIP PV9_test.mkv"), "Unexpected watch response: {r1}");

        // 2. Verify /api/status is proxied to upstream phone & parsed by our pure-std http_json
        let val = pv9s::http_json("127.0.0.1", proxy_port, "GET", "/api/status", None).unwrap();
        assert_eq!(val["mock"], "nokia9");

        handle.shutdown();
    }

    #[test]
    fn test_sha256_fips_vector_and_filename_sanitize() {
        let mut h = companion::Sha256::new();
        h.update(b"abc");
        assert_eq!(
            h.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(companion::sanitize_filename("../../evil/IMG%2001.dng"), "IMG_01.dng");
    }

    #[test]
    fn test_dng_receiver_http_put_post_auth_and_dedup() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        let td = std::env::temp_dir().join(format!("pv9_rust_test_dng_rx_{}", std::process::id()));
        let _ = fs::remove_dir_all(&td);

        let srv = companion::start_dng_receiver_server(
            td.clone(),
            "127.0.0.1",
            0,
            Some("secret-studio-token".into()),
        )
        .unwrap();
        let port = srv.local_port;

        // 1. GET health endpoint (no auth required)
        let health = pv9s::http_json("127.0.0.1", port, "GET", "/", None).unwrap();
        assert_eq!(health["status"], "ok");

        // 2. PUT without token -> 401 Unauthorized
        let mut s_unauth = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s_unauth
            .write_all(b"PUT /upload/test.dng HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\nConnection: close\r\n\r\nDATA")
            .unwrap();
        let mut r_unauth = String::new();
        s_unauth.read_to_string(&mut r_unauth).unwrap();
        assert!(r_unauth.starts_with("HTTP/1.1 401"), "Expected 401, got: {r_unauth}");

        // 3. PUT with Bearer token -> 201 Created + exact SHA-256
        let mut s_ok = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s_ok.write_all(
            b"PUT /upload/shot.dng HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret-studio-token\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc",
        )
        .unwrap();
        let mut r_ok = String::new();
        s_ok.read_to_string(&mut r_ok).unwrap();
        assert!(r_ok.starts_with("HTTP/1.1 201"), "Expected 201, got: {r_ok}");
        assert!(r_ok.contains("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));

        // 4. POST duplicate filename via X-Appliance-Token + X-Filename -> auto-dedups to shot_1.dng
        let mut s_dup = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s_dup
            .write_all(
                b"POST /upload HTTP/1.1\r\nHost: localhost\r\nX-Appliance-Token: secret-studio-token\r\nX-Filename: shot.dng\r\nContent-Length: 5\r\nConnection: close\r\n\r\n12345",
            )
            .unwrap();
        let mut r_dup = String::new();
        s_dup.read_to_string(&mut r_dup).unwrap();
        assert!(r_dup.contains("\"saved\":\"shot_1.dng\""), "Expected deduped shot_1.dng, got: {r_dup}");

        srv.shutdown();
        let _ = fs::remove_dir_all(&td);
    }

    #[test]
    fn test_multi_station_3d_icp_merge_and_transforms_export() {
        use crate::scan_merge::{
            read_ply_points, run_scan_merge, write_ply_points, Point3D, ScanMergeConfig,
        };

        let td = std::env::temp_dir().join("pv9_scan_merge_test");
        let _ = fs::remove_dir_all(&td);
        let st0 = td.join("station0_3d");
        let st1 = td.join("station1_3d");
        let out_dir = td.join("merged");
        fs::create_dir_all(&st0).unwrap();
        fs::create_dir_all(&st1).unwrap();

        // Build a synthetic 3D corner + raised block (3 orthogonal planes so 6-DOF pose is fully constrained)
        let mut world_pts: Vec<Point3D> = Vec::new();
        for ix in -15..=15 {
            for iy in -15..=15 {
                let x = ix as f32 * 4.0;
                let y = iy as f32 * 4.0;
                // Back wall at z = 320 mm
                world_pts.push(Point3D {
                    p: [x, y, 320.0],
                    n: [0.0, 0.0, -1.0],
                    rgb: [180, 190, 210],
                });
                // Left angled wall
                if ix <= -5 {
                    world_pts.push(Point3D {
                        p: [-60.0, y, 320.0 - (ix + 15) as f32 * 4.0],
                        n: [1.0, 0.0, 0.0],
                        rgb: [120, 200, 160],
                    });
                }
                // Bottom floor shelf
                if iy >= 5 {
                    world_pts.push(Point3D {
                        p: [x, 60.0, 320.0 - (iy - 5) as f32 * 4.0],
                        n: [0.0, -1.0, 0.0],
                        rgb: [220, 170, 120],
                    });
                }
            }
        }

        // Station 1 observes the same 3D scene rotated by 14 deg around Y and shifted by (12, -6, 8) mm
        let theta = 14.0_f64.to_radians();
        let (ct, st) = (theta.cos(), theta.sin());
        // World -> Station1 inverse transform: p_s1 = R^T * (p_w - t)
        let t_gt = [12.0_f64, -6.0, 8.0];
        let mut st1_pts: Vec<Point3D> = Vec::with_capacity(world_pts.len());
        for pt in &world_pts {
            let dx = pt.p[0] as f64 - t_gt[0];
            let dy = pt.p[1] as f64 - t_gt[1];
            let dz = pt.p[2] as f64 - t_gt[2];
            let x1 = ct * dx - st * dz;
            let y1 = dy;
            let z1 = st * dx + ct * dz;
            let nx1 = ct * pt.n[0] as f64 - st * pt.n[2] as f64;
            let ny1 = pt.n[1] as f64;
            let nz1 = st * pt.n[0] as f64 + ct * pt.n[2] as f64;
            st1_pts.push(Point3D {
                p: [x1 as f32, y1 as f32, z1 as f32],
                n: [nx1 as f32, ny1 as f32, nz1 as f32],
                rgb: pt.rgb,
            });
        }

        write_ply_points(&st0.join("pointcloud.ply"), &world_pts).unwrap();
        write_ply_points(&st1.join("pointcloud.ply"), &st1_pts).unwrap();

        // Provide a slightly noisy IMU prior (11 deg instead of 14 deg) so ICP must refine it
        let half_noisy = (11.0_f64.to_radians()) * 0.5;
        fs::write(
            st0.join("scan_station.json"),
            serde_json::json!({
                "pose": { "quat": [0.0, 0.0, 0.0, 1.0], "deltaAltitudeM": 0.0 },
                "intrinsics": { "fx": 1600.0, "fy": 1600.0, "cx": 1008.0, "cy": 754.0 }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            st1.join("scan_station.json"),
            serde_json::json!({
                "pose": { "quat": [0.0, half_noisy.sin(), 0.0, half_noisy.cos()], "deltaAltitudeM": 0.0 }
            })
            .to_string(),
        )
        .unwrap();

        run_scan_merge(&ScanMergeConfig {
            inputs: vec![st0.clone(), st1.clone()],
            out_dir: out_dir.clone(),
            voxel_mm: 2.0,
            max_corr_mm: 35.0,
            icp_iters: 45,
            turntable_step_deg: None,
            use_imu_prior: true,
            sor_k: 8,
            sor_std: 2.5,
            stereo_width: 400,
            planes: 32,
            cpu_only: true,
        })
        .unwrap();

        let merged = read_ply_points(&out_dir.join("merged_cloud.ply")).unwrap();
        assert!(merged.len() > 500, "Merged cloud too small: {}", merged.len());

        let rep: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join("merge_report.json")).unwrap())
                .unwrap();
        let rmse = rep["stations"][1]["rmseMm"].as_f64().unwrap();
        assert!(rmse < 0.75, "Expected ICP RMSE < 0.75 mm, got {rmse:.3} mm");

        let tr: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join("transforms.json")).unwrap())
                .unwrap();
        assert_eq!(tr["frames"].as_array().unwrap().len(), 2);

        let _ = fs::remove_dir_all(&td);
    }

    #[test]
    fn test_phase_a_superres_hdr_bokeh_and_stokes_filters() {
        use crate::dng::{write_npy_f32_2d, write_npz_u16, write_png_rgb8};
        use crate::optics_lab::{run_bokeh_relight, run_filter_lab, BokehConfig, FilterLabConfig};
        use crate::superres_hdr::{run_hdr_astro, run_superres, HdrAstroConfig, SuperResConfig};
        use std::collections::BTreeMap;

        let td = std::env::temp_dir().join("pv9_phase_a_test");
        let _ = fs::remove_dir_all(&td);
        let udir = td.join("shot_unpacked");
        let ddir = td.join("shot_3d");
        fs::create_dir_all(&udir).unwrap();
        fs::create_dir_all(&ddir).unwrap();

        let (w, h) = (64usize, 48usize);
        let (wh, hh) = (w / 2, h / 2);

        // Build 5 synthetic sensors (A1 RGB, A2/A3/A4 Mono with polarized/multispectral variation, A5 RGB)
        let mut arrays: BTreeMap<String, (usize, usize, Vec<u16>)> = BTreeMap::new();
        let make_frame = |bias: f32, amp: f32| -> Vec<u16> {
            let mut v = vec![0u16; w * h];
            for y in 0..h {
                for x in 0..w {
                    let pat = ((x as f32 * 0.25).sin() * (y as f32 * 0.25).cos() * 0.5 + 0.5) * amp + bias;
                    v[y * w + x] = (64.0 + pat * 850.0).clamp(64.0, 1020.0) as u16;
                }
            }
            v
        };
        arrays.insert("A1_rgb_f00".into(), (h, w, make_frame(0.15, 0.70)));
        arrays.insert("A2_mono_f00".into(), (h, w, make_frame(0.30, 0.60))); // 0 deg polarizer
        arrays.insert("A3_mono_f00".into(), (h, w, make_frame(0.20, 0.50))); // 45 deg polarizer
        arrays.insert("A4_mono_f00".into(), (h, w, make_frame(0.10, 0.40))); // 90 deg polarizer
        arrays.insert("A5_rgb_f00".into(), (h, w, make_frame(0.15, 0.70)));
        write_npz_u16(&udir.join("raw_stack.npz"), &arrays).unwrap();

        let mk_cal = |cid: &str, tx: f64, ty: f64| {
            serde_json::json!({
                "camera_id": cid,
                "geometry": {
                    "focus_bundles": [{
                        "K": [[50.0, 0.0, 32.0], [0.0, 50.0, 24.0], [0.0, 0.0, 1.0]],
                        "R": [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                        "t": [tx, ty, 0.0]
                    }]
                },
                "color": []
            })
        };
        let mk_frame_meta = |idx: usize, stem: &str, cid: &str, is_mono: bool, exp_ns: u64, gain: f64| {
            serde_json::json!({
                "index": idx,
                "stem": stem,
                "camera_id": cid,
                "sensor_type": if is_mono { "SENSOR_IMX386_MONO" } else { "SENSOR_IMX386" },
                "is_mono": is_mono,
                "frame_index": 0,
                "width": w,
                "height": h,
                "format": "RAW_PACKED_10BPP",
                "exposure_ns": exp_ns,
                "analog_gain": gain,
                "digital_gain": 1.0,
                "lens_position": 1456,
                "sensor_temp_c": 32,
                "hflip": false,
                "vflip": false,
                "bayer_pattern": if is_mono { "MONO" } else { "RGGB" },
                "disparity_focus_mm": 250.0,
                "contrast_focus_mm": null,
                "stats": {
                    "min": 64, "max": 1020, "mean": 450.0, "p99": 950.0,
                    "black_level": 64, "white_level": 1023,
                    "bayer": if is_mono { "MONO" } else { "RGGB" }
                },
                "dng_file": null,
                "preview_file": null
            })
        };
        let cal_json = serde_json::json!({
            "source_lri": "synth.lri",
            "device_model": "Nokia 9",
            "manufacturer": "HMD Global",
            "device_fw": "00WW_5_25Y",
            "asic_fw": "AsicFwS2",
            "focal_length_mm": 28,
            "reference_camera": "A1",
            "tof_range_mm": 250.0,
            "hw_sensors": {},
            "frames": [
                mk_frame_meta(0, "A1_rgb_f00", "A1", false, 20_000_000, 2.0),
                mk_frame_meta(1, "A2_mono_f00", "A2", true, 10_000_000, 1.5),
                mk_frame_meta(2, "A3_mono_f00", "A3", true, 20_000_000, 1.5),
                mk_frame_meta(3, "A4_mono_f00", "A4", true, 40_000_000, 1.5),
                mk_frame_meta(4, "A5_rgb_f00", "A5", false, 20_000_000, 2.0)
            ],
            "calibrations": {
                "A1": mk_cal("A1", 0.0, 0.0),
                "A2": mk_cal("A2", 12.0, 0.0),
                "A3": mk_cal("A3", -12.0, 0.0),
                "A4": mk_cal("A4", 0.0, 12.0),
                "A5": mk_cal("A5", 0.0, -12.0)
            },
            "contact_sheet": null
        });
        fs::write(udir.join("calibration.json"), cal_json.to_string()).unwrap();

        // Write synthetic metric depth (foreground 250 mm on left, background 900 mm on right) + fused_lrgb + normals
        let mut depth = vec![0.0f32; wh * hh];
        let mut rgb = vec![0u8; wh * hh * 3];
        let mut norm = vec![0u8; wh * hh * 3];
        for y in 0..hh {
            for x in 0..wh {
                let i = y * wh + x;
                depth[i] = if x < wh / 2 { 250.0 } else { 900.0 };
                rgb[i * 3] = ((x * 8) % 255) as u8;
                rgb[i * 3 + 1] = ((y * 10) % 255) as u8;
                rgb[i * 3 + 2] = 140;
                norm[i * 3] = 128;
                norm[i * 3 + 1] = 128;
                norm[i * 3 + 2] = 255;
            }
        }
        write_npy_f32_2d(&ddir.join("depth_mm.npy"), hh, wh, &depth).unwrap();
        write_png_rgb8(&ddir.join("fused_lrgb.png"), wh, hh, &rgb).unwrap();
        write_png_rgb8(&ddir.join("normals.png"), wh, hh, &norm).unwrap();
        fs::write(
            ddir.join("scan_station.json"),
            serde_json::json!({
                "medianDepthMm": 250.0,
                "intrinsics": {"fx": 50.0, "fy": 50.0, "cx": 16.0, "cy": 12.0}
            })
            .to_string(),
        )
        .unwrap();

        // 1. Test 3-Sensor Monochrome Super-Resolution (1.5x) + 16-bit DNG / TIFF / 32-bit PFM
        let sr_out = run_superres(&SuperResConfig {
            input: udir.clone(),
            out_dir: Some(td.join("out_sr")),
            scale: 1.5,
            sharpen: 0.2,
            stereo_width: 32,
            planes: 16,
            cpu_only: true,
        })
        .unwrap();
        assert!(sr_out.join("superres_mono.dng").exists());
        assert!(sr_out.join("lrgb_master_16bit.tif").exists());
        assert!(sr_out.join("lrgb_master_linear.pfm").exists());

        // 2. Test Single-Shot HDR & 2-Shot Astro Stacker
        let hdr_out = run_hdr_astro(&HdrAstroConfig {
            inputs: vec![udir.clone(), udir.clone()],
            out_dir: Some(td.join("out_hdr")),
            exposure_ev: 0.0,
            sigma_clip: 2.5,
            stereo_width: 32,
            planes: 16,
            cpu_only: true,
        })
        .unwrap();
        assert!(hdr_out.join("radiance.hdr").exists());
        assert!(hdr_out.join("hdr_tonemapped.png").exists());
        assert!(hdr_out.join("hdr_master_16bit.tif").exists());

        // 3. Test Synthetic Large-Format Bokeh + Rack-Focus Sweep + 3D Normal Relighting
        let bk_out = run_bokeh_relight(&BokehConfig {
            input: ddir.clone(),
            out_dir: Some(td.join("out_bokeh")),
            focus_mm: Some(250.0),
            aperture_mm: 25.0,
            max_blur_px: 12.0,
            focus_sweep: 3,
            relight_dir: Some([0.6, -0.4, -0.7]),
            relight_strength: 0.5,
            relight_color: [1.0, 0.95, 0.9],
            stereo_width: 32,
            planes: 16,
            cpu_only: true,
        })
        .unwrap();
        assert!(bk_out.join("bokeh_f250mm.png").exists());
        assert!(bk_out.join("relit_3d.png").exists());

        // 4. Test Stokes Polarization & Zero-Bayer Multispectral / NDVI Filter Lab
        let pol_out = run_filter_lab(&FilterLabConfig {
            input: udir.clone(),
            out_dir: Some(td.join("out_pol")),
            mode: "polarize".into(),
            stereo_width: 32,
            planes: 16,
            cpu_only: true,
        })
        .unwrap();
        assert!(pol_out.join("diffuse_glare_free.png").exists());
        assert!(pol_out.join("specular_only.png").exists());
        assert!(pol_out.join("polarization_dolp.png").exists());
        assert!(pol_out.join("polarization_aolp_hsv.png").exists());

        let ms_out = run_filter_lab(&FilterLabConfig {
            input: udir.clone(),
            out_dir: Some(td.join("out_ms")),
            mode: "multispectral".into(),
            stereo_width: 32,
            planes: 16,
            cpu_only: true,
        })
        .unwrap();
        assert!(ms_out.join("multispectral_falsecolor.png").exists());
        assert!(ms_out.join("ndvi_map.png").exists());

        let _ = fs::remove_dir_all(&td);
    }
}
