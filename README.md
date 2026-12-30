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
  - Canonical `f64` meter geometry (`Rect`, `Circle`, `Tri`, `L`, and **Free-Draw** non-self-intersecting polygons) with rotation handle & 3-click Rotate tool (`45°` & geometry snapping), vertex editing, per-vertex area constraints, wall glueing, and exact-when-feasible **Footprint Area Lock** (snap-then-invert, min-clamp amber drift, bold green locked area display).
  - CAD snapping engine (`Vertex / Midpoint / Center / Intersection > Edge / Extension / Perpendicular / Parallel > Grid`) with screen-pixel tolerance, visible-viewport clipping, single-vertex `Shift + Right-Click` overrides (including **Mid Between 2 Points**), adaptive ×5 low-zoom grid coarsening, `Alt` per-drag bypass, and directional box selection (**Left → Right** window containment vs. **Right → Left** crossing overlap).
  - Per-floor **Annotations** (multi-segment Lines/Arrows with independent end styles, Text notes with snapping geometry-attached leaders + move-text-only handle, Scribble & Highlighter, architectural Symbols with filled/unfilled toggle, and **Imported PDF / PNG / JPG Media** with 2-point real-world scale calibration, transparency, layer ordering, and edge-only selection), supporting `Ctrl + Click` multi-select and `Ctrl + Drag` duplication.
  - Multi-floor shared footprints (Option B): one canonical `Footprint` with per-floor `Presence` roles (`Room here` vs `Opening to below`), occupied-only area accounting, orphan-opening delete guard, and floor-local back-to-front layer ordering.
  - Floor-aware snapshot undo/redo history, unit-aware formatter/parser (`m`, `cm`, `mm`, `ft+in` with fractional inches), 20-step annotative text size, atomic local storage with portable `.arch.json` import/copy, and architectural sheet export (**Multi-Page Vector PDF**, **High-DPI PNG**, and **Vector SVG**) with uniform multi-floor scaling (`Auto 1:5–1:350+` or custom `1:N` with overflow warnings), 22 ANSI/ISO A/ISO B/ARCH PDF sheet presets + custom dimensions/units, and an interactive pan-and-zoom **Export Preview**.
- **`crates/architect-app`** — Native **Iced 0.14** desktop application styled in **The Drafting Desk** design system:
  - Project Register home page with live content-fitted mini-plan Canvas thumbnails, inline create/rename/delete, and portable file import.
  - Infinite edge-to-edge drafting paper canvas with GPU vector rendering, independent Label / Dimensions / Area toggles (global & per-room), 20-step annotative text size (`Aa −/+`), live cursor measurement chip, directional box selection, `Ctrl+Click` multi-select (rooms & annotations), double-click inline rename / Free-Draw vertex edit, and lower-floor alignment trace (`Below`).
  - Full inspector with numeric dimension & rotation fields, user-defined project categories, fill palette + pointer-driven HSV custom colour picker with live preview and WCAG hysteresis contrast check, area lock controls, layer ordering, annotation styling, and multi-floor presence management.

## Key Shortcuts

| Shortcut | Action |
|---|---|
| `V` / `R` / `C` / `T` / `L` / `P` | Select / Rectangle / Circle / Triangle / L-Room / Free-Draw |
| `A` / `X` / `B` / `H` / `S` | Annotate: Line-Arrow / Text / Scribble / Highlighter / Symbol |
| `Ctrl + Click` | Additive / toggle multi-selection (rooms & annotations) |
| `Drag empty canvas` | Left → Right: window select (fully inside) · Right → Left: crossing select (touching) |
| `Double-click room` | Rename room inline (or edit vertices on Free-Draw rooms) |
| `Right-click (vertex edit)` | Insert vertex on edge or remove vertex on Free-Draw room |
| `Space + Drag` or Middle drag | Pan infinite canvas |
| `Mouse Wheel` / `F` | Zoom at cursor (5%–800%) / Fit plan (capped at 100%) |
| `Alt` (hold during drag) | Temporarily bypass snapping |
| `Arrows` / `Shift + Arrows` | Nudge selected room(s) or annotation(s) 0.10 m / 1.00 m |
| `Ctrl + A` / `Ctrl + D` | Select all on floor / Duplicate anchor room |
| `Delete` / `Backspace` | Remove selected annotation(s) or room(s) from current floor |
| `Ctrl + Z` / `Ctrl + Y` | Undo / Redo (also removes last vertex while Free-Drawing) |
| `Ctrl + E` | Export & Preview floor plan as Vector PDF, PNG, or SVG |
| `Escape` | Cancel sketch/drag, exit vertex edit, close modal, or clear selection |
| `?` | Open reference guide |

## Credits

Developed by Angus Lee and Benjamin Watson.
