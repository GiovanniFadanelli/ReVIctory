//! Diagnostics (`diag` build): indoor lighting, reflection, rough specular,
//! alpha/glass froxel, and transparent pixel-shader telemetry.
//!
//! Designed for deterministic single-run root-cause analysis of indoor RDNA 4
//! artifacts (icy cyan-white floor reflections, opaque glowing glass props, and
//! single-pixel wall fireflies):
//! - **Zero-stall GPU readback ring** (`64` slots x `1024` bytes in `READBACK`
//!   memory, harvested `>= 350 ms` later with zero GPU/CPU fences or stalls):
//!   - Captures `BEFORE -> AFTER` pixel & depth telemetry around `ambient::after`
//!     (`Resolve`, `Reflect(Opaque/Glass/Water)`, `RayMiss`, `Alpha`, `Secondary`)
//!     at 9 fixed room screen regions (floor center/left/right, glass prop,
//!     pedestal, doorway, window, upper walls), plus 64-thread strided indoor
//!     (`z < 35 m`) energy/corrupt/magenta/firefly statistics and live `ambient`
//!     `stats`/`cells`/`skies` state (`title_light`, `sky_probe`, `room_mean`,
//!     `sky_open`, `local_luma`, `ray_sky_gate`).
//!   - Captures post-dispatch `UAV_WATCH` GPU pixel snapshots of every other
//!     lighting/reflection/caustics/blur/alpha compute shader's 2D/3D float/packed
//!     texture UAVs (`Width >= 64, Height >= 64, Format 42 | 26 | 10`), catching
//!     passes that write second UAVs or run after `ambient`.
//! - **Lock-free / thread-local CPU shader & resource-chain census** across
//!   `VICTORY_THIN` worker threads (flushed every `250 ms`, logged every `1 s`):
//!   - Every lighting/reflection/probe/blur/alpha compute shader's direct and
//!     indirect dispatch counts, `ambient` outcome/skip reasons, and full bound
//!     `(slot, dword)` SRV/UAV descriptor table resources (`Placed(addr)` /
//!     `Res(id)`, dimensions, formats).
//!   - Every 3D blended/transparent/glass/lighting graphics pipeline's draw
//!     count, render target / depth state, and bound pixel-stage texture/cubemap/3D
//!     SRVs so producers and consumers can be matched by exact resource/address.
//! - **Instant bookmark hotkey (`F10`)**: logs `=== INDOOR_DIAG_MARK (F10) ===`
//!   with `elapsed_s` and `frame`, forces an immediate GPU sample burst across
//!   all roles/UAVs, and re-dumps live descriptor table bindings for the current
//!   room. Disable altogether with `VICTORY_INDOOR_DIAG=0`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use victory_shader::{ResourceType, RootType};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Interface, s};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F10};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::ambient::{Role, Views};
use crate::host::{HostList, coarse_ms, host, now_ms};
use crate::pipeline::host::HostPipeline;

const RING: usize = 192;
const UAV_RING_LIMIT: usize = 160;
const SLOT_WORDS: usize = 256;
const SLOT_BYTES: u64 = (RING * SLOT_WORDS * 4) as u64;
const HARVEST_DELAY_MS: u64 = 350;
const STALE_RECLAIM_MS: u64 = 5_000;
const ROLE_SAMPLE_PERIOD_MS: u64 = 500;
const UAV_WATCH_PERIOD_MS: u64 = 1_000;
const LOG_TICK_MS: u64 = 1_000;
const THREAD_FLUSH_MS: u64 = 250;

const PROBE_NAMES_2D: [&str; 9] = [
    "floor_mid(0.50,0.78)",
    "floor_L(0.22,0.80)",
    "glass_pos(0.55,0.60)",
    "pedestal(0.55,0.70)",
    "doorway(0.40,0.48)",
    "window(0.56,0.44)",
    "wall_UL(0.28,0.24)",
    "wall_UR(0.70,0.26)",
    "floor_R(0.78,0.80)",
];

/// Enabled by default in `diagnostics` builds (`VICTORY_INDOOR_DIAG=0` disables).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let enabled = crate::toggled!("VICTORY_INDOOR_DIAG");
        if enabled {
            tracing::info!(
                "INDOOR_DIAG active (periodic 1s GPU+shader telemetry; press F10 indoors for instant INDOOR_DIAG_MARK; VICTORY_INDOOR_DIAG=0 disables)"
            );
        }
        enabled
    })
}

static START_MS: OnceLock<u64> = OnceLock::new();
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
static FORCE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static FORCE_EPOCH: AtomicU64 = AtomicU64::new(1);
static MARK_COUNT: AtomicU64 = AtomicU64::new(0);
static LAST_F10_POLL_MS: AtomicU64 = AtomicU64::new(0);
static F10_WAS_DOWN: AtomicBool = AtomicBool::new(false);
static LAST_TICK_MS: AtomicU64 = AtomicU64::new(0);
static LAST_ROLE_MS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];

/// `0`: free, `u64::MAX`: being recorded, otherwise `armed_ms` (`>= 1`).
static SLOT_STATE: [AtomicU64; RING] = [const { AtomicU64::new(0) }; RING];
static SLOT_META: OnceLock<[Mutex<SlotMeta>; RING]> = OnceLock::new();

#[derive(Clone, Default)]
struct SlotMeta {
    seq: u32,
    frame: u64,
    elapsed_ms: u64,
    role_id: u32,
    paired: bool,
    has_depth: bool,
    has_ambient: bool,
    label: String,
}

fn slot_metas() -> &'static [Mutex<SlotMeta>; RING] {
    SLOT_META.get_or_init(|| std::array::from_fn(|_| Mutex::new(SlotMeta::default())))
}

fn elapsed_ms_at(now: u64) -> u64 {
    let start = *START_MS.get_or_init(|| now);
    now.saturating_sub(start)
}

fn force_active(now: u64) -> bool {
    now < FORCE_UNTIL_MS.load(Ordering::Relaxed)
}

/// Polls `VK_F10` at most every `40 ms` when the game window is focused and the
/// overlay does not capture keyboard input.
fn poll_f10(now: u64) {
    let last = LAST_F10_POLL_MS.load(Ordering::Relaxed);
    if now < last + 40
        || LAST_F10_POLL_MS
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    // SAFETY: plain Win32 key-state query.
    let key = unsafe { GetAsyncKeyState(i32::from(VK_F10)) };
    let down = key < 0;
    let was = F10_WAS_DOWN.swap(down, Ordering::Relaxed);
    if was || !(down || key & 1 != 0) {
        return;
    }
    let mut process = 0;
    // SAFETY: plain Win32 foreground window query.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    if process != std::process::id() || crate::overlay::captured() {
        return;
    }
    let mark = MARK_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    let epoch = FORCE_EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
    FORCE_UNTIL_MS.store(now + 1_200, Ordering::Relaxed);
    for slot in &LAST_ROLE_MS {
        slot.store(0, Ordering::Relaxed);
    }
    let elapsed_s = elapsed_ms_at(now) as f64 / 1000.0;
    let frame = crate::frame::current();
    tracing::info!(
        mark,
        epoch,
        frame,
        elapsed_s = format_args!("{elapsed_s:.3}"),
        ambient_on = crate::ambient::on(),
        ambient_level = crate::live::AMBIENT_LEVEL.get(),
        reflect_level = crate::live::REFLECT_LEVEL.get(),
        reflect_glass = crate::live::REFLECT_GLASS.get(),
        reflect_raymiss = crate::live::REFLECT_RAYMISS.get(),
        reflect_skylit = crate::live::REFLECT_SKYLIT.get(),
        local_gate = crate::live::AMBIENT_LOCAL_GATE.get(),
        ambient_alpha = crate::live::AMBIENT_ALPHA.get(),
        "=== INDOOR_DIAG_MARK (F10 pressed) ==="
    );
}

#[derive(Clone, Copy)]
enum Variant {
    U32Depth,
    F32Depth,
    F16Depth,
    Volume3D,
    U32NoDepth,
    F32NoDepth,
    F16NoDepth,
}

struct DiagPass {
    root: ID3D12RootSignature,
    u32_depth: ID3D12PipelineState,
    f32_depth: ID3D12PipelineState,
    f16_depth: ID3D12PipelineState,
    vol_3d: ID3D12PipelineState,
    u32_nd: ID3D12PipelineState,
    f32_nd: ID3D12PipelineState,
    f16_nd: ID3D12PipelineState,
    ring: ID3D12Resource,
    data: usize,
}
// SAFETY: D3D12 COM objects are thread-safe; `data` points to `ring`'s persistent mapping.
unsafe impl Send for DiagPass {}
// SAFETY: as above.
unsafe impl Sync for DiagPass {}

impl DiagPass {
    fn pso(&self, v: Variant) -> &ID3D12PipelineState {
        match v {
            Variant::U32Depth => &self.u32_depth,
            Variant::F32Depth => &self.f32_depth,
            Variant::F16Depth => &self.f16_depth,
            Variant::Volume3D => &self.vol_3d,
            Variant::U32NoDepth => &self.u32_nd,
            Variant::F32NoDepth => &self.f32_nd,
            Variant::F16NoDepth => &self.f16_nd,
        }
    }
}

const SOURCE_DIAG: &str = r#"
#define RS_DIAG "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0)), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2), UAV(u3), UAV(u4)"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
#define BANDS 8
#define LOCAL_RAW (PX * PY + BANDS)
#define LOCAL_AT  (LOCAL_RAW + PX * PY)
#define TITLE_AT 192
#define SCALE_AT 200
#define PROBE_AT 208

cbuffer Diag : register(b0) {
    uint packed0;
    uint seq;
    uint width;
    uint height;
    uint slices;
    uint flags;
    float near_z;
    float tan_y;
};

#if !defined(DIAG_3D) && !defined(NO_DEPTH)
Texture2D<float> depth : register(t0);
#endif

#if defined(DIAG_U32)
RWTexture2D<uint> img : register(u0);
#elif defined(DIAG_F32)
RWTexture2D<float3> img : register(u0);
#elif defined(DIAG_F16)
RWTexture2D<float4> img : register(u0);
#elif defined(DIAG_3D)
RWTexture3D<float3> img : register(u0);
#endif

RWByteAddressBuffer ring : register(u1);
RWByteAddressBuffer stats : register(u2);
RWStructuredBuffer<float4> cells : register(u3);
RWStructuredBuffer<float4> sky : register(u4);

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

float energy(float3 c) {
    return max(dot(c, LUMA), 0.65 * max(c.r, max(c.g, c.b)));
}

float3 unpack_rgbe(uint v) {
    return float3(v & 511u, (v >> 9) & 511u, (v >> 18) & 511u) * exp2(float(v >> 27) - 24.0);
}

uint pack_rgbe(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}

bool is_bad(float3 c) {
    return any(isnan(c)) || any(isinf(c)) || max(c.r, max(c.g, c.b)) > 1000.0;
}

bool is_magenta(float3 c) {
    float hi = max(c.r, c.b);
    float lo = min(c.r, c.b);
    return hi > 0.45 && lo > hi * 0.65 && c.g < lo * 0.12;
}

#if !defined(DIAG_3D)
float3 load_2d(int2 p, out uint raw_u) {
    p = clamp(p, int2(0, 0), int2(max(int(width) - 1, 0), max(int(height) - 1, 0)));
#if defined(DIAG_U32)
    raw_u = img[p];
    return unpack_rgbe(raw_u);
#elif defined(DIAG_F32)
    float3 c = img[p];
    raw_u = pack_rgbe(any(isnan(c)) || any(isinf(c)) ? float3(0.0, 0.0, 0.0) : max(c, 0.0));
    return c;
#else
    float3 c = img[p].rgb;
    raw_u = pack_rgbe(any(isnan(c)) || any(isinf(c)) ? float3(0.0, 0.0, 0.0) : max(c, 0.0));
    return c;
#endif
}
#endif

#if !defined(DIAG_3D) && !defined(NO_DEPTH)
float3 seen_at(int2 p, float2 size) {
    int2 cp = clamp(p, int2(0, 0), int2(max(int(size.x) - 1, 0), max(int(size.y) - 1, 0)));
    float d = depth.Load(int3(cp, 0));
    float z = min(near_z / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(cp) + 0.5) / max(size, float2(1.0, 1.0)) * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / max(size.y, 1.0) * z, -ndc.y * tan_y * z, z);
}

float3 normal_of(int2 p, float2 size, out float3 c) {
    c = seen_at(p, size);
    float3 l = seen_at(p + int2(-1, 0), size), r = seen_at(p + int2(1, 0), size);
    float3 u = seen_at(p + int2(0, -1), size), d = seen_at(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    return n;
}

float ray_gate_of(float3 c, float3 r, float2 size) {
    float3 far_pt = c + r * 500.0;
    if (far_pt.z <= max(near_z, 0.05)) return 0.0;
    float aspect = size.x / max(size.y, 1.0);
    float2 uv = float2(far_pt.x / (far_pt.z * tan_y * aspect), -far_pt.y / (far_pt.z * tan_y)) * 0.5 + 0.5;
    float2 edge = max(abs(uv - 0.5) - 0.5, 0.0);
    float in_view = 1.0 - smoothstep(0.0, 0.12, length(edge));
    if (in_view <= 0.0) return 0.0;
    int2 sp = int2(uv * size);
    int step_px = max(int(size.y * 0.008), 2);
    float s0 = seen_at(sp, size).z > 900.0 ? 1.0 : 0.0;
    float s1 = seen_at(sp + int2(step_px, 0), size).z > 900.0 ? 1.0 : 0.0;
    float s2 = seen_at(sp - int2(step_px, 0), size).z > 900.0 ? 1.0 : 0.0;
    float s3 = seen_at(sp + int2(0, step_px), size).z > 900.0 ? 1.0 : 0.0;
    float s4 = seen_at(sp - int2(0, step_px), size).z > 900.0 ? 1.0 : 0.0;
    float hit_sky = (s0 * 2.0 + s1 + s2 + s3 + s4) * (1.0 / 6.0);
    if (hit_sky <= 0.0) return 0.0;
    float3 mid_pt = c + r * min(c.z * 0.75 + 0.5, 6.0);
    if (mid_pt.z > max(near_z, 0.05)) {
        float2 mid_uv = float2(mid_pt.x / (mid_pt.z * tan_y * aspect), -mid_pt.y / (mid_pt.z * tan_y)) * 0.5 + 0.5;
        if (mid_uv.x >= 0.0 && mid_uv.x <= 1.0 && mid_uv.y >= 0.0 && mid_uv.y <= 1.0) {
            float mid_z = seen_at(int2(mid_uv * size), size).z;
            if (mid_z < mid_pt.z - 0.25 && mid_z < 900.0) hit_sky *= 0.15;
        }
    }
    return hit_sky * in_view;
}
#endif

float2 probe_uv(uint k) {
    if (k == 0u) return float2(0.50, 0.78);
    if (k == 1u) return float2(0.22, 0.80);
    if (k == 2u) return float2(0.55, 0.60);
    if (k == 3u) return float2(0.55, 0.70);
    if (k == 4u) return float2(0.40, 0.48);
    if (k == 5u) return float2(0.56, 0.44);
    if (k == 6u) return float2(0.28, 0.24);
    if (k == 7u) return float2(0.70, 0.26);
    return float2(0.78, 0.80);
}

groupshared uint g_counts[64][7];
groupshared float g_esum[64];
groupshared float g_max_e[64];
groupshared uint g_max_xy[64];
groupshared float g_max_z[64];
groupshared float3 g_max_rgb[64];
groupshared float g_ff_e[64];
groupshared uint g_ff_xy[64];
groupshared float g_ff_z[64];
groupshared uint g_sky_cnt[64][3];
groupshared float g_sky_flt[64][3];

[RootSignature(RS_DIAG)]
[numthreads(64, 1, 1)]
void diag_main(uint gtid : SV_GroupIndex) {
    uint slot = packed0 & 0xffu;
    uint phase = (packed0 >> 8) & 0xffu;
    uint role_id = packed0 >> 16;
    uint has_amb = flags & 1u;
    uint base_byte = slot * 1024u;
    uint probe_word_base = (phase == 0u ? 24u : 96u);
    uint scan_word_base = (phase == 0u ? 168u : 188u);

    // 1. Nine fixed screen/volume probe points.
    if (gtid < 9u) {
        uint pbase = base_byte + (probe_word_base + gtid * 8u) * 4u;
#if defined(DIAG_3D)
        float2 uv = (gtid < 8u) ? float2(0.55, 0.60) : float2(0.50, 0.78);
        int px = clamp(int(uv.x * float(width)), 0, max(int(width) - 1, 0));
        int py = clamp(int(uv.y * float(height)), 0, max(int(height) - 1, 0));
        int sl = (gtid < 8u)
            ? clamp(int((gtid * max(slices, 1u)) / 8u), 0, max(int(slices) - 1, 0))
            : clamp(int(max(slices, 1u) / 6u), 0, max(int(slices) - 1, 0));
        float3 c = img[int3(px, py, sl)];
        uint raw_u = pack_rgbe(any(isnan(c)) || any(isinf(c)) ? float3(0.0, 0.0, 0.0) : max(c, 0.0));
        float peak_e = 0.0;
        float peak_sl = 0.0;
        uint max_sl = min(slices, 96u);
        [loop]
        for (uint s = 0u; s < max_sl; s++) {
            float3 sc = img[int3(px, py, int(s))];
            float se = any(isnan(sc)) || any(isinf(sc)) ? 9999.0 : energy(max(sc, 0.0));
            if (se > peak_e) {
                peak_e = se;
                peak_sl = float(s);
            }
        }
        ring.Store(pbase + 0u, uint(px) | (uint(py) << 16));
        ring.Store(pbase + 4u, asuint(float(sl)));
        ring.Store(pbase + 8u, asuint(c.r));
        ring.Store(pbase + 12u, asuint(c.g));
        ring.Store(pbase + 16u, asuint(c.b));
        ring.Store(pbase + 20u, raw_u);
        ring.Store(pbase + 24u, asuint(peak_e));
        ring.Store(pbase + 28u, asuint(peak_sl));
#else
        float2 size = float2(max(width, 1u), max(height, 1u));
        float2 uv = probe_uv(gtid);
        int2 p = clamp(int2(uv * size), int2(0, 0), int2(int(size.x) - 1, int(size.y) - 1));
        uint raw_u = 0u;
        float3 c = load_2d(p, raw_u);
        float z = -1.0;
        float aux6 = 0.0;
        float aux7 = 0.0;
#if !defined(NO_DEPTH)
        float3 pos;
        float3 n = normal_of(p, size, pos);
        z = pos.z;
        if (phase == 0u) {
            float3 r = reflect(normalize(pos), n);
            aux6 = r.z;
            aux7 = (r.z > 0.0) ? ray_gate_of(pos, r, size) : 0.0;
        }
#endif
        if (phase != 0u && has_amb != 0u) {
            int2 q2 = clamp(int2(uv * float2(PX, PY)), int2(0, 0), int2(PX - 1, PY - 1));
            uint qi = uint(q2.y * PX + q2.x);
            aux6 = sky[qi].w;
            aux7 = sky[LOCAL_AT + qi].x;
        }
        ring.Store(pbase + 0u, uint(p.x) | (uint(p.y) << 16));
        ring.Store(pbase + 4u, asuint(z));
        ring.Store(pbase + 8u, asuint(c.r));
        ring.Store(pbase + 12u, asuint(c.g));
        ring.Store(pbase + 16u, asuint(c.b));
        ring.Store(pbase + 20u, raw_u);
        ring.Store(pbase + 24u, asuint(aux6));
        ring.Store(pbase + 28u, asuint(aux7));
#endif
    }

    // 2. Strided 64 x 32 = 2,048 sample indoor pixel scan.
    uint c_in = 0u, c_sky = 0u, c_bad = 0u, c_mag = 0u, c_gt1 = 0u, c_gt4 = 0u, c_ff = 0u;
    float e_sum = 0.0;
    float max_e = -1.0;
    uint max_xy = 0u;
    float max_z = 0.0;
    float3 max_rgb = 0.0;
    float ff_e = -1.0;
    uint ff_xy = 0u;
    float ff_z = 0.0;

    [loop]
    for (uint s = 0u; s < 32u; s++) {
        uint idx = s * 64u + gtid; // 0..2047 (64 x 32 grid)
        uint gx = idx & 63u;
        uint gy = idx >> 6u;
#if defined(DIAG_3D)
        int px = clamp(int((float(gx) + 0.5) / 64.0 * float(width)), 0, max(int(width) - 1, 0));
        int py = clamp(int((float(gy) + 0.5) / 32.0 * float(height)), 0, max(int(height) - 1, 0));
        int sl = clamp(int((idx * 7u) % max(min(slices, 24u), 1u)), 0, max(int(slices) - 1, 0));
        float3 c = img[int3(px, py, sl)];
        c_in++;
        bool bad = is_bad(c);
        if (bad) c_bad++;
        float3 clean = (any(isnan(c)) || any(isinf(c))) ? float3(0.0, 0.0, 0.0) : max(c, 0.0);
        if (!bad && is_magenta(clean)) c_mag++;
        float e = bad ? 1000.0 : energy(clean);
        if (e > 1.0) c_gt1++;
        if (e > 4.0) c_gt4++;
        e_sum += min(e, 1000.0);
        if (e > max_e) {
            max_e = e;
            max_xy = uint(px) | (uint(py) << 16);
            max_z = float(sl);
            max_rgb = c;
        }
#else
        float2 size = float2(max(width, 1u), max(height, 1u));
        int2 p = clamp(
            int2((float(gx) + 0.5) / 64.0 * size.x, (float(gy) + 0.5) / 32.0 * size.y),
            int2(0, 0),
            int2(int(size.x) - 1, int(size.y) - 1)
        );
        float z = 5.0;
#if !defined(NO_DEPTH)
        z = seen_at(p, size).z;
        if (z > 900.0) {
            c_sky++;
            continue;
        }
        if (z <= 0.05 || z >= 35.0) {
            continue;
        }
#endif
        c_in++;
        uint raw_u = 0u;
        float3 c = load_2d(p, raw_u);
        bool bad = is_bad(c);
        if (bad) c_bad++;
        float3 clean = (any(isnan(c)) || any(isinf(c))) ? float3(0.0, 0.0, 0.0) : max(c, 0.0);
        if (!bad && is_magenta(clean)) c_mag++;
        float e = bad ? 1000.0 : energy(clean);
        if (e > 1.0) c_gt1++;
        if (e > 4.0) c_gt4++;
        e_sum += min(e, 1000.0);
        if (e > max_e) {
            max_e = e;
            max_xy = uint(p.x) | (uint(p.y) << 16);
            max_z = z;
            max_rgb = c;
        }
        if (e > 0.8) {
            uint ru = 0u;
            float3 cl = load_2d(p + int2(-1, 0), ru);
            float3 cr = load_2d(p + int2(1, 0), ru);
            float3 cu = load_2d(p + int2(0, -1), ru);
            float3 cd = load_2d(p + int2(0, 1), ru);
            float el = any(isnan(cl)) || any(isinf(cl)) ? 1000.0 : energy(max(cl, 0.0));
            float er = any(isnan(cr)) || any(isinf(cr)) ? 1000.0 : energy(max(cr, 0.0));
            float eu = any(isnan(cu)) || any(isinf(cu)) ? 1000.0 : energy(max(cu, 0.0));
            float ed = any(isnan(cd)) || any(isinf(cd)) ? 1000.0 : energy(max(cd, 0.0));
            float nmax = max(max(el, er), max(eu, ed));
            if (nmax < e * 0.20) {
                c_ff++;
                if (e > ff_e) {
                    ff_e = e;
                    ff_xy = uint(p.x) | (uint(p.y) << 16);
                    ff_z = z;
                }
            }
        }
#endif
    }

    g_counts[gtid][0] = c_in;
    g_counts[gtid][1] = c_sky;
    g_counts[gtid][2] = c_bad;
    g_counts[gtid][3] = c_mag;
    g_counts[gtid][4] = c_gt1;
    g_counts[gtid][5] = c_gt4;
    g_counts[gtid][6] = c_ff;
    g_esum[gtid] = e_sum;
    g_max_e[gtid] = max_e;
    g_max_xy[gtid] = max_xy;
    g_max_z[gtid] = max_z;
    g_max_rgb[gtid] = max_rgb;
    g_ff_e[gtid] = ff_e;
    g_ff_xy[gtid] = ff_xy;
    g_ff_z[gtid] = ff_z;

    // 3. Sky & local-light buffer summary on `phase != 0` when `has_amb != 0`.
    uint sky01 = 0u, sky03 = 0u, loc_n = 0u;
    float sky_w_sum = 0.0, loc_sum = 0.0, loc_max = 0.0;
    if (phase != 0u && has_amb != 0u) {
        [loop]
        for (uint i = gtid; i < uint(PX * PY); i += 64u) {
            float sw = sky[i].w;
            if (sw > 0.10) sky01++;
            if (sw > 0.30) sky03++;
            sky_w_sum += clamp(sw, 0.0, 1.0);
            float4 lv = sky[LOCAL_AT + i];
            if (lv.y > 0.0) {
                float lx = clamp(lv.x, 0.0, 1000.0);
                loc_n++;
                loc_sum += lx;
                loc_max = max(loc_max, lx);
            }
        }
    }
    g_sky_cnt[gtid][0] = sky01;
    g_sky_cnt[gtid][1] = sky03;
    g_sky_cnt[gtid][2] = loc_n;
    g_sky_flt[gtid][0] = sky_w_sum;
    g_sky_flt[gtid][1] = loc_sum;
    g_sky_flt[gtid][2] = loc_max;

    GroupMemoryBarrierWithGroupSync();

    if (gtid == 0u) {
        uint tot[7] = { 0u, 0u, 0u, 0u, 0u, 0u, 0u };
        float tot_esum = 0.0;
        float best_e = -1.0;
        uint best_xy = 0u;
        float best_z = 0.0;
        float3 best_rgb = 0.0;
        float best_ff_e = -1.0;
        uint best_ff_xy = 0u;
        float best_ff_z = 0.0;
        uint tot_sky01 = 0u, tot_sky03 = 0u, tot_loc_n = 0u;
        float tot_sky_w = 0.0, tot_loc_sum = 0.0, top_loc_max = 0.0;

        [loop]
        for (uint k = 0u; k < 64u; k++) {
            [unroll]
            for (uint j = 0u; j < 7u; j++) {
                tot[j] += g_counts[k][j];
            }
            tot_esum += g_esum[k];
            if (g_max_e[k] > best_e) {
                best_e = g_max_e[k];
                best_xy = g_max_xy[k];
                best_z = g_max_z[k];
                best_rgb = g_max_rgb[k];
            }
            if (g_ff_e[k] > best_ff_e) {
                best_ff_e = g_ff_e[k];
                best_ff_xy = g_ff_xy[k];
                best_ff_z = g_ff_z[k];
            }
            tot_sky01 += g_sky_cnt[k][0];
            tot_sky03 += g_sky_cnt[k][1];
            tot_loc_n += g_sky_cnt[k][2];
            tot_sky_w += g_sky_flt[k][0];
            tot_loc_sum += g_sky_flt[k][1];
            top_loc_max = max(top_loc_max, g_sky_flt[k][2]);
        }

        uint sbase = base_byte + scan_word_base * 4u;
        float mean_e = tot[0] > 0u ? (tot_esum / float(tot[0])) : 0.0;
        ring.Store(sbase + 0u, tot[0]);
        ring.Store(sbase + 4u, tot[1]);
        ring.Store(sbase + 8u, tot[2]);
        ring.Store(sbase + 12u, tot[3]);
        ring.Store(sbase + 16u, tot[4]);
        ring.Store(sbase + 20u, tot[5]);
        ring.Store(sbase + 24u, tot[6]);
        ring.Store(sbase + 28u, asuint(mean_e));
        ring.Store(sbase + 32u, best_xy);
        ring.Store(sbase + 36u, asuint(best_z));
        ring.Store(sbase + 40u, asuint(best_rgb.r));
        ring.Store(sbase + 44u, asuint(best_rgb.g));
        ring.Store(sbase + 48u, asuint(best_rgb.b));
        ring.Store(sbase + 52u, best_ff_xy);
        ring.Store(sbase + 56u, asuint(best_ff_z));
        ring.Store(sbase + 60u, asuint(max(best_ff_e, 0.0)));

        ring.Store(base_byte + 0u, role_id);
        ring.Store(base_byte + 4u, width);
        ring.Store(base_byte + 8u, height);
        ring.Store(base_byte + 12u, slices);
        ring.Store(base_byte + 84u, asuint(near_z));
        ring.Store(base_byte + 88u, asuint(tan_y));
        ring.Store(base_byte + 92u, flags);

        if (phase != 0u && has_amb != 0u) {
            ring.Store(base_byte + 16u, stats.Load(TITLE_AT));
            ring.Store(base_byte + 20u, stats.Load(TITLE_AT + 4));
            ring.Store(base_byte + 24u, stats.Load(SCALE_AT));
            ring.Store(base_byte + 28u, stats.Load(PROBE_AT));
            ring.Store(base_byte + 32u, stats.Load(PROBE_AT + 4));
            ring.Store(base_byte + 36u, stats.Load(PROBE_AT + 8));
            ring.Store(base_byte + 40u, stats.Load(PROBE_AT + 12));
            float4 cm = cells[CELLS];
            ring.Store(base_byte + 44u, asuint(cm.x));
            ring.Store(base_byte + 48u, asuint(cm.y));
            ring.Store(base_byte + 52u, asuint(cm.z));
            ring.Store(base_byte + 56u, asuint(cm.w));
            ring.Store(base_byte + 60u, tot_sky01);
            ring.Store(base_byte + 64u, tot_sky03);
            ring.Store(base_byte + 68u, asuint(tot_sky_w / float(PX * PY)));
            ring.Store(base_byte + 72u, asuint(tot_loc_n > 0u ? (tot_loc_sum / float(tot_loc_n)) : 0.0));
            ring.Store(base_byte + 76u, asuint(top_loc_max));
            ring.Store(base_byte + 80u, tot_loc_n);
        }

        if (phase == 0u) {
            ring.Store(base_byte + 254u * 4u, seq);
        } else {
            ring.Store(base_byte + 255u * 4u, seq);
        }
    }
}
"#;

fn compile_variant(device: &ID3D12Device, defines: &str) -> windows::core::Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    let code = crate::host::compile(&format!("{defines}\n{SOURCE_DIAG}"), s!("diag_main"), s!("cs_5_1"))?;
    // SAFETY: root signature embedded in compiled HLSL bytecode; standard PSO creation.
    unsafe {
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        let pso = device.CreateComputePipelineState(&desc)?;
        Ok((root, pso))
    }
}

fn diag_pass() -> Option<&'static DiagPass> {
    static PASS: OnceLock<Option<DiagPass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        let build = || -> windows::core::Result<DiagPass> {
            let (root, u32_depth) = compile_variant(&host.device, "#define DIAG_U32")?;
            let (_, f32_depth) = compile_variant(&host.device, "#define DIAG_F32")?;
            let (_, f16_depth) = compile_variant(&host.device, "#define DIAG_F16")?;
            let (_, vol_3d) = compile_variant(&host.device, "#define DIAG_3D")?;
            let (_, u32_nd) = compile_variant(&host.device, "#define DIAG_U32\n#define NO_DEPTH")?;
            let (_, f32_nd) = compile_variant(&host.device, "#define DIAG_F32\n#define NO_DEPTH")?;
            let (_, f16_nd) = compile_variant(&host.device, "#define DIAG_F16\n#define NO_DEPTH")?;
            let (ring, data) = host.shared_buffer(SLOT_BYTES).ok_or_else(windows::core::Error::empty)?;
            // SAFETY: persistent mapping covers `SLOT_BYTES`.
            unsafe { std::ptr::write_bytes(data, 0, SLOT_BYTES as usize) };
            Ok(DiagPass {
                root,
                u32_depth,
                f32_depth,
                f16_depth,
                vol_3d,
                u32_nd,
                f32_nd,
                f16_nd,
                ring,
                data: data as usize,
            })
        };
        build()
            .inspect_err(|e| tracing::warn!(error = %e, "INDOOR_DIAG: failed to create GPU readback pipelines"))
            .ok()
    })
    .as_ref()
}

/// Active paired `BEFORE -> AFTER` GPU sample token inside `ambient::after`.
pub(crate) struct SampleToken {
    slot: usize,
    seq: u32,
    role_id: u32,
    variant: Variant,
    size: [u32; 2],
    slices: u32,
    camera: [f32; 2],
    armed_at_ms: u64,
    finished: bool,
}

impl Drop for SampleToken {
    fn drop(&mut self) {
        if !self.finished {
            SLOT_STATE[self.slot].store(0, Ordering::Release);
        }
    }
}

fn role_meta(role: Role, views: &Views) -> Option<(usize, u32, &'static str, Variant)> {
    use crate::ambient::ReflectTarget;
    match role {
        Role::Resolve { cb: false } if views.format == 42 => Some((1, 1, "Resolve", Variant::U32Depth)),
        Role::Resolve { cb: true } if views.format == 42 => Some((2, 2, "Resolve_CB", Variant::U32Depth)),
        Role::Reflect(k) if views.format == 42 => match k.target {
            ReflectTarget::Opaque => Some((3, 3, "Reflect_Opaque", Variant::U32Depth)),
            ReflectTarget::Glass => Some((4, 4, "Reflect_Glass", Variant::U32Depth)),
            ReflectTarget::Water => Some((5, 5, "Reflect_Water", Variant::U32Depth)),
        },
        Role::RayMiss if views.format == 26 && views.size[0] > 0 && views.size[1] > 0 => {
            Some((6, 6, "RayMiss_2D", Variant::F32Depth))
        }
        Role::Alpha if views.format == 26 && views.slices > 1 => Some((7, 7, "Alpha_3D", Variant::Volume3D)),
        Role::Air if views.format == 26 && views.slices > 1 => Some((8, 8, "Air_3D", Variant::Volume3D)),
        Role::Secondary => match views.format {
            42 => Some((9, 9, "Secondary_U32", Variant::U32Depth)),
            26 => Some((9, 9, "Secondary_F32", Variant::F32Depth)),
            10 => Some((9, 9, "Secondary_F16", Variant::F16Depth)),
            _ => None,
        },
        _ => None,
    }
}

fn alloc_slot(now: u64, priority: bool) -> Option<(usize, u32)> {
    let seq64 = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let seq = (seq64 as u32).max(1);
    let cap = if priority { RING } else { UAV_RING_LIMIT };
    let start = (seq64 as usize) % cap;
    for step in 0..cap {
        let idx = (start + step) % cap;
        if SLOT_STATE[idx]
            .compare_exchange(0, u64::MAX, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            return Some((idx, seq));
        }
    }
    if priority {
        for idx in UAV_RING_LIMIT..RING {
            if SLOT_STATE[idx]
                .compare_exchange(0, u64::MAX, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                return Some((idx, seq));
            }
        }
    }
    let _ = now;
    None
}

#[allow(clippy::too_many_arguments)]
fn record_diag_dispatch(
    list: &HostList,
    dp: &DiagPass,
    variant: Variant,
    slot: usize,
    phase: u32,
    role_id: u32,
    seq: u32,
    size: [u32; 2],
    slices: u32,
    camera: [f32; 2],
    depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    image: D3D12_GPU_DESCRIPTOR_HANDLE,
    amb: Option<(&ID3D12Resource, &ID3D12Resource, &ID3D12Resource)>,
) {
    list.keep(&dp.ring);
    // Clear completion words before phase 0 / standalone dispatch.
    if phase != 1 {
        // SAFETY: `slot` is exclusively owned in `RECORDING` state; mapping covers `SLOT_BYTES`.
        unsafe {
            let base = dp.data + slot * SLOT_WORDS * 4;
            ((base + 254 * 4) as *mut u32).write_volatile(0);
            ((base + 255 * 4) as *mut u32).write_volatile(0);
        }
    }
    let flags = u32::from(amb.is_some());
    let packed0 = (slot as u32 & 0xff) | ((phase & 0xff) << 8) | (role_id << 16);
    let words = [
        packed0,
        seq,
        size[0],
        size[1],
        slices.max(1),
        flags,
        camera[0].to_bits(),
        camera[1].to_bits(),
    ];
    if let Some((stats, cells, skies)) = amb {
        list.keep(stats);
        list.keep(cells);
        list.keep(skies);
    }
    let l = &list.list;
    // SAFETY: open command list with bound view descriptor heap; all resources kept alive on `list`.
    unsafe {
        let ring_gpu = dp.ring.GetGPUVirtualAddress();
        let (stats_gpu, cells_gpu, skies_gpu) = match amb {
            Some((stats, cells, skies)) => (
                stats.GetGPUVirtualAddress(),
                cells.GetGPUVirtualAddress(),
                skies.GetGPUVirtualAddress(),
            ),
            None => (ring_gpu, ring_gpu, ring_gpu),
        };
        let s = l.quiet();
        s.SetComputeRootSignature(&dp.root);
        s.SetPipelineState(dp.pso(variant));
        s.SetComputeRoot32BitConstants(0, 8, words.as_ptr().cast(), 0);
        s.SetComputeRootDescriptorTable(1, depth);
        s.SetComputeRootDescriptorTable(2, image);
        s.SetComputeRootUnorderedAccessView(3, ring_gpu);
        s.SetComputeRootUnorderedAccessView(4, stats_gpu);
        s.SetComputeRootUnorderedAccessView(5, cells_gpu);
        s.SetComputeRootUnorderedAccessView(6, skies_gpu);
        l.Dispatch(1, 1, 1);
    }
}

/// Records `phase = 0` (`BEFORE` `ambient::after` touches `views.image`).
/// `sync_before` runs only when a sample is actually taken this window,
/// before reading `views.image`, and the caller must re-bind its own compute
/// root signature afterwards if `Some` is returned.
#[allow(clippy::too_many_arguments)]
pub(crate) fn begin_ambient_sample(
    list: &HostList,
    role: Role,
    views: &Views,
    camera: [f32; 2],
    stats: &ID3D12Resource,
    cells: &ID3D12Resource,
    skies: &ID3D12Resource,
    sync_before: impl FnOnce(),
) -> Option<SampleToken> {
    if !on() {
        return None;
    }
    let now = now_ms();
    poll_f10(now);
    tick(now);
    let (role_slot, role_id, label, variant) = role_meta(role, views)?;
    if !force_active(now) {
        let last = LAST_ROLE_MS[role_slot].load(Ordering::Relaxed);
        if now < last + ROLE_SAMPLE_PERIOD_MS
            || LAST_ROLE_MS[role_slot]
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return None;
        }
    } else {
        LAST_ROLE_MS[role_slot].store(now, Ordering::Relaxed);
    }
    let dp = diag_pass()?;
    let (slot, seq) = alloc_slot(now, true)?;
    sync_before();
    {
        let mut meta = slot_metas()[slot].lock().unwrap_or_else(|e| e.into_inner());
        *meta = SlotMeta {
            seq,
            frame: crate::frame::current(),
            elapsed_ms: elapsed_ms_at(now),
            role_id,
            paired: true,
            has_depth: !matches!(variant, Variant::Volume3D),
            has_ambient: true,
            label: label.to_owned(),
        };
    }
    record_diag_dispatch(
        list,
        dp,
        variant,
        slot,
        0,
        role_id,
        seq,
        views.size,
        views.slices,
        camera,
        views.depth,
        views.image,
        Some((stats, cells, skies)),
    );
    Some(SampleToken {
        slot,
        seq,
        role_id,
        variant,
        size: views.size,
        slices: views.slices,
        camera,
        armed_at_ms: now.max(1),
        finished: false,
    })
}

/// Records `phase = 1` (`AFTER` `ambient::after` finished writing `views.image`).
pub(crate) fn end_ambient_sample(
    mut token: SampleToken,
    list: &HostList,
    views: &Views,
    stats: &ID3D12Resource,
    cells: &ID3D12Resource,
    skies: &ID3D12Resource,
) {
    let Some(dp) = diag_pass() else {
        return;
    };
    record_diag_dispatch(
        list,
        dp,
        token.variant,
        token.slot,
        1,
        token.role_id,
        token.seq,
        token.size,
        token.slices,
        token.camera,
        views.depth,
        views.image,
        Some((stats, cells, skies)),
    );
    token.finished = true;
    SLOT_STATE[token.slot].store(token.armed_at_ms, Ordering::Release);
}

/// Records a standalone post-dispatch GPU snapshot (`phase = 2`) of an arbitrary
/// compute shader's texture UAV (`Format 42 | 26 | 10`, 2D or 3D) so passes
/// not hooked by `ambient` (or second UAVs of hooked passes) are measured too.
/// Returns `true` if a compute root signature/PSO change was recorded on `list`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sample_compute_uav(
    list: &HostList,
    label: String,
    desc: &D3D12_RESOURCE_DESC,
    uav_handle: D3D12_GPU_DESCRIPTOR_HANDLE,
    depth_handle: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    camera: [f32; 2],
    amb: Option<(&ID3D12Resource, &ID3D12Resource, &ID3D12Resource)>,
) -> bool {
    if !on() {
        return false;
    }
    let is_3d = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    let is_2d = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    if !is_2d && !is_3d {
        return false;
    }
    let has_depth = is_2d && depth_handle.is_some();
    let variant = match (is_3d, desc.Format.0, has_depth) {
        (true, 26, _) => Variant::Volume3D,
        (false, 42, true) => Variant::U32Depth,
        (false, 26, true) => Variant::F32Depth,
        (false, 10, true) => Variant::F16Depth,
        (false, 42, false) => Variant::U32NoDepth,
        (false, 26, false) => Variant::F32NoDepth,
        (false, 10, false) => Variant::F16NoDepth,
        _ => return false,
    };
    let now = now_ms();
    let Some(dp) = diag_pass() else {
        return false;
    };
    let Some((slot, seq)) = alloc_slot(now, false) else {
        return false;
    };
    {
        let mut meta = slot_metas()[slot].lock().unwrap_or_else(|e| e.into_inner());
        *meta = SlotMeta {
            seq,
            frame: crate::frame::current(),
            elapsed_ms: elapsed_ms_at(now),
            role_id: 100,
            paired: false,
            has_depth,
            has_ambient: amb.is_some(),
            label,
        };
    }
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: open list; unnamed UAV barrier waits for the shader's UAV writes before sampling.
    unsafe { list.list.barriers(&[barrier]) };
    record_diag_dispatch(
        list,
        dp,
        variant,
        slot,
        2,
        100,
        seq,
        [desc.Width as u32, desc.Height],
        u32::from(desc.DepthOrArraySize),
        camera,
        depth_handle.unwrap_or(uav_handle),
        uav_handle,
        amb,
    );
    SLOT_STATE[slot].store(now.max(1), Ordering::Release);
    true
}

// ============================================================================
// CPU Shader & Resource-Chain Census (Thread-Local -> 250ms Batch -> 1s Log)
// ============================================================================

#[derive(Clone)]
pub(crate) struct CompInfo {
    pub(crate) key: String,
    hash: String,
    ambient_role: Option<String>,
    watch_uavs: Vec<(u8, u32)>,
}

#[derive(Clone)]
struct GfxInfo {
    key: String,
    summary: String,
}

#[derive(Clone)]
enum PsoClass {
    Skip,
    Compute(Arc<CompInfo>),
    Graphics(Arc<GfxInfo>),
}

#[derive(Default, Clone)]
struct CompCounts {
    direct: u64,
    indirect: u64,
    amb_ran: u64,
    amb_skip: u64,
    last_groups: [u32; 3],
}

#[derive(Default, Clone)]
struct GfxCounts {
    draws: u64,
    last_targets: String,
}

#[derive(Default)]
struct ThreadDiag {
    last_flush_ms: u64,
    pso_cache: HashMap<(usize, usize), PsoClass>,
    comp: HashMap<String, (Arc<CompInfo>, CompCounts)>,
    gfx: HashMap<String, (Arc<GfxInfo>, GfxCounts)>,
    uav_last_ms: HashMap<(u64, u8, u32), u64>,
}

#[derive(Default)]
struct GlobalDiag {
    comp: HashMap<String, (Arc<CompInfo>, CompCounts)>,
    gfx: HashMap<String, (Arc<GfxInfo>, GfxCounts)>,
    logged_bindings: HashMap<String, u64>,
    amb_skip_reasons: HashMap<String, u64>,
}

static GLOBAL_DIAG: OnceLock<Mutex<GlobalDiag>> = OnceLock::new();

fn global_diag() -> &'static Mutex<GlobalDiag> {
    GLOBAL_DIAG.get_or_init(|| Mutex::new(GlobalDiag::default()))
}

thread_local! {
    static TL_DIAG: RefCell<ThreadDiag> = RefCell::new(ThreadDiag::default());
}

fn is_interesting_compute_name(lower: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "probe",
        "temporal",
        "resolve",
        "reflect",
        "ray",
        "miss",
        "alpha",
        "glass",
        "sky",
        "radiance",
        "irrad",
        "caustic",
        "blur",
        "filter",
        "bilateral",
        "spatial",
        "inscatter",
        "volum",
        "froxel",
        "light",
        "tiled",
        "deferred",
        "ssr",
        "hist",
        "expos",
        "lux",
        "ambient",
        "water",
        "env",
        "cube",
        "gi",
        "ao",
        "bent",
        "compose",
        "tonemap",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn is_interesting_graphics_name(lower: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "glass",
        "alpha",
        "transp",
        "forward",
        "window",
        "refract",
        "mirror",
        "reflect",
        "portal",
        "deferred",
        "light",
        "resolve",
        "sky",
        "env",
        "cube",
        "tonemap",
        "expos",
        "compose",
        "water",
        "decal",
        "fog",
        "volum",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn classify_pipeline(p: &HostPipeline) -> PsoClass {
    if p.compute {
        let Some(stage) = p.stages.first() else {
            return PsoClass::Skip;
        };
        let prog = stage.shader.program_name();
        let lower = prog.to_ascii_lowercase();
        let t = stage.translated();
        let uav_slots: Vec<(u8, u32)> = t
            .used
            .iter()
            .filter(|u| u.kind == ResourceType::Uav && u.root == RootType::Table)
            .map(|u| (u.slot, u.table_offset_dwords))
            .collect();
        let keep = stage.shader.ambient.is_some()
            || stage.shader.probe.is_some()
            || is_interesting_compute_name(&lower)
            || (prog == "unnamed" && !uav_slots.is_empty());
        if !keep {
            return PsoClass::Skip;
        }
        let hash = stage.shader.hash.clone();
        let short_hash = hash.get(..8).unwrap_or(&hash);
        let key = format!("{prog}#{short_hash}");
        return PsoClass::Compute(Arc::new(CompInfo {
            key,
            hash,
            ambient_role: stage.shader.ambient.map(|r| format!("{r:?}")),
            watch_uavs: uav_slots,
        }));
    }

    let mut stage_names = Vec::with_capacity(p.stages.len());
    let mut name_hit = p.has_probe;
    for s in &p.stages {
        let pn = s.shader.program_name();
        let lower = pn.to_ascii_lowercase();
        if is_interesting_graphics_name(&lower) {
            name_hit = true;
        }
        let sh = s.shader.hash.get(..8).unwrap_or(&s.shader.hash);
        stage_names.push(format!("{}:{pn}#{sh}", &s.shader.stage[..1]));
    }
    let blended = p.state.contains("BlendEnable: BOOL(1)");
    let depth_on = p.state.contains("DepthEnable: BOOL(1)");
    let depth_write = !p.state.contains("DepthWriteMask: D3D12_DEPTH_WRITE_MASK(0)");
    if !name_hit && !(!p.is_ui_composite && blended && depth_on) {
        return PsoClass::Skip;
    }
    let key = stage_names.join("+");
    let summary = format!(
        "blend={} depth={} dwrite={}",
        u8::from(blended),
        u8::from(depth_on),
        u8::from(depth_write)
    );
    PsoClass::Graphics(Arc::new(GfxInfo { key, summary }))
}

fn should_log_bindings(key: &str) -> bool {
    let epoch = FORCE_EPOCH.load(Ordering::Relaxed);
    let mut g = global_diag().lock().unwrap_or_else(|e| e.into_inner());
    match g.logged_bindings.get(key).copied() {
        Some(seen) if seen >= epoch => false,
        _ => {
            g.logged_bindings.insert(key.to_owned(), epoch);
            true
        }
    }
}

/// Records why `State::ambient` or `ambient::after` skipped a dispatch.
pub(crate) fn note_ambient_skip(role: Role, reason: &'static str) {
    if !on() {
        return;
    }
    let key = format!("{role:?}: {reason}");
    let mut g = global_diag().lock().unwrap_or_else(|e| e.into_inner());
    *g.amb_skip_reasons.entry(key).or_default() += 1;
}

fn flush_thread_diag(td: &mut ThreadDiag, now_coarse: u64) {
    td.last_flush_ms = now_coarse;
    if td.comp.is_empty() && td.gfx.is_empty() {
        return;
    }
    let mut g = global_diag().lock().unwrap_or_else(|e| e.into_inner());
    for (k, (info, c)) in td.comp.drain() {
        let entry = g.comp.entry(k).or_insert_with(|| (info, CompCounts::default()));
        entry.1.direct += c.direct;
        entry.1.indirect += c.indirect;
        entry.1.amb_ran += c.amb_ran;
        entry.1.amb_skip += c.amb_skip;
        if c.last_groups != [0, 0, 0] {
            entry.1.last_groups = c.last_groups;
        }
    }
    for (k, (info, c)) in td.gfx.drain() {
        let entry = g.gfx.entry(k).or_insert_with(|| (info, GfxCounts::default()));
        entry.1.draws += c.draws;
        if !c.last_targets.is_empty() {
            entry.1.last_targets = c.last_targets;
        }
    }
}

/// Called after a direct or indirect compute dispatch in `draw.rs`.
/// Returns a list of `(slot, offset)` UAVs whose GPU output should be sampled
/// via `sample_compute_uav` right now (normally empty; populated at most once
/// per `1000 ms` per unique shader UAV, or immediately on `F10`).
pub(crate) fn note_compute_dispatch(
    title_pso: usize,
    p: &HostPipeline,
    indirect: bool,
    groups: [u32; 3],
    ambient_ran: Option<bool>,
    bindings_fn: impl FnOnce() -> Vec<String>,
) -> Option<(Arc<CompInfo>, Vec<(u8, u32)>)> {
    if !on() {
        return None;
    }
    let now_c = coarse_ms();
    poll_f10(now_c);
    tick(now_c);

    let pso_key = (title_pso, p.pso.as_raw() as usize);
    let (info, need_uavs) = TL_DIAG.with(|cell| {
        let mut td = cell.borrow_mut();
        let class = td
            .pso_cache
            .entry(pso_key)
            .or_insert_with(|| classify_pipeline(p))
            .clone();
        let PsoClass::Compute(info) = class else {
            if now_c >= td.last_flush_ms + THREAD_FLUSH_MS {
                flush_thread_diag(&mut td, now_c);
            }
            return None;
        };
        {
            let entry = td
                .comp
                .entry(info.key.clone())
                .or_insert_with(|| (Arc::clone(&info), CompCounts::default()));
            if indirect {
                entry.1.indirect += 1;
            } else {
                entry.1.direct += 1;
                entry.1.last_groups = groups;
            }
            match ambient_ran {
                Some(true) => entry.1.amb_ran += 1,
                Some(false) => entry.1.amb_skip += 1,
                None => {}
            }
        }

        let mut uavs_to_sample = Vec::new();
        if !info.watch_uavs.is_empty() {
            let hash_id = u64::from_str_radix(info.hash.get(..16).unwrap_or("0"), 16).unwrap_or(pso_key.1 as u64);
            let forced = force_active(now_c);
            for &(slot, offset) in &info.watch_uavs {
                let ukey = (hash_id, slot, offset);
                let due = match td.uav_last_ms.get(&ukey).copied() {
                    None => true,
                    Some(last) => forced && now_c >= last + 200 || now_c >= last + UAV_WATCH_PERIOD_MS,
                };
                if due {
                    td.uav_last_ms.insert(ukey, now_c);
                    uavs_to_sample.push((slot, offset));
                }
            }
        }

        if now_c >= td.last_flush_ms + THREAD_FLUSH_MS {
            flush_thread_diag(&mut td, now_c);
        }
        Some((info, uavs_to_sample))
    })?;

    if should_log_bindings(&info.key) {
        let bindings = bindings_fn();
        tracing::info!(
            shader = %info.key,
            hash = %info.hash,
            ambient_role = ?info.ambient_role,
            indirect,
            groups = ?groups,
            bindings = %bindings.join(" | "),
            "INDOOR_DIAG_BIND_COMPUTE"
        );
    }

    Some((info, need_uavs))
}

/// Called from `State::drew` in `draw.rs` for graphics draws.
pub(crate) fn note_graphics_draw(
    title_pso: usize,
    p: &HostPipeline,
    mut targets_fn: impl FnMut() -> String,
    bindings_fn: impl FnOnce() -> Vec<String>,
) {
    if !on() {
        return;
    }
    let now_c = coarse_ms();
    let pso_key = (title_pso, p.pso.as_raw() as usize);
    let info = TL_DIAG.with(|cell| {
        let mut td = cell.borrow_mut();
        let class = td
            .pso_cache
            .entry(pso_key)
            .or_insert_with(|| classify_pipeline(p))
            .clone();
        let PsoClass::Graphics(info) = class else {
            if now_c >= td.last_flush_ms + THREAD_FLUSH_MS {
                flush_thread_diag(&mut td, now_c);
            }
            return None;
        };
        let need_targets = !td.gfx.contains_key(&info.key);
        let entry = td
            .gfx
            .entry(info.key.clone())
            .or_insert_with(|| (Arc::clone(&info), GfxCounts::default()));
        entry.1.draws += 1;
        if need_targets {
            entry.1.last_targets = targets_fn();
        }
        if now_c >= td.last_flush_ms + THREAD_FLUSH_MS {
            flush_thread_diag(&mut td, now_c);
        }
        Some(info)
    });

    let Some(info) = info else {
        return;
    };
    if should_log_bindings(&info.key) {
        let targets = targets_fn();
        let bindings = bindings_fn();
        tracing::info!(
            pipeline = %info.key,
            state = %info.summary,
            targets = %targets,
            bindings = %bindings.join(" | "),
            "INDOOR_DIAG_BIND_GRAPHICS"
        );
    }
}

// ============================================================================
// Periodic 1-Second Harvester & Structured Log Formatter
// ============================================================================

fn format_scan(words: &[u32; SLOT_WORDS], base: usize, is_3d: bool) -> String {
    let f = |off: usize| f32::from_bits(words[base + off]);
    let in_cnt = words[base];
    let sky_cnt = words[base + 1];
    let bad_cnt = words[base + 2];
    let mag_cnt = words[base + 3];
    let gt1_cnt = words[base + 4];
    let gt4_cnt = words[base + 5];
    let ff_cnt = words[base + 6];
    let mean_e = f(7);
    let mxy = words[base + 8];
    let (mx, my) = (mxy & 0xffff, mxy >> 16);
    let mz = f(9);
    let (mr, mg, mb) = (f(10), f(11), f(12));
    let fxy = words[base + 13];
    let (fx, fy) = (fxy & 0xffff, fxy >> 16);
    let fz = f(14);
    let fe = f(15);
    if is_3d {
        format!(
            "n={in_cnt} bad={bad_cnt} mag={mag_cnt} >1={gt1_cnt} >4={gt4_cnt} mean={mean_e:.3} max=({mr:.3},{mg:.3},{mb:.3})@({mx},{my},sl={mz:.0})"
        )
    } else {
        format!(
            "in={in_cnt} sky={sky_cnt} bad={bad_cnt} mag={mag_cnt} >1={gt1_cnt} >4={gt4_cnt} ff={ff_cnt}(top={fe:.2}@{fx},{fy},z={fz:.1}m) mean={mean_e:.3} max=({mr:.3},{mg:.3},{mb:.3})@({mx},{my},z={mz:.1}m)"
        )
    }
}

fn format_probes_paired(words: &[u32; SLOT_WORDS], is_3d: bool) -> String {
    let f = |i: usize| f32::from_bits(words[i]);
    let mut out = String::with_capacity(512);
    for k in 0..9 {
        if k > 0 {
            out.push_str(" ; ");
        }
        let b0 = 24 + k * 8;
        let b1 = 96 + k * 8;
        let xy = words[b0];
        let (px, py) = (xy & 0xffff, xy >> 16);
        let z = f(b0 + 1);
        let (r0, g0, bl0) = (f(b0 + 2), f(b0 + 3), f(b0 + 4));
        let (r1, g1, bl1) = (f(b1 + 2), f(b1 + 3), f(b1 + 4));
        if is_3d {
            let peak0 = f(b0 + 6);
            let sl0 = f(b0 + 7);
            let peak1 = f(b1 + 6);
            let sl1 = f(b1 + 7);
            let _ = write!(
                out,
                "p{k}({px},{py},sl={z:.0}):({r0:.3},{g0:.3},{bl0:.3})[pk={peak0:.2}@sl{sl0:.0}]->({r1:.3},{g1:.3},{bl1:.3})[pk={peak1:.2}@sl{sl1:.0}]"
            );
        } else {
            let rz = f(b0 + 6);
            let gate = f(b0 + 7);
            let sky_open = f(b1 + 6);
            let loc_luma = f(b1 + 7);
            let _ = write!(
                out,
                "{}[{px},{py},z={z:.1}m,rz={rz:.2},gate={gate:.2},sky={sky_open:.2},loc={loc_luma:.3}]:({r0:.3},{g0:.3},{bl0:.3})->({r1:.3},{g1:.3},{bl1:.3})",
                PROBE_NAMES_2D[k]
            );
        }
    }
    out
}

fn format_probes_single(words: &[u32; SLOT_WORDS], is_3d: bool, has_depth: bool) -> String {
    let f = |i: usize| f32::from_bits(words[i]);
    let mut out = String::with_capacity(384);
    for k in 0..9 {
        if k > 0 {
            out.push_str(" ; ");
        }
        let b = 96 + k * 8;
        let xy = words[b];
        let (px, py) = (xy & 0xffff, xy >> 16);
        let z = f(b + 1);
        let (r, g, bl) = (f(b + 2), f(b + 3), f(b + 4));
        if is_3d {
            let peak = f(b + 6);
            let psl = f(b + 7);
            let _ = write!(out, "p{k}({px},{py},sl={z:.0}):({r:.3},{g:.3},{bl:.3})[pk={peak:.2}@sl{psl:.0}]");
        } else if has_depth {
            let _ = write!(out, "{}[{px},{py},z={z:.1}m]:({r:.3},{g:.3},{bl:.3})", PROBE_NAMES_2D[k]);
        } else {
            let _ = write!(out, "{}[{px},{py}]:({r:.3},{g:.3},{bl:.3})", PROBE_NAMES_2D[k]);
        }
    }
    out
}

fn harvest_gpu_slots(now: u64) {
    let Some(dp) = diag_pass() else {
        return;
    };
    let metas = slot_metas();
    for idx in 0..RING {
        let armed = SLOT_STATE[idx].load(Ordering::Acquire);
        if armed == 0 || armed == u64::MAX || now < armed + HARVEST_DELAY_MS {
            continue;
        }
        let meta = metas[idx].lock().unwrap_or_else(|e| e.into_inner()).clone();
        // SAFETY: persistent mapping of `dp.ring`; read volatile snapshot of slot `idx`.
        let words: [u32; SLOT_WORDS] =
            unsafe { ((dp.data + idx * SLOT_WORDS * 4) as *const [u32; SLOT_WORDS]).read_volatile() };
        let done_after = words[255] == meta.seq;
        let done_before = !meta.paired || words[254] == meta.seq;
        if !(done_after && done_before) {
            if now >= armed + STALE_RECLAIM_MS {
                SLOT_STATE[idx].store(0, Ordering::Release);
            }
            continue;
        }
        // Clear completion tags and release slot back to pool.
        // SAFETY: we own reading and freeing this completed slot before clearing `SLOT_STATE`.
        unsafe {
            let base = dp.data + idx * SLOT_WORDS * 4;
            ((base + 254 * 4) as *mut u32).write_volatile(0);
            ((base + 255 * 4) as *mut u32).write_volatile(0);
        }
        SLOT_STATE[idx].store(0, Ordering::Release);

        let f = |i: usize| f32::from_bits(words[i]);
        let (w, h, sl) = (words[1], words[2], words[3]);
        let is_3d = sl > 1 && (meta.role_id == 7 || meta.role_id == 8 || meta.label.contains("3D"));
        let rec_s = meta.elapsed_ms as f64 / 1000.0;
        let amb_summary = if meta.has_ambient {
            format!(
                "title_light={:.4}(n={}) scale={:.3} probe=({:.2},{:.2},{:.2},w={:.0}) room_mean=({:.3},{:.3},{:.3},age={:.0}) sky(>0.1={},>0.3={},mean={:.3}) local(mean={:.3},max={:.3},n={}) cam=({:.3},{:.3})",
                f(4),
                words[5],
                f(6),
                f(7),
                f(8),
                f(9),
                f(10),
                f(11),
                f(12),
                f(13),
                f(14),
                words[15],
                words[16],
                f(17),
                f(18),
                f(19),
                words[20],
                f(21),
                f(22),
            )
        } else {
            "none".to_owned()
        };

        if meta.paired {
            let before_scan = format_scan(&words, 168, is_3d);
            let after_scan = format_scan(&words, 188, is_3d);
            let probes = format_probes_paired(&words, is_3d);
            tracing::info!(
                rec_s = format_args!("{rec_s:.3}"),
                frame = meta.frame,
                role = %meta.label,
                size = format_args!("{w}x{h}x{sl}"),
                ambient_state = %amb_summary,
                before = %before_scan,
                after = %after_scan,
                probes = %probes,
                "INDOOR_DIAG_GPU_AMBIENT"
            );
        } else {
            let after_scan = format_scan(&words, 188, is_3d);
            let probes = format_probes_single(&words, is_3d, meta.has_depth);
            tracing::info!(
                rec_s = format_args!("{rec_s:.3}"),
                frame = meta.frame,
                uav = %meta.label,
                size = format_args!("{w}x{h}x{sl}"),
                ambient_state = %amb_summary,
                scan = %after_scan,
                probes = %probes,
                "INDOOR_DIAG_GPU_UAV"
            );
        }
    }
}

fn tick(now: u64) {
    let last = LAST_TICK_MS.load(Ordering::Relaxed);
    if now < last + LOG_TICK_MS
        || LAST_TICK_MS
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }

    harvest_gpu_slots(now);

    let (comp, gfx, skips) = {
        let mut g = global_diag().lock().unwrap_or_else(|e| e.into_inner());
        (
            std::mem::take(&mut g.comp),
            std::mem::take(&mut g.gfx),
            std::mem::take(&mut g.amb_skip_reasons),
        )
    };

    let elapsed_s = elapsed_ms_at(now) as f64 / 1000.0;
    let frame = crate::frame::current();

    if !comp.is_empty() || !skips.is_empty() {
        let mut items: Vec<_> = comp.into_values().collect();
        items.sort_unstable_by(|a, b| {
            (b.1.direct + b.1.indirect)
                .cmp(&(a.1.direct + a.1.indirect))
                .then_with(|| a.0.key.cmp(&b.0.key))
        });
        let mut text = String::new();
        for (i, (info, c)) in items.iter().take(48).enumerate() {
            if i > 0 {
                text.push_str(" | ");
            }
            let _ = write!(
                text,
                "{}[dir={},ind={},grp={}x{}x{}",
                info.key, c.direct, c.indirect, c.last_groups[0], c.last_groups[1], c.last_groups[2]
            );
            if info.ambient_role.is_some() || c.amb_ran > 0 || c.amb_skip > 0 {
                let _ = write!(text, ",amb={}/{}", c.amb_ran, c.amb_ran + c.amb_skip);
            }
            text.push(']');
        }
        let mut skip_list: Vec<_> = skips.into_iter().collect();
        skip_list.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let skip_text: String = skip_list
            .iter()
            .map(|(k, n)| format!("{k}({n})"))
            .collect::<Vec<_>>()
            .join(", ");
        tracing::info!(
            elapsed_s = format_args!("{elapsed_s:.3}"),
            frame,
            total_shaders = items.len(),
            ambient_skips = %skip_text,
            shaders = %text,
            "INDOOR_DIAG_COMPUTE_1S"
        );
    }

    if !gfx.is_empty() {
        let mut items: Vec<_> = gfx.into_values().collect();
        items.sort_unstable_by(|a, b| b.1.draws.cmp(&a.1.draws).then_with(|| a.0.key.cmp(&b.0.key)));
        let mut text = String::new();
        for (i, (info, c)) in items.iter().take(40).enumerate() {
            if i > 0 {
                text.push_str(" | ");
            }
            let _ = write!(text, "{}[draws={},{},rt={}]", info.key, c.draws, info.summary, c.last_targets);
        }
        tracing::info!(
            elapsed_s = format_args!("{elapsed_s:.3}"),
            frame,
            total_pipelines = items.len(),
            pipelines = %text,
            "INDOOR_DIAG_GRAPHICS_1S"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diag_shaders_compile() {
        for defines in [
            "#define DIAG_U32",
            "#define DIAG_F32",
            "#define DIAG_F16",
            "#define DIAG_3D",
            "#define DIAG_U32\n#define NO_DEPTH",
            "#define DIAG_F32\n#define NO_DEPTH",
            "#define DIAG_F16\n#define NO_DEPTH",
        ] {
            crate::host::compile(&format!("{defines}\n{SOURCE_DIAG}"), s!("diag_main"), s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("{defines}: {e}"));
        }
    }
}
