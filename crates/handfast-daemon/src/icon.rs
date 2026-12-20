//! Procedural Handfast brand icons, tray state badges, `.ico` encoding, and
//! Win32 `HICON` RAII conversion.

#[path = "icon_render.rs"]
mod render;

pub use render::RgbaImage;

use render::BadgeSpec;

/// Default square dimension for window/taskbar application icons.
pub const DEFAULT_APP_ICON_SIZE: u32 = 64;

/// Default square dimension for system-tray icons (crisp at 100%-200% DPI).
pub const TRAY_ICON_SIZE: u32 = 32;

/// Standard Windows `.ico` dimensions embedded in `handfast.exe`.
pub const ICO_SIZES: &[u32] = &[16, 32, 48, 256];

/// Visual state represented by the system-tray badge.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TrayIconState {
    /// At least one paired peer is connected.
    #[serde(alias = "Connected", alias = "CONNECTED")]
    Connected,
    /// Daemon is running and idle with no connected peer.
    #[default]
    #[serde(alias = "Idle", alias = "IDLE")]
    Idle,
    /// A pending pairing request or alert requires user attention.
    #[serde(alias = "Attention", alias = "ATTENTION")]
    Attention,
    /// Daemon is stopped or unreachable.
    #[serde(alias = "Stopped", alias = "STOPPED")]
    Stopped,
}

impl TrayIconState {
    const fn badge(self) -> BadgeSpec {
        match self {
            Self::Connected => BadgeSpec {
                fill: [16, 185, 129],       // emerald-500
                highlight: [110, 231, 183], // emerald-300
            },
            Self::Idle => BadgeSpec {
                fill: [14, 165, 233],       // sky-500
                highlight: [125, 211, 252], // sky-300
            },
            Self::Attention => BadgeSpec {
                fill: [245, 158, 11],      // amber-500
                highlight: [252, 211, 77], // amber-300
            },
            Self::Stopped => BadgeSpec {
                fill: [244, 63, 94],        // rose-500
                highlight: [253, 164, 175], // rose-300
            },
        }
    }
}

/// Render the clean Handfast brand emblem (no status badge) at `size x size`.
#[must_use]
pub fn render_app_icon(size: u32) -> RgbaImage {
    render::render_emblem(size, None)
}

/// Render the Handfast emblem with a high-contrast status badge dot for the
/// system tray at `size x size`.
#[must_use]
pub fn render_tray_icon(size: u32, state: TrayIconState) -> RgbaImage {
    render::render_emblem(size, Some(state.badge()))
}

/// Return the default `(rgba, width, height)` application icon payload.
#[must_use]
pub fn app_icon_data() -> (Vec<u8>, u32, u32) {
    let image = render_app_icon(DEFAULT_APP_ICON_SIZE);
    (image.rgba, image.width, image.height)
}

/// Return an `eframe::egui::IconData` ready for `ViewportBuilder::with_icon`.
#[cfg(all(feature = "gui", not(windows)))]
#[must_use]
pub fn egui_icon_data() -> eframe::egui::IconData {
    let (rgba, width, height) = app_icon_data();
    eframe::egui::IconData {
        rgba,
        width,
        height,
    }
}

/// Encode a standard multi-size Windows `.ico` container for `sizes`.
#[must_use]
pub fn encode_ico(sizes: &[u32]) -> Vec<u8> {
    render::encode_ico(sizes)
}

#[cfg(windows)]
mod win_icon {
    use std::io;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HBITMAP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, HICON, ICONINFO,
    };

    use super::RgbaImage;

    /// RAII wrapper around a Win32 `HICON` created via `CreateIconIndirect`.
    #[derive(Debug)]
    pub struct OwnedHicon {
        handle: HICON,
    }

    // SAFETY: Win32 `HICON` handles are process-global GDI/USER resources and
    // can be passed across threads (the handle is owned exclusively by
    // `OwnedHicon` and destroyed once in `Drop`).
    #[allow(unsafe_code)]
    unsafe impl Send for OwnedHicon {}

    // SAFETY: Shared references only expose the raw read-only `HICON` handle
    // value without mutating or destroying it.
    #[allow(unsafe_code)]
    unsafe impl Sync for OwnedHicon {}

    impl OwnedHicon {
        /// Create an `HICON` from a straight-alpha RGBA image.
        #[allow(unsafe_code)]
        pub fn from_rgba(image: &RgbaImage) -> io::Result<Self> {
            let width = i32::try_from(image.width)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "icon width overflow"))?;
            let height = i32::try_from(image.height)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "icon height overflow"))?;
            let expected = (image.width as usize)
                .saturating_mul(image.height as usize)
                .saturating_mul(4);
            if width <= 0 || height <= 0 || image.rgba.len() != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid RGBA image dimensions",
                ));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Negative height selects a top-down DIB matching `image.rgba` row order.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..BITMAPINFOHEADER::default()
                },
                ..BITMAPINFO::default()
            };

            let mut bits: *mut std::ffi::c_void = null_mut();
            // SAFETY: `bmi` is initialized with valid header size and dimensions,
            // `bits` is a valid out-pointer, and the returned `HBITMAP` is freed
            // unconditionally before returning.
            let color_bmp: HBITMAP = unsafe {
                CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0)
            };
            if color_bmp.is_null() || bits.is_null() {
                if !color_bmp.is_null() {
                    // SAFETY: `color_bmp` was just returned by `CreateDIBSection`.
                    unsafe { DeleteObject(color_bmp) };
                }
                return Err(io::Error::last_os_error());
            }

            // Copy straight RGBA -> BGRA into the DIB pixel buffer.
            let pixel_count = (image.width as usize) * (image.height as usize);
            // SAFETY: `CreateDIBSection` allocated `width * height * 4` bytes at
            // `bits` for a 32-bpp DIB.
            let dst = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixel_count * 4) };
            for i in 0..pixel_count {
                let p = i * 4;
                dst[p] = image.rgba[p + 2]; // B
                dst[p + 1] = image.rgba[p + 1]; // G
                dst[p + 2] = image.rgba[p]; // R
                dst[p + 3] = image.rgba[p + 3]; // A
            }

            // Monochrome 1-bpp AND mask (all zeros; alpha channel drives transparency).
            // SAFETY: `CreateBitmap` allocates a valid 1-bpp mask bitmap; freed below.
            let mask_bmp: HBITMAP = unsafe { CreateBitmap(width, height, 1, 1, null()) };
            if mask_bmp.is_null() {
                let err = io::Error::last_os_error();
                // SAFETY: `color_bmp` is a valid GDI handle owned by this function.
                unsafe { DeleteObject(color_bmp) };
                return Err(err);
            }

            let info = ICONINFO {
                fIcon: 1,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask_bmp,
                hbmColor: color_bmp,
            };
            // SAFETY: `info` contains valid color and mask bitmaps; `CreateIconIndirect`
            // copies both bitmaps into the returned `HICON`, so we always delete both
            // temporary `HBITMAP`s immediately afterwards.
            let handle = unsafe { CreateIconIndirect(&info) };
            let err = if handle.is_null() {
                Some(io::Error::last_os_error())
            } else {
                None
            };
            // SAFETY: Both bitmaps were created above and are no longer needed.
            unsafe {
                DeleteObject(mask_bmp);
                DeleteObject(color_bmp);
            }
            if let Some(err) = err {
                return Err(err);
            }

            Ok(Self { handle })
        }

        /// Raw Win32 `HICON` handle valid for the lifetime of `self`.
        #[must_use]
        pub fn as_raw(&self) -> HICON {
            self.handle
        }
    }

    impl Drop for OwnedHicon {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` was created by `CreateIconIndirect` and is
                // destroyed exactly once on drop.
                unsafe {
                    DestroyIcon(self.handle);
                }
                self.handle = null_mut();
            }
        }
    }
}

#[cfg(windows)]
pub use win_icon::OwnedHicon;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_icon_renders_non_empty_transparent_and_opaque_pixels() {
        for &size in &[16u32, 24, 32, 48, 64] {
            let img = render_app_icon(size);
            assert_eq!(img.width, size);
            assert_eq!(img.height, size);
            assert_eq!(img.rgba.len(), (size * size * 4) as usize);

            // Corner pixel (0, 0) outside the rounded shield should be transparent.
            assert_eq!(img.rgba[3], 0, "corner alpha at size {size}");
            // Center pixel should be opaque.
            let center = (((size / 2) * size + (size / 2)) * 4) as usize;
            assert!(
                img.rgba[center + 3] > 200,
                "center pixel should be opaque at size {size}"
            );
        }
    }

    #[test]
    fn tray_icon_states_render_distinct_badges() {
        let connected = render_tray_icon(32, TrayIconState::Connected);
        let idle = render_tray_icon(32, TrayIconState::Idle);
        let attention = render_tray_icon(32, TrayIconState::Attention);
        let stopped = render_tray_icon(32, TrayIconState::Stopped);

        assert_ne!(connected.rgba, idle.rgba);
        assert_ne!(idle.rgba, attention.rgba);
        assert_ne!(attention.rgba, stopped.rgba);
        assert_ne!(connected.rgba, stopped.rgba);
    }

    #[test]
    fn ico_encoder_produces_valid_multi_frame_container() {
        let ico = encode_ico(ICO_SIZES);
        assert!(ico.len() > 6 + ICO_SIZES.len() * 16);
        // ICONDIR header: reserved=0, type=1, count=4
        assert_eq!(u16::from_le_bytes([ico[0], ico[1]]), 0);
        assert_eq!(u16::from_le_bytes([ico[2], ico[3]]), 1);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), ICO_SIZES.len() as u16);

        for (index, &expected_size) in ICO_SIZES.iter().enumerate() {
            let entry = 6 + index * 16;
            let expected_dim = if expected_size == 256 {
                0u8
            } else {
                expected_size as u8
            };
            assert_eq!(ico[entry], expected_dim);
            assert_eq!(ico[entry + 1], expected_dim);
            assert_eq!(u16::from_le_bytes([ico[entry + 4], ico[entry + 5]]), 1);
            assert_eq!(u16::from_le_bytes([ico[entry + 6], ico[entry + 7]]), 32);

            let bytes_in_res = u32::from_le_bytes([
                ico[entry + 8],
                ico[entry + 9],
                ico[entry + 10],
                ico[entry + 11],
            ]) as usize;
            let offset = u32::from_le_bytes([
                ico[entry + 12],
                ico[entry + 13],
                ico[entry + 14],
                ico[entry + 15],
            ]) as usize;
            assert!(offset + bytes_in_res <= ico.len());

            // Verify BITMAPINFOHEADER inside each frame.
            let bi_size = u32::from_le_bytes([
                ico[offset],
                ico[offset + 1],
                ico[offset + 2],
                ico[offset + 3],
            ]);
            let bi_width = i32::from_le_bytes([
                ico[offset + 4],
                ico[offset + 5],
                ico[offset + 6],
                ico[offset + 7],
            ]);
            let bi_height = i32::from_le_bytes([
                ico[offset + 8],
                ico[offset + 9],
                ico[offset + 10],
                ico[offset + 11],
            ]);
            assert_eq!(bi_size, 40);
            assert_eq!(bi_width, expected_size as i32);
            assert_eq!(bi_height, (expected_size * 2) as i32);
        }
    }

    #[cfg(all(feature = "gui", not(windows)))]
    #[test]
    fn egui_icon_data_matches_default_dimensions() {
        let icon = egui_icon_data();
        assert_eq!(icon.width, DEFAULT_APP_ICON_SIZE);
        assert_eq!(icon.height, DEFAULT_APP_ICON_SIZE);
        assert_eq!(
            icon.rgba.len(),
            (DEFAULT_APP_ICON_SIZE * DEFAULT_APP_ICON_SIZE * 4) as usize
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_hicon_creates_and_drops_cleanly_for_all_states() {
        for state in [
            TrayIconState::Connected,
            TrayIconState::Idle,
            TrayIconState::Attention,
            TrayIconState::Stopped,
        ] {
            let img = render_tray_icon(TRAY_ICON_SIZE, state);
            let hicon = OwnedHicon::from_rgba(&img).expect("CreateIconIndirect should succeed");
            assert!(!hicon.as_raw().is_null());
            drop(hicon);
        }
    }
}
