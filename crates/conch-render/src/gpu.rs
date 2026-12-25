//! Drawing frames with Metal: the shaders (`shaders/cell.metal`, compiled at runtime), two
//! pipelines (rectangles, glyphs), the glyph atlases as textures, and an offscreen render for
//! tests and screenshots. The render thread (M1 T8) uses [`GpuContext::encode`] to draw into the
//! window's drawable.

use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;

use conch_font::{Atlas, AtlasFormat, GlyphCache, GlyphSource};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLBlitCommandEncoder, MTLBuffer, MTLClearColor, MTLCommandBuffer,
    MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLLibrary, MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion,
    MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLResourceOptions, MTLSamplerAddressMode, MTLSamplerDescriptor,
    MTLSamplerMinMagFilter, MTLSamplerState, MTLSize, MTLStorageMode, MTLStoreAction, MTLTexture,
    MTLTextureDescriptor, MTLTextureUsage,
};

use crate::frame::Frame;
use crate::image::Image;

/// The shader source, compiled when a [`GpuContext`] is created.
const SHADERS: &str = include_str!("../shaders/cell.metal");

/// Largest offscreen image side, in pixels (Metal's 2D texture limit on Apple GPUs).
pub const MAX_IMAGE_SIDE: u32 = 16_384;

/// Why the GPU can't draw.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GpuError {
    /// This machine has no Metal device.
    NoDevice,
    /// The shaders didn't compile (a bug).
    Shader(String),
    /// A pipeline couldn't be created (a bug).
    Pipeline(String),
    /// Metal couldn't allocate something (out of memory).
    Resource(&'static str),
    /// The GPU reported an error while drawing.
    Command(String),
    /// An offscreen image side was 0 or larger than [`MAX_IMAGE_SIDE`].
    ImageSize {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
    },
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => write!(f, "no Metal device"),
            Self::Shader(msg) => write!(f, "shader compilation failed: {msg}"),
            Self::Pipeline(msg) => write!(f, "pipeline creation failed: {msg}"),
            Self::Resource(what) => write!(f, "could not create {what}"),
            Self::Command(msg) => write!(f, "GPU command failed: {msg}"),
            Self::ImageSize { width, height } => write!(
                f,
                "image size {width}x{height} outside 1..={MAX_IMAGE_SIDE} per side"
            ),
        }
    }
}

impl std::error::Error for GpuError {}

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type CommandBuffer = Retained<ProtocolObject<dyn MTLCommandBuffer>>;

/// How many frames may be queued on the GPU at once (a `CAMetalLayer` has three drawables).
const FRAMES_IN_FLIGHT: usize = 3;

/// An atlas's GPU copy, recreated whenever the atlas's generation changes.
struct AtlasTexture {
    texture: Texture,
    /// The atlas generation this texture holds (`None` before the first upload).
    generation: Option<u64>,
}

/// One in-flight frame's reusable instance buffers.
#[derive(Default)]
struct FrameSlot {
    /// The last command buffer that read this slot's buffers.
    submitted: Option<CommandBuffer>,
    rects: Option<Buffer>,
    glyphs: Option<Buffer>,
}

/// The GPU objects needed to draw frames: created once (compiling the shaders), reused for
/// every frame.
pub struct GpuContext {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    rect_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    glyph_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    gray: AtlasTexture,
    color: AtlasTexture,
    /// Storage for textures the CPU writes: shared on unified-memory GPUs (all Apple silicon),
    /// managed otherwise.
    cpu_writable: MTLStorageMode,
    slots: [FrameSlot; FRAMES_IN_FLIGHT],
    next_slot: usize,
    /// The first error the GPU reported for an earlier frame, not yet taken.
    failed: Option<GpuError>,
}

// SAFETY: objc2-metal already marks the device, command queue, pipeline states and sampler
// `Send + Sync`; textures, buffers and command buffers aren't marked. Metal objects may be used
// from any thread; only the *contents* of textures and buffers need synchronising: they're written
// only through `&mut self`, and only after the GPU work reading them has completed (each frame
// slot waits for its previous command buffer; atlas writes wait for all of them). Encoders are
// created and ended inside one call. Not `Sync`.
unsafe impl Send for GpuContext {}

impl fmt::Debug for GpuContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpuContext")
            .field("device", &self.device.name().to_string())
            .finish_non_exhaustive()
    }
}

impl GpuContext {
    /// Finds the GPU and compiles the shaders.
    ///
    /// # Errors
    ///
    /// [`GpuError::NoDevice`] without a Metal device; the other variants only on a bug or when
    /// out of memory.
    pub fn new() -> Result<Self, GpuError> {
        let device = MTLCreateSystemDefaultDevice().ok_or(GpuError::NoDevice)?;
        let queue = device
            .newCommandQueue()
            .ok_or(GpuError::Resource("command queue"))?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADERS), None)
            .map_err(|err| GpuError::Shader(err.localizedDescription().to_string()))?;
        let rect_pipeline = pipeline(&device, &library, "rect_vertex", "rect_fragment")?;
        let glyph_pipeline = pipeline(&device, &library, "glyph_vertex", "glyph_fragment")?;

        let sampler_descriptor = MTLSamplerDescriptor::new();
        // Pixel coordinates (see the shader); linear filtering only matters for scaled emoji.
        sampler_descriptor.setNormalizedCoordinates(false);
        sampler_descriptor.setMinFilter(MTLSamplerMinMagFilter::Linear);
        sampler_descriptor.setMagFilter(MTLSamplerMinMagFilter::Linear);
        sampler_descriptor.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        sampler_descriptor.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        let sampler = device
            .newSamplerStateWithDescriptor(&sampler_descriptor)
            .ok_or(GpuError::Resource("sampler"))?;

        let cpu_writable = if device.hasUnifiedMemory() {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Managed
        };
        // 1×1 placeholders until the first frame uploads the atlases.
        let gray = AtlasTexture {
            texture: texture(
                &device,
                MTLPixelFormat::R8Unorm,
                1,
                1,
                MTLTextureUsage::ShaderRead,
                cpu_writable,
            )?,
            generation: None,
        };
        let color = AtlasTexture {
            texture: texture(
                &device,
                MTLPixelFormat::BGRA8Unorm,
                1,
                1,
                MTLTextureUsage::ShaderRead,
                cpu_writable,
            )?,
            generation: None,
        };
        Ok(Self {
            device,
            queue,
            rect_pipeline,
            glyph_pipeline,
            sampler,
            gray,
            color,
            cpu_writable,
            slots: Default::default(),
            next_slot: 0,
            failed: None,
        })
    }

    /// The Metal device (to configure a `CAMetalLayer` with).
    pub fn device(&self) -> &ProtocolObject<dyn MTLDevice> {
        &self.device
    }

    /// Draws `frame` into `target` (a BGRA8 texture, such as a window's drawable) and commits
    /// the GPU work without waiting for it. `finish` runs just before the commit, to add more
    /// work (present a drawable, copy the image out). At most three frames are queued: when
    /// all are, this first waits for the oldest. Errors the GPU reports later are kept for
    /// [`take_error`](Self::take_error).
    ///
    /// # Errors
    ///
    /// When Metal can't allocate a texture, buffer or encoder, or `finish` fails.
    pub fn draw<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
        target: &ProtocolObject<dyn MTLTexture>,
        finish: impl FnOnce(&ProtocolObject<dyn MTLCommandBuffer>) -> Result<(), GpuError>,
    ) -> Result<CommandBuffer, GpuError> {
        let slot = self.next_slot;
        self.wait_for(slot);
        // A changed area of an atlas is written into its texture in place: first wait until no
        // queued frame can still read it. (A resized or cleared atlas gets a new texture instead;
        // queued frames keep the old one alive, so no wait is needed.)
        if writes_in_place(&self.gray, glyphs.atlas(AtlasFormat::Gray8))
            || writes_in_place(&self.color, glyphs.atlas(AtlasFormat::Bgra8))
        {
            self.wait_all();
        }
        sync_atlas(
            &self.device,
            self.cpu_writable,
            &mut self.gray,
            glyphs.atlas_mut(AtlasFormat::Gray8),
        )?;
        sync_atlas(
            &self.device,
            self.cpu_writable,
            &mut self.color,
            glyphs.atlas_mut(AtlasFormat::Bgra8),
        )?;
        // Everything that can fail is created before the encoder: an encoder dropped without
        // `endEncoding` makes Metal abort the process.
        let rects = fill(
            &self.device,
            &mut self.slots[slot].rects,
            bytemuck::cast_slice(&frame.rects),
        )?;
        let glyph_buffer = fill(
            &self.device,
            &mut self.slots[slot].glyphs,
            bytemuck::cast_slice(&frame.glyphs),
        )?;
        let command_buffer = self
            .queue
            .commandBuffer()
            .ok_or(GpuError::Resource("command buffer"))?;
        self.encode(
            &command_buffer,
            target,
            frame,
            rects.as_deref(),
            glyph_buffer.as_deref(),
        )?;
        finish(&command_buffer)?;
        command_buffer.commit();
        self.slots[slot].submitted = Some(command_buffer.clone());
        self.next_slot = (slot + 1) % FRAMES_IN_FLIGHT;
        Ok(command_buffer)
    }

    /// The first error the GPU reported for an earlier frame since the last call, if any.
    pub fn take_error(&mut self) -> Option<GpuError> {
        self.failed.take()
    }

    /// Waits for slot `slot`'s last frame, recording a GPU error.
    fn wait_for(&mut self, slot: usize) {
        if let Some(command_buffer) = self.slots[slot].submitted.take() {
            command_buffer.waitUntilCompleted();
            if command_buffer.status() != MTLCommandBufferStatus::Completed && self.failed.is_none()
            {
                let message = command_buffer.error().map_or_else(
                    || "unknown".to_owned(),
                    |e| e.localizedDescription().to_string(),
                );
                self.failed = Some(GpuError::Command(message));
            }
        }
    }

    /// Waits for every queued frame.
    fn wait_all(&mut self) {
        for slot in 0..FRAMES_IN_FLIGHT {
            self.wait_for(slot);
        }
    }

    /// Encodes `frame`'s draw calls into `command_buffer`. Nothing fallible happens after the
    /// encoder is created.
    fn encode(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        frame: &Frame,
        rects: Option<&ProtocolObject<dyn MTLBuffer>>,
        glyphs: Option<&ProtocolObject<dyn MTLBuffer>>,
    ) -> Result<(), GpuError> {
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: index 0 always exists (render passes have at least one colour attachment).
        let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        attachment.setTexture(Some(target));
        attachment.setLoadAction(MTLLoadAction::Clear);
        attachment.setStoreAction(MTLStoreAction::Store);
        let [r, g, b, a] = frame.clear_color.map(f64::from);
        attachment.setClearColor(MTLClearColor {
            red: r,
            green: g,
            blue: b,
            alpha: a,
        });
        let encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or(GpuError::Resource("render encoder"))?;

        #[allow(
            clippy::cast_precision_loss,
            reason = "drawable sizes are far below 2^24"
        )]
        let viewport: [f32; 2] = [target.width() as f32, target.height() as f32];
        let uniforms = NonNull::from(&viewport).cast::<c_void>();

        if let Some(buffer) = rects {
            encoder.setRenderPipelineState(&self.rect_pipeline);
            // SAFETY: buffer 0 holds at least `rects.len()` `RectInstance`s (filled this frame),
            // matching the shader's `Rect` (32 bytes, same layout); buffer 1 is the 8-byte
            // `Uniforms`, copied by Metal during the call.
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, 0);
                encoder.setVertexBytes_length_atIndex(uniforms, size_of_val(&viewport), 1);
                encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                    frame.rects.len(),
                );
            }
        }
        if let Some(buffer) = glyphs {
            encoder.setRenderPipelineState(&self.glyph_pipeline);
            // SAFETY: as above, with 64-byte `GlyphInstance`s matching the shader's `Glyph`;
            // textures 0/1 and sampler 0 are the ones the fragment shader declares.
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, 0);
                encoder.setVertexBytes_length_atIndex(uniforms, size_of_val(&viewport), 1);
                encoder.setFragmentTexture_atIndex(Some(&self.gray.texture), 0);
                encoder.setFragmentTexture_atIndex(Some(&self.color.texture), 1);
                encoder.setFragmentSamplerState_atIndex(Some(&self.sampler), 0);
                encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                    frame.glyphs.len(),
                );
            }
        }
        encoder.endEncoding();
        Ok(())
    }

    /// Draws `frame` into a new `width` × `height` image and waits for the GPU (tests,
    /// screenshots). Each side must be 1 to [`MAX_IMAGE_SIDE`].
    ///
    /// # Errors
    ///
    /// [`GpuError::ImageSize`] for a side of 0 or above [`MAX_IMAGE_SIDE`]; otherwise when Metal
    /// can't allocate, or the GPU reports an error.
    pub fn render_to_image<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
        width: u32,
        height: u32,
    ) -> Result<Image, GpuError> {
        if !(1..=MAX_IMAGE_SIDE).contains(&width) || !(1..=MAX_IMAGE_SIDE).contains(&height) {
            return Err(GpuError::ImageSize { width, height });
        }
        let (w, h) = (width as usize, height as usize);
        // At most 16384² × 4 = 1 GiB: fits in usize on 64-bit macOS.
        let len = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or(GpuError::ImageSize { width, height })?;
        // Drawn into GPU-only memory, then copied into a CPU-readable buffer with a blit: works
        // on every Metal GPU, unified memory or not.
        let target = texture(
            &self.device,
            MTLPixelFormat::BGRA8Unorm,
            w,
            h,
            MTLTextureUsage::RenderTarget,
            MTLStorageMode::Private,
        )?;
        let readback = self
            .device
            .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
            .ok_or(GpuError::Resource("readback buffer"))?;
        // Errors of earlier frames aren't this image's.
        self.wait_all();
        let earlier = self.failed.take();
        let drawn = self.draw(frame, glyphs, &target, |command_buffer| {
            let blit = command_buffer
                .blitCommandEncoder()
                .ok_or(GpuError::Resource("blit encoder"))?;
            // SAFETY: the source region is the whole texture (slice 0, level 0); the buffer holds
            // exactly `h` rows of `w * 4` bytes, which is what the copy writes.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                    &target,
                    0,
                    0,
                    MTLOrigin { x: 0, y: 0, z: 0 },
                    MTLSize { width: w, height: h, depth: 1 },
                    &readback,
                    0,
                    w * 4,
                    len,
                );
            }
            blit.endEncoding();
            Ok(())
        });
        self.wait_all();
        // This image's GPU error (if any) is returned; earlier frames' error is kept.
        let failed = std::mem::replace(&mut self.failed, earlier);
        drawn?;
        if let Some(err) = failed {
            return Err(err);
        }
        // SAFETY: the buffer is `len` bytes of shared memory, written by GPU work that has
        // completed; nothing else references it, and it outlives this copy.
        let mut bgra =
            unsafe { std::slice::from_raw_parts(readback.contents().as_ptr().cast::<u8>(), len) }
                .to_vec();
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2); // BGRA → RGBA
        }
        Ok(Image {
            width,
            height,
            pixels: bgra,
        })
    }
}

/// Whether syncing `atlas` would write into `gpu`'s existing texture (rather than make a new one).
fn writes_in_place(gpu: &AtlasTexture, atlas: &Atlas) -> bool {
    atlas.dirty().is_some()
        && gpu.generation == Some(atlas.generation())
        && gpu.texture.width() == atlas.size() as usize
}

/// Copies `bytes` into `slot`'s buffer, replacing it with a bigger one if needed. `None` for no
/// bytes. The caller must have waited for the GPU work last reading the buffer.
fn fill(
    device: &ProtocolObject<dyn MTLDevice>,
    slot: &mut Option<Buffer>,
    bytes: &[u8],
) -> Result<Option<Buffer>, GpuError> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let fits = slot.as_ref().is_some_and(|b| b.length() >= bytes.len());
    if !fits {
        // Doubling sizes, so a growing screen reallocates rarely.
        let capacity = bytes
            .len()
            .checked_next_power_of_two()
            .unwrap_or(bytes.len())
            .max(4096);
        *slot = Some(
            device
                .newBufferWithLength_options(capacity, MTLResourceOptions::StorageModeShared)
                .ok_or(GpuError::Resource("instance buffer"))?,
        );
    }
    let buffer = slot.clone().ok_or(GpuError::Resource("instance buffer"))?;
    // SAFETY: the buffer is shared (CPU-visible) memory at least `bytes.len()` long (checked or
    // just allocated); the GPU work that last read it has completed (the caller waited), so
    // nothing else accesses it; the regions can't overlap (Rust memory vs Metal's allocation).
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            buffer.contents().as_ptr().cast::<u8>(),
            bytes.len(),
        );
    }
    Ok(Some(buffer))
}

/// Creates a render pipeline drawing premultiplied BGRA8 output.
fn pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    vertex: &str,
    fragment: &str,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, GpuError> {
    let function = |name: &str| {
        library
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or_else(|| GpuError::Shader(format!("missing function {name}")))
    };
    let descriptor = MTLRenderPipelineDescriptor::new();
    let (vertex, fragment) = (function(vertex)?, function(fragment)?);
    descriptor.setVertexFunction(Some(&*vertex));
    descriptor.setFragmentFunction(Some(&*fragment));
    // SAFETY: index 0 always exists.
    let attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    attachment.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    attachment.setBlendingEnabled(true);
    attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
    attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .map_err(|err| GpuError::Pipeline(err.localizedDescription().to_string()))
}

/// Creates a 2D texture.
fn texture(
    device: &ProtocolObject<dyn MTLDevice>,
    format: MTLPixelFormat,
    width: usize,
    height: usize,
    usage: MTLTextureUsage,
    storage: MTLStorageMode,
) -> Result<Texture, GpuError> {
    // SAFETY: a valid pixel format and non-zero size; no mipmaps.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, width, height, false,
        )
    };
    descriptor.setUsage(usage);
    descriptor.setStorageMode(storage);
    device
        .newTextureWithDescriptor(&descriptor)
        .ok_or(GpuError::Resource("texture"))
}

/// Brings `gpu`'s copy of `atlas` up to date: recreated and fully uploaded when the atlas was
/// resized or cleared, otherwise only its changed area.
fn sync_atlas(
    device: &ProtocolObject<dyn MTLDevice>,
    storage: MTLStorageMode,
    gpu: &mut AtlasTexture,
    atlas: &mut Atlas,
) -> Result<(), GpuError> {
    let size = atlas.size() as usize;
    if gpu.generation != Some(atlas.generation()) || gpu.texture.width() != size {
        let format = match atlas.format() {
            AtlasFormat::Gray8 => MTLPixelFormat::R8Unorm,
            AtlasFormat::Bgra8 => MTLPixelFormat::BGRA8Unorm,
        };
        let texture = texture(
            device,
            format,
            size,
            size,
            MTLTextureUsage::ShaderRead,
            storage,
        )?;
        upload(&texture, atlas, 0, 0, size, size)?;
        // Recorded only once the upload succeeded, so a failure retries next frame.
        gpu.texture = texture;
        gpu.generation = Some(atlas.generation());
        atlas.take_dirty();
    } else if let Some(dirty) = atlas.dirty() {
        upload(
            &gpu.texture,
            atlas,
            dirty.x as usize,
            dirty.y as usize,
            dirty.width as usize,
            dirty.height as usize,
        )?;
        atlas.take_dirty();
    }
    Ok(())
}

/// Copies the `width` × `height` area at (`x`, `y`) of `atlas` into the same place in `texture`.
fn upload(
    texture: &ProtocolObject<dyn MTLTexture>,
    atlas: &Atlas,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
) -> Result<(), GpuError> {
    let size = atlas.size() as usize;
    let inside = |offset: usize, len: usize| offset.checked_add(len).is_some_and(|e| e <= size);
    if width == 0
        || height == 0
        || !inside(x, width)
        || !inside(y, height)
        || texture.width() != size
        || texture.height() != size
    {
        return Err(GpuError::Resource("atlas region"));
    }
    let bpp = atlas.format().bytes_per_pixel() as usize;
    let stride = size * bpp;
    // Can't overflow: every term is below size² × 4 ≤ 8192² × 4, and the atlas data is that big.
    let start = y * stride + x * bpp;
    let end = start + (height - 1) * stride + width * bpp;
    let bytes = atlas
        .data()
        .get(start..end)
        .ok_or(GpuError::Resource("atlas region"))?;
    let pointer = NonNull::new(bytes.as_ptr().cast_mut().cast::<c_void>())
        .ok_or(GpuError::Resource("atlas region"))?;
    // SAFETY: the region is non-empty and inside the texture, which has the atlas's size (checked
    // above) and format (set when it was created); `bytes` covers the region's rows at `stride`
    // bytes apart (checked by `get`); Metal copies the bytes during the call and only reads.
    unsafe {
        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region(x, y, width, height),
            0,
            pointer,
            stride,
        );
    }
    Ok(())
}

fn region(x: usize, y: usize, width: usize, height: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x, y, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    }
}
