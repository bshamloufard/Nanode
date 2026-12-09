#!/usr/bin/env python3
"""The Nanode mark: three slabs locked through one point, a knot (node is from the Latin nodus).

This file is the mark. It holds the geometry and the colour, and writes every file made from them:

    docs/brand/nanode-mark.svg         the mark alone
    docs/brand/nanode-mark-mono.svg    the mark alone, in greys
    docs/brand/app-icon-{light,dark,tinted}.svg
    docs/brand/nanode-mark.png
    ios/App/Resources/Assets.xcassets/AppIcon.appiconset/AppIcon-{Light,Dark,Tinted}.png

Run it to rebuild them all: python3 docs/brand/mark.py. It needs numpy, shapely and Pillow, and Google Chrome to
turn the SVGs into PNGs (pass --svg-only to skip that).

How it is drawn. Each slab is a box. The eye looks down the (1,1,1) diagonal, so every face it sees points along
+x, +y or +z. The colour is one hue in three values: a face that looks up runs from the bright value to the pale
one along its longer side, a face that looks left runs from the deep value to the bright one, and a face that
looks right is the deep value, flat. No face has an outline, and only the outer corners of the whole mark are rounded.
"""
import itertools
import pathlib
import subprocess
import sys

import numpy as np
from shapely.geometry import Polygon
from shapely.ops import unary_union

# ---- the design ------------------------------------------------------------------------------------------------

REACH, HALF_WIDTH, HALF_THICK = 0.8, 0.56, 0.2   # a slab runs from -HALF_THICK out to REACH
BLUE = {"pale": "#DCEEFF", "bright": "#AAD2FD", "deep": "#5285F8"}
MONO = {"pale": "#FFFFFF", "bright": "#C4C4C4", "deep": "#6E6E6E"}
EASE = 1.7            # how soon the left faces leave the deep value
CORNER = 0.032        # outer corner radius, as a share of the mark's size
ICON_FILL = 0.64      # the mark's size on a 1024 icon canvas
CANVAS = 1024

RIGHT = np.array([1.0, -1.0, 0.0]) / np.sqrt(2)
DOWN = -np.array([-1.0, -1.0, 2.0]) / np.sqrt(6)


def slabs():
    """three boxes (low corner, high corner): each reaches out along one axis, is wide on the next, thin on the third"""
    out = []
    for out_, wide in ((1, 0), (2, 1), (0, 2)):
        lo, hi = np.full(3, -HALF_THICK), np.full(3, HALF_THICK)
        hi[out_] = REACH
        lo[wide], hi[wide] = -HALF_WIDTH, HALF_WIDTH
        out.append((lo, hi))
    return out


# ---- geometry: which part of which face the eye sees -----------------------------------------------------------

def project(p):
    p = np.asarray(p, float)
    return np.array([p @ RIGHT, p @ DOWN])


def quad(lo, hi, axis):
    """the face of the box lo..hi that points along +axis, on the page"""
    a, b = [k for k in range(3) if k != axis]
    pts = []
    for sa, sb in ((0, 0), (1, 0), (1, 1), (0, 1)):
        p = np.array(hi, float)
        p[a] = hi[a] if sa else lo[a]
        p[b] = hi[b] if sb else lo[b]
        pts.append(project(p))
    return Polygon(pts)


def visible_faces(boxes):
    """{(box, axis): shape}: every face as the eye sees it, nearer slabs cut out of farther ones.

    Space is cut into cells along every box plane. Cells are taken far to near; each hides what lies behind its
    outline, then adds those of its own three near faces that are on the surface of the knot.
    """
    cuts = [sorted({float(v) for lo, hi in boxes for v in (lo[k], hi[k])}) for k in range(3)]
    n = [len(c) - 1 for c in cuts]

    def cell(i):
        return np.array([cuts[k][i[k]] for k in range(3)]), np.array([cuts[k][i[k] + 1] for k in range(3)])

    def owners(i):
        if any(i[k] < 0 or i[k] >= n[k] for k in range(3)):
            return []
        lo, hi = cell(i)
        mid = (lo + hi) / 2
        return [b for b, (blo, bhi) in enumerate(boxes) if np.all(mid > blo) and np.all(mid < bhi)]

    seen = []   # [shape, box, axis]
    for i in sorted(itertools.product(*(range(m) for m in n)), key=sum):
        own = owners(i)
        if not own:
            continue
        lo, hi = cell(i)
        near = [quad(lo, hi, axis) for axis in range(3)]
        outline = unary_union(near)
        seen = [[s.difference(outline), b, a] for s, b, a in seen]
        for axis in range(3):
            step = list(i)
            step[axis] += 1
            if not owners(step):
                box = next(b for b in own if abs(boxes[b][1][axis] - hi[axis]) < 1e-9)
                seen.append([near[axis], box, axis])
    out = {}
    for s, b, a in seen:
        if not s.is_empty:
            out.setdefault((b, a), []).append(s)
    return {k: unary_union(v).buffer(1e-9).buffer(-1e-9) for k, v in out.items()}


# ---- colour ----------------------------------------------------------------------------------------------------

M1 = np.array([[0.4122214708, 0.5363325363, 0.0514459929], [0.2119034982, 0.6806995451, 0.1073969566], [0.0883024619, 0.2817188376, 0.6299787005]])
M2 = np.array([[0.2104542553, 0.7936177850, -0.0040720468], [1.9779984951, -2.4285922050, 0.4505937099], [0.0259040371, 0.7827717662, -0.8086757660]])


def to_oklab(hex_):
    c = np.array([int(hex_[i:i + 2], 16) for i in (1, 3, 5)]) / 255.0
    lin = np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)
    return np.cbrt(M1 @ lin) @ M2.T


def to_hex(lab):
    lin = np.linalg.inv(M1) @ ((np.linalg.inv(M2) @ lab) ** 3)
    c = np.where(lin <= 0.0031308, lin * 12.92, 1.055 * np.clip(lin, 0, None) ** (1 / 2.4) - 0.055)
    return "#%02X%02X%02X" % tuple(int(round(v)) for v in np.clip(c, 0, 1) * 255)


def stops(a, b, ease=1.0, n=9):
    """a to b mixed in OKLab, as SVG gradient stops; ease > 1 leaves a sooner"""
    la, lb = to_oklab(a), to_oklab(b)
    out = []
    for u in np.linspace(0, 1, n if ease != 1.0 else 2):
        out.append((u, to_hex(la + (lb - la) * u ** (1 / ease))))
    return out


# ---- drawing ---------------------------------------------------------------------------------------------------

def path(shape, f):
    """SVG path data for a shape, through the page transform f"""
    polys = [shape] if shape.geom_type == "Polygon" else list(shape.geoms)
    d = []
    for p in polys:
        for ring in (p.exterior, *p.interiors):
            pts = [f(c) for c in ring.coords[:-1]]
            d.append("M" + "L".join(f"{x:.2f} {y:.2f}" for x, y in pts) + "Z")
    return "".join(d)


def svg(palette, fill, background=None, optical=True):
    """the mark on a square canvas: fill is its size as a share of the canvas"""
    boxes = slabs()
    faces = visible_faces(boxes)
    whole = unary_union(list(faces.values()))
    x0, y0, x1, y1 = whole.bounds
    scale = CANVAS * fill / max(x1 - x0, y1 - y0)
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    if optical:   # a lopsided shape sits best between the middle of its bounds and its centre of mass
        cx, cy = (cx + whole.centroid.x) / 2, (cy + whole.centroid.y) / 2

    def f(p):
        return ((p[0] - cx) * scale + CANVAS / 2, (p[1] - cy) * scale + CANVAS / 2)

    r = CORNER * max(x1 - x0, y1 - y0)
    outline = whole.buffer(-r, quad_segs=12).buffer(r, quad_segs=12).buffer(r / 2, quad_segs=12).buffer(-r / 2, quad_segs=12)

    defs, shapes = [], []
    for (b, axis), shape in sorted(faces.items()):
        lo, hi = boxes[b]
        if axis == 1:
            paint = palette["deep"]
        else:
            # the gradient runs along the face's longer side; its transform carries the face's own two
            # directions onto the page, so the bands stay parallel to the face's short side
            k, m = sorted((q for q in range(3) if q != axis), key=lambda q: -(hi[q] - lo[q]))
            origin = np.array(hi, float)
            origin[k], origin[m] = lo[k], lo[m]
            o = f(project(origin))
            ek, em = np.zeros(3), np.zeros(3)
            ek[k], em[m] = hi[k] - lo[k], hi[m] - lo[m]
            vk, vm = project(ek) * scale, project(em) * scale
            ramp = stops(palette["bright"], palette["pale"]) if axis == 2 else stops(palette["deep"], palette["bright"], EASE)
            gid = f"f{b}{axis}"
            defs.append(
                f'<linearGradient id="{gid}" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="1" y2="0" '
                f'gradientTransform="matrix({vk[0]:.3f} {vk[1]:.3f} {vm[0]:.3f} {vm[1]:.3f} {o[0]:.3f} {o[1]:.3f})">'
                + "".join(f'<stop offset="{u:.3f}" stop-color="{c}"/>' for u, c in ramp) + "</linearGradient>")
            paint = f"url(#{gid})"
        # faces overlap their neighbours by a hair so no seam shows between them
        shapes.append(f'<path d="{path(shape.buffer(0.6 / scale, join_style="mitre"), f)}" fill="{paint}"/>')

    return "\n".join([
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CANVAS} {CANVAS}" width="{CANVAS}" height="{CANVAS}">',
        "<title>Nanode</title>",
        "<defs>", f'<clipPath id="outline"><path d="{path(outline, f)}"/></clipPath>', *defs, "</defs>",
        *([f'<rect width="{CANVAS}" height="{CANVAS}" fill="{background}"/>'] if background else []),
        '<g clip-path="url(#outline)">',
        f'<path d="{path(outline, f)}" fill="{palette["bright"]}"/>',
        *shapes, "</g>", "</svg>", ""])


# ---- files -----------------------------------------------------------------------------------------------------

HERE = pathlib.Path(__file__).resolve().parent
ICONSET = HERE.parents[1] / "ios/App/Resources/Assets.xcassets/AppIcon.appiconset"
CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"

SVGS = {
    "nanode-mark.svg": dict(palette=BLUE, fill=0.84, optical=False),
    "nanode-mark-mono.svg": dict(palette=MONO, fill=0.84, optical=False),
    "app-icon-light.svg": dict(palette=BLUE, fill=ICON_FILL, background="#FFFFFF"),
    "app-icon-dark.svg": dict(palette=BLUE, fill=ICON_FILL),      # the system lays its own dark plate under it
    "app-icon-tinted.svg": dict(palette=MONO, fill=ICON_FILL),    # greys only: the system supplies the tint
}
PNGS = {
    "nanode-mark.svg": (HERE / "nanode-mark.png", "RGBA"),
    "app-icon-light.svg": (ICONSET / "AppIcon-Light.png", "RGB"),
    "app-icon-dark.svg": (ICONSET / "AppIcon-Dark.png", "RGBA"),
    "app-icon-tinted.svg": (ICONSET / "AppIcon-Tinted.png", "RGBA"),
}


def rasterise(svg_file, png_file, mode):
    from PIL import Image
    subprocess.run([CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--force-device-scale-factor=1",
                    f"--window-size={CANVAS},{CANVAS}", "--default-background-color=00000000",
                    f"--screenshot={png_file}", svg_file.as_uri()], check=True, capture_output=True)
    im = Image.open(png_file)
    assert im.size == (CANVAS, CANVAS), im.size
    im.convert(mode).save(png_file, optimize=True)


def main():
    for name, kw in SVGS.items():
        (HERE / name).write_text(svg(**kw))
        print("wrote", name)
    if "--svg-only" not in sys.argv:
        for name, (png, mode) in PNGS.items():
            rasterise(HERE / name, png, mode)
            print("wrote", png.relative_to(HERE.parents[1]))


if __name__ == "__main__":
    main()
