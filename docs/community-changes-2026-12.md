# Community changes merged onto v0.2.0 (December 2026)

This page documents **every change** this branch adds on top of
ReTerryDavis/ReVIctory `main` (`a094f8b`, v0.3.0 and the commits after it on 2026-12-03). It started as a local play build on top of `925ac0a` (the `main`
of 2026-11-30). That build was played on a Ryzen 7 9800X3D + RX 9070 XT +
32 GB PC through 2026-12-01 → 2026-12-03, then merged onto `main` (`631b2ed`)
for this pull request, and brought up to `ea1c570`
([second merge](#second-merge-main-ea1c570)) and to v0.3.0
([third merge](#third-merge-main-ea330ad-v030)) and to `a094f8b`
([fourth merge](#fourth-merge-main-a094f8b)) the same day.

Every commit keeps its original author. Where a change already has its own
pull request upstream, that PR is named, so maintainers can take this branch
whole or pick the pieces apart.

- [Where each change comes from](#where-each-change-comes-from)
- [What changes, by area](#what-changes-by-area)
- [Switches added or whose default changed](#switches-added-or-whose-default-changed)
- [How it was merged onto v0.2.0](#how-it-was-merged-onto-v020)
- [How it was tested](#how-it-was-tested)
- [Known limits](#known-limits)

## Where each change comes from

| Commit(s) | Author | Source | Upstream PR |
|---|---|---|---|
| `09bba5a`, `f8fc7db`, `1208f07`, `66a6880`, `515769c`, `4da6ac7` (plus merges `3200c36`, `2d86459`, `53cb9e1`) | lavand7a | the [grgr3v3g44tm/ReVIctory](https://github.com/grgr3v3g44tm/ReVIctory) fork | none |
| `bfd884d`, `2c3a413`, `d7e703e`, `3ac862f`, `8f045fc` (merge `fd8c65b`) | anonyms | same fork (CI workflow) | none |
| `615c8c5`, `3604aae` | Ecentrix | Ecentrix's fork (cherry-picked) | none |
| `3cfc6b3` | FeelsGoodMan2 | upstream PR | [#3](https://github.com/ReTerryDavis/ReVIctory/pull/3) |
| `86172a8` | luannzin | upstream PR | [#9](https://github.com/ReTerryDavis/ReVIctory/pull/9) |
| `9803a85` | luannzin | upstream PR | [#10](https://github.com/ReTerryDavis/ReVIctory/pull/10) |
| `2ab0495` | SovietBearz0r | upstream PR | [#15](https://github.com/ReTerryDavis/ReVIctory/pull/15) |
| `693db04` | gianlukin2001-ops (co-author adriaespii) | upstream PR | [#26](https://github.com/ReTerryDavis/ReVIctory/pull/26) |
| `7d5bfc2` | staticman256 | upstream PR (added after v0.3.0) | [#24](https://github.com/ReTerryDavis/ReVIctory/pull/24) |
| `e8931a7` | wagney | upstream PR (added after v0.3.0) | [#28](https://github.com/ReTerryDavis/ReVIctory/pull/28) |
| `c32a0e7` (removed in the fourth merge) | oscarrc91 | upstream PR (added after v0.3.0) | [#30](https://github.com/ReTerryDavis/ReVIctory/pull/30) |
| `4c4b75d`, `37e89a2`, `7b6df99`, `328daf8`, `b6a4b79`, `1302a9c`, `1383ce9`, `8c81a59` | Giovanni | this PR (measured on the 9800X3D + RX 9070 XT) | this PR |
| merge commit onto `631b2ed` | Giovanni | this PR (conflict resolution, see below) | this PR |

## What changes, by area

### 1. Indoor lighting and reflections (lavand7a, Ecentrix)

> **Since the [fourth merge](#fourth-merge-main-a094f8b) most of this
> section is gone from the branch.** Upstream's `a094f8b` replaced
> `ambient.rs` with `ambient/` (a stencil interior mask, G-buffer normals,
> RayMiss cleanup at the source), and `main` wins where the two clash. The sky
> leak gates, the log-space sky clamp and `VICTORY_REFLECT_OUTDOORS` lived in
> the old `ambient.rs` and were not carried over. The placed R9G9B9E5 views
> (`f8fc7db`) and the telemetry module remain; the telemetry's stand-in
> sampling is no longer called. The text below describes what the branch had
> before.

The ambient and reflection stand-ins (`crates/victory-gpu/src/ambient.rs`)
let the sky into closed rooms. On AMD this showed up as white speckles,
"frost" on wooden floors under sunlit windows, firefly dots and stippled AO
around doors.

- **Sky leaks** (`09bba5a`, `515769c`): backward reflections indoors are
  gated by how much of the view is lit by sky. Forward reflection rays get a
  projective depth occlusion test. Transparent surfaces over sky depth are
  bounded. The local light gate (`LOCAL_AT`) only counts as open sky where
  sky is actually present (`sky_here`), so a lamp or a sun sliver in a closed
  room cannot pass for outdoor sky.
- **Log-space sky clamp** (`sky_top`): indoors (`lit == 0`), the bound moves
  from the room's light toward the sky probe in log space. A bright daytime
  sky probe seen through a small doorway no longer blows a dark room out to
  white. Outdoors it stays linear, as before.
- **Placed R9G9B9E5 views indoors** (`f8fc7db`): shared-exponent placed views
  used by the indoor light path are resolved instead of left as stand-ins.
- **`VICTORY_REFLECT_OUTDOORS`** (`615c8c5`, Ecentrix): what counts a view as
  "out of doors" for the reflection bound. It was a fixed `1.0`, so sky seen
  through windows counted the room as outdoors.
  - unset or `1`: as before;
  - `0`: the title's own light only;
  - `-1`: never, so the bound applies everywhere.
- **Telemetry** (`1208f07`, `crates/victory-gpu/src/indoor_diag.rs`):
  zero-stall GPU and shader-chain indoor lighting counters behind
  `VICTORY_INDOOR_DIAG`. They are off by default and cost about 20 % when on,
  so they are for diagnosis only.

### 2. Output resolution, FidelityFX and frame generation (lavand7a)

- **Output resolution decoupled from FSR 4** (`66a6880`):
  - `VICTORY_OUTPUT` sets the PC upscaler's output size (default 3840x2160).
  - `scripts/play.ps1` has a new `-Output` argument.
  - At 2560x1440 the 1080p console HUD is no longer oversized, and the GPU
    load is less than half of 4K.
  - v0.3.0 (`33ce87f`) added the same switch upstream, with more sizes,
    ultrawide and its own launcher row. The [third merge](#third-merge-main-ea330ad-v030)
    keeps upstream's version of the output patch and the launcher row; what
    is left of `66a6880` here is `-Output` and its other changes below.
- **Frame generation camera** (`09bba5a`, `crates/victory-gpu/src/framegen.rs`):
  FidelityFX `PrepareV2` now gets the decoded 3D view's camera vectors, a
  non-zero meters scale, and camera-cut detection. Before, it saw a static
  camera.
- **FidelityFX context lifecycle** (`66a6880`, `fidelityfx.rs`,
  `lifecycle.rs`):
  - A context that is no longer live refuses `Configure` instead of reaching
    a freed SDK context.
  - Destruction is deferred until the GPU has finished with the context
    (`VICTORY_FFX_DEFER`, on; `0` turns it off).
  - `VICTORY_FULLSCREEN=1` makes the top-level window go full screen.

### 3. Descriptors and textures

- **Descriptor fault latency** (`09bba5a`, `port_descriptors.rs`): blocks the
  title writes outside a hooked store are queued at once, instead of waiting
  for the fallback scan.
- **Placed copy refresh waits** (`VICTORY_PLACED_OTHERS`): now on by default.
  `0` or `off` turns them off; `2` behaves as before.
- **Keep the old level of detail during swaps** (`VICTORY_KEEP_OTHER`): now
  on by default, held for at most 250 ms (`VICTORY_KEEP_OTHER_MS`). This
  removes the half-transparent stand-in that showed for a frame or more when
  a tree's level of detail changed.
- **Texture uploads in the world** (`66a6880`, `draw.rs`): a pass of the
  heap-texture stage may take 3 ms in a world frame (`VICTORY_TEXTURE_WORLD_MS`,
  `0` as before). The loading budget is kept while fewer than 1,000 draws
  are seen (`VICTORY_TEXTURE_WORLD_DRAWS`). The submissions of a frame now
  wait up to 2 ms in all for uploads already on their way
  (`VICTORY_TEXTURES_LAND_US`, was 1 ms).
- **Bounded placed-view table and idle eviction** (`693db04`, PR #26):
  - Inline placed-view shapes are capped at 262,144.
  - Placed and constant views not used for 1,800 frames are retired in
    slices from `sync_heaps`.
  - Views backed by resources, and samplers, are never evicted.
  - `VICTORY_VIEW_EVICT=0` turns eviction off.
  - This stops the table from growing over long sessions.
- **Deferred texture uploads guarded** (`2ab0495`, PR #15): staging guard,
  retry on partial reads, present-gap ("hitch") logging, a player marker and a
  shader test runner (`scripts/shader-diff.ps1`). The diagnostics are opt-in
  (`VICTORY_PANEL_LOG`), and F4 takes the marker.

### 4. Memory (FeelsGoodMan2, luannzin, Ecentrix)

- **Title memory in 64 MB sections** (`3cfc6b3`, PR #3):
  - A 6.1 GiB pool was one section with all its views in one list. While the
    host rebuilt large pages, the title's mapping calls waited 1–4 ms a page.
  - Sections are now 64 MB (`VICTORY_SECTION_MB`; `0` is one section, as
    before).
  - Allocations up to 256 MB stay whole.
- **Big `XMemAllocDefault` blocks from write-watched memory** (`9803a85`,
  PR #10):
  - With `VICTORY_ALLOC_WATCHED_KB=<n>`, blocks of `n` KiB and more come from
    write-watched memory, so a buffer is no longer compared whole at every
    refresh. Unset: as before.
  - Measured on a Xeon: one 21 MB buffer was compared twice a frame, costing
    11 ms; with the switch, 66–71 ms became 56–59 ms a frame.
- **Ecentrix's RAM/VRAM switches** (`3604aae`):
  - `VICTORY_LIST_LAZY=2`: a host list only at the first call of the next
    recording. Level 1 (a host list at the title's reset) is what upstream
    now does always (see the merge notes).
  - `VICTORY_LIST_IDLE_MOST`: the most host lists kept in the pool (384,
    upstream's bound). The pool's size is logged.
  - `VICTORY_WINDOWS_BAR_PERCENT`: up to what share of the card's budget
    windows go to card memory the CPU maps. The default is 90, upstream's own
    line since v0.2.0.
  - `VICTORY_POOL_REPACK_FROM`: from what share of the budget sparse texture
    blocks are repacked and evacuated (80, as before).
  - `VICTORY_XMA_PRIORITY` (on; `0` turns it off): the XMA decoder thread
    runs at "Pro Audio" MMCSS and time-critical priority. Its rings no longer
    run dry while the frame's threads take every core, which caused the
    occasional choppy sound.
  - Ecentrix's measurement on a 7800X3D + RX 9070 XT + 32 GB: private bytes
    went from 29.3 to 26.1 GB, shared GPU memory from 7.45 to 5.59 GB, and
    fps from 26.4 to 27.8.
- **RX 9070 XT measurements** (`615c8c5`, `docs/perf-rx9070xt.md`): Ecentrix's
  A/B runs on the 7800X3D + 9070 XT, including `VICTORY_INPLACE=1` (23.7 →
  28.5 fps) and `VICTORY_WINDOWS_BAR_MB=3072` (8.6 → 6.2 GB of graphics data
  in RAM, paging gone).

### 5. CPU scheduling (luannzin, lavand7a, Giovanni)

The changes in this section only change thread scheduling and memory
placement, so the image is unchanged.

All of Giovanni's measurements below were taken on a Ryzen 7 9800X3D with SMT
on, at a balcony save, in 7-minute A/B runs (11 s phases), unless noted.

- **Lane priority on processors whose cores are all alike** (`86172a8`,
  PR #9): `cores::ask` returned before registering the thread, so
  `VICTORY_LANE_PRIORITY` did nothing there. Measured on a Xeon E5-2680 v4:
  66.6 ms a frame with it, 72.1 without.
- **RDNA4 / 16-thread pacing** (`f8fc7db`):
  - Lists joined in one submission: up to 96, was 48.
  - `VICTORY_JOIN_BORROW` and `VICTORY_JOIN_BARRIERS_MORE` are on by default.
  - `f8fc7db` also capped the thin translators on processors with 16 logical
    cores or fewer (`VICTORY_THIN_THREADS_FORCE=1` skipped the cap). The
    fork's own merge of upstream `925ac0a` (`53cb9e1`) replaced that with
    upstream's rule, which this branch keeps: half the logical cores, from 6
    to 12, or `VICTORY_THIN_THREADS`. The count is logged.
  - The Fast set uses 16 join parts.
- **Fast set: list translators at above normal priority**
  (`VICTORY_LIST_PRIORITY=1`, `328daf8`), two runs:

  | | Run 1 | Run 2 |
  |---|---|---|
  | Translating threads, ms per frame | 264 → 185 | 245 → 190 |
  | µs per call | 4.77 → 3.57 | 4.56 → 3.61 |
  | Submitted lists late, ms per frame | 549 → 60 | 138 → 29 |
  | Longest list, ms | 32 → 23 | 27 → 22 |
  | The line's wait for untranslated lists, ms per frame | 4.05 → 0.45 | 0.80 → 0.30 |

  Frame time was the same at the 30 fps cap, and the p90 was no worse.
- **Fast set: the submitting thread without a core of its own**
  (`VICTORY_LANE_CORE=0`, `b6a4b79`):
  - With the translators at above normal, keeping the core made the p90
    frame +4.2 and +2.7 ms worse, and the mean +1.8 and +1.2 ms.
  - Upstream has the core on by default since `f8fc7db`. The Fast set turns
    it off; `1` gives it back.
- **Translators at highest** (`VICTORY_LIST_PRIORITY=2`, `1302a9c`, off by
  default; A/B switch `VICTORY_LIST_HIGHEST`): the same priority as the
  title's job workers.
  - Against `=1`, frame time was the same, and the translating threads went
    from 173 → 157 and 210 → 188 ms a frame.
  - Not measured while driving, where translators at highest could take the
    job workers' time. That is why it stays off.
- **Fast set: title buffer copies from 256 KiB in the card's memory**
  (`VICTORY_CARD_BUFFERS_MIN_KB=256`, `1383ce9`), in release builds, 5 minutes
  per run, at a 60 fps cap with the card 97 % busy:
  - fps 32.23 → 33.44 and 31.85 → 33.00, about −1.1 ms a frame;
  - the slowest 10 % of frames 25.8 → 28.0 and 26.0 → 28.4 fps;
  - video memory the same (the card's buffer copies +112 MB).

  v0.2.0's GPU set also uses this value.

### 6. Diagnostics (Giovanni)

These are only active in builds with `--features diagnostics`. Release builds
are unchanged.

- **F4 also writes the frame recorder's trigger** (`4c4b75d`): records a frame
  mid-drive without opening the menu (with `VICTORY_RECORD`).
- **`VICTORY_LAUNCHER_AUTOPLAY=1`** (`37e89a2`): plays with the launcher's kept
  settings and no window, for unattended measurement runs. The caller's own
  `VICTORY_*` variables override `launcher.txt`.
- **The longest list's costliest ops** (`7b6df99`): each translated call's time
  goes to its op, and the translation line names the six costliest ops of the
  longest list.
- **Card stamps by what the other queue held** (`8c81a59`,
  `VICTORY_CARD_SPANS=1`):
  - It counts the compute work sent while drawing work was free to run, and
    the other way round. That is the ceiling a second host queue (async
    compute) could reach.
  - Measured: 1.8–2.1 of 2.3–2.7 ms a frame.

### 7. CI (anonyms, lavand7a)

- `.github/workflows/main.yml`: a **manual** (`workflow_dispatch`) Windows
  build of `victory.exe`, release or diag, uploaded as a 14-day artifact.
  - Its permissions are `contents: read`. It does not run on push or PR, so
    it does not replace or change `ci.yml`.

## Switches added or whose default changed

| Switch | Default | Effect |
|---|---|---|
| `VICTORY_CULL_FLOOR_MB` | `16` | #24: stores below this many MiB of the title heap dropped in the four batch culling programs (`0`: off) |
| `VICTORY_INDOOR_DIAG` | off | Indoor lighting telemetry (diagnosis only, ~20 % cost; its stand-in sampling went with the old `ambient.rs`) |
| `VICTORY_FFX_DEFER` | on | Defer FidelityFX context destruction until the GPU is done |
| `VICTORY_FULLSCREEN` | off | `1`: top-level window full screen |
| `VICTORY_PLACED_OTHERS` | **on** (was off) | Placed copy refresh waits; `0`/`off` off, `2` as before |
| `VICTORY_KEEP_OTHER` / `_MS` | **on** / **250** (was off / 1000) | Keep the old level of detail during swaps |
| `VICTORY_TEXTURES_LAND_US` | **2000** (was 1000) | A frame's wait for uploads on their way |
| `VICTORY_TEXTURE_WORLD_MS` / `_DRAWS` | 3 / 1000 | Heap-texture stage budget in world frames |
| `VICTORY_VIEW_EVICT` | on | Retire idle placed/constant views (PR #26) |
| `VICTORY_PANEL_LOG` | off | Present-gap (hitch) logging (PR #15) |
| `VICTORY_SECTION_MB` | 64 | Section size of large title allocations (PR #3) |
| `VICTORY_ALLOC_WATCHED_KB` | off | Big blocks from write-watched memory (PR #10) |
| `VICTORY_LIST_LAZY` | 0 | `2`: host list at the recording's first call |
| `VICTORY_LIST_IDLE_MOST` | 384 | Host lists kept in the pool |
| `VICTORY_WINDOWS_BAR_PERCENT` | 90 | Share of the budget for CPU-mapped card windows |
| `VICTORY_POOL_REPACK_FROM` | 80 | Share of the budget where sparse blocks are repacked |
| `VICTORY_XMA_PRIORITY` | on | XMA decoder at Pro Audio / time-critical priority |
| `VICTORY_JOIN_LISTS` | **96** (was 48) | Most lists joined in one submission |
| `VICTORY_JOIN_BORROW`, `VICTORY_JOIN_BARRIERS_MORE` | **on** (were off) | Join the other queue's parts / more barriers |
| `VICTORY_LANE_CORE` | **on** (was off); Fast set `0` | The submitting thread's own core |
| `VICTORY_THIN_THREADS` | half the logical cores, 6 to 12 | Thin list translator threads (upstream's switch; `VICTORY_THIN_THREADS_FORCE` from `f8fc7db` is gone) |
| `VICTORY_LIST_PRIORITY` | Fast set `1` | List translators above normal (`2`: highest) |
| `VICTORY_LIST_HIGHEST` | — | A/B switch for `VICTORY_LIST_PRIORITY=2` |
| `VICTORY_CARD_BUFFERS_MIN_KB` | Fast set `256` | Title buffer copies in card memory from 256 KiB |
| `VICTORY_LAUNCHER_AUTOPLAY` | off | Diagnostics builds: play without the launcher window |

## How it was merged onto v0.2.0

`main` moved from `925ac0a` to `631b2ed` while this build was played (v0.2.0,
the packed shader cache, surgical recompilation, AMD pool/lock fixes). The
merge had conflicts in 10 files. Each one keeps both sides, as follows:

| File | Resolution |
|---|---|
| `crates/victory-gpu/src/host.rs` | Upstream's structured `frame detail:` stats line, with lavand7a's world-stage counters (`held to N ms`) added to it. |
| `crates/victory-gpu/src/list/thin.rs` | Upstream's `StateHold` and the diagnostics op timer, side by side. |
| `crates/victory-gpu/src/texture.rs` | Upstream's spared-upload early return, then PR #15's three-argument `claim_upload` (staged guard). |
| `crates/victory-gpu/src/shadow.rs` | Upstream's NVIDIA `capped_mapped_most` was inserted inside `window_mapped_most`'s doc comment; it now sits above it. Ecentrix's `VICTORY_WINDOWS_BAR_PERCENT` replaces the fixed share, with upstream's new 90 % as its default (it was 80 % before v0.2.0). |
| `crates/victory-gpu/src/list.rs` | Upstream made host lists lazy unconditionally, which is Ecentrix's `VICTORY_LIST_LAZY=1`. Upstream's code is kept for the submission and the reset, and Ecentrix's level 1 switch is gone. Level 2 (the host list at the recording's first call) stays as an option. The pool bound is `VICTORY_LIST_IDLE_MOST` with upstream's 384, and upstream's batched retirements are kept. |
| `crates/victory-gpu/src/ambient.rs` | Upstream's corrupted-probe filter (`AMBIENT_FILTER`) and outdoor foliage fix, combined with lavand7a's `sky_top`, the `sky_here` gate and indoor far-sky weighting. Closed rooms (`gs_alpha_sky == 0`) keep lavand7a's behaviour. Outdoors under foliage keeps upstream's. |
| `crates/victory-hle/src/modules/fidelityfx.rs` | Upstream's DLSS provider state and lavand7a's `ContextState`. `ffxConfigure` answers DLSS first, then refuses dead contexts. |
| `apps/victory/src/launcher/choices.rs`, `window.rs` | Upstream's DLSS / DLSS FG choices and lavand7a's Output resolution, together (38 widgets). The upscaler labels show the render and output heights for the chosen output. |
| `scripts/play.ps1` | Upstream's `-DlssFrameGen` / `-DlssFgMult` and lavand7a's `-Output`. |

None of the merge's own changes alter behaviour beyond what each side did on
its own, except the two defaults named above. `VICTORY_WINDOWS_BAR_PERCENT`
follows upstream's 90. `VICTORY_LIST_LAZY=1` is now always the case, as
upstream made it.

### Second merge: main `ea1c570`

`main` gained six commits by zeex64 on 2026-12-03 after the first merge
(`f6c1302`, `4709d1d`, `e69bd17`, `1ee967b`, `b90eeea`, `ea1c570`): hot-path
work, 85+ always-on `VICTORY_*` switches removed, the `victory-dxil` and
`victory-recomp` crates split out, barrier / write-watch / dual-CCD work,
`card_pool` suballocation, and a triple-buffered `ALLOW_TEARING` swap chain
with the Windows 11 EcoQoS opt-out. Merge `9147036`:

| File | Resolution |
|---|---|
| `crates/victory-gpu/src/host.rs` | `e69bd17` moved the `frame detail:` stats block to `host/present.rs`. This branch's only change in it, the world-stage figures on the `heap_buf` line, moved with it. |
| `crates/victory-gpu/src/host.rs` | The `title_queue_peers_wanted` / `title_queue_peer` helpers stay, next to upstream's `mod host_tests`. |

None of the switches this page lists were among those `4709d1d` removed. The
four it removed that used to be off by default (`VICTORY_SHOW_AFTER`,
`VICTORY_INDIRECT_WINDOW`, `VICTORY_CARD_REHASH_RUNS`, `VICTORY_JOIN_COPIES`)
were the ones the launcher already turned on, so behaviour is unchanged.

### Third merge: main `ea330ad` (v0.3.0)

`main` gained six more commits by zeex64 on 2026-12-03 (`33ce87f`,
`1183468`, `b86df54`, `7b1244d`, `3b96b19`, `ea330ad`): save profiles and an
in-game account picker, `VICTORY_OUTPUT` / `VICTORY_ULTRAWIDE` output sizes,
a hard affinity mask for list translators on the second CCD, Present-time
figures on the FPS line, frame recorder / replay fixes, and the indirect
argument clamp back on by default on every card (`1183468`: without it the
water kept stale tiles on an RX 9070 XT). Merge commit below; five files
conflicted. Where the two sides clash, `main` wins; this branch keeps only what sits beside upstream's code:

| File | Resolution |
|---|---|
| `apps/victory/src/launcher/window.rs` | Both sides added an **Output resolution** row. Upstream's (13 sizes, native, ultrawide switch, render-size labels) is kept whole; this branch's row, its `OUTPUTS` table, HUD hints and frame-cap tooltip are dropped. |
| `apps/victory/src/launcher/choices.rs` | Upstream's `output: String` replaces this branch's `output: usize`. Both stored `output=<W>x<H>` in `launcher.txt`, so saved choices carry over. Upstream's four frame caps are kept; this branch's seven (adding 45/90/120) are dropped, and a saved cap not in the list shows as custom. |
| `apps/victory/src/run.rs` | Upstream's `apply_asked(base, size, fsr.is_none())` replaces this branch's `apply_output_only`: with FSR on it patches the same output size and pool check, plus the custom-mode, aspect and pool-size sites a non-stock size needs. `apply_output_only` is removed from `resolution.rs`. |
| `apps/victory/src/fsr_4k.rs` | Upstream's `render_size_for([w, h])` and log line; this branch's tuple version is dropped. |
| `crates/victory-gpu/src/cores.rs` | Both kept: upstream's hard affinity mask for `VICTORY_LIST_OTHER`, and this branch's `VICTORY_LIST_HIGHEST` (priority 2). |

### Three more upstream PRs on top of v0.3.0

Cherry-picked unchanged with `-x`, authors kept, after the third merge. Each
applied without conflicts.

- **[#24](https://github.com/ReTerryDavis/ReVIctory/pull/24), two AMD crash
  fixes** (staticman256, `7d5bfc2`). Found on an RX 9070 XT with FSR 4 and
  frame generation from one `crashes.log` (36 crashed runs):
  - stores below 16 MiB of the title heap are dropped in the four batch
    culling programs, picked by hash (`VICTORY_CULL_FLOOR_MB`, **16 by
    default**, `0` turns it off). Crashes at `title+0x4e9b54a` and nearby.
  - A sampler record found in a heap of views gets a null view instead of a
    sampler (always on). Crashes in `amdxc64.dll`.
  - The first fix stops the symptom; why those programs store there is not
    known yet.
- **[#28](https://github.com/ReTerryDavis/ReVIctory/pull/28)** (wagney,
  `e8931a7`): the packed shader cache's "ready" line moves from info to
  debug, which fixes the `translate_host_wave` test. No change in play.
- **[#30](https://github.com/ReTerryDavis/ReVIctory/pull/30), reflection
  history limiter** (oscarrc91, `c32a0e7`; **removed again in the fourth
  merge**: it extended the old `ambient.rs`, which upstream replaced): `VICTORY_REFLECT_HISTORY_MOST`
  and an F1 → Lighting slider limit overbright packed reflection history
  (white or glowing eyes with RT off). **Off by default** (0).

### Fourth merge: main `a094f8b`

`main` gained three more commits on 2026-12-03 after v0.3.0: staticman256's
raw-twin descriptor move found on an RX 9070 XT (PR #36, `ac47027`),
`fwui` UI scaling for outputs below 4K (`36ea0e5`: at 2560x1440 or
1920x1080 the HUD, menus and map keep their 4K proportions instead of being
1.5x or 2x too big; on by itself whenever `VICTORY_OUTPUT` is below 4K), and
a rewrite of the no-RT stand-in (`a094f8b`: `ambient.rs` became
`ambient/mod.rs`, `hlsl_core.rs`, `hlsl_ext.rs`, with a stencil interior mask,
G-buffer normals and RayMiss cleanup at the source). Three files conflicted;
`main` wins:

| File | Resolution |
|---|---|
| `crates/victory-gpu/src/ambient.rs` | Deleted, as upstream did. This branch's ~700 lines in it (lavand7a's sky leak gates and log-space clamp, Ecentrix's `VICTORY_REFLECT_OUTDOORS`, #30's history limiter) are not carried into `ambient/`. |
| `crates/victory-gpu/src/draw.rs` | `State::ambient` is upstream's. Kept from this branch: frame generation's camera (`09bba5a`: `table_camera(.., feed_framegen)` passes the 3D view's camera to FidelityFX), the world texture-stage budget, and the diagnostics hooks. #30's `Role::History` is removed. The telemetry's stand-in buffers are `None` now. |
| `crates/victory-gpu/src/live.rs`, `overlay/ui.rs` | Upstream's; #30's F1 slider is removed. |
| `crates/victory-gpu/src/ambient/mod.rs` | One change to upstream's file: `CameraFrame` and `camera_frame_from_view`, test-only there, are crate-visible so frame generation can keep using them. |

## How it was tested

**Unit tests and build** (on the merged tree):

- `cargo build --locked --release -p victory` builds.
- `cargo test --locked --no-fail-fast -p victory-gpu -p victory-hle -p victory`:
  - `victory-gpu`: 675 passed, 1 failed, 45 ignored;
  - `victory-hle`: 244 passed;
  - `victory`: 46 unit tests and the integration tests pass, except two.

  The three failures fail the same way on clean `main` (`631b2ed`), so they
  are not caused by this branch:

  | Test | Why it fails on `main` too |
  |---|---|
  | `descriptor::host::tests::views_off_their_elements_get_a_copy_of_their_bytes` | width 65536 where 256 is expected, after v0.2.0's pooled shared buffers |
  | `translate_host_wave::reports_malformed_environment_in_both_translate_modes` | the new `packed shader cache ready` info line on stderr; PRs #27 and #28 address it |
  | `warm_bad::warm_bad_fingerprint_override_again_and_help` | the warm test's `/kept` label; PR #20 addresses it |

**In game, before the merge** (the `925ac0a`-based build: everything above
except upstream's v0.2.0 work):

The test PC was a Ryzen 7 9800X3D (SMT on, 16 threads), an RX 9070 XT,
32 GB of RAM and Windows 11, with FSR 4 Quality into 4K, FSR frame
generation, a 30 fps cap and ray tracing off.

| | 2026-12-02 (build before these changes, ~1 h) | 2026-12-03 (this build, 3 h 08 min) |
|---|---|---|
| Mean fps (cap 30) | 28.1 | 28.4 |
| 1 % low | 17.5 | **20.7** |
| 5 % low | 19.8 | **23.3** |
| Time below 25 fps | 25.9 % | **12.2 %** |
| Time below 20 fps | 5.8 % | **0.8 %** |
| Video memory | — | flat at ~12.3 GB for 3 h |
| Crashes / device removals | — | none; the session ended normally |

The two sessions played different places, so the comparison is not exact.
The controlled A/B numbers are the ones in each section above.

**In game, after the merge** (this branch's release build, with autoplay
enabled for the run only):

- Same PC and settings as above, with the player's launcher switches,
  including `VICTORY_LIST_LAZY=2`, `VICTORY_LIST_IDLE_MOST=128`,
  `VICTORY_ALLOC_WATCHED_KB=1024` and the Fast set.
- The player's own save was loaded through Continue and left standing
  unattended for 7 minutes.
- In the world (69 five-second samples): mean 29.7 fps at the 30 cap,
  minimum 27.8, 5 % low 28.2, CPU preparation 12.8 ms a frame.
- No errors, panics or device removals were logged.
- The host-list pool filled to its bound (128), and idle views were retired
  (#26).
- This run checked stability and pacing only. The image was not compared
  frame by frame.

**After the second merge** (`ea1c570`):

- `cargo build --locked --release -p victory` builds. `cargo test --locked
  --no-fail-fast -p victory-gpu -p victory-hle -p victory -p victory-recomp
  -p victory-dxil`: everything passes except `translate_host_wave` and
  `warm_bad` above, which fail the same way on clean `ea1c570`. The
  `descriptor::host` failure is fixed upstream.
- In game, three unattended 7-minute runs on the player's save, same PC and
  settings:

  | Run | Mean fps | Worst 5 s | 5 % low | Errors |
  |---|---|---|---|---|
  | before the second merge | 29.79 | 24.6 | 28.5 | 0 |
  | after it | 29.72 | 24.6 | 27.9 | 0 |
  | after it, `VICTORY_VRAM_TARGET_PERCENT=85`, `VICTORY_TEXTURE_ROOM_PERCENT=93` | 29.71 | **26.9** | 27.6 | 0 |

  At the 30 fps cap the six upstream commits made no measurable difference.
  The third row is about the player's own settings: see the memory note in
  [Known limits](#known-limits).
- The new swap chain presented with `buffers=3 allow_tearing=true` at 4K,
  through FSR frame generation, with no errors.

## Known limits

- Giovanni's CPU measurements are from one PC (a 9800X3D with SMT on).
  `VICTORY_LANE_CORE=0` and `VICTORY_LIST_PRIORITY=2` were not measured while
  driving.
- `VICTORY_INDOOR_DIAG` costs about 20 % when on. Keep it off outside
  diagnosis.
- PR #26's eviction retires views after 1,800 idle frames (about a minute at
  30 fps). If a place shows wrong or missing textures after being away from
  it, `VICTORY_VIEW_EVICT=0` rules it out.
- The NVIDIA path (v0.2.0, WIP) was not tested with these changes; the test
  PC has an AMD card.
- Memory lines set low on purpose (`VICTORY_VRAM_TARGET_PERCENT=70`,
  `VICTORY_TEXTURE_ROOM_PERCENT=78`, used in an earlier memory study) make
  textures vanish and come back at 4K. The card sits at 77-80 % of its budget
  as soon as the world loads, so new textures wait ("the card has no room for
  more; they wait") and about 120,000 textures were evicted in 7 minutes. The
  defaults (85 and 93) stopped it. Leave both unset unless you are measuring
  memory.
