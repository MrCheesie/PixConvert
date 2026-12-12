//! Downloadable background-removal model (U²-Net small, "u2netp").
//!
//! Apple's Vision framework only exists on macOS, so every other OS uses this
//! small ONNX model instead. The weights are not shipped with the app: the
//! user downloads them once from Settings, then everything runs offline.
//!
//! Inference uses `tract-onnx`, a pure-Rust runtime, so no C/C++ library or
//! system dependency is needed on Windows or Linux.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use image::{imageops::FilterType, DynamicImage, GrayImage, Luma};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tract_onnx::prelude::*;

/// File name inside the app data directory.
pub const MODEL_FILE: &str = "u2netp.onnx";
/// Upstream release of the original U²-Net weights (Apache-2.0).
pub const MODEL_URL: &str =
    "https://github.com/danielgatis/rembg/releases/download/v0.0.0/u2netp.onnx";
/// Expected size in bytes, used as a sanity check after the download.
pub const MODEL_SIZE: u64 = 4_574_861;
/// The model is trained on 320 × 320 inputs.
const SIDE: usize = 320;

type Plan = Arc<RunnableModel<TypedFact, Box<dyn TypedOp>>>;

/// Loading the model takes ~150 ms, so keep one plan for the process lifetime.
static MODEL: Mutex<Option<Plan>> = Mutex::new(None);

/// Payload of `pixconvert://bg-model` (bytes received so far).
#[derive(Clone, Serialize)]
pub struct ModelProgress {
    pub received: u64,
    pub total: u64,
}

/// `<app data>/models/u2netp.onnx`.
pub fn model_path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Could not locate the app data directory: {}", error))?;
    Ok(dir.join("models").join(MODEL_FILE))
}

pub fn installed(path: &Path) -> bool {
    fs::metadata(path).map(|meta| meta.len() > 0).unwrap_or(false)
}

/// Download the model once, streaming progress to the frontend.
pub fn download<R: Runtime>(app: &AppHandle<R>, path: &Path) -> Result<String, String> {
    if installed(path) {
        return Ok(format!("Background model is already installed: {}", path.display()));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {}", parent.display(), error))?;
    }

    let partial = path.with_extension("onnx.part");
    let client = reqwest::blocking::Client::builder()
        .build()
        .map_err(|error| format!("Could not start the download: {}", error))?;
    let mut response = client
        .get(MODEL_URL)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|error| format!("Could not download the background model: {}", error))?;

    let total = response.content_length().unwrap_or(MODEL_SIZE);
    let mut file = File::create(&partial)
        .map_err(|error| format!("Could not write {}: {}", partial.display(), error))?;

    let mut received: u64 = 0;
    let mut reported: u64 = 0;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|error| format!("The download stopped early: {}", error))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])
            .map_err(|error| format!("Could not write {}: {}", partial.display(), error))?;
        received += read as u64;
        // One event per percent keeps the IPC quiet on slow links.
        if received - reported > total / 100 {
            reported = received;
            let _ = app.emit(
                "pixconvert://bg-model",
                ModelProgress { received, total },
            );
        }
    }
    file.flush()
        .map_err(|error| format!("Could not write {}: {}", partial.display(), error))?;
    drop(file);

    if received < MODEL_SIZE / 2 {
        let _ = fs::remove_file(&partial);
        return Err(format!(
            "The download looks incomplete ({} of {} bytes). Try again.",
            received, total
        ));
    }

    fs::rename(&partial, path)
        .map_err(|error| format!("Could not save {}: {}", path.display(), error))?;
    let _ = app.emit("pixconvert://bg-model", ModelProgress { received, total });

    Ok(format!(
        "Background model installed: {} ({:.1} MB)",
        path.display(),
        received as f64 / 1_048_576.0
    ))
}

fn plan(model: &Path) -> Result<Plan, String> {
    if !installed(model) {
        return Err(
            "The background model is not downloaded yet. Open Settings (Cmd / Ctrl + ,) and \
             download it once."
                .to_string(),
        );
    }

    let mut cache = MODEL.lock().map_err(|_| "The model cache is poisoned.".to_string())?;
    if let Some(plan) = cache.as_ref() {
        return Ok(plan.clone());
    }

    let loaded = tract_onnx::onnx()
        .model_for_path(model)
        .map_err(|error| format!("Could not read {}: {}", model.display(), error))?
        .into_optimized()
        .map_err(|error| format!("Could not optimise the background model: {}", error))?
        .into_runnable()
        .map_err(|error| format!("Could not prepare the background model: {}", error))?;

    *cache = Some(loaded.clone());
    Ok(loaded)
}

/// Cut the subject out of `input` with the ONNX model.
pub fn segmented_image(model: &Path, input: &Path) -> Result<DynamicImage, String> {
    let plan = plan(model)?;

    let source = image::open(input)
        .map_err(|error| format!("Could not read {}: {}", input.display(), error))?
        .to_rgb8();
    let (width, height) = source.dimensions();

    // The model expects a square 320 × 320 RGB tensor, normalised per channel.
    let small = image::imageops::resize(&source, SIDE as u32, SIDE as u32, FilterType::Triangle);
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];
    let mut tensor = tract_ndarray::Array4::<f32>::zeros((1, 3, SIDE, SIDE));
    for (x, y, pixel) in small.enumerate_pixels() {
        for channel in 0..3 {
            tensor[[0, channel, y as usize, x as usize]] =
                (pixel[channel] as f32 / 255.0 - MEAN[channel]) / STD[channel];
        }
    }

    let output = plan
        .run(tvec!(Tensor::from(tensor).into()))
        .map_err(|error| format!("The background model failed: {}", error))?;
    let mask = output[0]
        .to_plain_array_view::<f32>()
        .map_err(|error| format!("Could not read the model output: {}", error))?;

    // The model returns a saliency map; stretch it to the full 0…255 range.
    let mut low = f32::INFINITY;
    let mut high = f32::NEG_INFINITY;
    for value in mask.iter() {
        low = low.min(*value);
        high = high.max(*value);
    }
    let span = (high - low).max(1e-6);

    let alpha: GrayImage = GrayImage::from_fn(SIDE as u32, SIDE as u32, |x, y| {
        let value = mask[[0, 0, y as usize, x as usize]];
        let scaled = ((value - low) / span * 255.0).clamp(0.0, 255.0);
        Luma([scaled.round() as u8])
    });
    let alpha = image::imageops::resize(&alpha, width, height, FilterType::Triangle);

    let mut cut_out = DynamicImage::ImageRgb8(source).to_rgba8();
    for (x, y, pixel) in cut_out.enumerate_pixels_mut() {
        pixel[3] = alpha.get_pixel(x, y)[0];
    }

    Ok(DynamicImage::ImageRgba8(cut_out))
}
