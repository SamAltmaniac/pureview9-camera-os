// PureView 9 5-Camera Plane-Sweep Multi-View Stereo — WGSL Vulkan Compute Shaders
// Runs natively on NVIDIA RTX 2000 Ada (and any Vulkan 1.2+ GPU) via wgpu.

struct StereoParams {
    width: u32,
    height: u32,
    radius: u32,
    n_src: u32,
    n_planes: u32,
    plane_idx: u32,
    k_keep: u32,
    _pad0: u32,
    inv_depth_max: f32, // 1.0 / min_depth_mm
    inv_depth_min: f32, // 1.0 / max_depth_mm
    _pad1: f32,
    _pad2: f32,
}

// 4 source homographies (3x3 stored as 3 vec4<f32> rows each -> 12 vec4s)
struct PlaneHomographies {
    // h[src_idx * 3 + row] = vec4(h_r0, h_r1, h_r2, 0.0)
    rows: array<vec4<f32>, 12>,
}

@group(0) @binding(0) var<uniform> params: StereoParams;
@group(0) @binding(1) var<uniform> homos: PlaneHomographies;
@group(0) @binding(2) var<storage, read> ref_norm: array<f32>;
@group(0) @binding(3) var<storage, read> ref_std: array<f32>;
@group(0) @binding(4) var<storage, read> src_norms: array<f32>; // n_src * width * height
@group(0) @binding(5) var<storage, read_write> scratch_agg: array<f32>; // width * height
@group(0) @binding(6) var<storage, read_write> cost_vol: array<f32>; // n_planes * width * height
@group(0) @binding(7) var<storage, read_write> out_depth: array<f32>; // width * height
@group(0) @binding(8) var<storage, read_write> out_conf: array<f32>; // width * height

fn clamp_i32(v: i32, lo: i32, hi: i32) -> i32 {
    return max(lo, min(v, hi));
}

fn sample_src_bilinear(src_idx: u32, u: f32, v: f32) -> f32 {
    let w = i32(params.width);
    let h = i32(params.height);
    let base = src_idx * params.width * params.height;

    let uf = floor(u);
    let vf = floor(v);
    let u0 = clamp_i32(i32(uf), 0, w - 1);
    let v0 = clamp_i32(i32(vf), 0, h - 1);
    let u1 = clamp_i32(u0 + 1, 0, w - 1);
    let v1 = clamp_i32(v0 + 1, 0, h - 1);

    let du = clamp(u - f32(u0), 0.0, 1.0);
    let dv = clamp(v - f32(v0), 0.0, 1.0);

    let p00 = src_norms[base + u32(v0) * params.width + u32(u0)];
    let p01 = src_norms[base + u32(v0) * params.width + u32(u1)];
    let p10 = src_norms[base + u32(v1) * params.width + u32(u0)];
    let p11 = src_norms[base + u32(v1) * params.width + u32(u1)];

    let top = mix(p00, p01, du);
    let bot = mix(p10, p11, du);
    return mix(top, bot, dv);
}

// Pass 1: For the active depth plane `params.plane_idx`, compute local ZNCC patch cost
// across all 4 source views and select the best-(N-1)-of-N views (occlusion rejection).
@compute @workgroup_size(16, 16, 1)
fn plane_cost_pass(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.width || gid.y >= params.height) {
        return;
    }

    let x = i32(gid.x);
    let y = i32(gid.y);
    let w = i32(params.width);
    let h = i32(params.height);
    let rad = i32(params.radius);
    let area = f32((2 * rad + 1) * (2 * rad + 1));

    var costs = array<f32, 4>(1.5, 1.5, 1.5, 1.5);
    let n_src = min(params.n_src, 4u);

    for (var si: u32 = 0u; si < n_src; si = si + 1u) {
        let r0 = homos.rows[si * 3u + 0u];
        let r1 = homos.rows[si * 3u + 1u];
        let r2 = homos.rows[si * 3u + 2u];

        // Check center projection bounds first
        let cx_f = f32(x);
        let cy_f = f32(y);
        let cw = max(r2.x * cx_f + r2.y * cy_f + r2.z, 1e-6);
        let cu = (r0.x * cx_f + r0.y * cy_f + r0.z) / cw;
        let cv = (r1.x * cx_f + r1.y * cy_f + r1.z) / cw;

        if (cu < 1.0 || cu > f32(w - 2) || cv < 1.0 || cv > f32(h - 2)) {
            costs[si] = 1.5;
            continue;
        }

        // Compute local ZNCC correlation over (2*rad+1)x(2*rad+1) window
        var acc: f32 = 0.0;
        for (var dy: i32 = -rad; dy <= rad; dy = dy + 1) {
            let py = clamp_i32(y + dy, 0, h - 1);
            let py_f = f32(py);
            let row_off = u32(py) * params.width;
            for (var dx: i32 = -rad; dx <= rad; dx = dx + 1) {
                let px = clamp_i32(x + dx, 0, w - 1);
                let px_f = f32(px);
                let rn = ref_norm[row_off + u32(px)];

                let pw = max(r2.x * px_f + r2.y * py_f + r2.z, 1e-6);
                let pu = (r0.x * px_f + r0.y * py_f + r0.z) / pw;
                let pv = (r1.x * px_f + r1.y * py_f + r1.z) / pw;
                let sn = sample_src_bilinear(si, pu, pv);
                acc = acc + rn * sn;
            }
        }
        let zncc = clamp(acc / area, -1.0, 1.0);
        costs[si] = 1.0 - zncc;
    }

    // Sort up to 4 view costs ascending using a minimal sorting network
    if (n_src > 2u) {
        for (var i: u32 = 0u; i < n_src; i = i + 1u) {
            for (var j: u32 = i + 1u; j < n_src; j = j + 1u) {
                if (costs[j] < costs[i]) {
                    let tmp = costs[i];
                    costs[i] = costs[j];
                    costs[j] = tmp;
                }
            }
        }
        var sum_c: f32 = 0.0;
        let k = min(params.k_keep, n_src);
        for (var i: u32 = 0u; i < k; i = i + 1u) {
            sum_c = sum_c + costs[i];
        }
        scratch_agg[gid.y * params.width + gid.x] = sum_c / f32(max(k, 1u));
    } else {
        var sum_c: f32 = 0.0;
        for (var i: u32 = 0u; i < n_src; i = i + 1u) {
            sum_c = sum_c + costs[i];
        }
        scratch_agg[gid.y * params.width + gid.x] = sum_c / f32(max(n_src, 1u));
    }
}

// Pass 2: Spatial box aggregation of `scratch_agg` into `cost_vol[plane_idx]`
@compute @workgroup_size(16, 16, 1)
fn spatial_agg_pass(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.width || gid.y >= params.height) {
        return;
    }

    let x = i32(gid.x);
    let y = i32(gid.y);
    let w = i32(params.width);
    let h = i32(params.height);
    let rad = i32(params.radius);
    let area = f32((2 * rad + 1) * (2 * rad + 1));

    var sum_v: f32 = 0.0;
    for (var dy: i32 = -rad; dy <= rad; dy = dy + 1) {
        let py = clamp_i32(y + dy, 0, h - 1);
        let row_off = u32(py) * params.width;
        for (var dx: i32 = -rad; dx <= rad; dx = dx + 1) {
            let px = clamp_i32(x + dx, 0, w - 1);
            sum_v = sum_v + scratch_agg[row_off + u32(px)];
        }
    }

    let plane_stride = params.width * params.height;
    let out_idx = params.plane_idx * plane_stride + gid.y * params.width + gid.x;
    cost_vol[out_idx] = sum_v / area;
}

// Pass 3: Winner-take-all + parabolic sub-plane refinement in inverse-depth space + confidence
@compute @workgroup_size(16, 16, 1)
fn wta_refine_pass(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.width || gid.y >= params.height) {
        return;
    }

    let pix_idx = gid.y * params.width + gid.x;
    let plane_stride = params.width * params.height;
    let n_planes = params.n_planes;

    var best_idx: u32 = 0u;
    var min_cost: f32 = 1e9;
    var sum_cost: f32 = 0.0;

    for (var pi: u32 = 0u; pi < n_planes; pi = pi + 1u) {
        let c = cost_vol[pi * plane_stride + pix_idx];
        sum_cost = sum_cost + c;
        if (c < min_cost) {
            min_cost = c;
            best_idx = pi;
        }
    }

    var sub_idx = f32(best_idx);
    if (best_idx > 0u && best_idx + 1u < n_planes) {
        let c0 = cost_vol[(best_idx - 1u) * plane_stride + pix_idx];
        let c1 = min_cost;
        let c2 = cost_vol[(best_idx + 1u) * plane_stride + pix_idx];
        let denom = max(c0 - 2.0 * c1 + c2, 1e-5);
        let delta = clamp(0.5 * (c0 - c2) / denom, -0.5, 0.5);
        sub_idx = sub_idx + delta;
    }

    let frac = sub_idx / f32(max(n_planes - 1u, 1u));
    let inv_d = params.inv_depth_max + frac * (params.inv_depth_min - params.inv_depth_max);
    out_depth[pix_idx] = 1.0 / max(inv_d, 1e-6);

    let mean_cost = sum_cost / f32(max(n_planes, 1u));
    let uniqueness = clamp((mean_cost - min_cost) / (mean_cost + 1e-4), 0.0, 1.0);
    let texture = clamp(ref_std[pix_idx] / 0.025, 0.0, 1.0);
    let match_q = clamp(1.0 - min_cost, 0.0, 1.0);
    out_conf[pix_idx] = clamp(match_q * uniqueness * texture, 0.0, 1.0);
}
