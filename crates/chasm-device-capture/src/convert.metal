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

// `struct Fit` of fit.rs.
struct Fit {
    // Screen pixels of the picture to a pixel of what is drawn.
    float2 ratio;
    // Luma samples to a screen pixel, each way.
    uint luma_scale;
};

// Luma and chroma of the picture where pixel `p` of what is drawn is.
//
// Each of its pixels stands for some of the picture's, and is their mean,
// weighed by how much of them it covers. The sampler looks at no more than
// two each way, so that a line as thin as a pixel would be lost between them
// where the picture is less than half its size. At its own size a pixel is
// just the one it covers.
static float3 fitted(texture2d<float> lumas, texture2d<float> chromas, float2 p, Fit fit) {
    constexpr sampler linear(mag_filter::linear, min_filter::linear);
    float2 size = float2(lumas.get_width(), lumas.get_height()) / fit.luma_scale;
    if (all(fit.ratio <= 1)) {
        float2 at = (p + 0.5) * fit.ratio / size;
        return float3(lumas.sample(linear, at).r, chromas.sample(linear, at).rg);
    }
    float2 from = p * fit.ratio;
    float2 to = min(from + fit.ratio, size);
    int2 first = int2(from);
    // Not one more for what is only a rounding error into it.
    int2 last = int2(ceil(to - 0.001));
    float3 sum = 0;
    float whole = 0;
    for (int y = first.y; y < last.y; y++) {
        float high = min(to.y, y + 1.0) - max(from.y, float(y));
        for (int x = first.x; x < last.x; x++) {
            float part = high * (min(to.x, x + 1.0) - max(from.x, float(x)));
            float luma = lumas.read(uint2(x, y) * fit.luma_scale).r;
            float2 chroma = chromas.sample(linear, (float2(x, y) + 0.5) / size).rg;
            sum += part * float3(luma, chroma);
            whole += part;
        }
    }
    return sum / whole;
}

// A picture made smaller, with doubled luma, for one that draws it at the
// size it then has. One thread to a pixel.
kernel void fit(texture2d<float> from_lumas [[texture(0)]],
                texture2d<float> from_chromas [[texture(1)]],
                texture2d<float, access::write> lumas [[texture(2)]],
                texture2d<float, access::write> chromas [[texture(3)]],
                constant Fit &how [[buffer(0)]],
                uint2 p [[thread_position_in_grid]]) {
    float3 c = fitted(from_lumas, from_chromas, float2(p), how);
    for (uint i = 0; i < 4; i++) {
        lumas.write(c.x, p * 2 + uint2(i & 1, i >> 1));
    }
    chromas.write(float4(c.yz, 0, 1), p);
}

// `struct Compose` of compose.rs.
struct Compose {
    // Where the film's picture is in the movie's, and how large.
    float2 origin;
    float2 extent;
    // Pixels of the film to one of the movie.
    float2 ratio;
    uint count;
    // The left top of each patch.
    uint2 places[4];
};

// A movie's picture: a film's, black around it, and patches over them, whose
// alpha is multiplied in. One thread to a chroma sample.
kernel void compose(texture2d<float> from_lumas [[texture(0)]],
                    texture2d<float> from_chromas [[texture(1)]],
                    texture2d<float, access::write> lumas [[texture(2)]],
                    texture2d<float, access::write> chromas [[texture(3)]],
                    array<texture2d<float, access::read>, 4> patches [[texture(4)]],
                    constant Compose &how [[buffer(0)]],
                    uint2 p [[thread_position_in_grid]]) {
    Fit fit{how.ratio, 1};
    float4 sums[4] = {0, 0, 0, 0};
    for (uint i = 0; i < 4; i++) {
        uint2 q = p * 2 + uint2(i & 1, i >> 1);
        float2 at = float2(q) - how.origin;
        bool inside = all(at + 0.5 > 0) && all(at + 0.5 < how.extent);
        float y = inside ? fitted(from_lumas, from_chromas, max(at, 0), fit).x : 0;
        for (uint n = 0; n < how.count; n++) {
            // Left of it or above, this is past its other end.
            uint2 within = q - how.places[n];
            if (within.x < patches[n].get_width() && within.y < patches[n].get_height()) {
                float4 ink = patches[n].read(within);
                y = y * (1 - ink.a) + luma(ink.rgb);
                sums[n] += ink / 4;
            }
        }
        lumas.write(y, q);
    }
    // The middle of the four.
    float2 at = float2(p * 2) + 0.5 - how.origin;
    bool inside = all(at + 0.5 > 0) && all(at + 0.5 < how.extent);
    float2 c = inside ? fitted(from_lumas, from_chromas, max(at, 0), fit).yz : 128.0 / 255;
    for (uint n = 0; n < how.count; n++) {
        // `chroma` has the grey of what is opaque.
        float4 ink = sums[n];
        c = c * (1 - ink.a) + chroma(ink.rgb) - 0.5 * (1 - ink.a);
    }
    chromas.write(float4(c, 0, 1), p);
}

// The way back, onto a layer: what GPUI's surface shader draws of a picture
// that `fit` has made as large, so that it looks the same whichever of the
// two shows it.
struct Corner {
    float4 position [[position]];
};

vertex Corner glass_corner(uint n [[vertex_id]]) {
    // A triangle over all of the target and more.
    float2 at = float2((n << 1) & 2, n & 2);
    return Corner{float4(at.x * 2 - 1, 1 - at.y * 2, 0, 1)};
}

fragment float4 glass_pixel(Corner in [[stage_in]],
                            texture2d<float> lumas [[texture(0)]],
                            texture2d<float> chromas [[texture(1)]],
                            constant Fit &how [[buffer(0)]]) {
    float3 got = fitted(lumas, chromas, in.position.xy - 0.5, how);
    float y = got.x;
    float2 c = got.yz - 0.5;
    return float4(y + 1.402 * c.g, y - 0.344136 * c.r - 0.714136 * c.g, y + 1.772 * c.r, 1);
}
