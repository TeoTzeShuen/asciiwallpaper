# Handoff: asciiwallpaper

**Last updated:** 2026-11-28 on TS-Desktop (branch `main`, last commit: the publish commit after `885b26a`)

## Goal
A native Windows live wallpaper (Rust + Direct3D 11, behind the desktop icons) that draws ASCII
scenes far more cheaply than Wallpaper Engine's web wallpapers. Design work is ongoing; the engine
side is in good shape and was just through a profiled performance pass.

## State now
- Works, verified on this machine (Windows 11 26300, 2x 1920x1080, NVIDIA):
  - Desktop embedding (24H2+ Progman layout), clean exit restores the wallpaper.
  - Scenes: big-digit clock, spinning shaded sphere, photo scene (`--scene photo`, `--photo NAME|PATH`,
    photo folder default the nearest `refimage/` above the exe; settings: Photo list, Folder...,
    Rescan, Photo place, Photo look), frame-file animations (`--anim`, ANSI colours).
  - Layouts span / mirror / one monitor; per-cell colours, background colour, fps 1-30; glyph size
    0.01-1 and a separate text size for the usage overlay (JSON URL, fetched every 60 s).
  - Tray icon -> settings window; Apply is live and saves `%APPDATA%\asciiwallpaper\config.json`.
- Performance pass merged 2026-11-28 (8 commits `0ae974b..6e49e86`). Measured in CPU cycles
  (process CPU *time* badly under-counts this app). Baseline -> now, Mcycles/s:
  owner's photo setup 82 -> 54 (about 1.5% of a core), still photo 84 -> 1.6, sphere 0.25 55 -> 26,
  sphere 0.05 188 -> 50, photo 0.05 343 -> 195, anim 35 -> 25, clock 3.1 -> 2.3. Resident set
  about 4-10 MB; private ~56 MB is the NVIDIA driver floor. What changed:
  - Still photo / one-frame anim draw once; usage text re-uploaded only when the feed changes;
    monitor layout re-read on WM_DISPLAYCHANGE / WM_SETTINGCHANGE (+ 2 s poll fallback).
  - Photo: wind noise hoisted to a 4x4 lattice per frame, skipped when wind is 0.
  - Sphere: precomputed surface table + per-cell cache (0.4% of sphere cells differ by one glyph
    step from the old per-cell noise; colours by at most 1/255).
  - Glyph packed into the colour texture's alpha; shader skips blank cells.
  - No timer at all while the display is off or the session is locked; no fetches while paused.
  - Photo frees its full-res pixels after fitting; flat anim frames; text layer has no bg buffer.
  - Mirror: identical screens copy the rendered back buffer (not exercised here: the two monitors
    have different taskbar heights).
  - Shaders precompiled by build.rs with fxc.exe (cell sizes in a constant buffer); no
    d3dcompiler_47.dll at runtime; COM initialised only when a picker opens.
- Nothing uncommitted. Not synced: `target/` (rebuild with cargo).
- Published as a public GitHub repo on 2026-11-28 (remote `origin`, branch `main`), MIT license.
  `refimage/` (the owner's photos) is git-ignored and was stripped from all of `main`'s history
  before publishing, so commit hashes changed; the photos stay on disk in the synced folder.
  Local-only leftovers holding the old history (never push them): tag
  `backup/pre-photo-removal`, `refs/original/` from filter-branch, and the Orca worktree branch
  `teotzeshuen/perf`. Delete them once happy.

## Open / next
1. Step 9, photo lookup-table experiment (agreed with the owner, not started; ~30-40 min, do it
   directly rather than delegate). The per-cell `powf(0.7)` (+ `round`) in `Photo::draw` is the
   main remaining per-cell cost after step 2. Try two variants against the current code:
   (a) a plain table: a 4096-entry one was tried in step 2 and gave 24 glyph diffs (0.013%) and
   879 colour diffs (0.49%) on a 600x300 frame; the size of the colour diffs and the savings were
   never measured; (b) an exact variant: glyph from 8 precomputed brightness thresholds
   (k rounds to one of 9 ramp steps, so invert the curve at the 8 midpoints), colour gain from a
   linearly interpolated table. Report: % of cells whose glyph/colour differs and the max colour
   difference (temporary test, not committed), and Mcycles/s on photo-owner and photo-0.05 with
   3+ interleaved runs per build (single runs are bimodal, see below). Estimate before measuring:
   a few % at glyph 0.25, maybe 10-20% at 0.05. Keep it only if it saves and is exact or the owner
   accepts the diff.
2. Owner's call: should the big-digit clock follow Text size or keep following Glyph size?
3. More design work (owner drives): scenes, colours, sphere light angle; photo look constants at
   the top of `src/photo.rs`.
4. Untested: real screen lock / display power-off / monitor hotplug (simulated or code-read only),
   mirror copy path, pre-24H2 WorkerW path, real tray click, picker dialogs, live resolution change.
5. Known limits: Explorer restart exits the program; pause is global across monitors; display
   scaling changes need a restart; non-ASCII in animations shows `?`.

## Decisions and gotchas
- Native app, not a Wallpaper Engine web wallpaper: Chromium costs hundreds of MB.
- Profiling: measure with `QueryProcessCycleTime`, not `TotalProcessorTime` (15.6 ms tick charging
  reads 0% or 14% for the same scene). The usage fetch every 60 s makes single 20 s samples
  bimodal (~51 vs ~58 Mcycles/s for the photo); compare 3+ interleaved runs. The profiling script
  used in the pass lived in a temp folder and is not in the repo.
- Rejected in the pass: keeping the WinHTTP session open between fetches (+1 MB working set for one
  TLS handshake a minute); pausing behind maximized windows (would wrongly pause behind translucent
  windows); replacing serde_json (binary size only).
- Glyph scaling: one full-size atlas + mips; GDI tiny fonts were tried and dropped.
- Testing on this machine: the owner uses the app, so back up `config.json` before any test that
  presses Apply. Only one copy runs at a time: a second launch opens the first one's settings, and
  `--quit` stops whichever copy is running. Use `--preview` to see output over windows.
- Agent shells in Orca run on an isolated desktop where the wallpaper exits at once; run the app
  from an Orca terminal (interactive desktop) instead.
- Python patch scripts: no Windows paths with `\a`, `\r` in normal strings. PowerShell P/Invoke:
  pass `[NullString]::Value`, not `$null`; PowerShell variables are case-insensitive (`$p` = `$P`).

## Run and test
- Build: `cargo build --release` (needs the Windows SDK's `fxc.exe`; build.rs finds the newest under
  `C:\Program Files (x86)\Windows Kits\10\bin\<ver>\x64`). Check: `cargo clippy --release`, no warnings.
- Run: `target\release\asciiwallpaper.exe` (saved settings; flags override for one run).
- Debug logs: `cargo run -- <flags>` or the exe with `--console`. Stop: `--quit` or Quit in settings.
- Convert video/GIF to frames: `python tools/video2ascii.py in.mp4 frames --color` (needs ffmpeg).

## Pointers
- `src/main.rs`: startup, render loop (cadence, timers, dormancy), embedding, applying settings.
- `src/render.rs` + `src/shader.hlsl`: D3D11, atlas/mips, constant buffer, scene + text layers.
- `src/scene.rs`: clock, sphere (surface table), usage overlay. `src/photo.rs`: photo scene.
- `src/anim.rs`: frame files and ANSI parsing. `src/config.rs`: settings, flags, autostart.
- `src/ui.rs`: tray, settings window, display/lock notifications. `src/data.rs`: WinHTTP fetch.
- `build.rs`: manifest + shader compile. `README.md`: project goal, features, benchmark table
  (update it when costs change) and docs for every flag.
