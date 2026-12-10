//! Pixels: a view over a captured frame, patches resampled out of it, the
//! two feature maps HUD text is matched on, and normalised
//! cross-correlation (NCC).
//!
//! **Frame type.** [`Frame`] borrows the capture's bytes (four per pixel,
//! RGBA or BGRA, any row stride) instead of owning or converting them: a
//! reader looks at a few hundred pixels of a 4K frame, so nothing is copied
//! until a patch is cut. Everything after the patch is a [`Gray`] (row-major
//! `f32`).
//!
//! **Patches.** The HUD is drawn in the world: an element sits at a
//! slightly different place, size (about 0.88..1.12) and tilt (head
//! tracking, up to about ±16°) in every frame. A [`Pose`] says where an
//! element's own pixel grid lies on screen; [`Frame::patch`] resamples a
//! rect of that grid upright and at the element's own scale, so templates
//! are rendered once, at one size.
//!
//! **Features.** The game draws bright text with a dark shadow over
//! whatever is behind the HUD. [`Features`] holds both, from the brightest
//! colour channel: *ink* (a ramp high up, where only the near-saturated
//! text is) and *shadow* (the grey closing minus the channel: thin dark
//! lines). Over a planet or the sun the brightest channel saturates and
//! its ink is gone, while a bright background is seldom as bright in
//! every channel: [`Features::ink_of`] takes the ink per channel.
//!
//! **NCC.** [`Template`] and [`Scorer`] score a template directly at a
//! range of positions (one dot product each, from summed-area tables). The
//! FFT correlator of sc-nav (a template over a whole frame) is not ported:
//! the locate layer says where to look, so nothing here searches a frame.

use std::ops::Range;

/// A grey image, row-major.
#[derive(Clone, PartialEq)]
pub struct Gray {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

impl std::fmt::Debug for Gray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gray({}x{})", self.w, self.h)
    }
}

impl Gray {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            v: vec![0.0; w * h],
        }
    }

    pub fn get(&self, x: usize, y: usize) -> f32 {
        self.v[y * self.w + x]
    }

    pub fn map(&self, f: impl Fn(f32) -> f32) -> Self {
        Self {
            w: self.w,
            h: self.h,
            v: self.v.iter().map(|&x| f(x)).collect(),
        }
    }

    /// (v − lo) / (hi − lo), clipped to 0..1.
    pub fn ramp(&self, lo: f32, hi: f32) -> Self {
        self.map(|x| ((x - lo) / (hi - lo)).clamp(0.0, 1.0))
    }

    /// Bilinear sample at pixel coordinates (a pixel's centre is its
    /// index); 0 outside.
    pub fn at(&self, x: f32, y: f32) -> f32 {
        if self.w < 2 || self.h < 2 {
            return 0.0;
        }
        // the last row and column sample exactly on the edge
        let (xm, ym) = ((self.w - 1) as f32, (self.h - 1) as f32);
        if !(x >= 0.0 && y >= 0.0 && x <= xm && y <= ym) {
            return 0.0;
        }
        let (x0, y0) = ((x as usize).min(self.w - 2), (y as usize).min(self.h - 2));
        let (tx, ty) = (x - x0 as f32, y - y0 as f32);
        let i = y0 * self.w + x0;
        self.v[i] * (1.0 - tx) * (1.0 - ty)
            + self.v[i + 1] * tx * (1.0 - ty)
            + self.v[i + self.w] * (1.0 - tx) * ty
            + self.v[i + self.w + 1] * tx * ty
    }

    /// The rect (x, y, w, h), clipped to the image.
    pub fn crop(&self, x: usize, y: usize, w: usize, h: usize) -> Self {
        let (x, y) = (x.min(self.w), y.min(self.h));
        let (w, h) = (w.min(self.w - x), h.min(self.h - y));
        let mut v = Vec::with_capacity(w * h);
        for r in y..y + h {
            v.extend_from_slice(&self.v[r * self.w + x..r * self.w + x + w]);
        }
        Self { w, h, v }
    }

    /// Padded by `n` zero pixels on every side.
    pub fn padded(&self, n: usize) -> Self {
        let (w, h) = (self.w + 2 * n, self.h + 2 * n);
        let mut v = vec![0.0; w * h];
        for y in 0..self.h {
            v[(y + n) * w + n..(y + n) * w + n + self.w]
                .copy_from_slice(&self.v[y * self.w..(y + 1) * self.w]);
        }
        Self { w, h, v }
    }

    /// `take` (max or min) over a k x k square, edges clamped: a pass along
    /// the rows, then one down the columns.
    ///
    /// Both passes are van Herk's running blocks (three `take`s a sample
    /// whatever `k`); the one down the columns runs on whole rows at once.
    /// `none`: what `take` keeps anything against (∞ for a min).
    pub(crate) fn filter<F: Fn(f32, f32) -> f32 + Copy>(&self, k: usize, take: F, none: f32) -> Self {
        let (w, h) = (self.w, self.h);
        if w == 0 || h == 0 || k <= 1 {
            return self.clone();
        }
        let mut rows = vec![0.0; w * h];
        let mut tmp = Vec::new();
        for (src, dst) in self.v.chunks_exact(w).zip(rows.chunks_exact_mut(w)) {
            slide(src, dst, k, &mut tmp, take, none);
        }
        // down the columns: rows padded with `none` above and below, so
        // every window is whole
        let r = k / 2;
        let k = 2 * r + 1;
        let m = h + 2 * r;
        let row = |j: usize| (j >= r && j < r + h).then(|| &rows[(j - r) * w..(j - r + 1) * w]);
        let mut g = vec![none; m * w];
        for j in 0..m {
            let (before, here) = g.split_at_mut(j * w);
            let here = &mut here[..w];
            match (j % k == 0, row(j)) {
                (true, Some(src)) => here.copy_from_slice(src),
                (true, None) => {}
                (false, src) => {
                    let prev = &before[(j - 1) * w..];
                    match src {
                        Some(src) => {
                            for ((o, p), s) in here.iter_mut().zip(prev).zip(src) {
                                *o = take(*p, *s);
                            }
                        }
                        None => here.copy_from_slice(&prev[..w]),
                    }
                }
            }
        }
        let mut hh = vec![none; m * w];
        for j in (0..m).rev() {
            let (here, after) = hh.split_at_mut((j + 1) * w);
            let here = &mut here[j * w..];
            match (j == m - 1 || j % k == k - 1, row(j)) {
                (true, Some(src)) => here.copy_from_slice(src),
                (true, None) => {}
                (false, src) => {
                    let next = &after[..w];
                    match src {
                        Some(src) => {
                            for ((o, n), s) in here.iter_mut().zip(next).zip(src) {
                                *o = take(*n, *s);
                            }
                        }
                        None => here.copy_from_slice(next),
                    }
                }
            }
        }
        let mut out = vec![0.0; w * h];
        for y in 0..h {
            let (a, b) = (&hh[y * w..(y + 1) * w], &g[(y + 2 * r) * w..(y + 2 * r + 1) * w]);
            for ((o, a), b) in out[y * w..(y + 1) * w].iter_mut().zip(a).zip(b) {
                *o = take(*a, *b);
            }
        }
        Self { w, h, v: out }
    }

    /// Grey dilation (max) over a k x k square.
    pub fn max_filter(&self, k: usize) -> Self {
        self.filter(k, f32::max, f32::NEG_INFINITY)
    }

    /// Grey erosion (min) over a k x k square.
    pub fn min_filter(&self, k: usize) -> Self {
        self.filter(k, f32::min, f32::INFINITY)
    }

    /// Thin dark lines: (closing − v) / gain, clipped to 0..1 (closing = a
    /// max then a min filter over k x k).
    pub fn blackhat(&self, k: usize, gain: f32) -> Self {
        let closed = self.max_filter(k).min_filter(k);
        Self {
            w: self.w,
            h: self.h,
            v: closed
                .v
                .iter()
                .zip(&self.v)
                .map(|(c, x)| ((c - x) / gain).clamp(0.0, 1.0))
                .collect(),
        }
    }

    /// Gaussian blur (separable, kernel ±3σ, edges clamped): the glow the
    /// game's bloom puts around rendered text.
    pub fn blur(&self, sigma: f32) -> Self {
        if sigma <= 0.0 || self.w == 0 || self.h == 0 {
            return self.clone();
        }
        let r = (3.0 * sigma).ceil() as isize;
        let k: Vec<f32> = (-r..=r)
            .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
            .collect();
        let sum: f32 = k.iter().sum();
        let k: Vec<f32> = k.into_iter().map(|v| v / sum).collect();
        let (w, h) = (self.w as isize, self.h as isize);
        let pass = |src: &[f32], horizontal: bool| -> Vec<f32> {
            let mut out = vec![0.0; src.len()];
            for y in 0..h {
                for x in 0..w {
                    let mut acc = 0.0;
                    for (j, kv) in k.iter().enumerate() {
                        let d = j as isize - r;
                        let (xx, yy) = if horizontal {
                            ((x + d).clamp(0, w - 1), y)
                        } else {
                            (x, (y + d).clamp(0, h - 1))
                        };
                        acc += kv * src[(yy * w + xx) as usize];
                    }
                    out[(y * w + x) as usize] = acc;
                }
            }
            out
        };
        Self {
            w: self.w,
            h: self.h,
            v: pass(&pass(&self.v, true), false),
        }
    }
}

/// Min or max (`take`) over a window of `k` samples around each sample of
/// `src` (`k / 2` either side), the window cut off at the ends: van Herk's
/// running blocks, three `take`s a sample whatever `k`.
fn slide<F: Fn(f32, f32) -> f32>(
    src: &[f32],
    dst: &mut [f32],
    k: usize,
    tmp: &mut Vec<f32>,
    take: F,
    none: f32,
) {
    let n = src.len();
    if n == 0 {
        return;
    }
    let r = k / 2;
    // the blocks are a whole window wide, so every window spans at most two
    let k = 2 * r + 1;
    // the ends padded with what `take` keeps anything against, so that
    // every window is whole
    let m = n + 2 * r;
    tmp.clear();
    tmp.resize(3 * m, none);
    let (s, gh) = tmp.split_at_mut(m);
    let (g, h) = gh.split_at_mut(m);
    s[r..r + n].copy_from_slice(src);
    // g: from each block's start up to the sample; h: from the sample to
    // its block's end
    let mut at = 0;
    for i in 0..m {
        g[i] = if at == 0 { s[i] } else { take(g[i - 1], s[i]) };
        at = if at + 1 == k { 0 } else { at + 1 };
    }
    // the last block may be cut short: it ends at the end
    let mut at = (m - 1) % k;
    for i in (0..m).rev() {
        h[i] = if i == m - 1 || at == k - 1 {
            s[i]
        } else {
            take(h[i + 1], s[i])
        };
        at = if at == 0 { k - 1 } else { at - 1 };
    }
    // the window of sample i is i..=i + 2r padded: a block's tail and the
    // next one's head, or one whole block
    for (i, d) in dst.iter_mut().enumerate() {
        *d = take(h[i], g[i + 2 * r]);
    }
}

/// The byte order of a frame's pixels. The fourth byte (alpha) is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Rgba,
    /// What Windows captures hand out.
    Bgra,
}

/// Which grey view of a pixel's three colours a patch is cut from.
///
/// The game's bloom drives coloured HUD text into saturation in its
/// strongest channel first: there the glow fills a glyph's holes (a dotted
/// 0 looks like an 8), while the weaker channels still show them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Channel {
    /// The largest of the three: text of any colour stands out, and clips
    /// first.
    #[default]
    Brightest,
    Red,
    Green,
    Blue,
}

/// Where an element's own pixel grid lies on screen: local (0, 0) is at
/// screen (`x`, `y`), one local pixel is `scale` screen pixels, and the
/// grid is turned by `angle` degrees clockwise as seen on screen (y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub angle: f32,
}

impl Pose {
    /// Upright at (x, y), one local pixel per screen pixel.
    pub fn at(x: f32, y: f32) -> Self {
        Self {
            x,
            y,
            scale: 1.0,
            angle: 0.0,
        }
    }

    /// The screen position of local (u, v).
    pub fn to_screen(&self, u: f32, v: f32) -> (f32, f32) {
        let (s, c) = self.angle.to_radians().sin_cos();
        (
            self.x + self.scale * (c * u - s * v),
            self.y + self.scale * (s * u + c * v),
        )
    }

    /// The same grid with its origin moved to local (u, v).
    pub fn moved(&self, u: f32, v: f32) -> Self {
        let (x, y) = self.to_screen(u, v);
        Self { x, y, ..*self }
    }
}

/// A captured frame, borrowed: four bytes per pixel.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    bytes: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
    order: Order,
}

impl<'a> Frame<'a> {
    /// `stride`: bytes from one row's start to the next (captures pad
    /// rows). `None` when the bytes don't hold `height` such rows.
    pub fn new(
        bytes: &'a [u8],
        width: usize,
        height: usize,
        stride: usize,
        order: Order,
    ) -> Option<Self> {
        let fits = width > 0
            && height > 0
            && stride >= width * 4
            && bytes.len() >= stride * (height - 1) + width * 4;
        fits.then_some(Self {
            bytes,
            width,
            height,
            stride,
            order,
        })
    }

    /// Tightly packed RGBA.
    pub fn rgba(bytes: &'a [u8], width: usize, height: usize) -> Option<Self> {
        Self::new(bytes, width, height, width * 4, Order::Rgba)
    }

    /// Tightly packed BGRA.
    pub fn bgra(bytes: &'a [u8], width: usize, height: usize) -> Option<Self> {
        Self::new(bytes, width, height, width * 4, Order::Bgra)
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// The pixel's red, green, blue.
    pub fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        let i = y * self.stride + x * 4;
        let p = &self.bytes[i..i + 3];
        match self.order {
            Order::Rgba => [p[0], p[1], p[2]],
            Order::Bgra => [p[2], p[1], p[0]],
        }
    }

    /// One grey value of the pixel's three colours, 0..255.
    fn value_of(&self, x: usize, y: usize, channel: Channel) -> f32 {
        let i = y * self.stride + x * 4;
        let p = &self.bytes[i..i + 3];
        let (first, last) = (p[0] as f32, p[2] as f32);
        match (channel, self.order) {
            (Channel::Brightest, _) => p[0].max(p[1]).max(p[2]) as f32,
            (Channel::Green, _) => p[1] as f32,
            (Channel::Red, Order::Rgba) | (Channel::Blue, Order::Bgra) => first,
            (Channel::Red, Order::Bgra) | (Channel::Blue, Order::Rgba) => last,
        }
    }

    /// The rect (x, y, w, h) of `pose`'s grid, one sample per local pixel
    /// (bilinear): the brightest channel, 0..255, upright and at the
    /// element's own scale. Outside the frame is 0. `w` and `h` round to
    /// whole samples; the first sample is at local (x, y).
    pub fn patch(&self, pose: &Pose, rect: [f32; 4]) -> Gray {
        self.patch_of(pose, rect, Channel::Brightest)
    }

    /// [`Frame::patch`] of another grey view of the colours.
    pub fn patch_of(&self, pose: &Pose, rect: [f32; 4], channel: Channel) -> Gray {
        let [l, t, w, h] = rect;
        let (w, h) = (w.round().max(0.0) as usize, h.round().max(0.0) as usize);
        let (sin, cos) = pose.angle.to_radians().sin_cos();
        let (ux, uy) = (pose.scale * cos, pose.scale * sin);
        let (xm, ym) = ((self.width - 1) as f32, (self.height - 1) as f32);
        let mut v = Vec::with_capacity(w * h);
        for py in 0..h {
            let lv = t + py as f32;
            // local (l, lv) on screen; each step right adds (ux, uy)
            let (mut sx, mut sy) = (pose.x + l * ux - lv * uy, pose.y + l * uy + lv * ux);
            for _ in 0..w {
                v.push(if sx >= 0.0 && sy >= 0.0 && sx <= xm && sy <= ym {
                    let x0 = (sx as usize).min(self.width.saturating_sub(2));
                    let y0 = (sy as usize).min(self.height.saturating_sub(2));
                    let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
                    let (tx, ty) = (sx - x0 as f32, sy - y0 as f32);
                    self.value_of(x0, y0, channel) * (1.0 - tx) * (1.0 - ty)
                        + self.value_of(x1, y0, channel) * tx * (1.0 - ty)
                        + self.value_of(x0, y1, channel) * (1.0 - tx) * ty
                        + self.value_of(x1, y1, channel) * tx * ty
                } else {
                    0.0
                });
                sx += ux;
                sy += uy;
            }
        }
        Gray { w, h, v }
    }

    /// A `w` x `h` grid of samples (bilinear), the first at screen
    /// `origin`, each next one `right` further along a row and `down`
    /// further from row to row: for a grid seen at an angle, whose two
    /// axes a [`Pose`]'s one scale and tilt don't describe. Outside the
    /// frame is 0.
    pub fn patch_along(
        &self,
        origin: [f32; 2],
        right: [f32; 2],
        down: [f32; 2],
        (w, h): (usize, usize),
        channel: Channel,
    ) -> Gray {
        let (xm, ym) = ((self.width - 1) as f32, (self.height - 1) as f32);
        let mut v = Vec::with_capacity(w * h);
        for py in 0..h {
            let (mut sx, mut sy) = (
                origin[0] + py as f32 * down[0],
                origin[1] + py as f32 * down[1],
            );
            for _ in 0..w {
                v.push(if sx >= 0.0 && sy >= 0.0 && sx <= xm && sy <= ym {
                    let x0 = (sx as usize).min(self.width.saturating_sub(2));
                    let y0 = (sy as usize).min(self.height.saturating_sub(2));
                    let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
                    let (tx, ty) = (sx - x0 as f32, sy - y0 as f32);
                    self.value_of(x0, y0, channel) * (1.0 - tx) * (1.0 - ty)
                        + self.value_of(x1, y0, channel) * tx * (1.0 - ty)
                        + self.value_of(x0, y1, channel) * (1.0 - tx) * ty
                        + self.value_of(x1, y1, channel) * tx * ty
                } else {
                    0.0
                });
                sx += right[0];
                sy += right[1];
            }
        }
        Gray { w, h, v }
    }
}

/// How the feature maps are cut from the brightest channel (0..255).
/// [`Default`] is what the mining HUD at 2560x1440 was read with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkParams {
    /// The ink ramp: 0 at `lo`, 1 at `hi`. High up, so the glow stays out
    /// of the glyphs' holes.
    pub lo: f32,
    pub hi: f32,
    /// When not 0: the ink is taken against the local background, an
    /// opening over this many px (wider than a glyph, narrower than a bar
    /// text is drawn on), and `lo`/`hi` are fractions of the way from the
    /// background to saturation.
    pub open: usize,
    /// The closing's square, px: wider than a shadow line, narrower than
    /// the dark things behind the HUD.
    pub close: usize,
    /// Brightness drop that counts as full shadow.
    pub gain: f32,
}

impl Default for InkParams {
    fn default() -> Self {
        Self {
            lo: 238.0,
            hi: 252.0,
            open: 0,
            close: 5,
            gain: 60.0,
        }
    }
}

/// The two maps text is matched on, both 0..1.
#[derive(Debug, Clone)]
pub struct Features {
    /// Bright text.
    pub ink: Gray,
    /// The text's dark shadow and the holes of its glyphs.
    pub shadow: Gray,
}

impl Features {
    /// From a patch of the brightest channel ([`Frame::patch`]).
    pub fn of(value: &Gray, p: &InkParams) -> Self {
        Self {
            ink: Self::ink(value, p),
            shadow: value.blackhat(p.close, p.gain),
        }
    }

    /// The ink of text of any colour over any background: each channel's
    /// ink against that channel's own background, and per pixel the most
    /// of the three.
    ///
    /// The brightest channel alone loses text over a bright background
    /// that is not grey: over a sunlit sky (red 249, blue 221) white text
    /// stands 6 levels out in red and 34 in blue, so the largest of the
    /// channels is flat where the smallest still shows every glyph. Over a
    /// grey or dark background the three inks agree and the most of them
    /// is the brightest channel's.
    pub fn ink_of(channels: [&Gray; 3], p: &InkParams) -> Gray {
        let [r, g, b] = channels.map(|c| Self::ink(c, p));
        let mut out = r;
        for (o, (g, b)) in out.v.iter_mut().zip(g.v.iter().zip(&b.v)) {
            *o = o.max(*g).max(*b);
        }
        out
    }

    /// The ink map alone, for a reader that matches nothing on the shadow.
    pub fn ink(value: &Gray, p: &InkParams) -> Gray {
        if p.open == 0 {
            return value.ramp(p.lo, p.hi);
        }
        Self::ink_against(value, &Self::background(value, p.open), p)
    }

    /// The local background text stands on: an opening over `open` px,
    /// wider than a glyph's stroke.
    pub fn background(value: &Gray, open: usize) -> Gray {
        value.min_filter(open).max_filter(open)
    }

    /// [`Features::ink`] against a background already known (`p.open` not
    /// 0): the same band cut a fraction of a pixel aside stands on the
    /// same background.
    pub fn ink_against(value: &Gray, bg: &Gray, p: &InkParams) -> Gray {
        let mut ink = value.clone();
        for (v, b) in ink.v.iter_mut().zip(&bg.v) {
            // little room above a near-saturated background: no ink
            let rel = (*v - b) / (255.0 - b).max(48.0);
            *v = ((rel - p.lo) / (p.hi - p.lo)).clamp(0.0, 1.0);
        }
        ink
    }
}

/// How [`clear_view`] tells a view that shows a text's shape from one that
/// clips or doesn't show it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClearParams {
    /// The text's footprint: where the ink is at least `ink`; what is
    /// behind it: where the ink is at most `off`.
    pub ink: f32,
    pub off: f32,
    /// A channel clips when more than `clipped` of the footprint is at
    /// `clip` (0..255) or above.
    pub clip: f32,
    pub clipped: f32,
    /// How many channels must be unclipped for a view (1..=3). With two there is
    /// a difference of channels, which drops what is behind the text; one
    /// alone (near-white text) has only its opening against that, and
    /// over a bright textured rock it is a worse witness than the ink.
    pub channels: usize,
    /// A view shows the text when its peak stands at least this far
    /// (0..255) over the background, and half of the footprint stands at
    /// least `filled` of that: a bright thing behind one end of the line
    /// has a peak too, and leaves the rest of the footprint dark.
    pub contrast: f32,
    pub filled: f32,
    /// The background of a single channel: an opening over this many px,
    /// as for the ink.
    pub open: usize,
    /// The view is 0 up to this share of the way from the background to
    /// the text's peak: keeps the texture behind the HUD out.
    pub lo: f32,
    /// Candidates whose text stands at least this share as high over the
    /// background as the best one's join the view, weighted from 0 here to
    /// 1 at the best: near-ties are mixed, not picked between.
    pub near: f32,
}

impl Default for ClearParams {
    fn default() -> Self {
        Self {
            ink: 0.5,
            off: 0.05,
            clip: 250.0,
            clipped: 0.1,
            channels: 1,
            contrast: 20.0,
            filled: 0.25,
            open: 21,
            lo: 0.15,
            near: 0.8,
        }
    }
}

/// A text band as its unclipped colour channels show it, 0 (background)
/// to 1 (the text's peak): linear in the glyphs' coverage, so their holes
/// are open where the brightest channel's bloom has filled them.
///
/// The candidates are each unclipped channel over its local background,
/// and each difference of two of them: the HUD adds its colour to what is
/// behind it, and what is behind it (rock, snow, sky) is near grey, so a
/// difference of channels keeps the text and drops the texture. The one
/// whose text stands highest over what is left of the background is the
/// view, mixed with those that stand nearly as high ([`ClearParams::near`]).
///
/// `channels`: the band's red, green and blue ([`Frame::patch_of`]);
/// `ink`: its ink map, which says where the text is; `cols`: the columns
/// the text is in (a neighbour's text in the band is not this text's
/// colour). `None` when no channel shows the text without clipping: white
/// text, or none.
pub fn clear_view(
    channels: [&Gray; 3],
    ink: &Gray,
    cols: Range<usize>,
    p: &ClearParams,
) -> Option<Gray> {
    let bg = channels.map(|c| Features::background(c, p.open));
    clear_view_against(channels, [&bg[0], &bg[1], &bg[2]], ink, cols, p)
}

/// [`clear_view`] with each channel's background already known (an
/// opening over about `p.open` px): the same band cut a fraction of a
/// pixel aside stands on the same background.
pub fn clear_view_against(
    channels: [&Gray; 3],
    backgrounds: [&Gray; 3],
    ink: &Gray,
    cols: Range<usize>,
    p: &ClearParams,
) -> Option<Gray> {
    let (w, h) = (ink.w, ink.h);
    if channels
        .iter()
        .chain(&backgrounds)
        .any(|c| (c.w, c.h) != (w, h))
    {
        return None;
    }
    let cols = cols.start.min(w)..cols.end.min(w);
    let inside = |keep: &dyn Fn(f32) -> bool| -> Vec<usize> {
        (0..h)
            .flat_map(|y| cols.clone().map(move |x| y * w + x))
            .filter(|&i| keep(ink.v[i]))
            .collect()
    };
    let (text, behind) = (inside(&|v| v >= p.ink), inside(&|v| v <= p.off));
    if text.len() < 8 || behind.len() < 8 {
        return None;
    }
    let clear: Vec<(&Gray, &Gray)> = channels
        .into_iter()
        .zip(backgrounds)
        .filter(|(c, _)| {
            let clipped = text.iter().filter(|&&i| c.v[i] >= p.clip).count();
            clipped as f32 <= p.clipped * text.len() as f32
        })
        .collect();
    if clear.len() < p.channels {
        return None;
    }
    // `of`'s values at `at`, highest first
    let sorted = |of: &Gray, at: &[usize]| {
        let mut v: Vec<f32> = at.iter().map(|&i| of.v[i]).collect();
        v.sort_by(|a, b| b.total_cmp(a));
        v
    };
    // every candidate that shows the text: how far its text stands over
    // what is left of the background, its peak, and itself
    let mut shown: Vec<(f32, f32, Gray)> = Vec::new();
    let mut offer = |over: Gray| {
        // the peak: the footprint's brightest tenth (stroke centres; the
        // rest of it is glow), against the brightest tenth of what is left
        // behind the text
        let on = sorted(&over, &text);
        let (peak, half) = (on[on.len() / 10], on[on.len() / 2]);
        let rest = sorted(&over, &behind)[behind.len() / 10].max(0.02 * peak);
        if peak >= p.contrast && half >= p.filled * peak {
            shown.push((peak / rest, peak, over));
        }
    };
    for (i, &(a, bg)) in clear.iter().enumerate() {
        let mut over = a.clone();
        for (v, b) in over.v.iter_mut().zip(&bg.v) {
            *v = (*v - b).max(0.0);
        }
        offer(over);
        for &(b, _) in clear.iter().skip(i + 1) {
            // the difference is flat behind the text: its median there is
            // the background
            let mut d = Gray::new(w, h);
            for (o, (x, y)) in d.v.iter_mut().zip(a.v.iter().zip(&b.v)) {
                *o = x - y;
            }
            let mut m: Vec<f32> = behind.iter().map(|&i| d.v[i]).collect();
            m.sort_by(f32::total_cmp);
            let mid = m[m.len() / 2];
            offer(d.map(|v| (v - mid).max(0.0)));
            offer(d.map(|v| (mid - v).max(0.0)));
        }
    }
    mixed(&shown, (w, h), p)
}

/// The candidates `shown` (how far its text stands over the background,
/// its peak, itself) as one view, 0 to 1: the one whose text stands
/// highest, joined by those that stand about as high
/// ([`ClearParams::near`]), each the more the nearer it comes.
///
/// Two candidates often stand within a few percent of each other, and
/// they can read a digit differently: picking one outright let a
/// hundredth of a pixel of registration choose which, and with it the
/// digit. Mixed, the view moves as little as its candidates do.
fn mixed(shown: &[(f32, f32, Gray)], (w, h): (usize, usize), p: &ClearParams) -> Option<Gray> {
    let top = shown.iter().map(|s| s.0).fold(0.0f32, f32::max);
    let weight = |ratio: f32| ((ratio / top - p.near) / (1.0 - p.near)).max(0.0);
    let mut out = Gray::new(w, h);
    let mut sum = 0.0;
    for (ratio, peak, over) in shown {
        let k = weight(*ratio);
        if k <= 0.0 {
            continue;
        }
        sum += k;
        for (o, v) in out.v.iter_mut().zip(&over.v) {
            *o += k * ((v / peak - p.lo) / (1.0 - p.lo)).clamp(0.0, 1.0);
        }
    }
    (sum > 0.0).then(|| out.map(|v| v / sum))
}

/// A text band as the whole range of its ink shows it, 0 (background) to
/// 1 (the text's peak): for text no colour channel shows unclipped
/// ([`clear_view`] has nothing), read with templates that keep a glyph's
/// holes where the ink's ramp, and the templates drawn for it, close them.
///
/// `level`: how far each pixel stands from its background towards
/// saturation ([`Features::ink_of`] with a ramp from 0 to 1); `ink` and
/// `cols` say where the text is, as for [`clear_view`]; of `p` its `ink`
/// and `lo` count. `None` when there is too little text to take a peak
/// from.
pub fn plain_view(level: &Gray, ink: &Gray, cols: Range<usize>, p: &ClearParams) -> Option<Gray> {
    if (level.w, level.h) != (ink.w, ink.h) {
        return None;
    }
    let cols = cols.start.min(ink.w)..cols.end.min(ink.w);
    let mut on: Vec<f32> = (0..ink.h)
        .flat_map(|y| cols.clone().map(move |x| y * ink.w + x))
        .filter(|&i| ink.v[i] >= p.ink)
        .map(|i| level.v[i])
        .collect();
    if on.len() < 8 {
        return None;
    }
    // the peak as in a clear view: the footprint's brightest tenth
    on.sort_by(|a, b| b.total_cmp(a));
    let peak = on[on.len() / 10].max(1e-3);
    Some(level.map(|v| ((v / peak - p.lo) / (1.0 - p.lo)).clamp(0.0, 1.0)))
}

// ── NCC ─────────────────────────────────────────────────────────────────────

/// Windows flatter than this (Σ(v − mean)²) have no shape to match.
const FLAT: f64 = 1e-6;

/// `t` minus its mean, scaled to unit norm; `None` for a flat image.
pub(crate) fn unit(t: &Gray) -> Option<Vec<f32>> {
    let n = t.v.len() as f64;
    if n == 0.0 {
        return None;
    }
    let mean = t.v.iter().map(|&v| v as f64).sum::<f64>() / n;
    let var: f64 = t.v.iter().map(|&v| (v as f64 - mean).powi(2)).sum();
    if var <= FLAT {
        return None;
    }
    let k = var.sqrt();
    Some(
        t.v.iter()
            .map(|&v| ((v as f64 - mean) / k) as f32)
            .collect(),
    )
}

/// Summed-area tables of an image and of its square, for window variances.
pub(crate) struct Stats {
    w1: usize,
    s: Vec<f64>,
    ss: Vec<f64>,
}

impl Stats {
    pub(crate) fn new(img: &Gray) -> Self {
        let w1 = img.w + 1;
        let mut s = vec![0.0; w1 * (img.h + 1)];
        let mut ss = vec![0.0; w1 * (img.h + 1)];
        for y in 0..img.h {
            let (mut r, mut rr) = (0.0, 0.0);
            for x in 0..img.w {
                let v = img.v[y * img.w + x] as f64;
                r += v;
                rr += v * v;
                s[(y + 1) * w1 + x + 1] = s[y * w1 + x + 1] + r;
                ss[(y + 1) * w1 + x + 1] = ss[y * w1 + x + 1] + rr;
            }
        }
        Self { w1, s, ss }
    }

    /// Σ(v − mean)² over the window, which must lie in the image.
    pub(crate) fn var(&self, x: usize, y: usize, w: usize, h: usize) -> f64 {
        let (a, b) = (y * self.w1 + x, (y + h) * self.w1 + x);
        let box_ = |t: &[f64]| t[b + w] - t[b] - t[a + w] + t[a];
        let (s, ss) = (box_(&self.s), box_(&self.ss));
        ss - s * s / (w * h) as f64
    }
}

/// Σ u·window for the unit template `u` (`w` x `h`) with its top-left at
/// (x0 + i, y) for every i of `out`: accumulated across x so the loop
/// vectorises. The template must fit at each.
pub(crate) fn row_dots(
    img: &Gray,
    u: &[f32],
    w: usize,
    h: usize,
    x0: usize,
    y: usize,
    out: &mut [f32],
) {
    let nx = out.len();
    out.fill(0.0);
    for ty in 0..h {
        let row = &img.v[(y + ty) * img.w + x0..(y + ty + 1) * img.w];
        for tx in 0..w {
            let c = u[ty * w + tx];
            if c == 0.0 {
                continue;
            }
            for (o, a) in out.iter_mut().zip(&row[tx..tx + nx]) {
                *o += c * a;
            }
        }
    }
}

/// A template prepared for NCC: centred and scaled to unit norm once.
#[derive(Debug, Clone)]
pub struct Template {
    w: usize,
    h: usize,
    unit: Vec<f32>,
    spread: f64,
}

impl Template {
    /// `None` when `t` is empty or flat (no shape to match).
    pub fn new(t: &Gray) -> Option<Self> {
        if t.w == 0 || t.h == 0 || t.v.len() != t.w * t.h {
            return None;
        }
        let unit = unit(t)?;
        let n = t.v.len() as f64;
        let mean = t.v.iter().map(|&v| v as f64).sum::<f64>() / n;
        let spread = t.v.iter().map(|&v| (v as f64 - mean).powi(2)).sum();
        Some(Self {
            w: t.w,
            h: t.h,
            unit,
            spread,
        })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.w, self.h)
    }

    /// Σ(t − mean)²: for a window floor relative to the template's own
    /// contrast (`0.02 * t.spread()`, say).
    pub fn spread(&self) -> f64 {
        self.spread
    }
}

/// A template's best place in an image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    /// NCC, −1..1.
    pub score: f32,
    /// The template's top-left.
    pub x: usize,
    pub y: usize,
}

/// An image prepared for NCC: borrowed, plus its summed-area tables. Build
/// one per image and score every template in it.
pub struct Scorer<'a> {
    img: &'a Gray,
    stats: Stats,
}

impl<'a> Scorer<'a> {
    pub fn new(img: &'a Gray) -> Self {
        Self {
            img,
            stats: Stats::new(img),
        }
    }

    pub fn image(&self) -> &Gray {
        self.img
    }

    pub(crate) fn stats(&self) -> &Stats {
        &self.stats
    }

    /// The NCC of `t` with its top-left at (x, y); `None` where it doesn't
    /// fit whole. A flat window scores 0.
    pub fn at(&self, t: &Template, x: i64, y: i64) -> Option<f32> {
        self.best(t, x..x + 1, y..y + 1, 0.0)
            .filter(|m| (m.x as i64, m.y as i64) == (x, y))
            .map(|m| m.score)
    }

    /// The best NCC of `t` with its top-left at x in `xs` and y in `ys`,
    /// over the positions where it fits whole (the first in row order on
    /// ties). A window whose Σ(v − mean)² is at most `floor` scores 0.
    /// `None` when no position fits.
    pub fn best(&self, t: &Template, xs: Range<i64>, ys: Range<i64>, floor: f64) -> Option<Match> {
        let mut best: Option<Match> = None;
        self.scan(t, xs, ys, floor, |score, x, y| {
            if best.is_none_or(|b| score > b.score) {
                best = Some(Match { score, x, y });
            }
        });
        best
    }

    /// The NCC of `t` at every position where it fits whole: a
    /// (w − tw + 1) x (h − th + 1) map.
    pub fn map(&self, t: &Template, floor: f64) -> Gray {
        let (w, h) = (
            (self.img.w + 1).saturating_sub(t.w),
            (self.img.h + 1).saturating_sub(t.h),
        );
        let mut out = Gray::new(w, h);
        self.scan(t, 0..w as i64, 0..h as i64, floor, |v, x, y| {
            out.v[y * w + x] = v;
        });
        out
    }

    fn scan(
        &self,
        t: &Template,
        xs: Range<i64>,
        ys: Range<i64>,
        floor: f64,
        mut each: impl FnMut(f32, usize, usize),
    ) {
        let img = self.img;
        if t.w > img.w || t.h > img.h {
            return;
        }
        let clip = |r: Range<i64>, max: usize| {
            let lo = r.start.max(0) as usize;
            let hi = r.end.min(max as i64 + 1).max(0) as usize;
            lo..hi.max(lo)
        };
        let (xs, ys) = (clip(xs, img.w - t.w), clip(ys, img.h - t.h));
        if xs.is_empty() || ys.is_empty() {
            return;
        }
        let floor = floor.max(FLAT);
        let mut dots = vec![0.0f32; xs.len()];
        for y in ys {
            row_dots(img, &t.unit, t.w, t.h, xs.start, y, &mut dots);
            for (i, &d) in dots.iter().enumerate() {
                let x = xs.start + i;
                let var = self.stats.var(x, y, t.w, t.h);
                let v = if var > floor {
                    (d / var.sqrt() as f32).clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                each(v, x, y);
            }
        }
    }
}

/// NCC of `t` with its top-left at (x, y) in `img`, computed plainly; 0
/// outside or for a flat window. For one score; many go through a
/// [`Scorer`].
pub fn ncc_at(img: &Gray, x: i64, y: i64, t: &Gray) -> f32 {
    if x < 0 || y < 0 || x as usize + t.w > img.w || y as usize + t.h > img.h {
        return 0.0;
    }
    let n = (t.w * t.h) as f32;
    let (mut si, mut sii, mut st, mut stt, mut sit) = (0.0f32, 0.0, 0.0, 0.0, 0.0);
    for ty in 0..t.h {
        let row = (y as usize + ty) * img.w + x as usize;
        for tx in 0..t.w {
            let a = img.v[row + tx];
            let b = t.v[ty * t.w + tx];
            si += a;
            sii += a * a;
            st += b;
            stt += b * b;
            sit += a * b;
        }
    }
    let vi = sii - si * si / n;
    let vt = stt - st * st / n;
    if vi <= 1e-6 || vt <= 1e-6 {
        return 0.0;
    }
    (sit - si * st / n) / (vi * vt).sqrt()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn noise(w: usize, h: usize, seed: u32) -> Gray {
        let mut g = Gray::new(w, h);
        let mut s = seed;
        for v in g.v.iter_mut() {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *v = (s >> 16) as f32 / 65_536.0;
        }
        g
    }

    /// An RGBA frame whose green is `f(x, y)` and whose other channels are
    /// darker.
    fn frame_of(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut b = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let g = f(x, y);
                b.extend([g / 2, g, g / 3, 255]);
            }
        }
        b
    }

    #[test]
    fn a_frame_reads_either_byte_order_and_padded_rows() {
        // 2x2, stride 12: four bytes of padding per row
        let rows = [[10, 20, 30, 255, 40, 50, 60, 255], [1, 2, 3, 0, 7, 8, 9, 0]];
        let mut bytes = Vec::new();
        for r in rows {
            bytes.extend(r);
            bytes.extend([99; 4]);
        }
        let rgba = Frame::new(&bytes, 2, 2, 12, Order::Rgba).unwrap();
        let bgra = Frame::new(&bytes, 2, 2, 12, Order::Bgra).unwrap();
        assert_eq!(rgba.rgb(1, 0), [40, 50, 60]);
        assert_eq!(bgra.rgb(1, 0), [60, 50, 40]);
        assert_eq!(rgba.rgb(0, 1), [1, 2, 3]);
        // the brightest channel is the same in either order
        let whole = [0.0, 0.0, 2.0, 2.0];
        assert_eq!(rgba.patch(&Pose::at(0.0, 0.0), whole).v, [30.0, 60.0, 3.0, 9.0]);
        assert_eq!(bgra.patch(&Pose::at(0.0, 0.0), whole).v, [30.0, 60.0, 3.0, 9.0]);
        // too few bytes for the rows
        assert!(Frame::new(&bytes[..15], 2, 2, 12, Order::Rgba).is_none());
        assert!(Frame::rgba(&bytes, 2, 4).is_none());
    }

    #[test]
    fn an_upright_patch_copies_and_outside_is_black() {
        let bytes = frame_of(10, 8, |x, y| (y * 10 + x) as u8);
        let f = Frame::rgba(&bytes, 10, 8).unwrap();
        let p = f.patch(&Pose::at(2.0, 1.0), [1.0, 2.0, 3.0, 2.0]);
        assert_eq!((p.w, p.h), (3, 2));
        assert_eq!(p.v, [33.0, 34.0, 35.0, 43.0, 44.0, 45.0]);
        // the last row and column are sampled, past them is 0
        let edge = f.patch(&Pose::at(8.0, 6.0), [0.0, 0.0, 3.0, 3.0]);
        assert_eq!(edge.v, [68.0, 69.0, 0.0, 78.0, 79.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_patch_follows_scale_and_tilt() {
        // a smooth ramp: bilinear sampling is exact on it
        let ramp = |x: f32, y: f32| 20.0 + 2.0 * x + 3.0 * y;
        let bytes = frame_of(60, 50, |x, y| ramp(x as f32, y as f32) as u8);
        let f = Frame::rgba(&bytes, 60, 50).unwrap();
        for (scale, angle) in [(1.0, 0.0), (0.88, 0.0), (1.12, 16.0), (1.0, -16.0)] {
            let pose = Pose {
                x: 25.0,
                y: 20.0,
                scale,
                angle,
            };
            let p = f.patch(&pose, [-4.0, -3.0, 9.0, 7.0]);
            for (u, v) in [(0, 0), (8, 0), (0, 6), (4, 3)] {
                let (sx, sy) = pose.to_screen(u as f32 - 4.0, v as f32 - 3.0);
                assert!(
                    (p.get(u, v) - ramp(sx, sy)).abs() < 1e-2,
                    "{scale} {angle} ({u},{v})"
                );
            }
        }
        // a quarter turn clockwise: local +u runs down the screen
        let (x, y) = Pose {
            x: 5.0,
            y: 5.0,
            scale: 2.0,
            angle: 90.0,
        }
        .to_screen(1.0, 0.0);
        assert!((x - 5.0).abs() < 1e-5 && (y - 7.0).abs() < 1e-5);
    }

    #[test]
    fn a_tilted_patch_reads_a_tilted_mark_upright() {
        // a bright bar through (30, 30), tilted 12° clockwise on screen
        let (s, c) = 12f32.to_radians().sin_cos();
        let bytes = frame_of(60, 60, |x, y| {
            let (dx, dy) = (x as f32 - 30.0, y as f32 - 30.0);
            // along and across the bar
            let (a, n) = (c * dx + s * dy, -s * dx + c * dy);
            if a.abs() <= 12.0 && n.abs() <= 1.5 { 255 } else { 0 }
        });
        let f = Frame::rgba(&bytes, 60, 60).unwrap();
        let pose = Pose {
            x: 30.0,
            y: 30.0,
            scale: 1.0,
            angle: 12.0,
        };
        let p = f.patch(&pose, [-14.0, -5.0, 29.0, 11.0]);
        // upright: the middle row is lit along the bar, rows away are dark
        let lit = |y: usize| (4..25).filter(|&x| p.get(x, y) > 128.0).count();
        assert_eq!(lit(5), 21);
        assert_eq!(lit(1), 0);
        assert_eq!(lit(9), 0);
    }

    #[test]
    fn ink_keeps_bright_text_and_shadow_keeps_its_dark_edge() {
        // a bright stroke with a dark line beside it, on mid grey; then the
        // same on a washed-out background
        let scene = |bg: f32| {
            let mut g = Gray::new(20, 9).map(|_| bg);
            for y in 2..7 {
                for x in 8..11 {
                    g.v[y * 20 + x] = 255.0;
                }
                g.v[y * 20 + 11] = 40.0;
            }
            g
        };
        let p = InkParams::default();
        let normal = Features::of(&scene(120.0), &p);
        assert_eq!(normal.ink.get(9, 4), 1.0);
        assert_eq!(normal.ink.get(3, 4), 0.0);
        assert_eq!(normal.shadow.get(11, 4), 1.0);
        assert_eq!(normal.shadow.get(3, 4), 0.0);
        // washed out: the ink is everywhere, the shadow still marks the edge
        let washed = Features::of(&scene(255.0), &p);
        assert_eq!(washed.ink.get(3, 4), 1.0);
        assert_eq!(washed.shadow.get(11, 4), 1.0);
        assert_eq!(washed.shadow.get(9, 4), 0.0);
    }

    /// The filter, pixel by pixel with clamped indices.
    fn filter_ref(g: &Gray, k: usize, take: fn(f32, f32) -> f32) -> Vec<f32> {
        let r = k as isize / 2;
        let (w, h) = (g.w as isize, g.h as isize);
        let at = |v: &[f32], x: isize, y: isize| v[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
        let mut tmp = vec![0.0; g.v.len()];
        let mut out = vec![0.0; g.v.len()];
        for y in 0..h {
            for x in 0..w {
                tmp[(y * w + x) as usize] = (-r..=r).fold(at(&g.v, x, y), |m, d| take(m, at(&g.v, x + d, y)));
            }
        }
        for y in 0..h {
            for x in 0..w {
                out[(y * w + x) as usize] = (-r..=r).fold(at(&tmp, x, y), |m, d| take(m, at(&tmp, x, y + d)));
            }
        }
        out
    }

    #[test]
    fn filters_match_the_pixel_by_pixel_ones() {
        for (w, h) in [(1, 1), (3, 2), (4, 9), (37, 23), (90, 41)] {
            let g = noise(w, h, 7);
            for k in [1, 3, 4, 5, 7, 11, 21] {
                assert_eq!(g.max_filter(k).v, filter_ref(&g, k, f32::max), "{w}x{h} k{k}");
                assert_eq!(g.min_filter(k).v, filter_ref(&g, k, f32::min), "{w}x{h} k{k}");
            }
        }
    }

    #[test]
    fn scores_are_ncc_and_find_a_planted_patch() {
        let img = noise(80, 40, 1);
        let patch = img.crop(41, 17, 13, 9);
        let t = Template::new(&patch).unwrap();
        let s = Scorer::new(&img);
        let m = s.best(&t, 30..60, 10..30, 0.0).unwrap();
        assert_eq!((m.x, m.y), (41, 17));
        assert!((m.score - 1.0).abs() < 1e-4, "{}", m.score);
        let map = s.map(&t, 0.0);
        assert_eq!((map.w, map.h), (68, 32));
        for (y, x) in [(0, 0), (5, 33), (31, 67)] {
            let slow = ncc_at(&img, x as i64, y as i64, &patch);
            assert!((map.get(x, y) - slow).abs() < 1e-4, "{x},{y}");
            assert!((s.at(&t, x as i64, y as i64).unwrap() - slow).abs() < 1e-4);
        }
        assert_eq!(s.at(&t, 70, 0), None);
        assert_eq!(s.at(&t, -1, 0), None);
    }

    #[test]
    fn ranges_are_clipped_and_flat_windows_score_zero() {
        let img = noise(30, 20, 2);
        let t = Template::new(&noise(8, 6, 3)).unwrap();
        let s = Scorer::new(&img);
        let m = s.best(&t, -50..50, -50..50, 0.0).unwrap();
        assert!(m.x <= 22 && m.y <= 14);
        assert!(s.best(&t, 40..50, 0..5, 0.0).is_none());
        assert!(Template::new(&Gray::new(4, 4)).is_none());
        let flat = Gray::new(30, 20);
        assert_eq!(Scorer::new(&flat).best(&t, 0..30, 0..20, 0.0).unwrap().score, 0.0);
        // a floor above every window's spread: all 0
        assert!(s.map(&t, 1e9).v.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn a_patch_of_one_channel_reads_it_in_either_byte_order() {
        let bytes = [10, 20, 30, 255, 60, 50, 40, 255];
        let whole = [0.0, 0.0, 2.0, 1.0];
        let of = |f: &Frame, c| f.patch_of(&Pose::at(0.0, 0.0), whole, c).v;
        let rgba = Frame::rgba(&bytes, 2, 1).unwrap();
        assert_eq!(of(&rgba, Channel::Red), [10.0, 60.0]);
        assert_eq!(of(&rgba, Channel::Green), [20.0, 50.0]);
        assert_eq!(of(&rgba, Channel::Blue), [30.0, 40.0]);
        assert_eq!(of(&rgba, Channel::Brightest), [30.0, 60.0]);
        let bgra = Frame::bgra(&bytes, 2, 1).unwrap();
        assert_eq!(of(&bgra, Channel::Red), [30.0, 40.0]);
        assert_eq!(of(&bgra, Channel::Blue), [10.0, 60.0]);
    }

    /// A 40x24 band with a ring (a glyph with a counter) at its middle:
    /// coverage 0..1, and where its bloom has filled the hole.
    fn ring() -> (Gray, Gray) {
        let mut cover = Gray::new(40, 24);
        let mut filled = Gray::new(40, 24);
        for y in 0..24 {
            for x in 0..40 {
                let r = ((x as f32 - 20.0).powi(2) + (y as f32 - 12.0).powi(2)).sqrt();
                cover.v[y * 40 + x] = (1.5 - (r - 6.0).abs()).clamp(0.0, 1.0);
                filled.v[y * 40 + x] = (7.5 - r).clamp(0.0, 1.0);
            }
        }
        (cover, filled)
    }

    #[test]
    fn a_clear_view_shows_the_hole_a_clipped_channel_has_filled() {
        let (cover, filled) = ring();
        // orange text on a grey texture: red clips and blooms into the
        // hole, green carries the stroke, blue next to nothing
        let rock = noise(40, 24, 7).map(|v| 30.0 + 60.0 * v);
        let on = |gain: f32, of: &Gray| {
            let mut c = rock.clone();
            for (v, k) in c.v.iter_mut().zip(&of.v) {
                *v = (*v + gain * k).min(255.0);
            }
            c
        };
        let (r, g, b) = (on(400.0, &filled), on(120.0, &cover), on(10.0, &cover));
        let p = ClearParams { open: 9, ..ClearParams::default() };
        let view = clear_view([&r, &g, &b], &filled, 0..40, &p).unwrap();
        // the hole is open, the stroke is there, the rock is gone
        assert!(view.get(20, 12) < 0.1, "{}", view.get(20, 12));
        assert!(view.get(26, 12) > 0.8, "{}", view.get(26, 12));
        let behind = (0..24).map(|y| view.get(3, y)).fold(0.0, f32::max);
        assert!(behind < 0.1, "{behind}");
        // a neighbour's columns are not asked: outside `cols` there is no
        // footprint, and too little of one is no view
        assert!(clear_view([&r, &g, &b], &filled, 0..10, &p).is_none());
    }

    #[test]
    fn near_tied_views_are_mixed_not_picked() {
        let (cover, filled) = ring();
        let p = ClearParams::default();
        // two candidates that show the ring: one with its hole, one with
        // it filled; as the second's text comes to stand higher than the
        // first's, the hole fills in steps as small as the change
        let hole = |second: f32| {
            let shown = [(10.0, 1.0, cover.clone()), (second, 1.0, filled.clone())];
            mixed(&shown, (40, 24), &p).unwrap().get(20, 12)
        };
        assert!(hole(7.0) < 0.01 && hole(14.0) > 0.99, "{} {}", hole(7.0), hole(14.0));
        let mut last = hole(7.0);
        for k in 1..=700 {
            let now = hole(7.0 + k as f32 * 0.01);
            assert!((now - last).abs() < 0.01, "{k}: {last} -> {now}");
            last = now;
        }
        // tied, each counts alike
        assert!((hole(10.0) - 0.5).abs() < 1e-6, "{}", hole(10.0));
        // a view far below the top counts not at all
        let shown = [(10.0, 1.0, cover.clone()), (5.0, 1.0, filled.clone())];
        assert_eq!(mixed(&shown, (40, 24), &p).unwrap().get(20, 12), 0.0);
        assert!(mixed(&[], (40, 24), &p).is_none());
    }

    #[test]
    fn a_clear_view_against_its_own_backgrounds_is_the_clear_view() {
        let (cover, filled) = ring();
        let rock = noise(40, 24, 3).map(|v| 30.0 + 60.0 * v);
        let on = |gain: f32, of: &Gray| {
            let mut c = rock.clone();
            for (v, k) in c.v.iter_mut().zip(&of.v) {
                *v = (*v + gain * k).min(255.0);
            }
            c
        };
        let (r, g, b) = (on(400.0, &filled), on(120.0, &cover), on(60.0, &cover));
        let p = ClearParams { open: 9, ..ClearParams::default() };
        let bg = [&r, &g, &b].map(|c| Features::background(c, p.open));
        let own = clear_view_against([&r, &g, &b], [&bg[0], &bg[1], &bg[2]], &filled, 0..40, &p);
        assert_eq!(own.unwrap().v, clear_view([&r, &g, &b], &filled, 0..40, &p).unwrap().v);
    }

    #[test]
    fn white_text_and_a_view_of_something_else_are_no_clear_view() {
        let (cover, filled) = ring();
        let flat = Gray::new(40, 24).map(|_| 20.0);
        let lit = |gain: f32, of: &Gray| {
            let mut c = flat.clone();
            for (v, k) in c.v.iter_mut().zip(&of.v) {
                *v = (*v + gain * k).min(255.0);
            }
            c
        };
        let p = ClearParams { open: 9, ..ClearParams::default() };
        // white: every channel clips
        let w = lit(400.0, &filled);
        assert!(clear_view([&w, &w, &w], &filled, 0..40, &p).is_none());
        // too faint to tell from noise
        let (r, faint) = (lit(400.0, &filled), lit(5.0, &cover));
        assert!(clear_view([&r, &faint, &faint], &filled, 0..40, &p).is_none());
        // the unclipped channels show a small bright thing inside the
        // footprint, not the text: most of the footprint is empty there
        let mut speck = flat.clone();
        for y in 10..13 {
            for x in 25..28 {
                speck.v[y * 40 + x] = 200.0;
            }
        }
        assert!(clear_view([&r, &speck, &speck], &filled, 0..40, &p).is_none());
        // sizes that disagree are no view either
        assert!(clear_view([&r, &Gray::new(4, 4), &speck], &filled, 0..40, &p).is_none());
    }

    #[test]
    fn ink_of_each_channel_keeps_white_text_over_a_bright_sky() {
        let (cover, _) = ring();
        // a sunlit sky: red near saturation, blue well under it; white
        // text is 255 in all three
        let on = |sky: f32| cover.map(|k| sky + (255.0 - sky) * k);
        let (r, g, b) = (on(249.0), on(242.0), on(221.0));
        let p = InkParams { lo: 0.3, hi: 1.0, open: 9, ..InkParams::default() };
        // the brightest channel is red: 6 levels of text, no ink
        let brightest = Features::ink(&r, &p);
        assert!(brightest.get(26, 12) < 0.05, "{}", brightest.get(26, 12));
        // blue shows the stroke, and the ring's hole stays empty
        let ink = Features::ink_of([&r, &g, &b], &p);
        assert!(ink.get(26, 12) > 0.5, "{}", ink.get(26, 12));
        assert_eq!(ink.get(20, 12), 0.0);
        assert_eq!(ink.get(3, 3), 0.0);
        // over a grey background the three channels agree with the
        // brightest one
        let grey = cover.map(|k| 60.0 + 195.0 * k);
        assert_eq!(Features::ink_of([&grey, &grey, &grey], &p), Features::ink(&grey, &p));
    }

    #[test]
    fn a_plain_view_is_the_level_up_to_the_texts_peak() {
        let (cover, filled) = ring();
        // text that stands half the way to saturation, over faint texture
        let level = cover.map(|k| 0.05 + 0.45 * k);
        let p = ClearParams::default();
        let view = plain_view(&level, &filled, 0..40, &p).unwrap();
        // the stroke is the peak, the hole and the texture are cut off
        assert!(view.get(26, 12) > 0.95, "{}", view.get(26, 12));
        assert_eq!(view.get(20, 12), 0.0);
        assert_eq!(view.get(3, 3), 0.0);
        // no footprint in the columns asked, or sizes that disagree: none
        assert!(plain_view(&level, &filled, 0..10, &p).is_none());
        assert!(plain_view(&Gray::new(4, 4), &filled, 0..40, &p).is_none());
    }
}
