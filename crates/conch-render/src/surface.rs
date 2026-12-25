//! The two real [`Surface`]s: a window's `CAMetalLayer`, and an offscreen image.

use std::sync::{Arc, Mutex, PoisonError};

use conch_font::{GlyphCache, GlyphSource};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::{MTLCommandBuffer, MTLDrawable, MTLPixelFormat};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use crate::frame::Frame;
use crate::gpu::{GpuContext, GpuError};
use crate::image::Image;
use crate::thread::Surface;

/// Draws into a `CAMetalLayer` (a window's view), paced by the display: waiting for one of its
/// three drawables limits frames to the refresh rate.
pub struct LayerSurface {
    gpu: GpuContext,
    layer: Retained<CAMetalLayer>,
}

// SAFETY: objc2 marks `CAMetalLayer` neither `Send` nor main-thread-only. After `new` (called on
// the thread that owns the layer, normally the main thread), the render thread is the only one
// that touches it through this surface: it alone sets `drawableSize` and calls `nextDrawable`, so
// the two never overlap (spike S3; Apple's "Creating a custom Metal view" sample renders on a
// background thread the same way). The owner may only change properties that don't affect
// drawables (such as `contentsScale`). Each frame's Objective-C temporaries are released inside
// an autorelease pool on the render thread. `GpuContext` is `Send`.
unsafe impl Send for LayerSurface {}

impl std::fmt::Debug for LayerSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayerSurface")
            .field("gpu", &self.gpu)
            .finish_non_exhaustive()
    }
}

impl LayerSurface {
    /// Sets `layer` up for drawing with `gpu`: its device, BGRA8 pixels, three drawables, and
    /// presentation in step with the display. Call on the thread that owns the layer, before the
    /// surface goes to the render thread; afterwards only change properties that don't affect
    /// drawables (the render thread sets the drawable size itself).
    pub fn new(gpu: GpuContext, layer: Retained<CAMetalLayer>) -> Self {
        layer.setDevice(Some(gpu.device()));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        layer.setMaximumDrawableCount(3);
        layer.setDisplaySyncEnabled(true);
        Self { gpu, layer }
    }

    /// Draws `frame` and presents it. `Ok(false)` when the layer had no drawable to give (it
    /// isn't sized, or is off screen): the frame is skipped.
    ///
    /// # Errors
    ///
    /// When the GPU can't draw, or reported an error for an earlier frame.
    pub fn draw_frame<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<bool, GpuError> {
        let presented = autoreleasepool(|_| {
            let Some(drawable) = self.layer.nextDrawable() else {
                return Ok(false);
            };
            let texture = drawable.texture();
            self.gpu.draw(frame, glyphs, &texture, |command_buffer| {
                let drawable: &ProtocolObject<dyn MTLDrawable> =
                    ProtocolObject::from_ref(&*drawable);
                command_buffer.presentDrawable(drawable);
                Ok(())
            })?;
            Ok(true)
        })?;
        match self.gpu.take_error() {
            Some(err) => Err(err),
            None => Ok(presented),
        }
    }
}

impl Surface for LayerSurface {
    fn resize(&mut self, width: u32, height: u32) {
        self.layer.setDrawableSize(CGSize {
            width: f64::from(width.max(1)),
            height: f64::from(height.max(1)),
        });
    }

    fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<(), GpuError> {
        self.draw_frame(frame, glyphs).map(|_| ())
    }
}

/// Draws offscreen; the latest frame is read through the [`ImageHandle`] (screenshots, tests).
#[derive(Debug)]
pub struct ImageSurface {
    gpu: GpuContext,
    size: (u32, u32),
    latest: Arc<Mutex<Option<Image>>>,
}

/// Reads an [`ImageSurface`]'s latest frame from another thread.
#[derive(Debug, Clone)]
pub struct ImageHandle(Arc<Mutex<Option<Image>>>);

impl ImageHandle {
    /// The most recently drawn frame, if any.
    pub fn latest(&self) -> Option<Image> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ImageSurface {
    /// An offscreen surface drawing with `gpu`, and the handle to read its frames.
    pub fn new(gpu: GpuContext) -> (Self, ImageHandle) {
        let latest = Arc::new(Mutex::new(None));
        let handle = ImageHandle(Arc::clone(&latest));
        (
            Self {
                gpu,
                size: (0, 0),
                latest,
            },
            handle,
        )
    }
}

impl Surface for ImageSurface {
    fn resize(&mut self, width: u32, height: u32) {
        self.size = (width, height);
    }

    fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<(), GpuError> {
        let (width, height) = self.size;
        let image = self.gpu.render_to_image(frame, glyphs, width, height)?;
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(image);
        Ok(())
    }
}
