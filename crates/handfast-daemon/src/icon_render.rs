//! Pure-Rust vector-rasterized Handfast brand emblem and `.ico` encoder.
//!
//! This module has zero external dependencies so it can be shared verbatim
//! between `build.rs` (which embeds `handfast.ico` into `handfast.exe`) and
//! `crate::icon` (which builds runtime PNG/RGBA icons and Win32 `HICON`s).

/// Raw straight-alpha RGBA image buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Tightly packed row-major `RGBA8` bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Optional status badge tint rendered in the bottom-right corner of tray icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadgeSpec {
    /// RGB color of the status badge fill.
    pub fill: [u8; 3],
    /// Highlight tint blended toward the top of the dot for subtle depth.
    pub highlight: [u8; 3],
}

/// Render the Handfast brand emblem at `size x size` pixels.
///
/// Pass `badge = None` for the clean application icon (window titlebar, taskbar,
/// Explorer `.ico`) or `Some(BadgeSpec)` for a dynamic system-tray state icon.
#[must_use]
pub fn render_emblem(size: u32, badge: Option<BadgeSpec>) -> RgbaImage {
    let size = size.clamp(1, 512);
    let len = (size as usize)
        .saturating_mul(size as usize)
        .saturating_mul(4);
    let mut rgba = vec![0u8; len];

    // 4x4 supersampling for sizes <= 64, 2x2 for larger icons (fast + crisp).
    let samples: u32 = if size <= 64 { 4 } else { 2 };
    let inv_samples = 1.0_f32 / (samples * samples) as f32;
    let inv_size = 1.0_f32 / size as f32;
    // Slight feather proportional to pixel size so 16x16 stays sharp.
    let aa_edge = (1.1_f32 * inv_size).max(0.008);

    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0_f32; 4]; // premultiplied RGBA accumulation
            for sy in 0..samples {
                let fy = (py as f32 + (sy as f32 + 0.5) / samples as f32) * inv_size;
                let ny = fy * 2.0 - 1.0;
                for sx in 0..samples {
                    let fx = (px as f32 + (sx as f32 + 0.5) / samples as f32) * inv_size;
                    let nx = fx * 2.0 - 1.0;
                    let sample = sample_emblem(nx, ny, aa_edge, badge);
                    acc[0] += sample[0];
                    acc[1] += sample[1];
                    acc[2] += sample[2];
                    acc[3] += sample[3];
                }
            }

            let alpha = (acc[3] * inv_samples).clamp(0.0, 1.0);
            let idx = ((py * size + px) as usize) * 4;
            if alpha > 1e-5 {
                let inv_a = inv_samples / alpha;
                rgba[idx] = to_u8(acc[0] * inv_a);
                rgba[idx + 1] = to_u8(acc[1] * inv_a);
                rgba[idx + 2] = to_u8(acc[2] * inv_a);
                rgba[idx + 3] = to_u8(alpha);
            }
        }
    }

    RgbaImage {
        width: size,
        height: size,
        rgba,
    }
}

/// Encode a standard Windows multi-resolution `.ico` file for the given square
/// pixel sizes (each clamped to `1..=256`).
#[must_use]
pub fn encode_ico(sizes: &[u32]) -> Vec<u8> {
    let valid_sizes: Vec<u32> = sizes
        .iter()
        .copied()
        .filter(|&s| (1..=256).contains(&s))
        .collect();
    let count = valid_sizes.len().min(u16::MAX as usize);

    let mut frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(count);
    for &size in valid_sizes.iter().take(count) {
        let img = render_emblem(size, None);
        frames.push((size, encode_dib_frame(&img)));
    }

    let header_bytes = 6usize + count * 16usize;
    let total_bytes: usize = header_bytes + frames.iter().map(|(_, f)| f.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_bytes);

    // ICONDIR
    out.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    out.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (icon)
    out.extend_from_slice(&(count as u16).to_le_bytes()); // idCount

    // ICONDIRENTRY array
    let mut offset = header_bytes as u32;
    for &(size, ref frame) in &frames {
        let dim_byte = if size == 256 { 0u8 } else { size as u8 };
        out.push(dim_byte); // bWidth
        out.push(dim_byte); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(frame.len() as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset = offset.saturating_add(frame.len() as u32);
    }

    // Frame DIB payloads
    for (_, frame) in frames {
        out.extend_from_slice(&frame);
    }

    out
}

/// Encode one 32-bpp BGRA bottom-up DIB + 1-bpp AND mask frame for `.ico`.
fn encode_dib_frame(image: &RgbaImage) -> Vec<u8> {
    let w = image.width as usize;
    let h = image.height as usize;
    let xor_bytes = w * h * 4;
    let and_stride = w.div_ceil(32) * 4;
    let and_bytes = and_stride * h;
    let mut buf = Vec::with_capacity(40 + xor_bytes + and_bytes);

    // BITMAPINFOHEADER (40 bytes)
    buf.extend_from_slice(&40u32.to_le_bytes()); // biSize
    buf.extend_from_slice(&(image.width as i32).to_le_bytes()); // biWidth
    buf.extend_from_slice(&((image.height * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    buf.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    buf.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    buf.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    buf.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes()); // biSizeImage
    buf.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    buf.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    buf.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    buf.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // XOR mask: bottom-up BGRA
    for row in (0..h).rev() {
        let row_start = row * w * 4;
        for col in 0..w {
            let p = row_start + col * 4;
            let r = image.rgba[p];
            let g = image.rgba[p + 1];
            let b = image.rgba[p + 2];
            let a = image.rgba[p + 3];
            buf.push(b);
            buf.push(g);
            buf.push(r);
            buf.push(a);
        }
    }

    // AND mask: bottom-up 1-bpp (1 = transparent, 0 = opaque)
    let mut mask_row = vec![0u8; and_stride];
    for row in (0..h).rev() {
        mask_row.fill(0);
        let row_start = row * w * 4;
        for col in 0..w {
            let a = image.rgba[row_start + col * 4 + 3];
            if a < 128 {
                mask_row[col / 8] |= 1u8 << (7 - (col % 8));
            }
        }
        buf.extend_from_slice(&mask_row);
    }

    buf
}

/// Evaluate one normalized sample `(nx, ny)` in `[-1, 1]^2`, returning
/// premultiplied RGBA in `[0.0, 1.0]`.
fn sample_emblem(nx: f32, ny: f32, aa: f32, badge: Option<BadgeSpec>) -> [f32; 4] {
    let mut color = [0.0_f32; 4];

    // 1. Warm-obsidian rounded-square tile with subtle ember center glow.
    let shield_d = sd_rounded_box(nx, ny, 0.89, 0.89, 0.36);
    let shield_cov = smoothstep(aa, -aa, shield_d);
    if shield_cov > 0.0 {
        let radial = (1.0 - (nx.hypot(ny + 0.04) * 0.92)).clamp(0.0, 1.0);
        let ember = radial * radial;
        let bg_r = 0.068 + ember * 0.165;
        let bg_g = 0.052 + ember * 0.082;
        let bg_b = 0.046 + ember * 0.036;
        color = blend_over(color, [bg_r, bg_g, bg_b, shield_cov]);

        // Subtle brushed dark-warm bevel border.
        let rim_d = (shield_d + 0.030).abs() - 0.020;
        let rim_cov = smoothstep(aa, -aa, rim_d) * shield_cov;
        if rim_cov > 0.0 {
            let rim_t = ((ny + 1.0) * 0.5).clamp(0.0, 1.0);
            let rim_r = lerp(0.36, 0.15, rim_t);
            let rim_g = lerp(0.30, 0.12, rim_t);
            let rim_b = lerp(0.26, 0.10, rim_t);
            color = blend_over(color, [rim_r, rim_g, rim_b, rim_cov * 0.85]);
        }
    }

    // 2. Twin rotational-symmetric bright flame ribbons curving around the core.
    if (-0.54..=0.16).contains(&nx) && (-0.76..=0.56).contains(&ny) {
        let left_ribbon_d = sd_flame_ribbon(nx, ny);
        let left_cov = smoothstep(aa, -aa, left_ribbon_d);
        if left_cov > 0.0 {
            let rgb = flame_ribbon_color(nx, ny);
            color = blend_over(color, [rgb[0], rgb[1], rgb[2], left_cov]);
        }
    }

    if (-0.54..=0.16).contains(&(-nx)) && (-0.76..=0.56).contains(&(-ny)) {
        let right_ribbon_d = sd_flame_ribbon(-nx, -ny);
        let right_cov = smoothstep(aa, -aa, right_ribbon_d);
        if right_cov > 0.0 {
            let rgb = flame_ribbon_color(-nx, -ny);
            color = blend_over(color, [rgb[0], rgb[1], rgb[2], right_cov]);
        }
    }

    // 3. Radiant central 4-point solar spark.
    if nx.abs() <= 0.30 && ny.abs() <= 0.30 {
        let spark_d = sd_four_point_spark(nx, ny, 0.23);
        let spark_cov = smoothstep(aa, -aa, spark_d);
        if spark_cov > 0.0 {
            let core_t = (nx.hypot(ny) / 0.23).clamp(0.0, 1.0);
            let r = lerp(1.00, 1.00, core_t);
            let g = lerp(0.98, 0.62, core_t * core_t);
            let b = lerp(0.84, 0.10, core_t);
            color = blend_over(color, [r, g, b, spark_cov]);
        }
    }

    // 4. Optional bottom-right tray status badge with dark contrast cutout ring.
    if let Some(spec) = badge {
        let bx = nx - 0.56;
        let by = ny - 0.56;
        if bx.abs() <= 0.48 && by.abs() <= 0.48 {
            let bd = bx.hypot(by);
            let cutout_cov = smoothstep(aa, -aa, bd - 0.41);
            if cutout_cov > 0.0 {
                color = blend_over(color, [0.06, 0.045, 0.04, cutout_cov]);
            }
            let dot_cov = smoothstep(aa, -aa, bd - 0.31);
            if dot_cov > 0.0 {
                let dot_t = ((by + 0.31) / 0.62).clamp(0.0, 1.0);
                let r = lerp(spec.highlight[0] as f32, spec.fill[0] as f32, dot_t) / 255.0;
                let g = lerp(spec.highlight[1] as f32, spec.fill[1] as f32, dot_t) / 255.0;
                let b = lerp(spec.highlight[2] as f32, spec.fill[2] as f32, dot_t) / 255.0;
                color = blend_over(color, [r, g, b, dot_cov]);
            }
        }
    }

    color
}

/// Signed distance to one sweeping flame ribbon curving from top tip `(0, -0.68)`
/// around the left flank to the lower-left flare `(-0.18, 0.44)`.
fn sd_flame_ribbon(nx: f32, ny: f32) -> f32 {
    // 5-segment piecewise cubic-like spine curving around the central spark.
    const PTS: [(f32, f32, f32); 6] = [
        (0.00, -0.68, 0.018),
        (-0.07, -0.44, 0.095),
        (-0.27, -0.18, 0.125),
        (-0.34, 0.08, 0.128),
        (-0.25, 0.30, 0.115),
        (-0.14, 0.41, 0.082),
    ];
    let mut best = f32::MAX;
    for i in 0..(PTS.len() - 1) {
        let (ax, ay, ar) = PTS[i];
        let (bx, by, br) = PTS[i + 1];
        let abx = bx - ax;
        let aby = by - ay;
        let len_sq = abx * abx + aby * aby;
        let t = (((nx - ax) * abx + (ny - ay) * aby) / len_sq).clamp(0.0, 1.0);
        let px = ax + abx * t;
        let py = ay + aby * t;
        let radius = lerp(ar, br, t);
        let d = (nx - px).hypot(ny - py) - radius;
        if d < best {
            best = d;
        }
    }
    best
}

/// Signed distance to a crisp 4-point concave diamond spark centered at `(0, 0)`.
fn sd_four_point_spark(nx: f32, ny: f32, radius: f32) -> f32 {
    let ax = nx.abs();
    let ay = ny.abs();
    // Concave astroid-like boundary `x^0.65 + y^0.65 <= r^0.65`, normalized to approx Euclidean distance.
    let v = (ax.powf(0.68) + ay.powf(0.68)).powf(1.0 / 0.68);
    (v - radius) * 0.72
}

/// Luminous sunlit-gold -> vibrant flame-orange -> molten coral-red gradient.
fn flame_ribbon_color(nx: f32, ny: f32) -> [f32; 3] {
    // Tip & outer crest glow bright gold; inner curve glows intense flame/coral-red.
    let tip = ((-ny - 0.15) * 0.9).clamp(0.0, 1.0);
    let outer = ((-nx - 0.22) * 2.2).clamp(0.0, 1.0);
    let heat = (tip * 0.70 + outer * 0.45).clamp(0.0, 1.0);
    let r = 1.00;
    let g = lerp(0.24, 0.87, heat);
    let b = lerp(0.02, 0.22, heat * heat);
    [r, g, b]
}

/// Signed distance to a rounded axis-aligned box centered at the origin.
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, radius: f32) -> f32 {
    let qx = px.abs() - bx + radius;
    let qy = py.abs() - by + radius;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Porter-Duff `src` (straight alpha `[r, g, b, a]`) over `dst` (premultiplied).
fn blend_over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3].clamp(0.0, 1.0);
    let inv = 1.0 - sa;
    [
        src[0] * sa + dst[0] * inv,
        src[1] * sa + dst[1] * inv,
        src[2] * sa + dst[2] * inv,
        sa + dst[3] * inv,
    ]
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}
