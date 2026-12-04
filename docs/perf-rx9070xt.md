# Performance on a Ryzen 7 7800X3D + RX 9070 XT

> Since the merge of upstream `a094f8b` (a rewrite of the no-RT stand-in), `VICTORY_REFLECT_OUTDOORS` is no longer in the code; the measurements below were taken before it.

These are measurements from one PC, taken on 2026-11-30 with ReVIctory 925ac0a and the
`VICTORY_REFLECT_OUTDOORS` patch from this branch.

## The PC

| Part | |
|---|---|
| CPU | AMD Ryzen 7 7800X3D (8 cores, 16 threads) |
| GPU | AMD Radeon RX 9070 XT, 16 GB, Smart Access Memory on |
| RAM | 32 GB |
| OS | Windows 11 Pro |
| Output | 3840×2160, borderless |

## How it was measured

- The diagnostics build (`--profile diag --features diagnostics`) with `scripts\play.ps1`.
- The same save and the same spot each time: outdoors by a strip mall, cars parked nearby.
- No ray tracing.
- Each run lasted 240 s and loaded its own save folder.
- `VICTORY_KEYS=40:Enter` was the only input.
- fps comes from the frame lines of the log. Only in-world frames count (more than 2000 draws).
- "GPU busy" is the card's own share of the frame.
- Memory was sampled every 10 s, from 80 s on:
  - the process's private bytes,
  - its GPU memory counters (dedicated, and shared = graphics data in RAM),
  - available RAM,
  - pages/s.

Base settings in every run:

```
VICTORY_REFLECT_OUTDOORS=-1  VICTORY_AMBIENT=1.6  VICTORY_AMBIENT_AIR=0.25  VICTORY_AMBIENT_ALPHA=0.25
VICTORY_TITLE_QUALITY=volumetricsQuality=1   -Fsr4K balanced -FsrVersion 4
```

## 1080p or 1270p into 4K

| Internal resolution | fps median | slowest 10 % | CPU preparing a frame | GPU busy |
|---|---|---|---|---|
| 2258×1270 (`-Fsr4K balanced`) | 23.1 | 19.3 | 21.6 ms | 66 % |
| 1920×1080 (`-Fsr4K performance`) | 21.8 | 17.6 | 26.9 ms | 73 % |

1080p is not faster. With the defaults the frame is bound by the CPU, not the GPU. The thread
that prepares the card's work needs 20–27 ms a frame, and the card waits on it. Balanced is the
better choice.

## Settings that help

The base row runs without frame generation and without a frame cap
(`VICTORY_FRAME_INTERVAL_MS=0`).

| Run | Added | fps median | slowest 10 % | GPU busy | Graphics data in RAM | Free RAM | "read too early" |
|---|---|---|---|---|---|---|---|
| C0 | nothing | 23.7 | 22.9 | 77 % | 8.6–9.4 GB | 0.5–0.7 GB | 150 |
| C1 | `VICTORY_INPLACE=1` | **28.5** | **26.8** | 97 % | 8.6 GB | 0.8 GB | **0** |
| C2 | `VICTORY_MAP_THREADS=8` | 23.0 | 21.1 | 77 % | 9.1 GB | 0.5 GB | 150 |
| C3 | `VICTORY_WINDOWS_BAR_MB=3072` | 25.9 | 24.2 | 74 % | **7.0 GB** | 3.5 GB | 69 |
| M4 | INPLACE + BAR 3072 + `VICTORY_UP_QUEUE_KEEP_MB=64` | **28.0** | **27.1** | 91 % | **6.2 GB** | 2.1 GB | **0** |
| M2 | M4 + `textureQuality=1` | 29.0 | 28.4 | 94 % | 6.2 GB | 2.6 GB | 0 |
| M5 | M2 with BAR 4096 | 28.7 | 27.8 | 92 % | 6.2 GB | 3.2 GB | 0 |
| M3 | M2 + `VICTORY_PLACED_OTHERS=1` | 27.9 | 27.0 | 91 % | 6.2 GB | 2.3 GB | 0 |

### `VICTORY_INPLACE=1`

- The title's memory is opened as the card's own, so no host copy stands between them.
- The copy work per frame falls, and the card goes from 77 % to 97 % busy. The frame is now
  bound by the GPU instead of the CPU.
- No "read too early" warnings were left. Without it a run logged about 150 of them. Each one is
  a shader reading a host copy before an earlier copy into the same bytes had landed. Moving
  things like nearby cars then use last frame's data. This is the likely cause of nearby cars
  sometimes being drawn wrong.

### `VICTORY_WINDOWS_BAR_MB=3072`

- Windows of title memory go into the card's memory, which the CPU maps through Smart Access
  Memory, instead of into the PC's.
- On 32 GB this is what stops the paging. RAM drops by about 2.4 GB.
- Free RAM goes from about 0.7 GB to about 2 GB. Pages/s drop from 2,000–21,000 to a few hundred.
- Paging is what made the game stutter and the sound crackle.
- 4096 is no better: windows only go to the card while it is under 80 % of its budget.

### Left out

- `VICTORY_MAP_THREADS=8` is slower.
- `VICTORY_PLACED_OTHERS=1` costs about 1 fps. With INPLACE it has nothing left to fix.
- `textureQuality=1` gives nothing measurable on top of BAR. Keep full textures.

## Recommended for this PC

```powershell
scripts\play.ps1 -Exe <game_scarlett_master.exe> -Borderless -Fsr4K balanced -FsrVersion 4 -FrameGen -More @{
  VICTORY_INPLACE='1'; VICTORY_WINDOWS_BAR_MB='3072'; VICTORY_UP_QUEUE_KEEP_MB='64'
  VICTORY_REFLECT_OUTDOORS='-1'; VICTORY_AMBIENT='1.6'; VICTORY_AMBIENT_AIR='0.25'; VICTORY_AMBIENT_ALPHA='0.25'
  VICTORY_TITLE_QUALITY='volumetricsQuality=1' }
```

Measured with these settings and the default 30 fps cap, with frame generation on, over 300 s:

| fps median | slowest 10 % | GPU busy | Private bytes | Graphics data in RAM | Free RAM | Pages/s |
|---|---|---|---|---|---|---|
| **28.9** | **27.7** | 94 % | 28.8 GB | 6.8 GB | 1.6 GB | ~300 |

That is the title's own frame rate, close to the cap. Frame generation doubles what is shown.

## Indoors without ray tracing: `VICTORY_REFLECT_OUTDOORS`

Without ray tracing, the reflection stand-in's "out of doors" gate was fixed at 1. A room whose
windows show the sky counted as out of doors, so its floors reflected the sky: white, speckled
"frost" on wooden floors in sunlit rooms.

The patch in `crates/victory-gpu/src/ambient.rs` makes the gate a switch:

| Value | The view counts as out of doors when |
|---|---|
| unset or `1` | the sky is in the view, or the title's own light says so (as before) |
| `0` | only the title's own light says so |
| `-1` | never: the reflections' bound applies everywhere |

`-1` removes the frost. `VICTORY_AMBIENT=1.6` brightens rooms. `AIR`/`ALPHA` at 0.25 and
`volumetricsQuality=1` weaken the haze and the light shafts through windows. Outdoors with `-1`
has not been checked as carefully yet.
