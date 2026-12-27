# Architect.io

A clean-slate, standalone native Rust floor-plan drafting application built with **Iced 0.14** (`wgpu` GPU-accelerated vector rendering with `tiny-skia` software fallback).

No installer, no web server, no browser runtime — just a single portable Windows executable (`architect-io.exe`).

## Running

Download `architect-io.exe` from the [Releases](https://github.com/BenWatson101/architect.io/releases) page (or build it locally) and double-click it to run.

Projects and preferences are stored locally as self-contained, versioned JSON files under `%LOCALAPPDATA%\ArchitectIO\` with atomic temporary-file writes and automatic debounced persistence (flushed immediately on project exit and window close).

## Building from Source

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release --bin architect-io
```

## Architecture

- **`crates/architect-core`** — Pure, renderer-agnostic Rust domain library:
  - Canonical `f64` meter geometry (`Rect`, `Circle`, `Tri`, axis-aligned `L`) with shape-generic resize handles and exact-when-feasible **Footprint Area Lock** (snap-then-invert, min-clamp amber drift, triangle parallel-edge vertex locus, L-shape proportional area scaling).
  - CAD snapping engine (`Vertex / Midpoint / Center > Alignment > Grid`) with screen-pixel tolerance, adaptive ×5 low-zoom grid coarsening, and `Alt` per-drag bypass.
  - Multi-floor shared footprints (Option B): one canonical `Footprint` with per-floor `Presence` roles (`Room here` vs `Opening to below`), occupied-only area accounting, orphan-opening delete guard, and floor-local back-to-front layer ordering.
  - Floor-aware snapshot undo/redo history, unit-aware formatter/parser (`m`, `cm`, `mm`, `ft+in` with fractional inches), WCAG 2.2 contrast validation, atomic local storage with portable `.arch.json` import/copy, and architectural sheet export (**Multi-Page Vector PDF**, **High-DPI PNG**, and **Vector SVG**) with title blocks and graphic scale bars.
- **`crates/architect-app`** — Native **Iced 0.14** desktop application styled in **The Drafting Desk** design system:
  - Project Register home page with live content-fitted mini-plan Canvas thumbnails, inline create/rename/delete, and portable file import.
  - Infinite edge-to-edge drafting paper canvas with GPU vector rendering, collision-aware 3-line room annotations, live cursor measurement chip, marquee selection, Ctrl+click multi-select, double-click inline rename, and lower-floor alignment trace (`Below`).
  - Full inspector with numeric dimension fields, user-defined project categories, fill palette + pointer-driven HSV custom colour picker with live preview and WCAG hysteresis contrast check, area lock controls, layer ordering, and multi-floor presence management.

## Key Shortcuts

| Shortcut | Action |
|---|---|
| `V` / `R` / `C` / `T` / `L` | Select / Rectangle / Circle (centre-out) / Triangle / L-Room |
| `Ctrl + Click` | Additive / toggle multi-selection |
| `Drag empty canvas` | Marquee select (`Ctrl` to add) |
| `Double-click room` | Rename room inline on canvas |
| `Space + Drag` or Middle drag | Pan infinite canvas |
| `Mouse Wheel` / `F` | Zoom at cursor (5%–800%) / Fit plan (capped at 100%) |
| `Alt` (hold during drag) | Temporarily bypass snapping |
| `Arrows` / `Shift + Arrows` | Nudge selected room(s) 0.10 m / 1.00 m |
| `Ctrl + A` / `Ctrl + D` | Select all on floor / Duplicate anchor room |
| `Delete` / `Backspace` | Remove selected presence(s) from current floor |
| `Ctrl + Z` / `Ctrl + Y` | Undo / Redo (auto-navigates to affected floor) |
| `Ctrl + E` | Export floor plan as Vector PDF (single or all floors), PNG, or SVG |
| `Escape` | Cancel in-flight drag, close popover/modal, or clear selection |
| `?` | Open reference guide |
