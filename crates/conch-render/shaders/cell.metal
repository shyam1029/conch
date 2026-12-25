// Conch's cell shaders. Compiled at runtime by `GpuContext::new` (crates/conch-render/src/gpu.rs).
//
// Every rectangle and glyph is one instance, expanded here into a quad (a 4-vertex triangle
// strip). Positions arrive in pixels from the drawable's top-left, y down. Output colours are
// premultiplied, blended with (one, one - source alpha).
//
// The structs must match `RectInstance` / `GlyphInstance` in frame.rs byte for byte (32 and 64
// bytes; the padding is spelled out as separate uints so Metal doesn't realign it).

#include <metal_stdlib>
using namespace metal;

struct Uniforms {
    float2 viewport; // drawable size in pixels
};

struct Rect {
    float2 origin;
    float2 size;
    float4 color; // sRGB, straight alpha
};

struct Glyph {
    float2 origin;
    float2 size;
    float2 atlas_origin; // atlas pixels
    float2 atlas_size;   // atlas pixels
    float4 color;        // sRGB, straight alpha
    uint kind;           // 0 = coverage (gray atlas), 1 = colour (BGRA atlas)
    uint reserved0;
    uint reserved1;
    uint reserved2;
};

static_assert(sizeof(Rect) == 32, "must match RectInstance in frame.rs");
static_assert(sizeof(Glyph) == 64, "must match GlyphInstance in frame.rs");

struct RectOut {
    float4 position [[position]];
    float4 color;
};

struct GlyphOut {
    float4 position [[position]];
    float2 uv;
    float4 bounds [[flat]]; // texel centres at the glyph's edges: min.xy, max.zw
    float4 color;
    uint kind [[flat]];
};

static float2 corner(uint vid) {
    return float2(float(vid & 1u), float(vid >> 1u));
}

static float4 to_clip(float2 px, float2 viewport) {
    float2 ndc = px / viewport * 2.0 - 1.0;
    return float4(ndc.x, -ndc.y, 0.0, 1.0);
}

vertex RectOut rect_vertex(uint vid [[vertex_id]],
                           uint iid [[instance_id]],
                           constant Rect *rects [[buffer(0)]],
                           constant Uniforms &u [[buffer(1)]]) {
    Rect r = rects[iid];
    RectOut out;
    out.position = to_clip(r.origin + corner(vid) * r.size, u.viewport);
    out.color = r.color;
    return out;
}

fragment float4 rect_fragment(RectOut in [[stage_in]]) {
    return float4(in.color.rgb * in.color.a, in.color.a);
}

vertex GlyphOut glyph_vertex(uint vid [[vertex_id]],
                             uint iid [[instance_id]],
                             constant Glyph *glyphs [[buffer(0)]],
                             constant Uniforms &u [[buffer(1)]]) {
    Glyph g = glyphs[iid];
    float2 c = corner(vid);
    GlyphOut out;
    out.position = to_clip(g.origin + c * g.size, u.viewport);
    // Unnormalised (pixel) coordinates: at integer positions with equal sizes, every fragment
    // samples a texel centre exactly, so unscaled glyphs are copied pixel for pixel.
    out.uv = g.atlas_origin + c * g.atlas_size;
    // Scaled (linear-filtered) glyphs must not sample their atlas neighbours: keep coordinates
    // within the outer texel centres. Unscaled glyphs sample exactly those centres anyway.
    out.bounds = float4(g.atlas_origin + 0.5, g.atlas_origin + g.atlas_size - 0.5);
    out.color = g.color;
    out.kind = g.kind;
    return out;
}

fragment float4 glyph_fragment(GlyphOut in [[stage_in]],
                               texture2d<float> gray [[texture(0)]],
                               texture2d<float> colour [[texture(1)]],
                               sampler s [[sampler(0)]]) {
    float2 uv = clamp(in.uv, in.bounds.xy, in.bounds.zw);
    if (in.kind == 1u) {
        // Already premultiplied; the instance alpha fades the whole glyph.
        return colour.sample(s, uv) * in.color.a;
    }
    float a = gray.sample(s, uv).r * in.color.a;
    return float4(in.color.rgb * a, a);
}
