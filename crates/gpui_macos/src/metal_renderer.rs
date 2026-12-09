use std::cell::Cell;
use std::ffi::c_void;
use std::mem;
use std::mem::MaybeUninit;
use std::ops::Range;
use std::process;
use std::ptr;
use std::ptr::NonNull;
use std::slice;
use std::sync::Arc;

use block2::RcBlock;
use exception::Exception;
use exception::exception;
use gpui::AtlasTextureId;
use gpui::Background;
use gpui::Bounds;
use gpui::DevicePixels;
use gpui::Path;
use gpui::Point;
use gpui::PrimitiveBatch;
use gpui::ScaledPixels;
use gpui::Scene;
use gpui::Size;
use gpui::point;
use gpui::size;
use image::RgbaImage;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CFDictionary;
use objc2_core_foundation::CFNumber;
use objc2_core_foundation::CFRetained;
use objc2_core_foundation::CFString;
use objc2_core_foundation::CFType;
use objc2_core_graphics::CGColorSpace;
use objc2_core_graphics::kCGColorSpaceDisplayP3;
use objc2_foundation::NSRange;
use objc2_foundation::NSString;
use objc2_io_surface::IOSurfaceRef;
use objc2_io_surface::kIOSurfaceBytesPerElement;
use objc2_io_surface::kIOSurfaceColorSpace;
use objc2_io_surface::kIOSurfaceHeight;
use objc2_io_surface::kIOSurfacePixelFormat;
use objc2_io_surface::kIOSurfaceWidth;
use objc2_metal::MTLBlendFactor;
use objc2_metal::MTLBlendOperation;
use objc2_metal::MTLBlitCommandEncoder as _;
use objc2_metal::MTLBuffer;
use objc2_metal::MTLClearColor;
use objc2_metal::MTLCommandBuffer;
use objc2_metal::MTLCommandEncoder as _;
use objc2_metal::MTLCommandQueue;
use objc2_metal::MTLCopyAllDevices;
use objc2_metal::MTLCreateSystemDefaultDevice;
use objc2_metal::MTLDevice;
use objc2_metal::MTLGPUFamily;
use objc2_metal::MTLLibrary;
use objc2_metal::MTLLoadAction;
use objc2_metal::MTLOrigin;
use objc2_metal::MTLPixelFormat;
use objc2_metal::MTLPrimitiveType;
use objc2_metal::MTLRenderCommandEncoder;
use objc2_metal::MTLRenderPassDescriptor;
use objc2_metal::MTLRenderPipelineDescriptor;
use objc2_metal::MTLRenderPipelineState;
use objc2_metal::MTLResourceOptions;
use objc2_metal::MTLSize;
use objc2_metal::MTLStorageMode;
use objc2_metal::MTLStoreAction;
use objc2_metal::MTLTexture;
use objc2_metal::MTLTextureDescriptor;
use objc2_metal::MTLTextureType;
use objc2_metal::MTLTextureUsage;
use objc2_metal::MTLViewport;
use objc2_quartz_core::CAAutoresizingMask;
use objc2_quartz_core::CALayer;
use objc2_quartz_core::CATransaction;
use parking_lot::Mutex;

use crate::metal_atlas::MetalAtlas;

type Device = ProtocolObject<dyn MTLDevice>;
type Buffer = ProtocolObject<dyn MTLBuffer>;
type Texture = ProtocolObject<dyn MTLTexture>;
type CommandBuffer = ProtocolObject<dyn MTLCommandBuffer>;
type RenderCommandEncoder = ProtocolObject<dyn MTLRenderCommandEncoder>;
type RenderPipelineState = ProtocolObject<dyn MTLRenderPipelineState>;
type Library = ProtocolObject<dyn MTLLibrary>;

// Exported to metal
type PointF = Point<f32>;

#[cfg(not(feature = "runtime_shaders"))]
const SHADERS_METALLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders.metallib"));
#[cfg(feature = "runtime_shaders")]
const SHADERS_SOURCE_FILE: &str = include_str!(concat!(env!("OUT_DIR"), "/stitched_shaders.metal"));
// Use 4x MSAA, all devices support it.
// https://developer.apple.com/documentation/metal/mtldevice/1433355-supportstexturesamplecount
const PATH_SAMPLE_COUNT: u32 = 4;
/// Metal requires the offset a buffer is bound at to be 256-byte aligned.
const INSTANCE_BUFFER_ALIGNMENT: usize = 256;
const MAX_INSTANCE_BUFFER_SIZE: usize = 256 * 1024 * 1024;
/// The compositor releases a replaced surface ~11 ms later, so sustained 120 Hz cycles through
/// three; 60 Hz or less allocates only two.
const MAX_SURFACES: usize = 3;

pub(crate) type Context = Arc<Mutex<InstanceBufferPool>>;
pub(crate) type Renderer = MetalRenderer;

pub(crate) struct InstanceBufferPool {
    buffer_size: usize,
    buffers: Vec<Retained<Buffer>>,
}

// Safety: Metal buffers may be used from any thread; the pool only hands them
// out while its mutex is held.
unsafe impl Send for InstanceBufferPool {}

impl Default for InstanceBufferPool {
    fn default() -> Self {
        Self { buffer_size: 2 * 1024 * 1024, buffers: Vec::new() }
    }
}

struct InstanceBuffer {
    metal_buffer: Retained<Buffer>,
    size: usize,
}

impl InstanceBufferPool {
    fn reset(&mut self, buffer_size: usize) {
        self.buffer_size = buffer_size;
        self.buffers.clear();
    }

    fn acquire(&mut self, device: &Device, unified_memory: bool) -> InstanceBuffer {
        let buffer = self.buffers.pop().unwrap_or_else(|| {
            let options = if unified_memory {
                MTLResourceOptions::StorageModeShared
                    // Buffers are write only which can benefit from the combined cache
                    // https://developer.apple.com/documentation/metal/mtlresourceoptions/cpucachemodewritecombined
                    | MTLResourceOptions::CPUCacheModeWriteCombined
            } else {
                MTLResourceOptions::StorageModeManaged
            };

            device.newBufferWithLength_options(self.buffer_size, options).expect("failed to allocate instance buffer")
        });
        InstanceBuffer { metal_buffer: buffer, size: self.buffer_size }
    }

    fn release(&mut self, buffer: InstanceBuffer) {
        if buffer.size == self.buffer_size {
            self.buffers.push(buffer.metal_buffer);
        }
    }
}

/// A window-sized render target the layer can show.
struct Surface {
    surface: CFRetained<IOSurfaceRef>,
    texture: Retained<Texture>,
}

pub(crate) struct MetalRenderer {
    device: Retained<Device>,
    layer: Retained<CALayer>,
    drawable_size: Size<DevicePixels>,
    /// The swap chain: surfaces are allocated as frames need them, up to
    /// [`MAX_SURFACES`], and reused until the drawable size changes.
    surfaces: Vec<Surface>,
    /// The surface the layer shows.
    front: Option<usize>,
    /// Whether a frame was shown since [`Self::take_presented`].
    presented: bool,
    is_apple_gpu: bool,
    is_unified_memory: bool,
    opaque: bool,
    command_queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    paths_rasterization_pipeline_state: Retained<RenderPipelineState>,
    path_sprites_pipeline_state: Retained<RenderPipelineState>,
    shadows_pipeline_state: Retained<RenderPipelineState>,
    quads_pipeline_state: Retained<RenderPipelineState>,
    underlines_pipeline_state: Retained<RenderPipelineState>,
    monochrome_sprites_pipeline_state: Retained<RenderPipelineState>,
    polychrome_sprites_pipeline_state: Retained<RenderPipelineState>,
    unit_vertices: Retained<Buffer>,
    #[allow(clippy::arc_with_non_send_sync)]
    instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
    sprite_atlas: Arc<MetalAtlas>,
    path_intermediate_texture: Option<Retained<Texture>>,
    path_intermediate_msaa_texture: Option<Retained<Texture>>,
    path_sample_count: u32,
}

#[repr(C)]
struct PathRasterizationVertex {
    xy_position: Point<ScaledPixels>,
    st_position: Point<f32>,
    color: Background,
    bounds: Bounds<ScaledPixels>,
}

impl MetalRenderer {
    fn configure_layer(layer: &CALayer, transparent: bool) {
        layer.setOpaque(!transparent);
        layer.setNeedsDisplayOnBoundsChange(true);
        layer.setAutoresizingMask(CAAutoresizingMask::LayerWidthSizable | CAAutoresizingMask::LayerHeightSizable);
    }

    fn create_device() -> Retained<Device> {
        // Prefer low-power integrated GPUs on Intel Macs; Apple Silicon has only one GPU.
        if let Some(d) = MTLCopyAllDevices().iter().min_by_key(|d| (d.isRemovable(), !d.isLowPower())) {
            d
        } else {
            // For some reason `all()` can return an empty list, see https://github.com/zed-industries/zed/issues/37689
            // In that case, we fall back to the system default device.
            log::error!("Unable to enumerate Metal devices; attempting to use system default device");
            Self::system_default_device()
        }
    }

    fn system_default_device() -> Retained<Device> {
        MTLCreateSystemDefaultDevice().unwrap_or_else(|| {
            log::error!("unable to access a compatible graphics device");
            process::exit(1);
        })
    }

    pub(crate) fn new(instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>, transparent: bool) -> Self {
        const fn to_float2_bits(point: PointF) -> u64 {
            let mut output = point.y.to_bits() as u64;
            output <<= 32;
            output |= point.x.to_bits() as u64;
            output
        }

        let device = Self::create_device();
        let layer = CALayer::new();
        Self::configure_layer(&layer, transparent);
        let opaque = !transparent;

        #[cfg(feature = "runtime_shaders")]
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADERS_SOURCE_FILE), None)
            .expect("error building metal library");
        #[cfg(not(feature = "runtime_shaders"))]
        let library = device
            .newLibraryWithData_error(&dispatch2::DispatchData::from_static_bytes(SHADERS_METALLIB))
            .expect("error building metal library");

        // Shared memory can be used only if CPU and GPU share the same memory space.
        // https://developer.apple.com/documentation/metal/setting-resource-storage-modes
        let is_unified_memory = device.hasUnifiedMemory();
        // Apple GPU families support memoryless textures, keeping render targets in tile memory.
        // https://developer.apple.com/documentation/metal/mtlgpufamily
        let is_apple_gpu = device.supportsFamily(MTLGPUFamily::Apple1);

        let unit_vertices = [
            to_float2_bits(point(0., 0.)),
            to_float2_bits(point(1., 0.)),
            to_float2_bits(point(0., 1.)),
            to_float2_bits(point(0., 1.)),
            to_float2_bits(point(1., 0.)),
            to_float2_bits(point(1., 1.)),
        ];
        let unit_vertices = unsafe {
            device.newBufferWithBytes_length_options(
                NonNull::from(&unit_vertices).cast::<c_void>(),
                size_of_val(&unit_vertices),
                if is_unified_memory {
                    MTLResourceOptions::StorageModeShared | MTLResourceOptions::CPUCacheModeWriteCombined
                } else {
                    MTLResourceOptions::StorageModeManaged
                },
            )
        }
        .expect("failed to allocate unit vertex buffer");

        let paths_rasterization_pipeline_state = build_path_rasterization_pipeline_state(
            &device,
            &library,
            "paths_rasterization",
            "path_rasterization_vertex",
            "path_rasterization_fragment",
            MTLPixelFormat::BGRA8Unorm,
            PATH_SAMPLE_COUNT,
        );
        let path_sprites_pipeline_state = build_path_sprite_pipeline_state(
            &device,
            &library,
            "path_sprites",
            "path_sprite_vertex",
            "path_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let shadows_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "shadows",
            "shadow_vertex",
            "shadow_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let quads_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "quads",
            "quad_vertex",
            "quad_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let underlines_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "underlines",
            "underline_vertex",
            "underline_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let monochrome_sprites_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "monochrome_sprites",
            "monochrome_sprite_vertex",
            "monochrome_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let polychrome_sprites_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "polychrome_sprites",
            "polychrome_sprite_vertex",
            "polychrome_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );

        let command_queue = device.newCommandQueue().expect("failed to create command queue");
        let supports_shared_storage = false || is_apple_gpu;
        let sprite_atlas = Arc::new(MetalAtlas::new(device.clone(), supports_shared_storage));

        Self {
            device,
            layer,
            drawable_size: Size::default(),
            surfaces: Vec::new(),
            front: None,
            presented: false,
            is_apple_gpu,
            is_unified_memory,
            opaque,
            command_queue,
            paths_rasterization_pipeline_state,
            path_sprites_pipeline_state,
            shadows_pipeline_state,
            quads_pipeline_state,
            underlines_pipeline_state,
            monochrome_sprites_pipeline_state,
            polychrome_sprites_pipeline_state,
            unit_vertices,
            instance_buffer_pool,
            sprite_atlas,
            path_intermediate_texture: None,
            path_intermediate_msaa_texture: None,
            path_sample_count: PATH_SAMPLE_COUNT,
        }
    }

    pub(crate) fn layer(&self) -> &CALayer {
        &self.layer
    }

    pub(crate) fn layer_ptr(&self) -> *mut CALayer {
        Retained::as_ptr(&self.layer).cast_mut()
    }

    pub(crate) const fn sprite_atlas(&self) -> &Arc<MetalAtlas> {
        &self.sprite_atlas
    }

    pub(crate) fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        // The drawable size is set again on every resize callback and scale
        // change, often to the size it already has.
        if size == self.drawable_size {
            return;
        }
        self.drawable_size = size;
        // The layer keeps the surface it shows until the next frame replaces it.
        self.surfaces.clear();
        self.front = None;
        self.path_intermediate_texture = None;
        self.path_intermediate_msaa_texture = None;
    }

    /// When the compositor still holds all [`MAX_SURFACES`], the frame is skipped and drawn on a
    /// later refresh.
    pub(crate) fn can_draw(&self) -> bool {
        self.surfaces.len() < MAX_SURFACES || self.free_surface().is_some()
    }

    /// Whether a frame was shown since the last call.
    pub(crate) const fn take_presented(&mut self) -> bool {
        mem::replace(&mut self.presented, false)
    }

    fn free_surface(&self) -> Option<usize> {
        (0..self.surfaces.len()).find(|&ix| Some(ix) != self.front && !self.surfaces[ix].surface.is_in_use())
    }

    fn acquire_surface(&mut self) -> Result<usize, Exception> {
        if let Some(ix) = self.free_surface() {
            return Ok(ix);
        }
        let surface = self.new_surface()?;
        if self.surfaces.len() < MAX_SURFACES {
            self.surfaces.push(surface);
            return Ok(self.surfaces.len() - 1);
        }
        // Only a draw that skipped `can_draw` gets here (AppKit asking synchronously); the
        // compositor keeps the replaced surface alive until done with it.
        let ix = if self.front == Some(0) { 1 } else { 0 };
        self.surfaces[ix] = surface;
        Ok(ix)
    }

    fn new_surface(&self) -> Result<Surface, Exception> {
        let Size { width, height } = self.drawable_size;
        // Zero-sized texture creation causes SIGABRT.
        // https://github.com/zed-industries/zed/issues/36229
        if !(width.0 > 0 && height.0 > 0) {
            return Err(exception!("window has no drawable area"));
        }
        let keys = unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat] };
        let values = [
            CFNumber::new_i32(width.0),
            CFNumber::new_i32(height.0),
            CFNumber::new_i32(4),
            CFNumber::new_i32(i32::from_be_bytes(*b"BGRA")),
        ];
        let properties: CFRetained<CFDictionary<CFString, CFNumber>> =
            CFDictionary::from_slices(&keys, &[&*values[0], &*values[1], &*values[2], &*values[3]]);
        let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }
            .ok_or_else(|| exception!("failed to create a surface"))?;
        // Tag output as Display P3: sRGB-authored colors are deliberately interpreted as P3, matching
        // the untagged look on Mac panels; macOS converts per monitor so screenshots stay consistent.
        if let Some(color_space) = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceDisplayP3 }))
            && let Some(properties) = color_space.property_list()
        {
            unsafe {
                surface.set_value(kIOSurfaceColorSpace, &properties);
            }
        }

        let texture_descriptor = MTLTextureDescriptor::new();
        unsafe {
            texture_descriptor.setWidth(width.0 as usize);
            texture_descriptor.setHeight(height.0 as usize);
        }
        texture_descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        texture_descriptor.setStorageMode(if self.is_unified_memory {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Managed
        });
        texture_descriptor.setUsage(MTLTextureUsage::RenderTarget);
        let texture = self
            .device
            .newTextureWithDescriptor_iosurface_plane(&texture_descriptor, &surface, 0)
            .ok_or_else(|| exception!("failed to create a surface texture"))?;
        Ok(Surface { surface, texture })
    }

    fn path_intermediate_textures_match(&self, size: Size<DevicePixels>) -> bool {
        self.path_intermediate_texture.as_ref().is_some_and(|texture| {
            texture.width() == size.width.0 as usize && texture.height() == size.height.0 as usize
        })
    }

    /// Path targets are window-sized, so they are allocated by the first
    /// frame that draws paths rather than with the drawable.
    fn ensure_path_intermediate_textures(&mut self, size: Size<DevicePixels>) {
        if self.path_intermediate_textures_match(size) {
            return;
        }
        // Zero-sized texture creation causes SIGABRT.
        // https://github.com/zed-industries/zed/issues/36229
        if size.width.0 <= 0 || size.height.0 <= 0 {
            self.path_intermediate_texture = None;
            self.path_intermediate_msaa_texture = None;
            return;
        }

        let texture_descriptor = MTLTextureDescriptor::new();
        unsafe {
            texture_descriptor.setWidth(size.width.0 as usize);
            texture_descriptor.setHeight(size.height.0 as usize);
        }
        texture_descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        texture_descriptor.setStorageMode(MTLStorageMode::Private);
        texture_descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        self.path_intermediate_texture = self.device.newTextureWithDescriptor(&texture_descriptor);

        if self.path_sample_count > 1 {
            // https://developer.apple.com/documentation/metal/choosing-a-resource-storage-mode-for-apple-gpus
            // Rendering MSAA textures are done in a single pass, so we can use memory-less storage on Apple Silicon
            let storage_mode = if self.is_apple_gpu { MTLStorageMode::Memoryless } else { MTLStorageMode::Private };

            let msaa_descriptor = texture_descriptor;
            msaa_descriptor.setTextureType(MTLTextureType::Type2DMultisample);
            msaa_descriptor.setStorageMode(storage_mode);
            unsafe {
                msaa_descriptor.setSampleCount(self.path_sample_count as usize);
            }
            self.path_intermediate_msaa_texture = self.device.newTextureWithDescriptor(&msaa_descriptor);
        } else {
            self.path_intermediate_msaa_texture = None;
        }
    }

    pub(crate) fn update_transparency(&mut self, transparent: bool) {
        self.opaque = !transparent;
        self.layer.setOpaque(!transparent);
    }

    /// Draws `scene` into a free surface and shows it with the current
    /// Core Animation transaction, so a frame drawn for a resize lands with it.
    pub(crate) fn draw(&mut self, scene: &Scene) {
        let ix = match self.acquire_surface() {
            Ok(ix) => ix,
            Err(error) => {
                log::error!("failed to acquire a surface, drawable size: {:?}: {error:#}", self.drawable_size);
                return;
            }
        };
        let texture = self.surfaces[ix].texture.clone();
        let command_buffer = match self.render_frame(scene, &texture, self.drawable_size) {
            Ok(command_buffer) => command_buffer,
            Err(error) => {
                log::error!("failed to render: {error:#}");
                return;
            }
        };
        command_buffer.commit();
        // The compositor may read the surface as soon as the layer shows it.
        command_buffer.waitUntilScheduled();

        let contents: &CFType = &self.surfaces[ix].surface;
        let contents: &AnyObject = contents.as_ref();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe {
            self.layer.setContents(Some(contents));
        }
        CATransaction::commit();
        self.front = Some(ix);
        self.presented = true;
    }

    /// Render `scene` offscreen at the drawable size and read it back.
    pub(crate) fn render_to_image(&mut self, scene: &Scene) -> Result<RgbaImage, Exception> {
        let viewport_size = self.drawable_size;
        if !(viewport_size.width.0 > 0 && viewport_size.height.0 > 0) {
            return Err(exception!("window has no drawable area"));
        }
        let width = viewport_size.width.0 as usize;
        let height = viewport_size.height.0 as usize;

        let texture_descriptor = MTLTextureDescriptor::new();
        unsafe {
            texture_descriptor.setWidth(width);
            texture_descriptor.setHeight(height);
        }
        texture_descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        texture_descriptor.setStorageMode(MTLStorageMode::Private);
        texture_descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let texture = self
            .device
            .newTextureWithDescriptor(&texture_descriptor)
            .ok_or_else(|| exception!("failed to create capture texture"))?;

        let bytes_per_row = width * 4;
        let buffer = self
            .device
            .newBufferWithLength_options(bytes_per_row * height, MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| exception!("failed to create capture buffer"))?;

        let command_buffer = self.render_frame(scene, &texture, viewport_size)?;
        let blit_encoder =
            command_buffer.blitCommandEncoder().ok_or_else(|| exception!("failed to create blit encoder"))?;
        unsafe {
            blit_encoder.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                &texture,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize { width, height, depth: 1 },
                &buffer,
                0,
                bytes_per_row,
                bytes_per_row * height,
            );
        }
        blit_encoder.endEncoding();
        command_buffer.commit();
        command_buffer.waitUntilCompleted();

        let bgra = unsafe { slice::from_raw_parts(buffer.contents().cast::<u8>().as_ptr(), bytes_per_row * height) };
        let mut rgba = Vec::with_capacity(bgra.len());
        for pixel in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
        RgbaImage::from_raw(width as u32, height as u32, rgba)
            .ok_or_else(|| exception!("capture buffer has the wrong size"))
    }

    fn render_frame(
        &mut self,
        scene: &Scene,
        texture: &Texture,
        viewport_size: Size<DevicePixels>,
    ) -> Result<Retained<CommandBuffer>, Exception> {
        if !scene.paths.is_empty() {
            self.ensure_path_intermediate_textures(viewport_size);
        }
        let mut writer = InstanceBufferWriter::new(&self.device, &self.instance_buffer_pool, self.is_unified_memory);
        let instance_bindings = write_instances(scene, &mut writer).map_err(|error| {
            exception!(
                format!(
                    "scene too large: {} paths, {} shadows, {} quads, {} underlines, {} mono, {} poly",
                    scene.paths.len(),
                    scene.shadows.len(),
                    scene.quads.len(),
                    scene.underlines.len(),
                    scene.monochrome_sprites.len(),
                    scene.polychrome_sprites.len(),
                ),
                source = error
            )
        })?;
        let command_buffer =
            self.draw_primitives_to_texture(scene, &instance_bindings, &mut writer, texture, viewport_size)?;

        let instance_buffer_pool = Arc::clone(&self.instance_buffer_pool);
        let instance_buffer = Cell::new(Some(writer.finish()));
        let block = RcBlock::new(move |_: NonNull<CommandBuffer>| {
            if let Some(instance_buffer) = instance_buffer.take() {
                instance_buffer_pool.lock().release(instance_buffer);
            }
        });
        // Safety: Metal copies the block before returning.
        unsafe {
            command_buffer.addCompletedHandler(RcBlock::as_ptr(&block));
        }

        Ok(command_buffer)
    }

    fn draw_primitives_to_texture(
        &self,
        scene: &Scene,
        instance_bindings: &InstanceBindings,
        writer: &mut InstanceBufferWriter,
        texture: &Texture,
        viewport_size: Size<DevicePixels>,
    ) -> Result<Retained<CommandBuffer>, Exception> {
        let command_buffer =
            self.command_queue.commandBuffer().ok_or_else(|| exception!("failed to create command buffer"))?;
        let alpha = if self.opaque { 1. } else { 0. };

        let mut command_encoder = new_command_encoder_for_texture(
            &command_buffer,
            texture,
            viewport_size,
            Some(MTLClearColor { red: 0., green: 0., blue: 0., alpha }),
        )?;

        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Shadows(range) => {
                    self.draw_shadows(range, instance_bindings, viewport_size, &command_encoder);
                }
                PrimitiveBatch::Quads(range) => {
                    self.draw_quads(range, instance_bindings, viewport_size, &command_encoder);
                }
                PrimitiveBatch::Paths(range) => {
                    let paths = &scene.paths[range];
                    command_encoder.endEncoding();

                    let did_draw = self.draw_paths_to_intermediate(paths, writer, viewport_size, &command_buffer)?;

                    command_encoder = new_command_encoder_for_texture(&command_buffer, texture, viewport_size, None)?;

                    if did_draw
                        && let Err(error) =
                            self.draw_paths_from_intermediate(paths, writer, viewport_size, &command_encoder)
                    {
                        command_encoder.endEncoding();
                        return Err(error);
                    }
                }
                PrimitiveBatch::Underlines(range) => {
                    self.draw_underlines(range, instance_bindings, viewport_size, &command_encoder);
                }
                PrimitiveBatch::MonochromeSprites { texture_id, range } => {
                    self.draw_monochrome_sprites(texture_id, range, instance_bindings, viewport_size, &command_encoder);
                }
                PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                    self.draw_polychrome_sprites(texture_id, range, instance_bindings, viewport_size, &command_encoder);
                }
            }
        }

        command_encoder.endEncoding();

        Ok(command_buffer)
    }

    fn draw_paths_to_intermediate(
        &self,
        paths: &[Path<ScaledPixels>],
        writer: &mut InstanceBufferWriter,
        viewport_size: Size<DevicePixels>,
        command_buffer: &CommandBuffer,
    ) -> Result<bool, Exception> {
        if paths.is_empty() {
            return Ok(false);
        }
        let intermediate_texture =
            self.path_intermediate_texture.as_ref().ok_or_else(|| exception!("missing path intermediate texture"))?;

        let mut vertices = Vec::new();
        for path in paths {
            vertices.extend(path.vertices.iter().map(|v| PathRasterizationVertex {
                xy_position: v.xy_position,
                st_position: v.st_position,
                color: path.color,
                bounds: path.bounds.intersect(&path.content_mask.bounds),
            }));
        }
        let vertex_instance_bindings = writer.write(&vertices)?;

        let render_pass_descriptor = MTLRenderPassDescriptor::new();
        let color_attachment = unsafe { render_pass_descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        color_attachment.setLoadAction(MTLLoadAction::Clear);
        color_attachment.setClearColor(MTLClearColor { red: 0., green: 0., blue: 0., alpha: 0. });

        if let Some(msaa_texture) = &self.path_intermediate_msaa_texture {
            color_attachment.setTexture(Some(msaa_texture));
            color_attachment.setResolveTexture(Some(intermediate_texture));
            color_attachment.setStoreAction(MTLStoreAction::MultisampleResolve);
        } else {
            color_attachment.setTexture(Some(intermediate_texture));
            color_attachment.setStoreAction(MTLStoreAction::Store);
        }

        let command_encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&render_pass_descriptor)
            .ok_or_else(|| exception!("failed to create render command encoder"))?;
        command_encoder.setRenderPipelineState(&self.paths_rasterization_pipeline_state);
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&vertex_instance_bindings.buffer),
                vertex_instance_bindings.offset,
                PathRasterizationInputIndex::Vertices as usize,
            );
            set_vertex_bytes(&command_encoder, PathRasterizationInputIndex::ViewportSize as usize, &viewport_size);
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&vertex_instance_bindings.buffer),
                vertex_instance_bindings.offset,
                PathRasterizationInputIndex::Vertices as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, vertices.len());
        }

        command_encoder.endEncoding();
        Ok(true)
    }

    fn draw_shadows(
        &self,
        shadows: Range<usize>,
        instance_bindings: &InstanceBindings,
        viewport_size: Size<DevicePixels>,
        command_encoder: &RenderCommandEncoder,
    ) {
        if shadows.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.shadows_pipeline_state);
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&self.unit_vertices),
                0,
                ShadowInputIndex::Vertices as usize,
            );
        };
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.shadows.buffer),
                instance_bindings.shadows.offset,
                ShadowInputIndex::Shadows as usize,
            );
        };
        unsafe {
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.shadows.buffer),
                instance_bindings.shadows.offset,
                ShadowInputIndex::Shadows as usize,
            );
        };
        unsafe {
            set_vertex_bytes(command_encoder, ShadowInputIndex::ViewportSize as usize, &viewport_size);
        }

        unsafe {
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                0,
                6,
                shadows.len(),
                shadows.start,
            );
        };
    }

    fn draw_quads(
        &self,
        quads: Range<usize>,
        instance_bindings: &InstanceBindings,
        viewport_size: Size<DevicePixels>,
        command_encoder: &RenderCommandEncoder,
    ) {
        if quads.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.quads_pipeline_state);
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&self.unit_vertices),
                0,
                QuadInputIndex::Vertices as usize,
            );
        };
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.quads.buffer),
                instance_bindings.quads.offset,
                QuadInputIndex::Quads as usize,
            );
        };
        unsafe {
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.quads.buffer),
                instance_bindings.quads.offset,
                QuadInputIndex::Quads as usize,
            );
        };
        unsafe {
            set_vertex_bytes(command_encoder, QuadInputIndex::ViewportSize as usize, &viewport_size);
        }

        unsafe {
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                0,
                6,
                quads.len(),
                quads.start,
            );
        };
    }

    fn draw_paths_from_intermediate(
        &self,
        paths: &[Path<ScaledPixels>],
        writer: &mut InstanceBufferWriter,
        viewport_size: Size<DevicePixels>,
        command_encoder: &RenderCommandEncoder,
    ) -> Result<(), Exception> {
        let Some(first_path) = paths.first() else {
            return Ok(());
        };
        let intermediate_texture =
            self.path_intermediate_texture.as_ref().ok_or_else(|| exception!("missing path intermediate texture"))?;

        command_encoder.setRenderPipelineState(&self.path_sprites_pipeline_state);
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&self.unit_vertices),
                0,
                SpriteInputIndex::Vertices as usize,
            );
        };
        unsafe {
            set_vertex_bytes(command_encoder, SpriteInputIndex::ViewportSize as usize, &viewport_size);
        }

        unsafe {
            command_encoder
                .setFragmentTexture_atIndex(Some(intermediate_texture), SpriteInputIndex::AtlasTexture as usize);
        };

        // Each pixel must be copied once (transparent paths): same draw order means disjoint bounds,
        // so copy each; mixed orders copy one minimal spanning rect.

        let sprites = if paths.last().expect("paths are non-empty").order == first_path.order {
            paths.iter().map(|path| PathSprite { bounds: path.clipped_bounds() }).collect()
        } else {
            let mut bounds = first_path.clipped_bounds();
            for path in paths.iter().skip(1) {
                bounds = bounds.union(&path.clipped_bounds());
            }
            vec![PathSprite { bounds }]
        };

        let sprite_instance_bindings = writer.write(&sprites)?;
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&sprite_instance_bindings.buffer),
                sprite_instance_bindings.offset,
                SpriteInputIndex::Sprites as usize,
            );
        };

        unsafe {
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                MTLPrimitiveType::Triangle,
                0,
                6,
                sprites.len(),
            );
        };
        Ok(())
    }

    fn draw_underlines(
        &self,
        underlines: Range<usize>,
        instance_bindings: &InstanceBindings,
        viewport_size: Size<DevicePixels>,
        command_encoder: &RenderCommandEncoder,
    ) {
        if underlines.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.underlines_pipeline_state);
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&self.unit_vertices),
                0,
                UnderlineInputIndex::Vertices as usize,
            );
        };
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.underlines.buffer),
                instance_bindings.underlines.offset,
                UnderlineInputIndex::Underlines as usize,
            );
        };
        unsafe {
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.underlines.buffer),
                instance_bindings.underlines.offset,
                UnderlineInputIndex::Underlines as usize,
            );
        };
        unsafe {
            set_vertex_bytes(command_encoder, UnderlineInputIndex::ViewportSize as usize, &viewport_size);
        }

        unsafe {
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                0,
                6,
                underlines.len(),
                underlines.start,
            );
        };
    }

    fn draw_monochrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: Range<usize>,
        instance_bindings: &InstanceBindings,
        viewport_size: Size<DevicePixels>,
        command_encoder: &RenderCommandEncoder,
    ) {
        if sprites.is_empty() {
            return;
        }

        let Some(texture) = self.sprite_atlas.metal_texture(texture_id) else {
            return;
        };
        let texture_size = size(
            DevicePixels((texture.width() as u32).cast_signed()),
            DevicePixels((texture.height() as u32).cast_signed()),
        );
        command_encoder.setRenderPipelineState(&self.monochrome_sprites_pipeline_state);
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&self.unit_vertices),
                0,
                SpriteInputIndex::Vertices as usize,
            );
        };
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.monochrome_sprites.buffer),
                instance_bindings.monochrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
        };
        unsafe {
            set_vertex_bytes(command_encoder, SpriteInputIndex::ViewportSize as usize, &viewport_size);
        }
        unsafe {
            set_vertex_bytes(command_encoder, SpriteInputIndex::AtlasTextureSize as usize, &texture_size);
        }
        unsafe {
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.monochrome_sprites.buffer),
                instance_bindings.monochrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
        };
        unsafe {
            command_encoder.setFragmentTexture_atIndex(Some(&texture), SpriteInputIndex::AtlasTexture as usize);
        }

        unsafe {
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                0,
                6,
                sprites.len(),
                sprites.start,
            );
        };
    }

    fn draw_polychrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: Range<usize>,
        instance_bindings: &InstanceBindings,
        viewport_size: Size<DevicePixels>,
        command_encoder: &RenderCommandEncoder,
    ) {
        if sprites.is_empty() {
            return;
        }

        let Some(texture) = self.sprite_atlas.metal_texture(texture_id) else {
            return;
        };
        let texture_size = size(
            DevicePixels((texture.width() as u32).cast_signed()),
            DevicePixels((texture.height() as u32).cast_signed()),
        );
        command_encoder.setRenderPipelineState(&self.polychrome_sprites_pipeline_state);
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&self.unit_vertices),
                0,
                SpriteInputIndex::Vertices as usize,
            );
        };
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.polychrome_sprites.buffer),
                instance_bindings.polychrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
        };
        unsafe {
            set_vertex_bytes(command_encoder, SpriteInputIndex::ViewportSize as usize, &viewport_size);
        }
        unsafe {
            set_vertex_bytes(command_encoder, SpriteInputIndex::AtlasTextureSize as usize, &texture_size);
        }
        unsafe {
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.polychrome_sprites.buffer),
                instance_bindings.polychrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
        };
        unsafe {
            command_encoder.setFragmentTexture_atIndex(Some(&texture), SpriteInputIndex::AtlasTexture as usize);
        }

        unsafe {
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                0,
                6,
                sprites.len(),
                sprites.start,
            );
        };
    }
}

fn new_command_encoder_for_texture(
    command_buffer: &CommandBuffer,
    texture: &Texture,
    viewport_size: Size<DevicePixels>,
    clear_color: Option<MTLClearColor>,
) -> Result<Retained<RenderCommandEncoder>, Exception> {
    let render_pass_descriptor = MTLRenderPassDescriptor::new();
    let color_attachment = unsafe { render_pass_descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color_attachment.setTexture(Some(texture));
    color_attachment.setStoreAction(MTLStoreAction::Store);
    if let Some(clear_color) = clear_color {
        color_attachment.setLoadAction(MTLLoadAction::Clear);
        color_attachment.setClearColor(clear_color);
    } else {
        color_attachment.setLoadAction(MTLLoadAction::Load);
    }

    let command_encoder = command_buffer
        .renderCommandEncoderWithDescriptor(&render_pass_descriptor)
        .ok_or_else(|| exception!("failed to create render command encoder"))?;
    command_encoder.setViewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: i32::from(viewport_size.width) as f64,
        height: i32::from(viewport_size.height) as f64,
        znear: 0.0,
        zfar: 1.0,
    });
    Ok(command_encoder)
}

/// # Safety `index` must name a vertex argument whose type matches `T`.
unsafe fn set_vertex_bytes<T>(command_encoder: &RenderCommandEncoder, index: usize, value: &T) {
    unsafe {
        command_encoder.setVertexBytes_length_atIndex(NonNull::from(value).cast::<c_void>(), size_of_val(value), index);
    }
}

fn build_pipeline_state(
    device: &Device,
    library: &Library,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    pixel_format: MTLPixelFormat,
) -> Retained<RenderPipelineState> {
    let descriptor = new_pipeline_descriptor(library, label, vertex_fn_name, fragment_fn_name);
    let color_attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color_attachment.setPixelFormat(pixel_format);
    color_attachment.setBlendingEnabled(true);
    color_attachment.setRgbBlendOperation(MTLBlendOperation::Add);
    color_attachment.setAlphaBlendOperation(MTLBlendOperation::Add);
    color_attachment.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
    color_attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    color_attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);

    device.newRenderPipelineStateWithDescriptor_error(&descriptor).expect("could not create render pipeline state")
}

fn build_path_sprite_pipeline_state(
    device: &Device,
    library: &Library,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    pixel_format: MTLPixelFormat,
) -> Retained<RenderPipelineState> {
    let descriptor = new_pipeline_descriptor(library, label, vertex_fn_name, fragment_fn_name);
    set_premultiplied_blending(&descriptor, pixel_format);

    device.newRenderPipelineStateWithDescriptor_error(&descriptor).expect("could not create render pipeline state")
}

fn build_path_rasterization_pipeline_state(
    device: &Device,
    library: &Library,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    pixel_format: MTLPixelFormat,
    path_sample_count: u32,
) -> Retained<RenderPipelineState> {
    let descriptor = new_pipeline_descriptor(library, label, vertex_fn_name, fragment_fn_name);
    if path_sample_count > 1 {
        descriptor.setRasterSampleCount(path_sample_count as usize);
        descriptor.setAlphaToCoverageEnabled(false);
    }
    set_premultiplied_blending(&descriptor, pixel_format);

    device.newRenderPipelineStateWithDescriptor_error(&descriptor).expect("could not create render pipeline state")
}

fn new_pipeline_descriptor(
    library: &Library,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
) -> Retained<MTLRenderPipelineDescriptor> {
    let vertex_fn =
        library.newFunctionWithName(&NSString::from_str(vertex_fn_name)).expect("error locating vertex function");
    let fragment_fn =
        library.newFunctionWithName(&NSString::from_str(fragment_fn_name)).expect("error locating fragment function");

    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setLabel(Some(&NSString::from_str(label)));
    descriptor.setVertexFunction(Some(&vertex_fn));
    descriptor.setFragmentFunction(Some(&fragment_fn));
    descriptor
}

fn set_premultiplied_blending(descriptor: &MTLRenderPipelineDescriptor, pixel_format: MTLPixelFormat) {
    let color_attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color_attachment.setPixelFormat(pixel_format);
    color_attachment.setBlendingEnabled(true);
    color_attachment.setRgbBlendOperation(MTLBlendOperation::Add);
    color_attachment.setAlphaBlendOperation(MTLBlendOperation::Add);
    color_attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
    color_attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    color_attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
}

#[derive(Clone)]
struct InstanceBinding {
    buffer: Retained<Buffer>,
    offset: usize,
}

struct InstanceBindings {
    quads: InstanceBinding,
    shadows: InstanceBinding,
    underlines: InstanceBinding,
    monochrome_sprites: InstanceBinding,
    polychrome_sprites: InstanceBinding,
}

fn write_instances(scene: &Scene, writer: &mut InstanceBufferWriter) -> Result<InstanceBindings, Exception> {
    Ok(InstanceBindings {
        quads: writer.write(&scene.quads)?,
        shadows: writer.write(&scene.shadows)?,
        underlines: writer.write(&scene.underlines)?,
        monochrome_sprites: writer.write(&scene.monochrome_sprites)?,
        polychrome_sprites: writer.write(&scene.polychrome_sprites)?,
    })
}

struct InstanceBufferWriter {
    device: Retained<Device>,
    pool: Arc<Mutex<InstanceBufferPool>>,
    unified_memory: bool,
    filled: Vec<(InstanceBuffer, usize)>,
    current: InstanceBuffer,
    offset: usize,
}

impl InstanceBufferWriter {
    fn new(device: &Retained<Device>, pool: &Arc<Mutex<InstanceBufferPool>>, unified_memory: bool) -> Self {
        let current = pool.lock().acquire(device, unified_memory);
        Self { device: device.clone(), pool: Arc::clone(pool), unified_memory, filled: Vec::new(), current, offset: 0 }
    }

    fn allocate<T>(&mut self, count: usize) -> Result<(InstanceBinding, &mut [MaybeUninit<T>]), Exception> {
        let size = size_of::<T>() * count;
        let mut offset = self.offset.next_multiple_of(INSTANCE_BUFFER_ALIGNMENT);
        if offset + size > self.current.size {
            self.grow(size)?;
            offset = 0;
        }
        self.offset = offset + size;

        let binding = InstanceBinding { buffer: self.current.metal_buffer.clone(), offset };
        // Safety: the reservation lies within a buffer this frame owns
        // exclusively, and never overlaps one handed out earlier.
        let values = unsafe {
            let start = self.current.metal_buffer.contents().cast::<u8>().as_ptr().add(offset);
            slice::from_raw_parts_mut(start.cast::<MaybeUninit<T>>(), count)
        };
        Ok((binding, values))
    }

    fn write<T>(&mut self, values: &[T]) -> Result<InstanceBinding, Exception> {
        let (binding, destination) = self.allocate::<T>(values.len())?;
        unsafe {
            ptr::copy_nonoverlapping(values.as_ptr(), destination.as_mut_ptr().cast::<T>(), values.len());
        }
        Ok(binding)
    }

    fn grow(&mut self, required: usize) -> Result<(), Exception> {
        let mut pool = self.pool.lock();
        let buffer_size = (pool.buffer_size * 2).max(required.next_power_of_two()).min(MAX_INSTANCE_BUFFER_SIZE);
        if !(buffer_size >= required) {
            return Err(exception!(format!(
                "instance buffer needs {required} bytes, above the maximum of {MAX_INSTANCE_BUFFER_SIZE}"
            )));
        }
        if !(buffer_size > self.current.size) {
            return Err(exception!(format!("frame instance data exceeds the {MAX_INSTANCE_BUFFER_SIZE}-byte maximum")));
        }
        if buffer_size != pool.buffer_size {
            log::info!("increased instance buffer size to {buffer_size}");
            pool.reset(buffer_size);
        }
        let buffer = pool.acquire(&self.device, self.unified_memory);
        drop(pool);

        let filled = mem::replace(&mut self.current, buffer);
        self.filled.push((filled, self.offset));
        self.offset = 0;
        Ok(())
    }

    fn finish(self) -> InstanceBuffer {
        let Self { unified_memory, filled, current, offset, .. } = self;

        if !unified_memory {
            for (buffer, written) in &filled {
                if *written == 0 {
                    continue;
                }
                buffer.metal_buffer.didModifyRange(NSRange::new(0, *written));
            }
            if offset > 0 {
                current.metal_buffer.didModifyRange(NSRange::new(0, offset));
            }
        }

        // Metal retains encoded resources until the command buffer completes.
        // Only the final, largest buffer is worth keeping in the pool.
        drop(filled);
        current
    }
}

#[repr(C)]
enum ShadowInputIndex {
    Vertices = 0,
    Shadows = 1,
    ViewportSize = 2,
}

#[repr(C)]
enum QuadInputIndex {
    Vertices = 0,
    Quads = 1,
    ViewportSize = 2,
}

#[repr(C)]
enum UnderlineInputIndex {
    Vertices = 0,
    Underlines = 1,
    ViewportSize = 2,
}

#[repr(C)]
enum SpriteInputIndex {
    Vertices = 0,
    Sprites = 1,
    ViewportSize = 2,
    AtlasTextureSize = 3,
    AtlasTexture = 4,
}

#[repr(C)]
enum PathRasterizationInputIndex {
    Vertices = 0,
    ViewportSize = 1,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[repr(C)]
struct PathSprite {
    bounds: Bounds<ScaledPixels>,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::DevicePixels;
    use gpui::Scene;
    use gpui::size;
    use objc2::rc::Retained;
    use objc2_metal::MTLTexture as _;

    use super::MAX_SURFACES;
    use super::MetalRenderer;

    #[test]
    fn path_intermediate_textures_are_allocated_on_demand_and_reused_until_resize() {
        let mut renderer = MetalRenderer::new(Arc::default(), false);
        let initial_size = size(DevicePixels(64), DevicePixels(64));
        renderer.update_drawable_size(initial_size);
        assert!(renderer.path_intermediate_texture.is_none());

        // A frame without paths allocates nothing.
        renderer.render_to_image(&Scene::default()).expect("rendered image");
        assert!(renderer.path_intermediate_texture.is_none());
        assert!(renderer.path_intermediate_msaa_texture.is_none());

        renderer.ensure_path_intermediate_textures(initial_size);
        let initial = renderer.path_intermediate_texture.clone().expect("path intermediate texture");
        assert_eq!((initial.width(), initial.height()), (64, 64));
        if let Some(msaa) = &renderer.path_intermediate_msaa_texture {
            assert_eq!((msaa.width(), msaa.height()), (64, 64));
        }

        renderer.update_drawable_size(initial_size);
        renderer.ensure_path_intermediate_textures(initial_size);
        let reused = renderer.path_intermediate_texture.as_ref().expect("reused texture");
        assert_eq!(Retained::as_ptr(&initial), Retained::as_ptr(reused));

        // A resize releases targets of the old size.
        renderer.update_drawable_size(size(DevicePixels(128), DevicePixels(64)));
        assert!(renderer.path_intermediate_texture.is_none());
        assert!(renderer.path_intermediate_msaa_texture.is_none());

        renderer.ensure_path_intermediate_textures(size(DevicePixels(0), DevicePixels(64)));
        assert!(renderer.path_intermediate_texture.is_none());
    }

    #[test]
    fn surfaces_are_allocated_on_demand_and_released_on_resize() {
        let mut renderer = MetalRenderer::new(Arc::default(), false);
        assert!(renderer.can_draw());
        // Without a drawable size there is nothing to draw into.
        renderer.draw(&Scene::default());
        assert!(renderer.surfaces.is_empty());
        assert!(!renderer.take_presented());

        let drawable_size = size(DevicePixels(64), DevicePixels(32));
        renderer.update_drawable_size(drawable_size);
        renderer.draw(&Scene::default());
        assert_eq!(renderer.surfaces.len(), 1);
        assert_eq!(renderer.front, Some(0));
        let texture = &renderer.surfaces[0].texture;
        assert_eq!((texture.width(), texture.height()), (64, 32));
        assert!(renderer.take_presented());
        assert!(!renderer.take_presented(), "reported once");

        // The surface on screen is never drawn into, so the next frame takes another.
        renderer.draw(&Scene::default());
        assert_eq!(renderer.surfaces.len(), 2);
        assert_eq!(renderer.front, Some(1));

        // However many frames follow, the pool stays within its bound.
        for _ in 0..8 {
            renderer.draw(&Scene::default());
            assert!(renderer.surfaces.len() <= MAX_SURFACES);
            assert!(renderer.front.is_some_and(|front| front < renderer.surfaces.len()));
        }

        // Setting the same size keeps the pool; a new size releases it.
        renderer.update_drawable_size(drawable_size);
        assert!(!renderer.surfaces.is_empty());
        renderer.update_drawable_size(size(DevicePixels(32), DevicePixels(32)));
        assert!(renderer.surfaces.is_empty());
        assert_eq!(renderer.front, None);
        assert!(renderer.can_draw());
    }
}
