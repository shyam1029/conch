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
    MTLBlendFactor, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLResourceOptions, MTLSamplerAddressMode,
    MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerState, MTLSize, MTLStorageMode,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};

use crate::frame::Frame;
use crate::image::Image;

/// The shader source, compiled when a [`GpuContext`] is created.
const SHADERS: &str = include_str!("../shaders/cell.metal");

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
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => write!(f, "no Metal device"),
            Self::Shader(msg) => write!(f, "shader compilation failed: {msg}"),
            Self::Pipeline(msg) => write!(f, "pipeline creation failed: {msg}"),
            Self::Resource(what) => write!(f, "could not create {what}"),
            Self::Command(msg) => write!(f, "GPU command failed: {msg}"),
        }
    }
}

impl std::error::Error for GpuError {}

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

/// An atlas's GPU copy, recreated whenever the atlas's generation changes.
struct AtlasTexture {
    texture: Texture,
    /// The atlas generation this texture holds (`None` before the first upload).
    generation: Option<u64>,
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
}

// SAFETY: Metal devices, command queues, pipeline states, samplers and textures are documented
// as thread-safe ("you can use them from any thread"); only command buffers and encoders are
// single-threaded, and those are created and finished inside one `encode`/`render_to_image`
// call. objc2 marks the device, queue and sampler `Send + Sync` already; textures and pipeline
// states are the same kind of immutable-or-internally-synchronised Metal objects.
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

        // 1×1 placeholders until the first frame uploads the atlases.
        let gray = AtlasTexture {
            texture: texture(
                &device,
                MTLPixelFormat::R8Unorm,
                1,
                1,
                MTLTextureUsage::ShaderRead,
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
        })
    }

    /// Encodes `frame` into `command_buffer`, drawing into `target` (a BGRA8 texture, such as a
    /// window's drawable). Uploads atlas changes first. The caller commits the command buffer.
    ///
    /// # Errors
    ///
    /// Only when Metal can't allocate a texture, buffer or encoder.
    pub fn encode<S: GlyphSource>(
        &mut self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
    ) -> Result<(), GpuError> {
        sync_atlas(
            &self.device,
            &mut self.gray,
            glyphs.atlas_mut(AtlasFormat::Gray8),
        )?;
        sync_atlas(
            &self.device,
            &mut self.color,
            glyphs.atlas_mut(AtlasFormat::Bgra8),
        )?;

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

        if !frame.rects.is_empty() {
            let buffer = self.buffer(bytemuck::cast_slice(&frame.rects))?;
            encoder.setRenderPipelineState(&self.rect_pipeline);
            // SAFETY: buffer 0 holds `rects.len()` `RectInstance`s, matching the shader's `Rect`
            // (32 bytes, same layout); buffer 1 is the 8-byte `Uniforms`, copied by Metal during
            // the call. The instance count matches the buffer.
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(&buffer), 0, 0);
                encoder.setVertexBytes_length_atIndex(uniforms, size_of_val(&viewport), 1);
                encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                    frame.rects.len(),
                );
            }
        }
        if !frame.glyphs.is_empty() {
            let buffer = self.buffer(bytemuck::cast_slice(&frame.glyphs))?;
            encoder.setRenderPipelineState(&self.glyph_pipeline);
            // SAFETY: as above, with 64-byte `GlyphInstance`s matching the shader's `Glyph`;
            // textures 0/1 and sampler 0 are the ones the fragment shader declares.
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(&buffer), 0, 0);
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
    /// screenshots).
    ///
    /// # Errors
    ///
    /// When Metal can't allocate, or the GPU reports an error.
    pub fn render_to_image<S: GlyphSource>(
        &mut self,
        frame: &Frame,
        glyphs: &mut GlyphCache<S>,
        width: u32,
        height: u32,
    ) -> Result<Image, GpuError> {
        let (w, h) = (width.max(1) as usize, height.max(1) as usize);
        let target = texture(
            &self.device,
            MTLPixelFormat::BGRA8Unorm,
            w,
            h,
            MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
        )?;
        let command_buffer = self
            .queue
            .commandBuffer()
            .ok_or(GpuError::Resource("command buffer"))?;
        self.encode(&command_buffer, &target, frame, glyphs)?;
        command_buffer.commit();
        command_buffer.waitUntilCompleted();
        if command_buffer.status() != MTLCommandBufferStatus::Completed {
            let message = command_buffer.error().map_or_else(
                || "unknown".to_owned(),
                |e| e.localizedDescription().to_string(),
            );
            return Err(GpuError::Command(message));
        }
        let mut bgra = vec![0_u8; w * h * 4];
        // SAFETY: `bgra` holds exactly `h` rows of `w * 4` bytes; the region is the whole
        // (shared-storage) texture, and the GPU work writing it has completed.
        unsafe {
            target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(bgra.as_mut_ptr().cast()).ok_or(GpuError::Resource("pixels"))?,
                w * 4,
                region(0, 0, w, h),
                0,
            );
        }
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2); // BGRA → RGBA
        }
        Ok(Image {
            width: u32::try_from(w).unwrap_or(u32::MAX),
            height: u32::try_from(h).unwrap_or(u32::MAX),
            pixels: bgra,
        })
    }

    /// A GPU buffer holding a copy of `bytes` (not empty).
    fn buffer(
        &self,
        bytes: &[u8],
    ) -> Result<Retained<ProtocolObject<dyn objc2_metal::MTLBuffer>>, GpuError> {
        let pointer = NonNull::new(bytes.as_ptr().cast_mut().cast::<c_void>())
            .ok_or(GpuError::Resource("instance buffer"))?;
        // SAFETY: `pointer` is valid for `bytes.len()` bytes, which Metal copies during the call.
        unsafe {
            self.device.newBufferWithBytes_length_options(
                pointer,
                bytes.len(),
                MTLResourceOptions::StorageModeShared,
            )
        }
        .ok_or(GpuError::Resource("instance buffer"))
    }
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

/// Creates a shared-storage 2D texture.
fn texture(
    device: &ProtocolObject<dyn MTLDevice>,
    format: MTLPixelFormat,
    width: usize,
    height: usize,
    usage: MTLTextureUsage,
) -> Result<Texture, GpuError> {
    // SAFETY: a valid pixel format and non-zero size; no mipmaps.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, width, height, false,
        )
    };
    descriptor.setUsage(usage);
    descriptor.setStorageMode(MTLStorageMode::Shared);
    device
        .newTextureWithDescriptor(&descriptor)
        .ok_or(GpuError::Resource("texture"))
}

/// Brings `gpu`'s copy of `atlas` up to date: recreated and fully uploaded when the atlas was
/// resized or cleared, otherwise only its changed area.
fn sync_atlas(
    device: &ProtocolObject<dyn MTLDevice>,
    gpu: &mut AtlasTexture,
    atlas: &mut Atlas,
) -> Result<(), GpuError> {
    let size = atlas.size() as usize;
    if gpu.generation != Some(atlas.generation()) || gpu.texture.width() != size {
        let format = match atlas.format() {
            AtlasFormat::Gray8 => MTLPixelFormat::R8Unorm,
            AtlasFormat::Bgra8 => MTLPixelFormat::BGRA8Unorm,
        };
        gpu.texture = texture(device, format, size, size, MTLTextureUsage::ShaderRead)?;
        gpu.generation = Some(atlas.generation());
        atlas.take_dirty();
        upload(&gpu.texture, atlas, 0, 0, size, size)?;
    } else if let Some(dirty) = atlas.take_dirty() {
        upload(
            &gpu.texture,
            atlas,
            dirty.x as usize,
            dirty.y as usize,
            dirty.width as usize,
            dirty.height as usize,
        )?;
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
    let bpp = atlas.format().bytes_per_pixel() as usize;
    let stride = atlas.size() as usize * bpp;
    let start = y * stride + x * bpp;
    let end = start + (height.saturating_sub(1)) * stride + width * bpp;
    let bytes = atlas
        .data()
        .get(start..end)
        .ok_or(GpuError::Resource("atlas region"))?;
    let pointer = NonNull::new(bytes.as_ptr().cast_mut().cast::<c_void>())
        .ok_or(GpuError::Resource("atlas region"))?;
    // SAFETY: `bytes` covers the region's rows at `stride` bytes apart (checked by `get` above);
    // the region lies inside the texture, which has the atlas's size and format; Metal copies the
    // bytes during the call and only reads through the pointer.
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
