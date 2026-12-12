//! Background removal with two interchangeable backends.
//!
//! * `vision` — Apple's Vision framework (`VNGenerateForegroundInstanceMaskRequest`,
//!   macOS 14+). No model, no network, part of the OS.
//! * `model` — the downloadable U²-Net small ONNX model in `bg_model.rs`. Runs on
//!   every OS with a pure-Rust runtime after a one-time 4.6 MB download.
//!
//! `auto` (the default) uses Vision on macOS when it is available and falls back
//! to the model everywhere else. The choice is stored in Settings (Cmd / Ctrl + ,).

use std::path::PathBuf;

use image::DynamicImage;
use serde::Serialize;
use tauri::{AppHandle, Runtime};

use super::{bg_model, normalize_format, output_path, settings, validate_input, SUFFIX_REMOVE_BG};

/// Preference values accepted by [`set_bg_backend`].
pub const BACKEND_AUTO: &str = "auto";
pub const BACKEND_VISION: &str = "vision";
pub const BACKEND_MODEL: &str = "model";

/// Everything the Settings dialog needs to draw the background-removal section.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BgBackendStatus {
    /// `auto`, `vision` or `model`.
    pub selected: String,
    /// The backend that will actually run right now.
    pub effective: String,
    /// True on macOS 14+.
    pub vision_available: bool,
    /// True when `u2netp.onnx` is on disk.
    pub model_installed: bool,
    /// Where the model lives (also used as the “not installed” hint).
    pub model_path: String,
    /// Upstream download URL, shown in the UI for transparency.
    pub model_url: String,
}

/// Read the stored preference, defaulting to `auto`.
fn selected_backend<R: Runtime>(app: &AppHandle<R>) -> String {
    match settings::get_string(app, settings::BG_BACKEND_KEY).as_deref() {
        Some(BACKEND_VISION) => BACKEND_VISION.to_string(),
        Some(BACKEND_MODEL) => BACKEND_MODEL.to_string(),
        _ => BACKEND_AUTO.to_string(),
    }
}

/// Resolve `auto` to a concrete backend: Vision first on macOS.
fn effective_backend<R: Runtime>(app: &AppHandle<R>) -> String {
    match selected_backend(app).as_str() {
        BACKEND_VISION => BACKEND_VISION.to_string(),
        BACKEND_MODEL => BACKEND_MODEL.to_string(),
        _ if supported() => BACKEND_VISION.to_string(),
        _ => BACKEND_MODEL.to_string(),
    }
}

#[tauri::command(async)]
pub fn bg_backend_status<R: Runtime>(app: AppHandle<R>) -> Result<BgBackendStatus, String> {
    let path = bg_model::model_path(&app)?;
    Ok(BgBackendStatus {
        selected: selected_backend(&app),
        effective: effective_backend(&app),
        vision_available: supported(),
        model_installed: bg_model::installed(&path),
        model_path: path.display().to_string(),
        model_url: bg_model::MODEL_URL.to_string(),
    })
}

#[tauri::command(async)]
pub fn set_bg_backend<R: Runtime>(app: AppHandle<R>, backend: String) -> Result<String, String> {
    let value = match backend.trim().to_ascii_lowercase().as_str() {
        BACKEND_VISION => BACKEND_VISION,
        BACKEND_MODEL => BACKEND_MODEL,
        BACKEND_AUTO => BACKEND_AUTO,
        other => return Err(format!("Unknown background backend: {}", other)),
    };
    settings::set_string(&app, settings::BG_BACKEND_KEY, value)?;
    Ok(format!("Background backend set to {}", value))
}

#[tauri::command(async)]
pub fn download_bg_model<R: Runtime>(app: AppHandle<R>) -> Result<String, String> {
    let path = bg_model::model_path(&app)?;
    bg_model::download(&app, &path)
}

/// Formats that cannot store the resulting alpha channel are promoted to PNG.
fn alpha_format(requested: Option<String>, input: &std::path::Path) -> String {
    let format = match requested {
        Some(fmt) if !fmt.trim().is_empty() => normalize_format(&fmt),
        _ => {
            let ext = super::extension_of(input);
            if ext.is_empty() {
                "png".to_string()
            } else {
                normalize_format(&ext)
            }
        }
    };
    match format.as_str() {
        // JPEG/BMP/GIF/ICNS would silently flatten the cut-out back onto a colour.
        "jpeg" | "bmp" | "gif" | "icns" => "png".to_string(),
        other => other.to_string(),
    }
}

#[tauri::command(async)]
pub fn remove_background<R: Runtime>(
    app: AppHandle<R>,
    input_path: String,
    output_format: Option<String>,
) -> Result<String, String> {
    let input = PathBuf::from(&input_path);
    validate_input(&input)?;

    let backend = effective_backend(&app);
    let img = if backend == BACKEND_MODEL {
        let model = bg_model::model_path(&app)?;
        bg_model::segmented_image(&model, &input)?
    } else {
        segment_with_vision(&input)?
    };
    let format = alpha_format(output_format, &input);
    let out = output_path(&input, SUFFIX_REMOVE_BG, &format)?;
    super::image::encode_any(&app, &img, &out, &format, None)?;

    Ok(format!(
        "Background removed with {}: {} ({} x {}, {} bytes)",
        if backend == BACKEND_MODEL { "U²-Net model" } else { "Apple Vision" },
        out.display(),
        img.width(),
        img.height(),
        std::fs::metadata(&out).map(|meta| meta.len()).unwrap_or(0)
    ))
}

/// True when the running macOS is new enough for the Vision request.
pub fn supported() -> bool {
    #[cfg(target_os = "macos")]
    {
        platform::available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Background removal is always possible: Vision on macOS, the downloadable
/// model everywhere else.
#[tauri::command(async)]
pub fn background_removal_available() -> bool {
    true
}

#[cfg(target_os = "macos")]
fn segment_with_vision(input: &std::path::Path) -> Result<DynamicImage, String> {
    platform::segmented_image(input)
}

#[cfg(not(target_os = "macos"))]
fn segment_with_vision(_input: &std::path::Path) -> Result<DynamicImage, String> {
    Err(
        "Apple Vision only runs on macOS 14 or newer; pick the U²-Net model in Settings."
            .to_string(),
    )
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::Path;

    use image::{DynamicImage, ImageBuffer, RgbaImage};
    use objc2::AnyThread;
    use objc2_core_video::{
        kCVPixelFormatType_32ARGB, kCVPixelFormatType_32BGRA, kCVPixelFormatType_32RGBA,
        CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
        CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSString, NSURL};
    use objc2_vision::{VNGenerateForegroundInstanceMaskRequest, VNImageRequestHandler, VNRequest};

    /// macOS 14 (Sonoma) shipped the foreground instance mask request.
    const MIN_MAJOR: i32 = 14;

    pub fn available() -> bool {
        macos_major().map(|major| major >= MIN_MAJOR).unwrap_or(false)
    }

    fn macos_major() -> Option<i32> {
        // `NSProcessInfo.operatingSystemVersion` would need another framework
        // binding; the version plist is stable across releases.
        std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
            .ok()
            .and_then(|plist| {
                let marker = "<key>ProductVersion</key>";
                let rest = plist.split(marker).nth(1)?;
                let start = rest.find("<string>")? + "<string>".len();
                let value = rest[start..].split("</string>").next()?;
                value.split('.').next()?.parse().ok()
            })
    }

    pub fn segmented_image(path: &Path) -> Result<DynamicImage, String> {
        if !available() {
            return Err("Background removal needs macOS 14 or newer (Apple Vision).".to_string());
        }

        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let options = NSDictionary::new();
        let handler = unsafe {
            VNImageRequestHandler::initWithURL_options(
                VNImageRequestHandler::alloc(),
                &url,
                &options,
            )
        };

        let request = unsafe { VNGenerateForegroundInstanceMaskRequest::new() };
        let requests = NSArray::from_slice(&[&*request as &VNRequest]);
        handler
            .performRequests_error(&requests)
            .map_err(|error| format!("Vision could not analyse {}: {}", path.display(), error))?;

        let results = unsafe { request.results() }
            .ok_or_else(|| format!("Vision returned no mask for {}.", path.display()))?;
        let observation = results.firstObject().ok_or_else(|| {
            format!(
                "No clear subject found in {} — background removal needs a photo with a \
                 recognisable foreground.",
                path.display()
            )
        })?;

        let masked = unsafe {
            observation.generateMaskedImageOfInstances_fromRequestHandler_croppedToInstancesExtent_error(
                &observation.allInstances(),
                &handler,
                false,
            )
        }
        .map_err(|error| format!("Vision could not cut out the background: {}", error))?;

        rgba_from_pixel_buffer(&masked)
    }

    /// Byte offsets of R, G, B and A inside one pixel, per CoreVideo's 32-bit
    /// formats (`'ARGB'`, `'BGRA'`, `'RGBA'`). Vision answers with `32BGRA` in
    /// practice, where the *last* byte holds alpha.
    fn channel_offsets(format: u32) -> Option<(usize, usize, usize, usize)> {
        if format == kCVPixelFormatType_32BGRA {
            Some((2, 1, 0, 3))
        } else if format == kCVPixelFormatType_32RGBA {
            Some((0, 1, 2, 3))
        } else if format == kCVPixelFormatType_32ARGB {
            Some((1, 2, 3, 0))
        } else {
            None
        }
    }

    fn rgba_from_pixel_buffer(buffer: &CVPixelBuffer) -> Result<DynamicImage, String> {
        let format = CVPixelBufferGetPixelFormatType(buffer);
        let width = CVPixelBufferGetWidth(buffer) as u32;
        let height = CVPixelBufferGetHeight(buffer) as u32;
        if width == 0 || height == 0 {
            return Err("Vision produced an empty image.".to_string());
        }

        let flags = CVPixelBufferLockFlags::ReadOnly;
        let status = unsafe { CVPixelBufferLockBaseAddress(buffer, flags) };
        if status != 0 {
            return Err(format!(
                "Could not read Vision's output buffer (status {}).",
                status
            ));
        }

        let stride = CVPixelBufferGetBytesPerRow(buffer);
        let base = CVPixelBufferGetBaseAddress(buffer) as *const u8;
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let mut failure = None;

        match (base.is_null(), channel_offsets(format)) {
            (true, _) => failure = Some("Vision produced an empty buffer.".to_string()),
            (false, None) => {
                failure = Some(format!(
                    "Vision returned an unsupported pixel format ('{}').",
                    String::from_utf8_lossy(&format.to_be_bytes())
                ))
            }
            (false, Some((r, g, b, a))) => {
                for y in 0..height as usize {
                    let row = unsafe { base.add(y * stride) };
                    for x in 0..width as usize {
                        let px = unsafe { row.add(x * 4) };
                        let out = &mut pixels[(y * width as usize + x) * 4..][..4];
                        // `r/g/b/a` are source offsets; the destination is
                        // always RGBA. Vision keeps full colour under the alpha.
                        unsafe {
                            out[0] = *px.add(r);
                            out[1] = *px.add(g);
                            out[2] = *px.add(b);
                            out[3] = *px.add(a);
                        }
                    }
                }
            }
        }

        unsafe { CVPixelBufferUnlockBaseAddress(buffer, flags) };

        if let Some(message) = failure {
            return Err(message);
        }

        let image: RgbaImage = ImageBuffer::from_raw(width, height, pixels)
            .ok_or_else(|| "Vision returned a malformed image buffer.".to_string())?;
        Ok(DynamicImage::ImageRgba8(image))
    }
}
