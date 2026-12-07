# VIX-PC performance report

By **VIX LABS**, 7 December 2026. These are the numbers for the current version: larp with its 288
newer changes merged in, plus VIX-PC's mod menu. They replace the earlier report, which was
from a single 80-minute session on the version before.

## Test PC and settings

| | |
|---|---|
| Graphics card | NVIDIA GeForce RTX 4070, 12 GB |
| Processor | Intel Core i9-13900KF |
| RAM | 16 GB (one stick) |
| Output | 1920x1080, windowed |
| Game settings | Series S (`--console series-s`) |
| Upscaling | NVIDIA DLSS, from 960x544 to 1920x1080 |
| Frame generation | AMD FSR 3.1.6, 2x |
| Ray tracing | on |
| Frame-rate cap | the game's own, 30 |

## The session

**7 December 2026, 2 hours 24 minutes, no crash.** Story play into chapter 2, plus free roam with
the mod menu. The first 14 minutes were the one-time shader preparation after the update (see
below), so the play numbers cover the 2 hours 9 minutes after it.

| | |
|---|---|
| Frame rate (rendered) | **30 fps** in 92% of the reports |
| Slowest 5% of reports | 28.2 fps or better |
| Slowest 1% of reports | 24.6 fps |
| Frame rate on screen | about 60 fps (frame generation, 2x) |
| Freezes over 0.1 s | 39, about one every 3 minutes |
| Longest freeze | 3.1 s, while the world loaded after the title screen |
| Graphics card busy | about 74% typical, 95% at the busiest |
| Graphics card memory | 8.2 GB typical, 9.0 GB at most, of 12 GB |
| Errors | one memory-read warning, once, with nothing visible on screen |

How it was measured: larp writes the frame rate, frame times and card load to its log every
5 seconds. The session gave 1,524 such reports after the title screen.

## First start after an update

When larp changes how it prepares the game's shaders, saved pipelines no longer match and the
first start makes them again. The title screen shows a count and holds input until it is done.

| | |
|---|---|
| Pipelines in the count | 89,702 |
| Kept from earlier runs | 61,656 |
| Loaded from saved copies | 1,572 |
| Made again | 26,474 |
| Time | **about 14 minutes**, once |

The next start loads them from the saved copies and is quick. Before this version, pipelines
were made while you played, which caused hitches the first time new areas and effects showed.

## Totals

| | |
|---|---|
| Time played on VIX-PC (larp-based) | about 12 hours over 8 sessions, 5-7 December 2026 |
| On this version | about 2½ hours |
| Longest session | 2 hours 24 minutes, no crash |
| Story progress | chapter 2 reached |

## Tried and not kept

| Setting | Result |
|---|---|
| Full 1080p render, full textures | A much sharper picture, but the frame rate was no longer steady |
| 77% of 1080p (DLSS ultra quality) | The card 98% busy with its memory full, about 26 fps with stutter |
| Two thirds of 1080p (DLSS quality) | Steadier, but still not a held 30 on an RTX 4070. Back to the default (half size) |
| Frame generation off | A steady 30 on screen. Frame generation is back on for about 60 |
