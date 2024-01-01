# Benchmark Your Friends

![Benchmark Your Friends logo](screenshots/logo_template.png)

# How to use

Download from releases, and run the exe. Don't trust it? The source is here and you can build it yourself. 

**When running, hide and show people's avatars.** That's it. Try to give 5 seconds between hide/show events and keep your menu up and don't run around too much. This tool takes the performance difference that avatar did to your framerate. 

Why all milliseconds? Your computer has 11.1ms to produce a frame to reach 90fps. If an avatar takes 1ms to render (CPU and GPU mostly run at the same time) then you can run 11 of them (and the world) before you dip below 90fps. 

**Installation is done in Settings -> Install.** this makes it start and stop with steamvr. 

There's also some graphing tools and stuff but it's fairly self explanatory. 

## Linux support

Submit a pull request I didn't have time sorry, there's code at least so basically it's all UI stuff if you want a linux port.

## Data notes

Delta Frame is pretty low accuracy data, delta GPU and Delta CPU tend to be better numbers.

# AI Technical Garbage:

## Quick start

Download `benchmark-your-friends-windows.zip` from the
[v0.1-alpha release](https://github.com/raguiragui/benchmark-your-friends/releases/tag/v0.1-alpha),
extract it, and run `benchmark-your-friends.exe`. The GUI auto-starts
recording on launch; close the window to stop. To make it start and
stop with SteamVR, use Settings -> Install in the app.

Or build from source:

```sh
cargo build --release
# target/release/benchmark-your-friends(.exe)
```

```bat
benchmark-your-friends.exe            :: GUI
benchmark-your-friends.exe selftest   :: no headset needed
benchmark-your-friends.exe gui --tab 1 :: start on a tab (0 Record … 6 Settings)
benchmark-your-friends.exe install    :: copy to %USERPROFILE%\benchmark-your-friends, register SteamVR
benchmark-your-friends.exe uninstall
```

## GUI

## UI examples

![Record](screenshots/mainscreen.png)

![Results](screenshots/results_table.png)

![Graphs](screenshots/graph_view.png)

![Logo on graph view](screenshots/logo.png)


* **Record** — live capture, stat cards, color-coded event feed
  (show/hide, join/leave, context), OpenVR status.
* **Results** — every collected avatar, sortable columns, toggleable
  columns, **Export to CSV** (export matches the current view).
  Tiers: HIGH / MEDIUM / LOW / VERY LOW (< 2 pairs).
* **Graphs** — top-10 worst by largest Δ, worst GPU, worst CPU,
  GPU-vs-CPU split. White background, gray error bars, 3-sig-fig
  labels, two-line "User / Avatar" labels.
* **Custom Graph** — same analysis re-ranked: pick Top X, property
  (Δframe/Δgpu/Δcpu/confidence/pairs/sign agreement) and graph type.
* **Details** — per-avatar pairs, steady-state medians, CSV exports.
* **Debug / Settings** — diagnostics; autostart, in-headset overlay
  (off by default), install/uninstall.

Analysis runs on a background thread every 5 s (incremental, pooled
across sessions with per-user watermarks; cache in
`analysis_cache.json`). Analysis is async so the UI never blocks.

## How it measures

Pairs are hide↔show transitions for one user (plus join as
hide→show and leave as show→hide samples, only when the avatar is
shown; avatar switches only on a hide↔show flip). Fixed ±5 s windows
around the boundary, 3 s settle, MAD-trimmed window means (not
medians, which quantize to refresh steps). Pairs are disqualified
if another player is moderated, someone joins/leaves, the world or
camera changes, the avatar switches, a lag spike (≥ 3× window
median) occurs, a window has < 25 frames, or any metric delta is
negative (shown faster than hidden is a pacing artefact).

Confidence 0–100 blends pair count, sign agreement, both toggle
directions, tier, and world-aware SNR (delta vs. that world's
background MAD). See `BENCHMARK_REVIEW.md` for the full assessment.

## Privacy

`session` data is stored locally under
`%USERPROFILE%\benchmark-your-friends\sessions\` and never uploaded.
