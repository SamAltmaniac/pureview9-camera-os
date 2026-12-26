// PureView 9 Real-Time & Offline Gyro Video Homography Warper — WGSL Vulkan Compute Shader
// Warps packed RGBA8/RGBX8 video frames via 3x3 inverse-mapping homography H_out_to_in.

struct WarpParams {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    h_row0: vec4<f32>,
    h_row1: vec4<f32>,
    h_row2: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: WarpParams;
@group(0) @binding(1) var<storage, read> src_pixels: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst_pixels: array<u32>;

fn clamp_i32(v: i32, lo: i32, hi: i32) -> i32 {
    return max(lo, min(v, hi));
}

fn unpack_rgb(packed: u32) -> vec3<f32> {
    return vec3<f32>(
        f32(packed & 255u),
        f32((packed >> 8u) & 255u),
        f32((packed >> 16u) & 255u),
    );
}

fn pack_rgb(c: vec3<f32>) -> u32 {
    let r = u32(clamp(round(c.x), 0.0, 255.0));
    let g = u32(clamp(round(c.y), 0.0, 255.0));
    let b = u32(clamp(round(c.z), 0.0, 255.0));
    return r | (g << 8u) | (b << 16u) | (255u << 24u);
}

@compute @workgroup_size(16, 16, 1)
fn warp_frame(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.width || gid.y >= params.height) {
        return;
    }

    let x = f32(gid.x);
    let y = f32(gid.y);
    let w_coord = max(params.h_row2.x * x + params.h_row2.y * y + params.h_row2.z, 1e-6);
    let u = (params.h_row0.x * x + params.h_row0.y * y + params.h_row0.z) / w_coord;
    let v = (params.h_row1.x * x + params.h_row1.y * y + params.h_row1.z) / w_coord;

    let w_i = i32(params.width);
    let h_i = i32(params.height);
    let u0 = clamp_i32(i32(floor(u)), 0, w_i - 1);
    let v0 = clamp_i32(i32(floor(v)), 0, h_i - 1);
    let u1 = clamp_i32(u0 + 1, 0, w_i - 1);
    let v1 = clamp_i32(v0 + 1, 0, h_i - 1);

    let du = clamp(u - f32(u0), 0.0, 1.0);
    let dv = clamp(v - f32(v0), 0.0, 1.0);

    let p00 = unpack_rgb(src_pixels[u32(v0) * params.width + u32(u0)]);
    let p01 = unpack_rgb(src_pixels[u32(v0) * params.width + u32(u1)]);
    let p10 = unpack_rgb(src_pixels[u32(v1) * params.width + u32(u0)]);
    let p11 = unpack_rgb(src_pixels[u32(v1) * params.width + u32(u1)]);

    let top = mix(p00, p01, du);
    let bot = mix(p10, p11, du);
    let out_rgb = mix(top, bot, dv);

    dst_pixels[gid.y * params.width + gid.x] = pack_rgb(out_rgb);
}
