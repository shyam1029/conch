//! The two real [`Surface`]s: a window's `CAMetalLayer`, and an offscreen image.

use std::sync::{Arc, Mutex, PoisonError};

use conch_font::{GlyphCache, GlyphSource};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::{MTLCommandBuffer, MTLDrawable, MTLPixelFormat};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use crate::frame::Frame;
use crate::gpu::{GpuContext, GpuError, MAX_IMAGE_SIDE};
use crate::image::Image;
use crate::thread::Surface;

/// Draws into a `CAMetalLayer` (a window's view), paced by the display: waiting for one of its
/// three drawables limits frames to the refresh rate.
///
/// # What the layer's owner (the view, on the main thread) must do
///
/// - Create the surface with [`new`](Self::new) on the main thread, then give it to the render
///   thread.
/// - Never call `nextDrawable` or `setDrawableSize` on the layer, and don't change `device`,
///   `pixelFormat`, `framebufferOnly`, `maximumDrawableCount` or `displaySyncEnabled` after `new`.
/// - Send the true pixel size and scale in `RenderMsg::Resize` after every bounds or backing
///   scale change (the render thread sets the drawable size from it).
/// - Stop the render thread (drop the `RenderThread`) before tearing the view down. (If the
///   thread outlives the view, the layer is released on the render thread, which is harmless.)
pub struct LayerSurface {
    gpu: GpuContext,
    layer: Retained<CAMetalLayer>,
}

// SAFETY: objc2 marks `CAMetalLayer` neither `Send` nor main-thread-only. Moving the reference to
// the render thread and calling `nextDrawable` / setting `drawableSize` there is the pattern
// Apple's "Creating a custom Metal view" sample uses (rendering on a background thread while the
// view lives on the main thread), and spike S3 confirmed it: the layer's property accessors and
// drawable queue are internally synchronised. The owner's obligations (type docs) are about
// consistency, not memory safety: if both threads set the drawable size, one frame may have the
// wrong size; the viewport always comes from the drawable's own texture, so it's never
// out of bounds. Each frame's Objective-C temporaries are released in an autorelease pool on
// the render thread. `GpuContext` is `Send`.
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
    /// presentation in step with the display. Call on the main thread, before the surface goes
    /// to the render thread; see the type docs for what the owner must do afterwards.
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
            width: f64::from(width.clamp(1, MAX_IMAGE_SIDE)),
            height: f64::from(height.clamp(1, MAX_IMAGE_SIDE)),
        });
    }

    fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<bool, GpuError> {
        self.draw_frame(frame, glyphs)
    }
}

/// Draws offscreen; the latest frame is read through the [`ImageHandle`] (screenshots, tests).
/// The render thread draws only after the first resize, so the size is never zero.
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
    ) -> Result<bool, GpuError> {
        let (width, height) = self.size;
        let image = self.gpu.render_to_image(frame, glyphs, width, height)?;
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(image);
        Ok(true)
    }
}
