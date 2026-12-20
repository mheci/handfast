//! Pure-Rust vector-rasterized Handfast brand emblem and `.ico` encoder.
//!
//! This module has zero external dependencies so it can be shared verbatim
//! between `build.rs` (which embeds `handfast.ico` into `handfast.exe`) and
//! `crate::icon` (which builds runtime `egui::IconData` and Win32 `HICON`s).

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

    // Precompute rotation (-38 deg) for the interlocking twin-link mark.
    let angle = -0.663_225_1_f32;
    let (sin_a, cos_a) = angle.sin_cos();

    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0_f32; 4]; // premultiplied RGBA accumulation
            for sy in 0..samples {
                let fy = (py as f32 + (sy as f32 + 0.5) / samples as f32) * inv_size;
                let ny = fy * 2.0 - 1.0;
                for sx in 0..samples {
                    let fx = (px as f32 + (sx as f32 + 0.5) / samples as f32) * inv_size;
                    let nx = fx * 2.0 - 1.0;
                    let sample = sample_emblem(nx, ny, cos_a, sin_a, aa_edge, badge);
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
    for row in (0..h).rev() {
        let mut mask_row = vec![0u8; and_stride];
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
fn sample_emblem(
    nx: f32,
    ny: f32,
    cos_a: f32,
    sin_a: f32,
    aa: f32,
    badge: Option<BadgeSpec>,
) -> [f32; 4] {
    let mut color = [0.0_f32; 4];

    // 1. Rounded-square obsidian shield background.
    let shield_d = sd_rounded_box(nx, ny, 0.88, 0.88, 0.30);
    let shield_cov = smoothstep(aa, -aa, shield_d);
    if shield_cov > 0.0 {
        // Vertical + subtle radial slate-navy gradient.
        let t = ((ny + 1.0) * 0.5).clamp(0.0, 1.0);
        let radial = (1.0 - ((nx + 0.25).hypot(ny + 0.35) * 0.65)).clamp(0.0, 1.0);
        let bg_r = lerp(0.065, 0.035, t) + radial * 0.045;
        let bg_g = lerp(0.125, 0.065, t) + radial * 0.075;
        let bg_b = lerp(0.215, 0.125, t) + radial * 0.105;
        color = blend_over(color, [bg_r, bg_g, bg_b, shield_cov]);

        // Crisp luminous inner teal hairline border.
        let rim_d = (shield_d + 0.032).abs() - 0.022;
        let rim_cov = smoothstep(aa, -aa, rim_d) * shield_cov;
        if rim_cov > 0.0 {
            let rim_t = ((nx + ny) * 0.35 + 0.5).clamp(0.0, 1.0);
            let rim_r = lerp(0.18, 0.06, rim_t);
            let rim_g = lerp(0.84, 0.64, rim_t);
            let rim_b = lerp(0.75, 0.90, rim_t);
            color = blend_over(color, [rim_r, rim_g, rim_b, rim_cov * 0.55]);
        }
    }

    // 2. Interlocking twin-link mark rotated by -38 deg.
    let rx = nx * cos_a - ny * sin_a;
    let ry = nx * sin_a + ny * cos_a;

    // Left link centered at (-0.18, 0.0), right link centered at (+0.18, 0.0).
    let link_left_ring = sd_capsule_ring(rx + 0.17, ry, 0.23, 0.21, 0.088);
    let link_right_ring = sd_capsule_ring(rx - 0.17, ry, 0.23, 0.21, 0.088);

    // Subtle dark cutout halo around upper crossing so the weave reads clearly.
    let left_over = ry < 0.0;
    let (first_d, first_rgb, second_d, second_rgb) = if left_over {
        (
            link_right_ring,
            ice_white_color(nx, ny),
            link_left_ring,
            teal_link_color(nx, ny),
        )
    } else {
        (
            link_left_ring,
            teal_link_color(nx, ny),
            link_right_ring,
            ice_white_color(nx, ny),
        )
    };

    let first_cov = smoothstep(aa, -aa, first_d);
    if first_cov > 0.0 {
        color = blend_over(color, [first_rgb[0], first_rgb[1], first_rgb[2], first_cov]);
    }

    // Cutout shadow behind the foreground link at the weave crossing.
    let crossing_mask = smoothstep(aa * 2.0, -aa * 2.0, first_d);
    let halo_cov = smoothstep(aa, -aa, second_d - 0.048) * crossing_mask;
    if halo_cov > 0.0 {
        color = blend_over(color, [0.035, 0.068, 0.125, halo_cov * 0.92]);
    }

    let second_cov = smoothstep(aa, -aa, second_d);
    if second_cov > 0.0 {
        color = blend_over(
            color,
            [second_rgb[0], second_rgb[1], second_rgb[2], second_cov],
        );
    }

    // 3. Optional bottom-right tray status badge with dark contrast cutout ring.
    if let Some(spec) = badge {
        let bx = nx - 0.56;
        let by = ny - 0.56;
        let bd = bx.hypot(by);
        let cutout_cov = smoothstep(aa, -aa, bd - 0.41);
        if cutout_cov > 0.0 {
            color = blend_over(color, [0.03, 0.055, 0.10, cutout_cov]);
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

    color
}

fn teal_link_color(nx: f32, ny: f32) -> [f32; 3] {
    let t = ((nx - ny) * 0.35 + 0.5).clamp(0.0, 1.0);
    [
        lerp(0.18, 0.06, t),
        lerp(0.86, 0.68, t),
        lerp(0.76, 0.94, t),
    ]
}

fn ice_white_color(_nx: f32, ny: f32) -> [f32; 3] {
    let t = ((ny + 0.6) * 0.75).clamp(0.0, 1.0);
    [
        lerp(0.98, 0.80, t),
        lerp(0.99, 0.86, t),
        lerp(1.00, 0.93, t),
    ]
}

/// Signed distance to a rounded axis-aligned box centered at the origin.
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, radius: f32) -> f32 {
    let qx = px.abs() - bx + radius;
    let qy = py.abs() - by + radius;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

/// Signed distance to a stroked horizontal stadium/capsule ring centered at `(0, 0)`.
fn sd_capsule_ring(px: f32, py: f32, half_len: f32, radius: f32, stroke_half: f32) -> f32 {
    let clamped_x = px.clamp(-half_len, half_len);
    let dist_to_segment = (px - clamped_x).hypot(py);
    (dist_to_segment - radius).abs() - stroke_half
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
