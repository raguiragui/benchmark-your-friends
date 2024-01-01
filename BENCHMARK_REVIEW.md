# Benchmark review — how it works, what it measures, and whether it holds up

## Pipeline (as implemented in `src/`)

1. **Capture.** `Recorder` polls `IVRCompositor::GetFrameTimings` (029, 192-byte
   stride) in a `VRApplication_Background` OpenVR client (~120 Hz on the
   Deckard) and tails the newest `output_log_*.txt`. No fpsVR needed.
2. **Events.** Log lines are parsed into joined/left, moderation
   (hide/show), world enter/exit, camera toggle, avatar switch, and asset
   events. Display names are resolved to `usr_` ids via join/leave lines.
3. **Pairing.** Consecutive hide↔show intervals for one user become a pair
   at the boundary `b`. Default: fixed ±5 s windows around `b` (show window
   starts after the 3 s settle — frames < 3 s after any event are excluded).
4. **Disqualification.** A pair is dropped if, inside either window
   (±2 s contamination margin):
   - another user is moderated,
   - someone joins/leaves,
   - the world changes (±3 s),
   - the camera toggles,
   - the avatar switches,
   - a frame lag spike occurs (a frame ≥ 3× the window median and ≥ 25 ms),
   - a window has < 25 frames.
   Pairs with a negative frame delta (shown faster than hidden) are also
   discarded as a pacing artefact.
5. **Statistics.** Per pair, per metric (`frame_ms`, `app_gpu_ms`,
   `app_render_ms`): MAD-trimmed medians of hide vs. show, delta =
   show − hide. Per (user, avatar): median of pair deltas, weighted mean,
   sign agreement, h2s/s2h split, error (MAD) and IQR.
6. **Confidence.** Base score from pair count, sign agreement, both
   directions present, tier, and drift; adjusted by world-aware SNR
   (delta vs. the background MAD-sigma of that world segment, measured on
   frames ≥ settle away from any toggle). Incremental analysis pools pairs
   across sessions with per-user watermarks.

## What the data actually is

- `frame_ms`: `m_flClientFrameIntervalMs` (time between `WaitGetPoses` calls).
  Earlier versions used Δsys_time, which is vsync-aligned and quantized to
  exactly one refresh interval (8.333 ms at 120 Hz) — medians tied at 8.33
  even when the app finished early.
- `app_gpu_ms`: app GPU work per frame.
- `app_render_ms`: app CPU render submission time.
These are *medians over 5-second bursts*, not averages over a session.

## Strengths

- Paired design: each delta is A/B within seconds, cancelling slow drift,
  world load, and player-count changes better than session averages.
- Contamination rejection is genuinely good (joins, leaves, camera,
  world changes, other players, spikes, negative deltas).
- MAD trimming makes medians robust to outliers.
- World-aware background sigma is a real improvement: a 1 ms delta in a
  quiet world counts more than in a noisy one.
- Incremental pooling lets evidence accumulate over days.

## Caveats (honest assessment)

- **The unit is the toggle, not the avatar.** Results only exist when a
  player toggles the same avatar ≥ 4-ish times with ≥ ~5 s between
  toggles, in a stable world. Casual play yields few pairs.
- **No randomisation.** Toggles are human-chosen; players tend to hide
  an avatar when it *feels* laggy, biasing deltas upward.
- **The settle + 5 s window is short.** It measures the *initial*
  rendering cost, not sustained compile/shader warm-up (which can take
  10+ s). Long-term cost may differ.
- **Frame delta is weak.** At fixed 120 Hz, frame_ms saturates at the
  refresh interval; GPU/CPU deltas carry most of the signal.
- **Confidence is heuristic**, not a p-value. It blends count, agreement,
  and SNR by hand — useful for ranking, not a statistical guarantee.
- **Single metric per avatar.** Splitting by (user, avatar) is right, but
  the same avatar can still vary with the world and with the player's
  own accessories.

## Verdict

**Useful and reliable as a ranking tool, not as a measurement instrument.**
It correctly answers "which avatars cost the most, and how sure are we?"
— especially via GPU/CPU deltas and the confidence/SNR weighting. Treat
HIGH-confidence rows as real effects, LOW ones as hints. The biggest
improvement would be longer windows (10–15 s) for a few key avatars and
a proper significance test, but within its 5-second paired design this
is about as trustworthy as passive observation can get.
