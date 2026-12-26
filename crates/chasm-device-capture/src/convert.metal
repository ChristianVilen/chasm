// Draws a simulator's framebuffer, which is BGRA and always portrait, into an
// upright picture. Compiled into the crate by build.rs.
#include <metal_stdlib>
using namespace metal;

// `struct Params` of gpu.rs.
struct Params {
    // The upright picture, in screen pixels.
    uint2 size;
    // A UIInterfaceOrientation.
    uint orientation;
    // Luma samples to a screen pixel, each way.
    uint luma_scale;
};

// Where the upright picture's pixel `p` is in the framebuffer.
static uint2 source_at(uint2 p, uint2 size, uint orientation) {
    switch (orientation) {
        case 2: return size - 1 - p;
        case 3: return uint2(p.y, size.x - 1 - p.x);
        case 4: return uint2(size.y - 1 - p.y, p.x);
        default: return p;
    }
}

// BT.601, full range, chroma centred on 0.5: the exact inverse of the matrix
// GPUI's surface shader applies.
static float luma(float3 c) {
    return dot(c, float3(0.299, 0.587, 0.114));
}

static float2 chroma(float3 c) {
    float y = luma(c);
    return float2((c.b - y) / 1.772, (c.r - y) / 1.402) + 0.5;
}

// One thread to a chroma sample: a screen pixel when luma is doubled, four of
// them when it isn't. The planes may be a pixel larger than the picture, to be
// even; its edge fills the rest.
kernel void nv12(texture2d<float, access::read> source [[texture(0)]],
                 texture2d<float, access::write> lumas [[texture(1)]],
                 texture2d<float, access::write> chromas [[texture(2)]],
                 constant Params &params [[buffer(0)]],
                 uint2 p [[thread_position_in_grid]]) {
    if (params.luma_scale == 2) {
        float3 c = source.read(source_at(p, params.size, params.orientation)).rgb;
        float y = luma(c);
        for (uint i = 0; i < 4; i++) {
            lumas.write(y, p * 2 + uint2(i & 1, i >> 1));
        }
        chromas.write(float4(chroma(c), 0, 1), p);
        return;
    }
    float3 sum = 0;
    for (uint i = 0; i < 4; i++) {
        uint2 q = p * 2 + uint2(i & 1, i >> 1);
        uint2 inside = min(q, params.size - 1);
        float3 c = source.read(source_at(inside, params.size, params.orientation)).rgb;
        lumas.write(luma(c), q);
        sum += c;
    }
    chromas.write(float4(chroma(sum / 4), 0, 1), p);
}

kernel void bgra(texture2d<float, access::read> source [[texture(0)]],
                 texture2d<float, access::write> picture [[texture(1)]],
                 constant Params &params [[buffer(0)]],
                 uint2 p [[thread_position_in_grid]]) {
    uint2 at = source_at(p, params.size, params.orientation);
    picture.write(float4(source.read(at).rgb, 1), p);
}
