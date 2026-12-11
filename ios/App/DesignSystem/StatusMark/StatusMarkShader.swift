/// The status mark's shader, in the Metal Shading Language.
///
/// It is compiled by the device the first time a mark is drawn (a few
/// milliseconds, once), so building the app needs no Metal toolchain.
///
/// The prototype's WebGL shader, ported line for line. Each block is a unit
/// cube scaled, turned and placed; its faces are lit by one fixed light and
/// shaded along a ramp the way the app icon's mark is. The layouts match
/// `StatusMarkRenderer.BlockUniforms` and `ViewUniforms`.
nonisolated enum StatusMarkShader {
    static let source = """
#include <metal_stdlib>
using namespace metal;

struct MarkBlock {
    float3x3 rotation;   // the block's frame to the page's world
    float3 extent;       // half-sizes
    float3 centre;       // in the world
    float3 light;        // the light, in the block's own frame
    float3 ramp[4];      // OKLab: in shadow, deep, bright, pale
};

struct MarkView {
    float3 right;
    float3 up;
    float3 eye;
    float2 centre;       // the page point at the middle of the drawing
    float scale;         // clip units per world unit
};

struct MarkFragmentIn {
    float4 position [[position]];
    float3 local;                       // on the unit cube, -1...1
    float3 normal [[flat]];
    uint block [[flat]];
};

constant float2 corners[6] = { {-1, -1}, {1, -1}, {1, 1}, {-1, -1}, {1, 1}, {-1, 1} };

vertex MarkFragmentIn markVertex(uint vid [[vertex_id]], uint iid [[instance_id]],
                                 constant MarkBlock *blocks [[buffer(0)]],
                                 constant MarkView &view [[buffer(1)]]) {
    // Six faces of two triangles: axis a, side s.
    uint face = vid / 6, a = face / 2;
    float s = (face % 2 == 0) ? 1.0 : -1.0;
    float2 k = corners[vid % 6];
    float3 p = 0, n = 0;
    p[a] = s; p[(a + 1) % 3] = k.x; p[(a + 2) % 3] = k.y; n[a] = s;

    constant MarkBlock &b = blocks[iid];
    float3 w = b.rotation * (p * b.extent) + b.centre;
    MarkFragmentIn out;
    // Orthographic, along the eye. Nearer is smaller depth.
    out.position = float4((dot(w, view.right) - view.centre.x) * view.scale,
                          (dot(w, view.up) + view.centre.y) * view.scale,
                          -dot(w, view.eye) * 0.1 + 0.5, 1);
    out.local = p;
    out.normal = n;
    out.block = iid;
    return out;
}

static float3 ramp(constant float3 *pal, float t) {
    if (t <= 0.0) return mix(pal[1], pal[0], min(1.0, -t / 0.45));
    if (t < 0.5) return mix(pal[1], pal[2], t / 0.5);
    return mix(pal[2], pal[3], min(1.0, (t - 0.5) / 0.5));
}

fragment float4 markFragment(MarkFragmentIn in [[stage_in]],
                             constant MarkBlock *blocks [[buffer(0)]],
                             constant MarkView &view [[buffer(1)]]) {
    constant MarkBlock &b = blocks[in.block];
    float3 vN = in.normal, vL = in.local;
    float c = max(0.0, dot(vN, b.light)) * 0.79;
    float hh = clamp(c, 0.0, 0.25);

    // The face's two directions, and its sizes along them.
    float3 an = abs(vN);
    float ub, uc, hb, hc;
    float3 eb, ec;
    if (an.x > 0.5) { ub = vL.y; uc = vL.z; hb = b.extent.y; hc = b.extent.z; eb = float3(0, 1, 0); ec = float3(0, 0, 1); }
    else if (an.y > 0.5) { ub = vL.x; uc = vL.z; hb = b.extent.x; hc = b.extent.z; eb = float3(1, 0, 0); ec = float3(0, 0, 1); }
    else { ub = vL.x; uc = vL.y; hb = b.extent.x; hc = b.extent.y; eb = float3(1, 0, 0); ec = float3(0, 1, 0); }
    ub = ub * 0.5 + 0.5;
    uc = uc * 0.5 + 0.5;
    // A face brightens toward the eye, as the mark's faces do.
    ub = mix(1.0 - ub, ub, smoothstep(-0.14, 0.14, dot(b.rotation * eb, view.eye)));
    uc = mix(1.0 - uc, uc, smoothstep(-0.14, 0.14, dot(b.rotation * ec, view.eye)));
    // The ramp runs along the face's longer side.
    float w = smoothstep(-0.08, 0.08, (hb - hc) / max(max(hb, hc), 0.0001));
    float u = mix(uc, ub, w);
    float side = 1.0 - abs(vN.z);
    u = powr(u, mix(1.0, 1.0 / 1.7, side));
    float3 lab = ramp(b.ramp, c - hh + 2.0 * hh * u);

    // OKLab to linear sRGB, clamped to the gamut, then encoded.
    float l = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z;
    float m = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z;
    float s = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z;
    l = l * l * l; m = m * m * m; s = s * s * s;
    float3 lin = clamp(float3(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
                              -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
                              -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s), 0.0, 1.0);
    float3 srgb = mix(lin * 12.92, 1.055 * powr(lin, float3(1.0 / 2.4)) - 0.055, step(0.0031308, lin));
    return float4(srgb, 1.0);
}
"""
}
