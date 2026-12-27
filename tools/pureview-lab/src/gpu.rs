use anyhow::{bail, Result};
use bytemuck::{Pod, Zeroable};
use std::sync::Arc;
use wgpu::util::DeviceExt;

pub const PLANE_SWEEP_WGSL: &str = include_str!("shaders/plane_sweep.wgsl");
pub const HOMOGRAPHY_WARP_WGSL: &str = include_str!("shaders/homography_warp.wgsl");

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct StereoParamsUniform {
    width: u32,
    height: u32,
    radius: u32,
    n_src: u32,
    n_planes: u32,
    plane_idx: u32,
    k_keep: u32,
    _pad0: u32,
    inv_depth_max: f32,
    inv_depth_min: f32,
    _pad1: f32,
    _pad2: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct PlaneHomographiesUniform {
    rows: [[f32; 4]; 12],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct WarpParamsUniform {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    h_row0: [f32; 4],
    h_row1: [f32; 4],
    h_row2: [f32; 4],
}

pub struct WgpuContext {
    pub device: Arc<wgpu::Device>,
    pub queue: Arc<wgpu::Queue>,
    pub adapter_name: String,
    pub max_storage_binding: u32,
}

impl WgpuContext {
    /// Initializes a headless Vulkan compute context preferring discrete high-performance GPUs
    /// (e.g. NVIDIA RTX 2000 Ada on hybrid Intel + NVIDIA NixOS laptops).
    /// Returns None cleanly if no hardware Vulkan adapter is available.
    pub fn try_new() -> Option<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))?;

        let info = adapter.get_info();
        // Skip software rasterizers (llvmpipe) — our rayon CPU backend is vastly faster than llvmpipe!
        if info.device_type == wgpu::DeviceType::Cpu {
            return None;
        }

        let adapter_limits = adapter.limits();
        let mut limits = wgpu::Limits::downlevel_defaults();
        limits.max_storage_buffers_per_shader_stage = 8.min(adapter_limits.max_storage_buffers_per_shader_stage);
        limits.max_storage_buffer_binding_size = adapter_limits
            .max_storage_buffer_binding_size
            .min(1024 * 1024 * 1024);
        limits.max_buffer_size = adapter_limits.max_buffer_size.min(1024 * 1024 * 1024);
        limits.max_compute_workgroup_size_x = adapter_limits.max_compute_workgroup_size_x;
        limits.max_compute_workgroup_size_y = adapter_limits.max_compute_workgroup_size_y;
        limits.max_compute_invocations_per_workgroup =
            adapter_limits.max_compute_invocations_per_workgroup;

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("pureview-lab-vulkan-compute"),
                required_features: wgpu::Features::empty(),
                required_limits: limits.clone(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .ok()?;

        Some(Self {
            device: Arc::new(device),
            queue: Arc::new(queue),
            adapter_name: format!("{} ({:?})", info.name, info.backend),
            max_storage_binding: limits.max_storage_buffer_binding_size,
        })
    }

    /// Runs the 5-camera plane-sweep multi-view stereo cost volume + WTA + parabolic refinement
    /// directly on the Vulkan GPU.
    pub fn run_plane_sweep_stereo(
        &self,
        width: usize,
        height: usize,
        win: usize,
        ref_norm: &[f32],
        ref_std: &[f32],
        src_norms: &[Vec<f32>],
        homographies_per_plane: &[Vec<[[f32; 3]; 3]>],
        min_depth_mm: f64,
        max_depth_mm: f64,
    ) -> Result<(Vec<f32>, Vec<f32>)> {
        let n_planes = homographies_per_plane.len();
        let n_src = src_norms.len().min(4);
        let npix = width * height;
        let cost_vol_bytes = (n_planes * npix * 4) as u64;
        if cost_vol_bytes > self.max_storage_binding as u64 {
            bail!(
                "Cost volume ({:.1} MB) exceeds GPU storage buffer limit ({:.1} MB)",
                cost_vol_bytes as f64 / 1e6,
                self.max_storage_binding as f64 / 1e6
            );
        }

        let shader = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("plane_sweep_shader"),
                source: wgpu::ShaderSource::Wgsl(PLANE_SWEEP_WGSL.into()),
            });

        let bind_group_layout =
            self.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("plane_sweep_bgl"),
                    entries: &[
                        bgl_uniform(0),
                        bgl_uniform(1),
                        bgl_storage(2, true),
                        bgl_storage(3, true),
                        bgl_storage(4, true),
                        bgl_storage(5, false),
                        bgl_storage(6, false),
                        bgl_storage(7, false),
                        bgl_storage(8, false),
                    ],
                });

        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("plane_sweep_pl"),
                bind_group_layouts: &[&bind_group_layout],
                push_constant_ranges: &[],
            });

        let make_pipe = |entry: &str| {
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout),
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
        };

        let p_cost = make_pipe("plane_cost_pass");
        let p_agg = make_pipe("spatial_agg_pass");
        let p_wta = make_pipe("wta_refine_pass");

        let mut flat_src = Vec::with_capacity(n_src * npix);
        for s in src_norms.iter().take(n_src) {
            flat_src.extend_from_slice(s);
        }

        let k_keep = if n_src > 2 { n_src - 1 } else { n_src.max(1) };
        let init_params = StereoParamsUniform {
            width: width as u32,
            height: height as u32,
            radius: (win / 2) as u32,
            n_src: n_src as u32,
            n_planes: n_planes as u32,
            plane_idx: 0,
            k_keep: k_keep as u32,
            _pad0: 0,
            inv_depth_max: (1.0 / min_depth_mm) as f32,
            inv_depth_min: (1.0 / max_depth_mm) as f32,
            _pad1: 0.0,
            _pad2: 0.0,
        };
        let init_homos = PlaneHomographiesUniform::zeroed();

        let params_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("stereo_params"),
                contents: bytemuck::bytes_of(&init_params),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let homos_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("stereo_homos"),
                contents: bytemuck::bytes_of(&init_homos),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let ref_norm_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ref_norm"),
                contents: bytemuck::cast_slice(ref_norm),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let ref_std_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ref_std"),
                contents: bytemuck::cast_slice(ref_std),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let src_norms_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("src_norms"),
                contents: bytemuck::cast_slice(&flat_src),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let scratch_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scratch_agg"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let cost_vol_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cost_vol"),
            size: cost_vol_bytes,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let out_depth_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("out_depth"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let out_conf_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("out_conf"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("plane_sweep_bg"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: homos_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: ref_norm_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ref_std_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: src_norms_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: scratch_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: cost_vol_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: out_depth_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: out_conf_buf.as_entire_binding(),
                },
            ],
        });

        let wg_x = (width as u32 + 15) / 16;
        let wg_y = (height as u32 + 15) / 16;

        // Dispatch every depth plane on GPU
        for (pi, plane_hs) in homographies_per_plane.iter().enumerate() {
            let mut p = init_params;
            p.plane_idx = pi as u32;
            self.queue
                .write_buffer(&params_buf, 0, bytemuck::bytes_of(&p));

            let mut hu = PlaneHomographiesUniform::zeroed();
            for (si, hm) in plane_hs.iter().take(4).enumerate() {
                hu.rows[si * 3] = [hm[0][0], hm[0][1], hm[0][2], 0.0];
                hu.rows[si * 3 + 1] = [hm[1][0], hm[1][1], hm[1][2], 0.0];
                hu.rows[si * 3 + 2] = [hm[2][0], hm[2][1], hm[2][2], 0.0];
            }
            self.queue
                .write_buffer(&homos_buf, 0, bytemuck::bytes_of(&hu));

            let mut enc = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("plane_enc"),
                });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("plane_cost"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&p_cost);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(wg_x, wg_y, 1);

                pass.set_pipeline(&p_agg);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(wg_x, wg_y, 1);
            }
            self.queue.submit(Some(enc.finish()));
        }

        // Final WTA + parabolic sub-plane refinement + readback
        let depth_stage = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("depth_stage"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let conf_stage = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("conf_stage"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("wta_enc"),
            });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("wta_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&p_wta);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        enc.copy_buffer_to_buffer(&out_depth_buf, 0, &depth_stage, 0, (npix * 4) as u64);
        enc.copy_buffer_to_buffer(&out_conf_buf, 0, &conf_stage, 0, (npix * 4) as u64);
        self.queue.submit(Some(enc.finish()));

        let depth = readback_f32(&self.device, &depth_stage, npix)?;
        let conf = readback_f32(&self.device, &conf_stage, npix)?;
        Ok((depth, conf))
    }
}

/// Persistent Vulkan GPU frame warper (zero per-frame allocations!) for 4K offline & live gyro stab.
pub struct GpuFrameWarper {
    ctx: Arc<WgpuContext>,
    width: usize,
    height: usize,
    pipeline: wgpu::ComputePipeline,
    bind_group: wgpu::BindGroup,
    params_buf: wgpu::Buffer,
    src_buf: wgpu::Buffer,
    dst_buf: wgpu::Buffer,
    stage_buf: wgpu::Buffer,
    packed_in: Vec<u32>,
}

impl GpuFrameWarper {
    pub fn new(ctx: Arc<WgpuContext>, width: usize, height: usize) -> Self {
        let npix = width * height;
        let shader = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("homography_warp_shader"),
                source: wgpu::ShaderSource::Wgsl(HOMOGRAPHY_WARP_WGSL.into()),
            });
        let bgl = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("warp_bgl"),
                entries: &[bgl_uniform(0), bgl_storage(1, true), bgl_storage(2, false)],
            });
        let pl = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("warp_pl"),
                bind_group_layouts: &[&bgl],
                push_constant_ranges: &[],
            });
        let pipeline = ctx
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("warp_frame"),
                layout: Some(&pl),
                module: &shader,
                entry_point: Some("warp_frame"),
                compilation_options: Default::default(),
                cache: None,
            });

        let params_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("warp_params"),
            size: std::mem::size_of::<WarpParamsUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let src_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("warp_src"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dst_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("warp_dst"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let stage_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("warp_stage"),
            size: (npix * 4) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("warp_bg"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: src_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: dst_buf.as_entire_binding(),
                },
            ],
        });

        Self {
            ctx,
            width,
            height,
            pipeline,
            bind_group,
            params_buf,
            src_buf,
            dst_buf,
            stage_buf,
            packed_in: vec![0u32; npix],
        }
    }

    pub fn warp_rgb24(&mut self, rgb24: &[u8], h_mat: [[f64; 3]; 3], out_rgb24: &mut [u8]) -> Result<()> {
        let npix = self.width * self.height;
        assert_eq!(rgb24.len(), npix * 3);
        assert_eq!(out_rgb24.len(), npix * 3);

        for i in 0..npix {
            let b = i * 3;
            self.packed_in[i] = (rgb24[b] as u32)
                | ((rgb24[b + 1] as u32) << 8)
                | ((rgb24[b + 2] as u32) << 16)
                | (255u32 << 24);
        }

        let u = WarpParamsUniform {
            width: self.width as u32,
            height: self.height as u32,
            _pad0: 0,
            _pad1: 0,
            h_row0: [h_mat[0][0] as f32, h_mat[0][1] as f32, h_mat[0][2] as f32, 0.0],
            h_row1: [h_mat[1][0] as f32, h_mat[1][1] as f32, h_mat[1][2] as f32, 0.0],
            h_row2: [h_mat[2][0] as f32, h_mat[2][1] as f32, h_mat[2][2] as f32, 0.0],
        };

        self.ctx
            .queue
            .write_buffer(&self.params_buf, 0, bytemuck::bytes_of(&u));
        self.ctx
            .queue
            .write_buffer(&self.src_buf, 0, bytemuck::cast_slice(&self.packed_in));

        let mut enc = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("warp_enc"),
            });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("warp_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.dispatch_workgroups((self.width as u32 + 15) / 16, (self.height as u32 + 15) / 16, 1);
        }
        enc.copy_buffer_to_buffer(&self.dst_buf, 0, &self.stage_buf, 0, (npix * 4) as u64);
        self.ctx.queue.submit(Some(enc.finish()));

        let slice = self.stage_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.ctx.device.poll(wgpu::Maintain::Wait);
        rx.recv()??;
        {
            let view = slice.get_mapped_range();
            let packed_out: &[u32] = bytemuck::cast_slice(&view);
            for i in 0..npix {
                let p = packed_out[i];
                let b = i * 3;
                out_rgb24[b] = (p & 0xFF) as u8;
                out_rgb24[b + 1] = ((p >> 8) & 0xFF) as u8;
                out_rgb24[b + 2] = ((p >> 16) & 0xFF) as u8;
            }
        }
        self.stage_buf.unmap();
        Ok(())
    }
}

fn bgl_uniform(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn bgl_storage(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn readback_f32(device: &wgpu::Device, buf: &wgpu::Buffer, count: usize) -> Result<Vec<f32>> {
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv()??;
    let out = {
        let view = slice.get_mapped_range();
        let data: &[f32] = bytemuck::cast_slice(&view);
        data[..count].to_vec()
    };
    buf.unmap();
    Ok(out)
}
