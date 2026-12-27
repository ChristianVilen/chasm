//! Compile-time (`const`) WCAG contrast calculation and calibration helpers.
//!
//! Uses a 256-entry exact sRGB linearisation table so static [`ColorScheme`]
//! definitions can verify and minimally calibrate upstream swatches without
//! runtime work or hand-tuned magic weights.

use gpui::Rgba;

use super::{alpha, mix};

/// Exact sRGB -> linear luminance values for 8-bit channel stops `0..=255`.
///
/// Verified against `f64::powf(2.4)` in `scheme::tests`.
#[allow(clippy::excessive_precision)]
#[rustfmt::skip]
pub(crate) const SRGB_LUT: [f64; 256] = [
    0.00000000000000000e+00, 3.03526983548837515e-04, 6.07053967097675030e-04, 9.10580950646512491e-04,
    1.21410793419535006e-03, 1.51763491774418741e-03, 1.82116190129302498e-03, 2.12468888484186255e-03,
    2.42821586839070012e-03, 2.73174285193953726e-03, 3.03526983548837483e-03, 3.34653576389916082e-03,
    3.67650732404743589e-03, 4.02471701849630662e-03, 4.39144203741029335e-03, 4.77695348069372919e-03,
    5.18151670233838596e-03, 5.60539162420272286e-03, 6.04883302285705391e-03, 6.51209079259447519e-03,
    6.99541018726538687e-03, 7.49903204322617534e-03, 8.02319298538499426e-03, 8.56812561806930689e-03,
    9.13405870222078718e-03, 9.72121732023784914e-03, 1.03298230296269365e-02, 1.09600940064882458e-02,
    1.16122451797438849e-02, 1.22864883569158718e-02, 1.29830323421730124e-02, 1.37020830472896864e-02,
    1.44438435960925447e-02, 1.52085144229127094e-02, 1.59962933655096312e-02, 1.68073757528873838e-02,
    1.76419544883840776e-02, 1.85002201283796970e-02, 1.93823609569357229e-02, 2.02885630566524006e-02,
    2.12190103760035546e-02, 2.21738847933873814e-02, 2.31533661781104100e-02, 2.41576324485047560e-02,
    2.51868596273616303e-02, 2.62412218948498976e-02, 2.73208916390748936e-02, 2.84260395044207935e-02,
    2.95568344378088002e-02, 3.07134437329936345e-02, 3.18960330730115316e-02, 3.31047665708850553e-02,
    3.43398068086821703e-02, 3.56013148750203429e-02, 3.68894504011000393e-02, 3.82043715953465021e-02,
    3.95462352767328371e-02, 4.09151969068531907e-02, 4.23114106208096752e-02, 4.37350292569734650e-02,
    4.51862043856755408e-02, 4.66650863368800947e-02, 4.81718242268894190e-02, 4.97065659841272323e-02,
    5.12694583740432377e-02, 5.28606470231802461e-02, 5.44802764424423686e-02, 5.61284900496000910e-02,
    5.78054301910672294e-02, 5.95112381629811990e-02, 6.12460542316176082e-02, 6.30100176531676742e-02,
    6.48032666929057727e-02, 6.66259386437728918e-02, 6.84781698444001663e-02, 7.03600956965958757e-02,
    7.22718506823174789e-02, 7.42135683801496276e-02, 7.61853814813078511e-02, 7.81874218051863273e-02,
    8.02198203144683236e-02, 8.22827071298147944e-02, 8.43762115441488159e-02, 8.65004620365497634e-02,
    8.86555862857729415e-02, 9.08417111834076835e-02, 9.30589628466874513e-02, 9.53074666309647045e-02,
    9.75873471418624572e-02, 9.98987282471138910e-02, 1.02241733088101319e-01, 1.04616484091104189e-01,
    1.07023102978267615e-01, 1.09461710778299331e-01, 1.11932427836905601e-01, 1.14435373826973733e-01,
    1.16970667758510838e-01, 1.19538427988345616e-01, 1.22138772229601872e-01, 1.24771817560950488e-01,
    1.27437680435647432e-01, 1.30136476690364294e-01, 1.32868321553817975e-01, 1.35633329655205664e-01,
    1.38431615032451827e-01, 1.41263291140271641e-01, 1.44128470858057772e-01, 1.47027266497594983e-01,
    1.49959789810608562e-01, 1.52926151996150173e-01, 1.55926463707827395e-01, 1.58960835060880407e-01,
    1.62029375639110990e-01, 1.65132194501667606e-01, 1.68269400189690749e-01, 1.71441100732822593e-01,
    1.74647403655585037e-01, 1.77888415983629117e-01, 1.81164244249860218e-01, 1.84474994500440997e-01,
    1.87820772300677868e-01, 1.91201682740791384e-01, 1.94617830441575795e-01, 1.98069319559948859e-01,
    2.01556253794397067e-01, 2.05078736390316929e-01, 2.08636870145255754e-01, 2.12230757414055227e-01,
    2.15860500113899262e-01, 2.19526199729269206e-01, 2.23227957316808501e-01, 2.26965873510098365e-01,
    2.30740048524349151e-01, 2.34550582161005217e-01, 2.38397573812271002e-01, 2.42281122465554860e-01,
    2.46201326707835483e-01, 2.50158284729953440e-01, 2.54152094330826750e-01, 2.58182852921595818e-01,
    2.62250657529696229e-01, 2.66355604802862467e-01, 2.70497791013065814e-01, 2.74677312060384649e-01,
    2.78894263476810400e-01, 2.83148740429992107e-01, 2.87440837726917475e-01, 2.91770649817535865e-01,
    2.96138270798321113e-01, 3.00543794415776500e-01, 3.04987314069886273e-01, 3.09468922817508540e-01,
    3.13988713375717543e-01, 3.18546778125091856e-01, 3.23143209112950747e-01, 3.27778098056542178e-01,
    3.32451536346179355e-01, 3.37163615048330367e-01, 3.41914424908660919e-01, 3.46704056355029600e-01,
    3.51532599500439358e-01, 3.56400144145943509e-01, 3.61306779783509502e-01, 3.66252595598839492e-01,
    3.71237680474149123e-01, 3.76262122990906500e-01, 3.81326011432530143e-01, 3.86429433787049026e-01,
    3.91572477749723258e-01, 3.96755230725626851e-01, 4.01977779832195792e-01, 4.07240211901736704e-01,
    4.12542613483903753e-01, 4.17885070848137474e-01, 4.23267669986071682e-01, 4.28690496613906624e-01,
    4.34153636174748947e-01, 4.39657173840918791e-01, 4.45201194516227861e-01, 4.50785782838223459e-01,
    4.56411023180404662e-01, 4.62076999654407072e-01, 4.67783796112158978e-01, 4.73531496148009545e-01,
    4.79320183100826802e-01, 4.85149940056070372e-01, 4.91020849847835616e-01, 4.96932995060870408e-01,
    5.02886458032568706e-01, 5.08881320854933761e-01, 5.14917665376521394e-01, 5.20995573204354301e-01,
    5.27115125705813092e-01, 5.33276404010505245e-01, 5.39479489012107183e-01, 5.45724461370186598e-01,
    5.52011401512000122e-01, 5.58340389634267908e-01, 5.64711505704929229e-01, 5.71124829464873085e-01,
    5.77580440429650621e-01, 5.84078417891164103e-01, 5.90618840919336918e-01, 5.97201788363763364e-01,
    6.03827338855337792e-01, 6.10495570807864762e-01, 6.17206562419651106e-01, 6.23960391675076109e-01,
    6.30757136346146829e-01, 6.37596873994032642e-01, 6.44479681970582141e-01, 6.51405637419824157e-01,
    6.58374817279448465e-01, 6.65387298282272055e-01, 6.72443156957687527e-01, 6.79542469633093837e-01,
    6.86685312435313500e-01, 6.93871761291989908e-01, 7.01101891932973120e-01, 7.08375779891686763e-01,
    7.15693500506480729e-01, 7.23055128921969326e-01, 7.30460740090353666e-01, 7.37910408772730841e-01,
    7.45404209540387441e-01, 7.52942216776077866e-01, 7.60524504675292423e-01, 7.68151147247506993e-01,
    7.75822218317423595e-01, 7.83537791526193517e-01, 7.91297940332630234e-01, 7.99102738014409009e-01,
    8.06952257669251605e-01, 8.14846572216101239e-01, 8.22785754396283542e-01, 8.30769876774654636e-01,
    8.38799011740740008e-01, 8.46873231509858049e-01, 8.54992608124233833e-01, 8.63157213454102346e-01,
    8.71367119198797169e-01, 8.79622396887831726e-01, 8.87923117881966317e-01, 8.96269353374266387e-01,
    9.04661174391149570e-01, 9.13098651793419203e-01, 9.21581856277294609e-01, 9.30110858375423732e-01,
    9.38685728457888002e-01, 9.47306536733199867e-01, 9.55973353249286117e-01, 9.64686247894465110e-01,
    9.73445290398412544e-01, 9.82250550333117145e-01, 9.91102097113829794e-01, 1.00000000000000000e+00,
];

pub(crate) const fn srgb_to_linear(c: f32) -> f64 {
    let clamped = if c <= 0.0 {
        0.0
    } else if c >= 1.0 {
        1.0
    } else {
        c as f64
    };
    let scaled = clamped * 255.0;
    let idx = scaled as usize;
    if idx >= 255 {
        return 1.0;
    }
    let frac = scaled - idx as f64;
    SRGB_LUT[idx] + (SRGB_LUT[idx + 1] - SRGB_LUT[idx]) * frac
}

pub(crate) const fn luminance(c: Rgba) -> f64 {
    0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b)
}

pub(crate) const fn composite_over(fg: Rgba, bg: Rgba) -> Rgba {
    let a = if fg.a <= 0.0 {
        0.0
    } else if fg.a >= 1.0 {
        1.0
    } else {
        fg.a
    };
    Rgba {
        r: fg.r * a + bg.r * (1.0 - a),
        g: fg.g * a + bg.g * (1.0 - a),
        b: fg.b * a + bg.b * (1.0 - a),
        a: 1.0,
    }
}

/// The WCAG contrast ratio of `fg` over the opaque `bg`.
pub const fn contrast(fg: Rgba, bg: Rgba) -> f64 {
    let fg = if fg.a < 1.0 {
        composite_over(fg, bg)
    } else {
        fg
    };
    let l1 = luminance(fg);
    let l2 = luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

const fn meets_all(fg: Rgba, bgs: &[Rgba], min_ratio: f64) -> bool {
    let mut i = 0;
    while i < bgs.len() {
        if contrast(fg, bgs[i]) < min_ratio {
            return false;
        }
        i += 1;
    }
    true
}

/// Margin above `min_ratio` required before accepting a raw colour unchanged,
/// absorbing 8-bit LUT interpolation rounding.
const ACCEPT_MARGIN: f64 = 0.005;

/// Extra contrast headroom added only when binary-searching a new mixed colour,
/// so 8-bit quantization (`rgba_to_bytes`) cannot drop the result below `min_ratio`.
const SEARCH_MARGIN: f64 = 0.08;

/// Returns `fg` verbatim when it already satisfies `min_ratio` against every
/// surface in `bgs` (within [`ACCEPT_MARGIN`]). Otherwise binary-searches the
/// smallest mix toward `toward` that reaches `min_ratio + SEARCH_MARGIN`.
pub(crate) const fn ensure_contrast_on_all(
    fg: Rgba,
    bgs: &[Rgba],
    toward: Rgba,
    min_ratio: f64,
) -> Rgba {
    if meets_all(fg, bgs, min_ratio + ACCEPT_MARGIN) {
        return fg;
    }
    let target = min_ratio + SEARCH_MARGIN;
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut i = 0;
    while i < 16 {
        let mid = (lo + hi) * 0.5;
        let cand = mix(toward, mid, fg);
        if meets_all(cand, bgs, target) {
            hi = mid;
        } else {
            lo = mid;
        }
        i += 1;
    }
    mix(toward, hi, fg)
}

/// `fg`, or when it falls short of `min_ratio` on any of `bgs`, the nearest
/// lighter colour of its hue that doesn't, or darker one where `lighter` is
/// false. Unlike a mix with white or black it stays as strong a colour as sRGB
/// has at that lightness.
pub(crate) const fn ensure_readable(fg: Rgba, bgs: &[Rgba], lighter: bool, min_ratio: f64) -> Rgba {
    if meets_all(fg, bgs, min_ratio + ACCEPT_MARGIN) {
        return fg;
    }
    let target = min_ratio + SEARCH_MARGIN;
    let [from, a, b] = to_oklab(fg);
    let mut short = from;
    let mut enough = if lighter { 1. } else { 0. };
    let mut i = 0;
    while i < 12 {
        let mid = (short + enough) * 0.5;
        if meets_all(in_gamut(mid, a, b), bgs, target) {
            enough = mid;
        } else {
            short = mid;
        }
        i += 1;
    }
    in_gamut(enough, a, b)
}

const fn cbrt(x: f64) -> f64 {
    if x <= 0. {
        return 0.;
    }
    // Newton's method, from above the root of every `x` up to 1.
    let mut y = 1.;
    let mut i = 0;
    while i < 24 {
        y = (2. * y + x / (y * y)) / 3.;
        i += 1;
    }
    y
}

const fn to_oklab(c: Rgba) -> [f64; 3] {
    let (r, g, b) = (
        srgb_to_linear(c.r),
        srgb_to_linear(c.g),
        srgb_to_linear(c.b),
    );
    let l = cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
    let m = cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
    let s = cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

/// The colour at lightness `l` with the hue of `a` and `b`, and their chroma
/// or the most of it that sRGB has there.
const fn in_gamut(l: f64, a: f64, b: f64) -> Rgba {
    const fn linear(l: f64, a: f64, b: f64) -> [f64; 3] {
        const fn cube(x: f64) -> f64 {
            x * x * x
        }
        let long = cube(l + 0.3963377774 * a + 0.2158037573 * b);
        let medium = cube(l - 0.1055613458 * a - 0.0638541728 * b);
        let short = cube(l - 0.0894841775 * a - 1.2914855480 * b);
        [
            4.0767416621 * long - 3.3077115913 * medium + 0.2309699292 * short,
            -1.2684380046 * long + 2.6097574011 * medium - 0.3413193965 * short,
            -0.0041960863 * long - 0.7034186147 * medium + 1.7076147010 * short,
        ]
    }
    const fn shown([r, g, b]: [f64; 3]) -> bool {
        const LEAST: f64 = -0.0005;
        const MOST: f64 = 1.0005;
        r > LEAST && g > LEAST && b > LEAST && r < MOST && g < MOST && b < MOST
    }
    let mut rgb = linear(l, a, b);
    if !shown(rgb) {
        let (mut lo, mut hi) = (0., 1.);
        let mut i = 0;
        while i < 8 {
            let mid = (lo + hi) * 0.5;
            if shown(linear(l, a * mid, b * mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
            i += 1;
        }
        rgb = linear(l, a * lo, b * lo);
    }
    Rgba {
        r: linear_to_srgb(rgb[0]),
        g: linear_to_srgb(rgb[1]),
        b: linear_to_srgb(rgb[2]),
        a: 1.,
    }
}

/// The 8-bit channel nearest the linear value `v`, by [`SRGB_LUT`].
const fn linear_to_srgb(v: f64) -> f32 {
    let (mut lo, mut hi) = (0_usize, 255_usize);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if SRGB_LUT[mid] <= v {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let next = if lo < 255 { lo + 1 } else { lo };
    let nearest = if SRGB_LUT[next] - v < v - SRGB_LUT[lo] {
        next
    } else {
        lo
    };
    nearest as f32 / 255.
}

/// `color`'s hue at this saturation and brightness.
pub(crate) const fn with_hue_of(color: Rgba, saturation: f32, value: f32) -> Rgba {
    const fn max(a: f32, b: f32) -> f32 {
        if a > b { a } else { b }
    }
    let most = max(color.r, max(color.g, color.b));
    let span = most + max(-color.r, max(-color.g, -color.b));
    if span <= 0. {
        return Rgba {
            r: value,
            g: value,
            b: value,
            a: 1.,
        };
    }
    Rgba {
        r: value * (1. - saturation * (most - color.r) / span),
        g: value * (1. - saturation * (most - color.g) / span),
        b: value * (1. - saturation * (most - color.b) / span),
        a: 1.,
    }
}

const fn highlight_meets_all(
    color: Rgba,
    a: f32,
    text: Rgba,
    bgs: &[Rgba],
    min_ratio: f64,
) -> bool {
    let hl = alpha(color, a);
    let mut i = 0;
    while i < bgs.len() {
        if contrast(text, composite_over(hl, bgs[i])) < min_ratio {
            return false;
        }
        i += 1;
    }
    true
}

/// Returns `alpha(color, max_alpha)` when `text` retains `min_ratio` over every
/// composited surface in `bgs`; otherwise lowers the alpha just enough to keep
/// `text` readable.
pub(crate) const fn cap_highlight_alpha(
    color: Rgba,
    max_alpha: f32,
    text: Rgba,
    bgs: &[Rgba],
    min_ratio: f64,
) -> Rgba {
    if highlight_meets_all(color, max_alpha, text, bgs, min_ratio + ACCEPT_MARGIN) {
        return alpha(color, max_alpha);
    }
    let target = min_ratio + SEARCH_MARGIN;
    let mut lo = 0.0_f32;
    let mut hi = max_alpha;
    let mut i = 0;
    while i < 16 {
        let mid = (lo + hi) * 0.5;
        if highlight_meets_all(color, mid, text, bgs, target) {
            lo = mid;
        } else {
            hi = mid;
        }
        i += 1;
    }
    alpha(color, lo)
}
