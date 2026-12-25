//! `--png`: drawing the session's screen with the real renderer (render thread, CoreText glyphs,
//! Metal) into an offscreen image, then writing it as a PNG. Exercises the whole M1 rendering
//! path without a window.

use std::path::Path;
use std::time::Duration;

use conch_core::{FrameSink, RenderStateReturn};
use conch_font::{CellMetrics, CoreTextSource, FontSet};
use conch_render::{
    BlinkTimer, GpuContext, ImageHandle, ImageSurface, MAX_IMAGE_SIDE, RenderConfig, RenderMsg,
    RenderReceiver, RenderSender, RenderThread, render_channel,
};
use conch_vt::GridSize;

use crate::args::Options;

/// How long to let the last terminal update reach the render thread before the final frame.
const SETTLE: Duration = Duration::from_millis(50);

/// Ready to start: the GPU is found, fonts measured, and the channel made (its sender goes to
/// the session as a frame sink before the render thread starts).
pub(crate) struct Prepared {
    sender: RenderSender,
    receiver: RenderReceiver,
    gpu: GpuContext,
    width: u32,
    height: u32,
    scale: f64,
    font: String,
    font_size: f64,
}

/// A running render thread drawing offscreen.
pub(crate) struct Running {
    thread: RenderThread,
    image: ImageHandle,
}

/// Finds the GPU and works out the image size for a `size` terminal.
pub(crate) fn prepare(options: &Options, size: GridSize) -> Result<Prepared, String> {
    let gpu = GpuContext::new().map_err(|err| format!("can't take a screenshot: {err}"))?;
    let cell = cell_metrics(&options.font, options.font_size * options.scale);
    let pixels = |cells: u16, cell_px: u32| {
        u32::from(cells)
            .checked_mul(cell_px)
            .filter(|n| (1..=MAX_IMAGE_SIDE).contains(n))
    };
    let (Some(width), Some(height)) = (
        pixels(size.cols, cell.width),
        pixels(size.rows, cell.height),
    ) else {
        return Err(format!(
            "can't take a screenshot: {}x{} cells of {}x{} px exceed {MAX_IMAGE_SIDE} px",
            size.cols, size.rows, cell.width, cell.height
        ));
    };
    let (sender, receiver) = render_channel();
    Ok(Prepared {
        sender,
        receiver,
        gpu,
        width,
        height,
        scale: options.scale,
        font: options.font.clone(),
        font_size: options.font_size,
    })
}

fn cell_metrics(family: &str, size_px: f64) -> CellMetrics {
    FontSet::new(family, size_px).metrics()
}

impl Prepared {
    /// The frame sink to give the session.
    pub(crate) fn frame_sink(&self) -> FrameSink {
        Box::new(self.sender.frame_sink())
    }

    /// Starts the render thread, returning states to the session through `give_back`.
    pub(crate) fn start(self, give_back: RenderStateReturn) -> Result<Running, String> {
        let (surface, image) = ImageSurface::new(self.gpu);
        let (family, points) = (self.font, self.font_size);
        let thread = RenderThread::spawn(
            self.receiver,
            self.sender.clone(),
            RenderConfig {
                surface,
                fonts: Box::new(move |scale| {
                    let fonts = FontSet::new(&family, points * scale);
                    let cell = fonts.metrics();
                    (CoreTextSource::new(fonts), cell)
                }),
                give_back: Box::new(move |state| give_back.give_back(state)),
                // The image is sized to the terminal, so the grid already matches.
                on_grid_size: Box::new(|_, _| {}),
                padding_pt: 0.0,
                blink_interval: BlinkTimer::DEFAULT_INTERVAL,
            },
        )
        .map_err(|err| format!("can't start the render thread: {err}"))?;
        self.sender.send(RenderMsg::Resize {
            width: self.width,
            height: self.height,
            scale: self.scale,
        });
        Ok(Running { thread, image })
    }
}

impl Running {
    /// Waits for the final frame and writes it to `path`.
    pub(crate) fn save(self, path: &Path) -> Result<(), String> {
        // The IO thread publishes each update as soon as it's processed; give the last one a
        // moment to arrive, then draw everything queued.
        std::thread::sleep(SETTLE);
        self.thread.flush();
        let image = self
            .image
            .latest()
            .ok_or_else(|| "can't take a screenshot: no frame was drawn".to_owned())?;
        image
            .save_png(path)
            .map_err(|err| format!("can't write {}: {err}", path.display()))
    }
}
