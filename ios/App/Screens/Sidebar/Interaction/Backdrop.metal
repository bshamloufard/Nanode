#include <metal_stdlib>
using namespace metal;

struct Vertex {
    float4 position [[position]];
    float2 uv;
};

vertex Vertex fullscreen(uint id [[vertex_id]]) {
    float2 uv = float2((id << 1) & 2, id & 2);
    return {float4(uv * float2(2, -2) + float2(-1, 1), 0, 1), uv};
}

// Each level approximates a Gaussian with a standard deviation of one output texel.
// Pair neighboring weights in hardware. These passes run only when the thread changes.
fragment half4 gaussianLevel(Vertex in [[stage_in]], texture2d<half> source [[texture(0)]]) {
    constexpr sampler s(filter::linear, address::clamp_to_edge);
    constexpr float offsets[] = {-2.77, -0.914, 0.914, 2.77};
    constexpr half weights[] = {0.116h, 0.384h, 0.384h, 0.116h};
    float2 texel = 1.0 / float2(source.get_width(), source.get_height());
    half4 sum = 0;
    for (int y = 0; y < 4; ++y) {
        for (int x = 0; x < 4; ++x) {
            float2 delta = float2(offsets[x], offsets[y]) * texel;
            sum += source.sample(s, in.uv + delta) * weights[x] * weights[y];
        }
    }
    return sum;
}

fragment half4 defocus(Vertex in [[stage_in]],
                        texture2d<half> source [[texture(0)]],
                        constant float &progress [[buffer(0)]]) {
    constexpr sampler s(filter::linear, mip_filter::linear, address::clamp_to_edge);
    float p = progress;
    float x = in.uv.x;
    float2 uv = (in.uv - 0.5) / (1 - 0.05 * p) + 0.5;

    // Fitted in the recordings' 664px coordinate space. Early in the gesture
    // the trailing edge is still quite legible. It softens as the list appears.
    float edge = smoothstep(0.56, 0.98, x);
    float radius = 100 - 70 * x - 12 * edge * (1 - smoothstep(0.17, 0.43, p));
    float sigma = p * radius * source.get_width() / 664.0;
    float lod = 0.5 * log2(1 + sigma * sigma);
    half3 color = source.sample(s, uv, level(lod)).rgb;

    // A very dark translucent material lifts the blacks on the leading side,
    // while the right side retains the color of the thread.
    float veil = 1 - smoothstep(0.50, 0.70 + 0.28 * p, x);
    float rise = 1 - exp(-p * 25);
    float density = 0.26 + 0.34 * p + 0.045 * p * (1 - smoothstep(0.0, 0.20, x));
    float light = max(0.0, 6.6 * rise + 18 * p * (1 - x * 1.75)) * (1 - smoothstep(0.46, 0.63, x));
    // Keep soft highlights visible as the surrounding blacks fade to the trailing edge.
    light += 6.0 * p * smoothstep(0.43, 0.65, x) * (1 - smoothstep(0.65, 1.0, x))
           * smoothstep(0.0, 0.05, float(color.g));
    float gain = 1 - rise * mix(0.09, density, veil);
    return half4(color * half(gain) + half(light / 255.0), 1);
}
