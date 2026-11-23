// gpu_rld.wgsl —— RLD 锐化的 GPU 移植（对照 third_party/libraw_bridge/sharpen.cpp 逐位对齐）。
// 纪律：DX12-first + FXC（调用方负责）；结果超 oracle 容差即回退 CPU。
// 高斯两档：σ<0.6 用 3×3 直接卷积（RL 主循环实际走的档，radius 由自动反卷积半径给出）；
// σ=2.0（blend mask / impulse 的模糊）用 Young–van Vliet 三阶 IIR —— 递归逐行串行，GPU 上做
// 「分块三遍扫描」：F（块内零态扫描）→ C（按行串行链接仿射初态）→ O（零态 + g_i·初态修正）。
// Triggs–Sdika 端点修正：逆向扫描覆盖位置 p=1..N-1（初态 (v1,v2,v3)），v1 由 C 直接写 scan_dst 端点。
// 绑定分三套 layout：
//   LA: uni + rgb,y,orig,blend,impulse,tmpI,tmp,outp（主平面 8 storage，恰好在默认 8 限内）
//   LC: uni + coefs + scan_src,scan_fwd,scan_dst,tmp,states,inits（IIR 扫描）
//   LD: blend,y,outp,scan_src（三个专用拷贝）

struct Uni {
    w: u32,
    h: u32,
    dim_x: u32, // 一维核的 workgroup X 维数（2D 展平用）
    dir: u32,          // IIR: 0=水平 1=垂直
    scan_pass: u32,    // IIR: 0=顺向(读 scan_src→scan_fwd) 1=逆向(读 scan_fwd→scan_dst)
    line_count: u32,   // 行数：H 扫描=h，V 扫描=w
    len: u32,          // 本方向扫描长度：顺向=N，逆向=N-1
    nchunks: u32,      // 分块数 = ceil(len / k)
    k: u32,
    stride: u32,       // 元素步长：H 扫描=1，V 扫描=W
    line_pitch: u32,   // 行/列基址步：H=W，V=1
    full_len: u32,     // 完整线长 N（逆向元素映射 j=N-1-p 用）
    pos0: u32,         // 扫描起点（顺向 0，逆向 1）
    thr: f32,          // blend 阈值 contrast_thr
    amount: f32,
    c0: f32, c1: f32, c2: f32, b0: f32, b1: f32,
    yvv_b1: f32, yvv_b2: f32, yvv_b3: f32, yvv_B: f32, e0: f32, e1: f32, e2: f32,
    m00: f32, m01: f32, m02: f32,
    m10: f32, m11: f32, m12: f32,
    m20: f32, m21: f32, m22: f32,
}

// ================= layout LA =================
@group(0) @binding(0) var<uniform> uni: Uni;
@group(0) @binding(1) var<storage, read_write> rgb: array<f32>;     // w*h*3 交错
@group(0) @binding(2) var<storage, read_write> y: array<f32>;       // 亮度（终值=去卷积结果）
@group(0) @binding(3) var<storage, read_write> orig: array<f32>;
@group(0) @binding(4) var<storage, read_write> blend: array<f32>;
@group(0) @binding(5) var<storage, read_write> impulse: array<f32>; // 0/1
@group(0) @binding(6) var<storage, read_write> tmpI: array<f32>;    // RL 估计
@group(0) @binding(7) var<storage, read_write> tmp: array<f32>;     // 3×3 中转
@group(0) @binding(8) var<storage, read_write> outp: array<f32>;    // RL 收敛记录（NaN 哨兵）

const LUM = vec3<f32>(0.636958, 0.144617, 0.168881);
const OFFSET: f32 = 1000.0;
const DELTA_FACTOR: f32 = 0.2;

fn idx(x: u32, yyy: u32) -> u32 { return yyy * uni.w + x; }
fn clampi(v: i32, lo: i32, hi: i32) -> i32 { return clamp(v, lo, hi); }

fn calc_blend_factor(val: f32, threshold: f32) -> f32 {
    return 1.0 / (1.0 + exp(16.0 - 16.0 * val / threshold));
}

fn get_output(t: u32, b: f32) -> f32 {
    // sharpen.cpp get_output：isnan(tmpI)→luminance；intp(b, max(tmpI,0), lum)
    if (tmpI[t] != tmpI[t]) { return y[t]; }
    let v = max(tmpI[t], 0.0);
    return b * v + (1.0 - b) * y[t];
}

// ---- 1. 亮度初始化 ----
@compute @workgroup_size(16, 16)
fn init_y(@builtin(global_invocation_id) g: vec3<u32>) {
    if (g.x >= uni.w || g.y >= uni.h) { return; }
    let t = idx(g.x, g.y);
    let yy = rgb[t * 3u] * LUM.x + rgb[t * 3u + 1u] * LUM.y + rgb[t * 3u + 2u] * LUM.z;
    y[t] = yy;
    orig[t] = yy;
}

// ---- 2. blend mask 内部区（±1/±2 梯度 + sigmoid）----
@compute @workgroup_size(16, 16)
fn blend_calc(@builtin(global_invocation_id) g: vec3<u32>) {
    let x = g.x; let yy = g.y;
    if (x < 2u || yy < 2u || x >= uni.w - 2u || yy >= uni.h - 2u) { return; }
    let t = idx(x, yy);
    let scale = 0.0625 / 327.68;
    let dx1 = y[t + 1u] - y[t - 1u];
    let dy1 = y[t + uni.w] - y[t - uni.w];
    let dx2 = y[t + 2u] - y[t - 2u];
    let dy2 = y[t + 2u * uni.w] - y[t - 2u * uni.w];
    let contrast = sqrt(dx1 * dx1 + dy1 * dy1 + dx2 * dx2 + dy2 * dy2) * scale;
    blend[t] = calc_blend_factor(contrast, uni.thr);
}

// ---- 3. blend 边界 = 内部区钳制采样（buildBlendMask 边框复制顺序的等价式）----
@compute @workgroup_size(16, 16)
fn blend_border(@builtin(global_invocation_id) g: vec3<u32>) {
    if (g.x >= uni.w || g.y >= uni.h) { return; }
    let sx = clampi(i32(g.x), 2, i32(uni.w) - 3);
    let sy = clampi(i32(g.y), 2, i32(uni.h) - 3);
    blend[idx(g.x, g.y)] = blend[idx(u32(sx), u32(sy))];
}

// ---- 8. impulse 标记（5×5 钳位块平均，模糊结果在 outp）----
@compute @workgroup_size(16, 16)
fn impulse_mark(@builtin(global_invocation_id) g: vec3<u32>) {
    let x = g.x; let yy = g.y;
    if (x >= uni.w || yy >= uni.h) { return; }
    let t = idx(x, yy);
    let impthr_div24 = 3.5 / 24.0;   // thresh=2: max(1, 5.5-2)=3.5
    let hpfabs = abs(y[t] - outp[t]);
    var hfnbrave = 0.0;
    for (var di = -2i; di <= 2i; di = di + 1i) {
        let iy = clampi(i32(yy) + di, 0, i32(uni.h) - 1);
        for (var dj = -2i; dj <= 2i; dj = dj + 1i) {
            let jx = clampi(i32(x) + dj, 0, i32(uni.w) - 1);
            let b = idx(u32(jx), u32(iy));
            hfnbrave = hfnbrave + abs(y[b] - outp[b]);
        }
    }
    impulse[t] = select(0.0, 1.0, hpfabs > (hfnbrave - hpfabs) * impthr_div24);
}

// ---- 9. RL 初始化（+1000 偏置、估计、NaN 哨兵）----
@compute @workgroup_size(64)
fn rl_init(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let n = uni.w * uni.h;
    if ((wg.y * uni.dim_x + wg.x) * 64u + lid.x >= n) { return; }
    let t = (wg.y * uni.dim_x + wg.x) * 64u + lid.x;
    y[t] = y[t] + OFFSET;
    tmpI[t] = max(y[t], 0.0);
    outp[t] = bitcast<f32>(0x7fc00000u);
}

// ---- 10. RL 每轮：3×3 卷积 DIV（tmp = max(lum / guard(conv3(tmpI)), 0)，边界照抄 sharpen.cpp）----
@compute @workgroup_size(16, 16)
fn conv3x3_div(@builtin(global_invocation_id) g: vec3<u32>) {
    let x = g.x; let yy = g.y;
    if (x >= uni.w || yy >= uni.h) { return; }
    let t = idx(x, yy);
    var val: f32;
    let interior = (x >= 1u && x < uni.w - 1u && yy >= 1u && yy < uni.h - 1u);
    if (interior) {
        val = uni.c2 * (tmpI[t - uni.w - 1u] + tmpI[t - uni.w + 1u] + tmpI[t + uni.w - 1u] + tmpI[t + uni.w + 1u])
            + uni.c1 * (tmpI[t - uni.w] + tmpI[t - 1u] + tmpI[t + 1u] + tmpI[t + uni.w])
            + uni.c0 * tmpI[t];
    } else if (yy == 0u || yy == uni.h - 1u) {
        // 边行：同行水平 3 点；四角 = 原值守卫
        if (x == 0u || x == uni.w - 1u) {
            val = tmpI[t];
        } else {
            val = uni.b1 * (tmpI[t - 1u] + tmpI[t + 1u]) + uni.b0 * tmpI[t];
        }
    } else {
        // 边列：竖直 3 点
        val = uni.b1 * (tmpI[t - uni.w] + tmpI[t + uni.w]) + uni.b0 * tmpI[t];
    }
    let denom = select(1.0, val, val > 0.0);
    tmp[t] = max(y[t] / denom, 0.0);
}

// ---- 11. RL 每轮：3×3 卷积 MULT（tmpI = tmpI * conv3(tmp)，边界同 sharpen.cpp）----
@compute @workgroup_size(16, 16)
fn conv3x3_mult(@builtin(global_invocation_id) g: vec3<u32>) {
    let x = g.x; let yy = g.y;
    if (x >= uni.w || yy >= uni.h) { return; }
    let t = idx(x, yy);
    var val: f32;
    let interior = (x >= 1u && x < uni.w - 1u && yy >= 1u && yy < uni.h - 1u);
    if (interior) {
        val = uni.c2 * (tmp[t - uni.w - 1u] + tmp[t - uni.w + 1u] + tmp[t + uni.w - 1u] + tmp[t + uni.w + 1u])
            + uni.c1 * (tmp[t - uni.w] + tmp[t - 1u] + tmp[t + 1u] + tmp[t + uni.w])
            + uni.c0 * tmp[t];
    } else if (yy == 0u || yy == uni.h - 1u) {
        if (x == 0u || x == uni.w - 1u) {
            val = tmp[t];
        } else {
            val = uni.b1 * (tmp[t - 1u] + tmp[t + 1u]) + uni.b0 * tmp[t];
        }
    } else {
        val = uni.b1 * (tmp[t - uni.w] + tmp[t + uni.w]) + uni.b0 * tmp[t];
    }
    tmpI[t] = tmpI[t] * val;
}

// ---- 12. RL 每轮：提前收敛判定 ----
@compute @workgroup_size(64)
fn check_stop(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let n = uni.w * uni.h;
    if ((wg.y * uni.dim_x + wg.x) * 64u + lid.x >= n) { return; }
    let t = (wg.y * uni.dim_x + wg.x) * 64u + lid.x;
    if (outp[t] == outp[t]) { return; }   // 已有值
    let l = y[t];
    let delta = l * DELTA_FACTOR;
    if (abs(tmpI[t] - l) > delta) {
        let b = select(blend[t] * uni.amount, 0.0, impulse[t] > 0.0);
        outp[t] = get_output(t, b);
    }
}

// ---- 13. RL 收尾：NaN→get_output，去偏置钳 0 ----
@compute @workgroup_size(64)
fn rl_finish(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let n = uni.w * uni.h;
    if ((wg.y * uni.dim_x + wg.x) * 64u + lid.x >= n) { return; }
    let t = (wg.y * uni.dim_x + wg.x) * 64u + lid.x;
    var l = outp[t];
    if (l != l) {
        let b = select(blend[t] * uni.amount, 0.0, impulse[t] > 0.0);
        l = get_output(t, b);
    }
    y[t] = max(l - OFFSET, 0.0);
}

// ---- 14. RGB 乘比因子 ----
@compute @workgroup_size(64)
fn final_rgb(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let n = uni.w * uni.h;
    if ((wg.y * uni.dim_x + wg.x) * 64u + lid.x >= n) { return; }
    let t = (wg.y * uni.dim_x + wg.x) * 64u + lid.x;
    let denom = select(1.0, orig[t], orig[t] > 0.0);
    let factor = y[t] / denom;
    rgb[t * 3u] = rgb[t * 3u] * factor;
    rgb[t * 3u + 1u] = rgb[t * 3u + 1u] * factor;
    rgb[t * 3u + 2u] = rgb[t * 3u + 2u] * factor;
}

// ================= 拷贝用绑定（并入 LA 组，binding 9-11）=================
@group(0) @binding(9) var<storage, read_write> c_blend: array<f32>;
@group(0) @binding(10) var<storage, read_write> c_y: array<f32>;
@group(0) @binding(11) var<storage, read_write> c_src: array<f32>;

@compute @workgroup_size(64)
fn copy_blend2src(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let n = uni.w * uni.h;
    if ((wg.y * uni.dim_x + wg.x) * 64u + lid.x >= n) { return; }
    c_src[(wg.y * uni.dim_x + wg.x) * 64u + lid.x] = c_blend[(wg.y * uni.dim_x + wg.x) * 64u + lid.x];
}

@compute @workgroup_size(64)
fn copy_y2src(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let n = uni.w * uni.h;
    if ((wg.y * uni.dim_x + wg.x) * 64u + lid.x >= n) { return; }
    c_src[(wg.y * uni.dim_x + wg.x) * 64u + lid.x] = c_y[(wg.y * uni.dim_x + wg.x) * 64u + lid.x];
}

// ================= layout LC（IIR 分块扫描）=================
@group(0) @binding(1) var<storage, read> coefs: array<f32>;        // K*3 个 g 行分量 + G 9 个（行主序）
@group(0) @binding(2) var<storage, read_write> scan_src: array<f32>;  // 模糊源（整线长 N 布局）
@group(0) @binding(3) var<storage, read_write> scan_fwd: array<f32>;  // 顺向扫描结果（整线长 N 布局）
@group(0) @binding(4) var<storage, read_write> scan_dst: array<f32>;  // 最终输出
@group(0) @binding(5) var<storage, read_write> f0: array<f32>;        // 零态输出（按扫描序 p 布局）
@group(0) @binding(6) var<storage, read_write> inits: array<f32>;     // (line*nchunks+c)*3

fn scan_pos_to_line_pos(p: u32) -> u32 {
    if (uni.scan_pass == 0u) { return p; }
    return uni.full_len - 1u - p;
}

fn line_buf(line: u32, line_pos: u32) -> u32 {
    return line * uni.line_pitch + line_pos * uni.stride;
}

// ---- IIR scan_copy：方向间桥接（H 结果 → V 输入）----
@compute @workgroup_size(64)
fn scan_copy(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let id = (wg.y * uni.dim_x + wg.x) * 64u + lid.x;
    if (id >= uni.w * uni.h) { return; }
    scan_src[id] = scan_dst[id];
}

// ---- IIR F：块内零态扫描（扫描序 p = pos0..pos0+len-1）----
@compute @workgroup_size(64)
fn iir_f(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let id = (wg.y * uni.dim_x + wg.x) * 64u + lid.x;
    let line = id / uni.nchunks;
    let c = id % uni.nchunks;
    if (line >= uni.line_count) { return; }
    let k = uni.k;
    let base = uni.pos0 + c * k;
    let remain = uni.pos0 + uni.len - base;
    let cnt = min(k, remain);
    let b1c = uni.yvv_b1; let b2c = uni.yvv_b2; let b3c = uni.yvv_b3; let Bc = uni.yvv_B;
    var p1 = 0.0; var p2 = 0.0; var p3 = 0.0;
    for (var t: u32 = 0u; t < cnt; t = t + 1u) {
        let p = base + t;
        let lp = scan_pos_to_line_pos(p);
        let bi = line_buf(line, lp);
        var xv: f32;
        if (uni.scan_pass == 0u) {
            xv = scan_src[bi];
            // 钳边初始化折进输入：C++ 头三项 = B·x + e_i·x0
            // e=(Σ/B, (b2+b3)/B, b3/B)，B=1-Σ —— 必须除以 B，否则 B(1+Σ)≠1
            if (p < 3u) {
                let x0 = scan_src[line_buf(line, 0u)];
                xv = xv + select(select(uni.e2, uni.e1, p == 1u), uni.e0, p == 0u) * x0;
            }
        } else {
            xv = scan_fwd[bi];   // 逆向输入即顺向结果，不能再乘 B
        }
        let v = Bc * xv + b1c * p1 + b2c * p2 + b3c * p3;
        p3 = p2; p2 = p1; p1 = v;
        f0[line * uni.line_pitch + p * uni.stride] = v;
    }
}

// ---- IIR C：按行串行链接仿射初态 ----
// 修正场 d[q] = row0(A^{q+1})·s_init（A = 伴随矩阵，s_init = 扫描起点前的真历史）。
// O 用 g_t = row0(A^{t+1})·inits[c] 重构，故 inits[c] = A^{cK}·s_init —— 纯链式传播，
// 每块 K 步迭代（免矩阵幂，块边界按扫描序对齐，与块内实际长度无关）。
//   顺向：s_init = (0,0,0)（钳边项已折进输入）
//   逆向：s_init = (v1,v2,v3)（Triggs–Sdika 端点修正），v1 由 C 直写 scan_dst 端点
@compute @workgroup_size(64)
fn iir_c(@builtin(global_invocation_id) g: vec3<u32>) {
    let line = g.x;
    if (line >= uni.line_count) { return; }
    var d: vec3<f32>;
    if (uni.scan_pass == 0u) {
        d = vec3<f32>(0.0, 0.0, 0.0);
    } else {
        let n = uni.full_len;
        let b_last = line_buf(line, n - 1u);
        let b_2 = line_buf(line, n - 2u);
        let b_3 = line_buf(line, n - 3u);
        let xs = scan_src[b_last];                 // 本方向的原始输入（H 逆时是 src，V 逆时是 H 结果）
        let dv = vec3<f32>(scan_fwd[b_last] - xs, scan_fwd[b_2] - xs, scan_fwd[b_3] - xs);
        let v1 = xs + dot(vec3<f32>(uni.m00, uni.m01, uni.m02), dv);
        let v2 = xs + dot(vec3<f32>(uni.m10, uni.m11, uni.m12), dv);
        let v3 = xs + dot(vec3<f32>(uni.m20, uni.m21, uni.m22), dv);
        d = vec3<f32>(v1, v2, v3);
        scan_dst[b_last] = v1;   // 逆扫描覆盖 p=1..N-1，端点 p=0 这里直写
    }
    for (var c: u32 = 0u; c < uni.nchunks; c = c + 1u) {
        let st = (line * uni.nchunks + c) * 3u;
        inits[st] = d.x;
        inits[st + 1u] = d.y;
        inits[st + 2u] = d.z;
        if (c + 1u == uni.nchunks) { break; }   // 末块后不需再传播
        // 块尾真状态 = 零态块尾三项 + A^K·s_c（纯齐次传播只算后一半，会把前一块的输入贡献丢掉）
        let b = uni.pos0 + c * uni.k;
        let e3 = b + uni.k - 1u;
        let z = vec3<f32>(
            f0[line * uni.line_pitch + e3 * uni.stride],
            f0[line * uni.line_pitch + (e3 - 1u) * uni.stride],
            f0[line * uni.line_pitch + (e3 - 2u) * uni.stride],
        );
        for (var t: u32 = 0u; t < uni.k; t = t + 1u) {
            let nx = uni.yvv_b1 * d.x + uni.yvv_b2 * d.y + uni.yvv_b3 * d.z;
            d = vec3<f32>(nx, d.x, d.y);
        }
        d = d + z;
    }
}

// ---- IIR O：输出 = f0 + g_{q%K}·初态（q = p - pos0）----
@compute @workgroup_size(64)
fn iir_o(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let id = (wg.y * uni.dim_x + wg.x) * 64u + lid.x;
    let line = id / uni.len;
    let p = uni.pos0 + (id % uni.len);
    if (line >= uni.line_count) { return; }
    let q = p - uni.pos0;
    let c = q / uni.k;
    let t = q % uni.k;
    let val = f0[line * uni.line_pitch + p * uni.stride]
        + coefs[t * 3u] * inits[(line * uni.nchunks + c) * 3u]
        + coefs[t * 3u + 1u] * inits[(line * uni.nchunks + c) * 3u + 1u]
        + coefs[t * 3u + 2u] * inits[(line * uni.nchunks + c) * 3u + 2u];
    let bi = line_buf(line, scan_pos_to_line_pos(p));
    if (uni.scan_pass == 0u) { scan_fwd[bi] = val; } else { scan_dst[bi] = val; }
}
