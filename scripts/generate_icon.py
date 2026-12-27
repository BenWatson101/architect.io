"""
Architect.io — Reproducible Mathematical Icon Asset Generator.

Generates the "Monolith Plan" desktop icon strictly from analytical geometry
(no external art assets or AI image generation):
  - crates/architect-app/assets/architect-io.ico   (16, 24, 32, 48, 64, 128 DIB + 256 PNG)
  - crates/architect-app/assets/icon-64.png        (64x64 RGBA window/taskbar icon)
  - crates/architect-app/assets/architect-io.svg   (infinite-DPI vector UI brand icon)
"""

from __future__ import annotations

import io
import math
import os
import struct
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter

S = 1024


def hex_rgb(h: str) -> tuple[int, int, int]:
    h = h.lstrip("#")
    return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16))


def lerp_rgb(
    c1: tuple[int, int, int], c2: tuple[int, int, int], t: float
) -> tuple[int, int, int]:
    t = max(0.0, min(1.0, t))
    return (
        int(round(c1[0] + (c2[0] - c1[0]) * t)),
        int(round(c1[1] + (c2[1] - c1[1]) * t)),
        int(round(c1[2] + (c2[2] - c1[2]) * t)),
    )


def make_linear_gradient(size: int, c1_hex: str, c2_hex: str, angle_deg: float) -> Image.Image:
    c1, c2 = hex_rgb(c1_hex), hex_rgb(c2_hex)
    diag = int(math.ceil(size * 1.45))
    strip = Image.new("RGB", (diag, 1))
    px = strip.load()
    for x in range(diag):
        px[x, 0] = lerp_rgb(c1, c2, x / max(1, diag - 1))
    grad = strip.resize((diag, diag), Image.Resampling.NEAREST)
    rot = grad.rotate(-angle_deg, resample=Image.Resampling.BILINEAR, expand=False)
    off = (diag - size) // 2
    return rot.crop((off, off, off + size, off + size))


def make_multi_gradient(
    size: int, stops: list[tuple[float, str]], angle_deg: float
) -> Image.Image:
    diag = int(math.ceil(size * 1.45))
    strip = Image.new("RGB", (diag, 1))
    px = strip.load()
    rgb_stops = [(p, hex_rgb(h)) for p, h in stops]
    for x in range(diag):
        t = x / max(1, diag - 1)
        col = rgb_stops[-1][1]
        for i in range(len(rgb_stops) - 1):
            p0, c0 = rgb_stops[i]
            p1, c1 = rgb_stops[i + 1]
            if t <= p1 or i == len(rgb_stops) - 2:
                local = 0.0 if p1 <= p0 else (t - p0) / (p1 - p0)
                col = lerp_rgb(c0, c1, local)
                break
        px[x, 0] = col
    grad = strip.resize((diag, diag), Image.Resampling.NEAREST)
    rot = grad.rotate(-angle_deg, resample=Image.Resampling.BILINEAR, expand=False)
    off = (diag - size) // 2
    return rot.crop((off, off, off + size, off + size))


def mask_polygon(size: int, pts: list[tuple[float, float]]) -> Image.Image:
    m = Image.new("L", (size, size), 0)
    ImageDraw.Draw(m).polygon(pts, fill=255)
    return m


def mask_rounded_rect(size: int, box: list[int], radius: int) -> Image.Image:
    m = Image.new("L", (size, size), 0)
    ImageDraw.Draw(m).rounded_rectangle(box, radius=radius, fill=255)
    return m


def mask_intersect(m1: Image.Image, m2: Image.Image) -> Image.Image:
    out = Image.new("L", m1.size, 0)
    a, b, c = m1.load(), m2.load(), out.load()
    w, h = m1.size
    for y in range(h):
        for x in range(w):
            va, vb = a[x, y], b[x, y]
            if va and vb:
                c[x, y] = (va * vb) // 255
    return out


def superellipse_points(
    cx: float, cy: float, rx: float, ry: float, n: float = 5.2, steps: int = 300
) -> list[tuple[float, float]]:
    pts = []
    exp = 2.0 / n
    for i in range(steps):
        theta = 2.0 * math.pi * i / steps
        ct, st = math.cos(theta), math.sin(theta)
        pts.append(
            (
                cx + rx * math.copysign(abs(ct) ** exp, ct),
                cy + ry * math.copysign(abs(st) ** exp, st),
            )
        )
    return pts


def annulus_arc_polygon(
    cx: float,
    cy: float,
    r_mid: float,
    thickness: float,
    deg_start: float,
    deg_end: float,
    steps: int = 96,
) -> list[tuple[float, float]]:
    r_out = r_mid + thickness * 0.5
    r_in = max(0.0, r_mid - thickness * 0.5)
    outer = []
    inner = []
    for i in range(steps + 1):
        a = math.radians(deg_start + (deg_end - deg_start) * i / steps)
        ca, sa = math.cos(a), math.sin(a)
        outer.append((cx + r_out * ca, cy + r_out * sa))
        inner.append((cx + r_in * ca, cy + r_in * sa))
    inner.reverse()
    return outer + inner


def composite_masked_gradient(
    canvas: Image.Image, mask: Image.Image, grad: Image.Image, opacity: float = 1.0
) -> None:
    if opacity < 1.0:
        mask = mask.point(lambda v: int(v * opacity))
    layer = grad.convert("RGBA")
    layer.putalpha(mask)
    canvas.alpha_composite(layer)


def composite_shadow_clipped(
    canvas: Image.Image,
    caster_mask: Image.Image,
    receiver_mask: Image.Image,
    offset: tuple[int, int] = (0, 18),
    blur: float = 30.0,
    alpha: float = 0.55,
) -> None:
    shifted = Image.new("L", caster_mask.size, 0)
    shifted.paste(caster_mask, offset)
    blurred = shifted.filter(ImageFilter.GaussianBlur(blur))
    bpx, rpx = blurred.load(), receiver_mask.load()
    out_m = Image.new("L", caster_mask.size, 0)
    opx = out_m.load()
    w, h = caster_mask.size
    for y in range(h):
        for x in range(w):
            rv = rpx[x, y]
            if rv:
                bv = bpx[x, y]
                if bv:
                    opx[x, y] = int((bv * rv * alpha) / 255.0)
    shad = Image.new("RGBA", canvas.size, (5, 10, 18, 255))
    shad.putalpha(out_m)
    canvas.alpha_composite(shad)


def draw_bevel_edge(
    canvas: Image.Image,
    pts: list[tuple[float, float]],
    width: int,
    rgba: tuple[int, int, int, int],
    clip_mask: Image.Image | None = None,
) -> None:
    layer = Image.new("RGBA", canvas.size, (0, 0, 0, 0))
    ImageDraw.Draw(layer).line(pts, fill=rgba, width=width, joint="curve")
    if clip_mask is not None:
        r, g, b, a = layer.split()
        a = mask_intersect(a, clip_mask)
        layer = Image.merge("RGBA", (r, g, b, a))
    canvas.alpha_composite(layer)


def render_monolith_master() -> Image.Image:
    """Render the 1024x1024 supersampled Option 2 ('Monolith Plan') master."""
    canvas = Image.new("RGBA", (S, S), (0, 0, 0, 0))

    outer_pts = superellipse_points(512, 512, 448, 448, n=5.2, steps=300)
    outer_m = mask_polygon(S, outer_pts)

    # Radiant multi-plane geometric frame
    base_g = make_multi_gradient(S, [(0.0, "#06B6D4"), (0.45, "#2563EB"), (1.0, "#4F46E5")], 40)
    composite_masked_gradient(canvas, outer_m, base_g)

    s1 = mask_intersect(mask_polygon(S, [(0, 0), (720, 0), (420, 560), (0, 660)]), outer_m)
    composite_masked_gradient(canvas, s1, make_linear_gradient(S, "#2DD4BF", "#0284C7", 130))

    s2 = mask_intersect(mask_polygon(S, [(1024, 340), (1024, 1024), (240, 1024), (560, 560)]), outer_m)
    composite_masked_gradient(
        canvas, s2, make_multi_gradient(S, [(0.0, "#FB923C"), (0.55, "#F59E0B"), (1.0, "#EA580C")], 45)
    )
    draw_bevel_edge(canvas, outer_pts + [outer_pts[0]], width=10, rgba=(255, 255, 255, 72), clip_mask=outer_m)

    # Centered obsidian core square
    core_box = [196, 196, 828, 828]
    core_m = mask_rounded_rect(S, core_box, radius=74)
    composite_shadow_clipped(canvas, core_m, outer_m, offset=(0, 18), blur=30, alpha=0.55)
    composite_masked_gradient(canvas, core_m, make_linear_gradient(S, "#181D26", "#0D1117", 135))

    core_border = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    ImageDraw.Draw(core_border).rounded_rectangle(core_box, radius=74, outline=(255, 255, 255, 30), width=4)
    canvas.alpha_composite(core_border)

    # Crisp architectural floor-plan mark with exact parametric annulus door-swing arc
    mark = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    md = ImageDraw.Draw(mark)
    ivory = (247, 246, 241, 255)
    cyan = (56, 189, 248, 255)
    amber = (245, 158, 11, 255)

    w_thick = 46
    md.rectangle([302, 296, 722, 296 + w_thick], fill=ivory)              # Top wall
    md.rectangle([302, 296, 302 + w_thick, 648], fill=ivory)              # Left wall
    md.rectangle([722 - w_thick, 296, 722, 466], fill=ivory)              # Upper-right stub
    md.rectangle([302, 648 - w_thick, 496, 648], fill=ivory)              # Bottom-left stub

    hx, hy, r_door = 496.0, 625.0, 180.0
    md.rectangle([int(hx - 14), int(hy - r_door - 12), int(hx + 14), int(hy + 14)], fill=cyan)
    arc_poly = annulus_arc_polygon(hx, hy, r_door, 26.0, 270.0, 360.0, steps=96)
    md.polygon(arc_poly, fill=cyan)
    jx, jy = int(hx + r_door), int(hy)
    md.ellipse([jx - 13, jy - 13, jx + 13, jy + 13], fill=cyan)

    md.rounded_rectangle([396, 390, 470, 464], radius=12, fill=amber)
    md.rounded_rectangle([302, 710, 536, 744], radius=14, fill=ivory)

    canvas.alpha_composite(mark)
    return canvas


def encode_dib_ico_entry(img: Image.Image) -> bytes:
    """Encode an RGBA image as a 32-bit BGRA BMP DIB + 1-bpp AND mask for Windows ICO."""
    rgba = img.convert("RGBA")
    w, h = rgba.size
    px = rgba.load()

    xor_rows = bytearray()
    and_row_bytes = ((w + 31) // 32) * 4
    and_rows = bytearray()

    for y in range(h - 1, -1, -1):
        row_and = bytearray(and_row_bytes)
        for x in range(w):
            r, g, b, a = px[x, y]
            xor_rows.extend((b, g, r, a))
            if a == 0:
                row_and[x >> 3] |= 0x80 >> (x & 7)
        and_rows.extend(row_and)

    image_bytes = len(xor_rows) + len(and_rows)
    header = struct.pack(
        "<IiiHHIIiiII",
        40,           # biSize
        w,            # biWidth
        h * 2,        # biHeight (XOR + AND)
        1,            # biPlanes
        32,           # biBitCount
        0,            # biCompression (BI_RGB)
        image_bytes,  # biSizeImage
        0,            # biXPelsPerMeter
        0,            # biYPelsPerMeter
        0,            # biClrUsed
        0,            # biClrImportant
    )
    return header + bytes(xor_rows) + bytes(and_rows)


def encode_png_bytes(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    img.convert("RGBA").save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def save_windows_ico(master: Image.Image, out_path: Path) -> None:
    """
    Write a standards-compliant multi-resolution Windows .ico:
      - 16, 24, 32, 48, 64, 128 px stored as 32-bit BGRA DIB (universal rc.exe & shell support)
      - 256 px stored as PNG-compressed RGBA (Vista+ / Windows 10 & 11 standard)
    """
    sizes = [16, 24, 32, 48, 64, 128, 256]
    frames: list[tuple[int, bytes]] = []
    for sz in sizes:
        resized = master.resize((sz, sz), Image.Resampling.LANCZOS)
        payload = encode_png_bytes(resized) if sz >= 256 else encode_dib_ico_entry(resized)
        frames.append((sz, payload))

    header = struct.pack("<HHH", 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    directory = bytearray()
    blobs = bytearray()

    for sz, payload in frames:
        dim_byte = 0 if sz >= 256 else sz
        directory.extend(
            struct.pack("<BBBBHHII", dim_byte, dim_byte, 0, 0, 1, 32, len(payload), offset)
        )
        blobs.extend(payload)
        offset += len(payload)

    out_path.write_bytes(header + bytes(directory) + bytes(blobs))


def svg_gradient_endpoints(angle_deg: float) -> tuple[float, float, float, float]:
    """Match PIL make_linear_gradient(size=1024, angle_deg) span in userSpaceOnUse."""
    half = 1024.0 * 1.45 * 0.5
    rad = math.radians(angle_deg)
    dx = math.cos(rad) * half
    dy = math.sin(rad) * half
    return (512.0 - dx, 512.0 - dy, 512.0 + dx, 512.0 + dy)


def build_svg_source() -> str:
    """Emit an exact analytical SVG counterpart of Option 2 for HiDPI UI rendering."""
    outer_pts = superellipse_points(512, 512, 448, 448, n=5.2, steps=160)
    outer_d = (
        "M "
        + " L ".join(f"{x:.1f} {y:.1f}" for x, y in outer_pts)
        + " Z"
    )
    arc_pts = annulus_arc_polygon(496.0, 625.0, 180.0, 26.0, 270.0, 360.0, steps=64)
    arc_d = (
        "M "
        + " L ".join(f"{x:.1f} {y:.1f}" for x, y in arc_pts)
        + " Z"
    )

    bx1, by1, bx2, by2 = svg_gradient_endpoints(40.0)
    s1x1, s1y1, s1x2, s1y2 = svg_gradient_endpoints(130.0)
    s2x1, s2y1, s2x2, s2y2 = svg_gradient_endpoints(45.0)
    cx1, cy1, cx2, cy2 = svg_gradient_endpoints(135.0)

    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
  <defs>
    <clipPath id="outer-clip">
      <path d="{outer_d}"/>
    </clipPath>
    <linearGradient id="g-base" gradientUnits="userSpaceOnUse" x1="{bx1:.1f}" y1="{by1:.1f}" x2="{bx2:.1f}" y2="{by2:.1f}">
      <stop offset="0%" stop-color="#06B6D4"/>
      <stop offset="45%" stop-color="#2563EB"/>
      <stop offset="100%" stop-color="#4F46E5"/>
    </linearGradient>
    <linearGradient id="g-s1" gradientUnits="userSpaceOnUse" x1="{s1x1:.1f}" y1="{s1y1:.1f}" x2="{s1x2:.1f}" y2="{s1y2:.1f}">
      <stop offset="0%" stop-color="#2DD4BF"/>
      <stop offset="100%" stop-color="#0284C7"/>
    </linearGradient>
    <linearGradient id="g-s2" gradientUnits="userSpaceOnUse" x1="{s2x1:.1f}" y1="{s2y1:.1f}" x2="{s2x2:.1f}" y2="{s2y2:.1f}">
      <stop offset="0%" stop-color="#FB923C"/>
      <stop offset="55%" stop-color="#F59E0B"/>
      <stop offset="100%" stop-color="#EA580C"/>
    </linearGradient>
    <linearGradient id="g-core" gradientUnits="userSpaceOnUse" x1="{cx1:.1f}" y1="{cy1:.1f}" x2="{cx2:.1f}" y2="{cy2:.1f}">
      <stop offset="0%" stop-color="#181D26"/>
      <stop offset="100%" stop-color="#0D1117"/>
    </linearGradient>
    <filter id="core-shadow" x="-15%" y="-15%" width="130%" height="130%">
      <feGaussianBlur in="SourceAlpha" stdDeviation="24"/>
      <feOffset dx="0" dy="18"/>
      <feColorMatrix type="matrix" values="0 0 0 0 0.02  0 0 0 0 0.04  0 0 0 0 0.07  0 0 0 0.55 0"/>
      <feMerge>
        <feMergeNode/>
        <feMergeNode in="SourceGraphic"/>
      </feMerge>
    </filter>
  </defs>

  <g clip-path="url(#outer-clip)">
    <rect x="0" y="0" width="1024" height="1024" fill="url(#g-base)"/>
    <polygon points="0,0 720,0 420,560 0,660" fill="url(#g-s1)"/>
    <polygon points="1024,340 1024,1024 240,1024 560,560" fill="url(#g-s2)"/>
    <path d="{outer_d}" fill="none" stroke="#FFFFFF" stroke-opacity="0.28" stroke-width="10"/>
    <rect x="196" y="196" width="632" height="632" rx="74" ry="74" fill="url(#g-core)" filter="url(#core-shadow)"/>
  </g>

  <rect x="196" y="196" width="632" height="632" rx="74" ry="74" fill="none" stroke="#FFFFFF" stroke-opacity="0.12" stroke-width="4"/>

  <g fill="#F7F6F1">
    <rect x="302" y="296" width="420" height="46"/>
    <rect x="302" y="296" width="46" height="352"/>
    <rect x="676" y="296" width="46" height="170"/>
    <rect x="302" y="602" width="194" height="46"/>
    <rect x="302" y="710" width="234" height="34" rx="14" ry="14"/>
  </g>

  <g fill="#38BDF8">
    <rect x="482" y="433" width="28" height="206"/>
    <path d="{arc_d}"/>
    <circle cx="676" cy="625" r="13"/>
  </g>

  <rect x="396" y="390" width="74" height="74" rx="12" ry="12" fill="#F59E0B"/>
</svg>
'''


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    assets_dir = repo_root / "crates" / "architect-app" / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)

    master = render_monolith_master()

    ico_path = assets_dir / "architect-io.ico"
    save_windows_ico(master, ico_path)

    png64_path = assets_dir / "icon-64.png"
    master.resize((64, 64), Image.Resampling.LANCZOS).save(png64_path, format="PNG", optimize=True)

    svg_path = assets_dir / "architect-io.svg"
    svg_path.write_text(build_svg_source(), encoding="utf-8")

    print(f"WROTE {ico_path} ({os.path.getsize(ico_path)} bytes)")
    print(f"WROTE {png64_path} ({os.path.getsize(png64_path)} bytes)")
    print(f"WROTE {svg_path} ({os.path.getsize(svg_path)} bytes)")


if __name__ == "__main__":
    main()
