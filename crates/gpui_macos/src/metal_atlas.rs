use std::borrow::Cow;
use std::ops::Deref;
use std::ops::DerefMut;
use std::ptr::NonNull;

use etagere::BucketedAtlasAllocator;
use exception::Exception;
use exception::exception;
use gpui::AtlasBackend;
use gpui::AtlasKey;
use gpui::AtlasState;
use gpui::AtlasTextureId;
use gpui::AtlasTextureKind;
use gpui::AtlasTextureList;
use gpui::AtlasTile;
use gpui::Bounds;
use gpui::DevicePixels;
use gpui::PlatformAtlas;
use gpui::Point;
use gpui::Size;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLDevice;
use objc2_metal::MTLOrigin;
use objc2_metal::MTLPixelFormat;
use objc2_metal::MTLRegion;
use objc2_metal::MTLSize;
use objc2_metal::MTLStorageMode;
use objc2_metal::MTLTexture;
use objc2_metal::MTLTextureDescriptor;
use objc2_metal::MTLTextureUsage;
use parking_lot::Mutex;

type Device = ProtocolObject<dyn MTLDevice>;
type Texture = ProtocolObject<dyn MTLTexture>;

// Max texture size on all modern Apple GPUs. Anything bigger than that crashes in validateWithDevice.
const MAX_ATLAS_SIZE: Size<DevicePixels> = Size { width: DevicePixels(0x4000), height: DevicePixels(0x4000) };

pub(crate) struct MetalAtlas(Mutex<AtlasState<MetalAtlasTextures>>);

impl MetalAtlas {
    pub(crate) fn new(device: Retained<Device>, supports_shared_storage: bool) -> Self {
        MetalAtlas(Mutex::new(AtlasState::new(MetalAtlasTextures {
            device,
            supports_shared_storage,
            monochrome_textures: AtlasTextureList::default(),
            polychrome_textures: AtlasTextureList::default(),
        })))
    }

    /// `None` once every tile was removed; a cached view can replay a paint from before the image
    /// was dropped, so callers must skip those sprites.
    pub(crate) fn metal_texture(&self, id: AtlasTextureId) -> Option<Retained<Texture>> {
        Some(self.0.lock().backend.texture(id)?.metal_texture.clone())
    }
}

struct MetalAtlasTextures {
    device: Retained<Device>,
    supports_shared_storage: bool,
    monochrome_textures: AtlasTextureList<MetalAtlasTexture>,
    polychrome_textures: AtlasTextureList<MetalAtlasTexture>,
}

impl PlatformAtlas for MetalAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>, Exception>,
    ) -> Result<Option<AtlasTile>, Exception> {
        self.0.lock().get_or_insert_with(key, build)
    }

    fn remove(&self, key: &AtlasKey) {
        self.0.lock().remove(key);
    }
}

impl AtlasBackend for MetalAtlasTextures {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> Result<AtlasTile, Exception> {
        let tile = self.allocate(size, kind).ok_or_else(|| exception!("failed to allocate"))?;
        let texture =
            self.texture(tile.texture_id).ok_or_else(|| exception!("allocated tile refers to a missing texture"))?;
        texture.upload(tile.bounds, bytes);
        Ok(tile)
    }

    fn remove(&mut self, tile: AtlasTile) {
        let id = tile.texture_id;

        let textures = match id.kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        };

        let Some(texture_slot) =
            textures.textures.iter_mut().find(|texture| texture.as_ref().is_some_and(|v| v.id == id))
        else {
            return;
        };

        if let Some(mut texture) = texture_slot.take() {
            texture.allocator.deallocate(tile.tile_id.into());
            texture.decrement_ref_count();
            if texture.is_unreferenced() {
                textures.free_list.push(id.index as usize);
            } else {
                *texture_slot = Some(texture);
            }
        }
    }
}

impl MetalAtlasTextures {
    fn allocate(&mut self, size: Size<DevicePixels>, texture_kind: AtlasTextureKind) -> Option<AtlasTile> {
        // No page can hold such a tile, and a page pushed for it would stay allocated.
        if size.width > MAX_ATLAS_SIZE.width || size.height > MAX_ATLAS_SIZE.height {
            return None;
        }
        if !is_dedicated(size) {
            let textures = match texture_kind {
                AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
                AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
            };

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .filter(|texture| !texture.dedicated)
                .find_map(|texture| texture.allocate(size))
            {
                return Some(tile);
            }
        }

        let texture = self.push_texture(size, texture_kind);
        texture.allocate(size)
    }

    /// Adds a page for small tiles to share, or a texture of exactly `tile_size` for a large one:
    /// in a shared page, one small tile left over would keep the whole of it allocated.
    fn push_texture(&mut self, tile_size: Size<DevicePixels>, kind: AtlasTextureKind) -> &mut MetalAtlasTexture {
        const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size { width: DevicePixels(1024), height: DevicePixels(1024) };
        let size = if is_dedicated(tile_size) { tile_size } else { DEFAULT_ATLAS_SIZE };
        let texture_descriptor = MTLTextureDescriptor::new();
        unsafe {
            texture_descriptor.setWidth(i32::from(size.width) as usize);
            texture_descriptor.setHeight(i32::from(size.height) as usize);
        }

        let (pixel_format, usage) = match kind {
            AtlasTextureKind::Monochrome => (MTLPixelFormat::A8Unorm, MTLTextureUsage::ShaderRead),
            AtlasTextureKind::Polychrome => (MTLPixelFormat::BGRA8Unorm, MTLTextureUsage::ShaderRead),
        };
        texture_descriptor.setPixelFormat(pixel_format);
        texture_descriptor.setUsage(usage);
        // Shared memory mode can be used only on Apple GPU families
        // https://developer.apple.com/documentation/metal/mtlresourceoptions/storagemodeshared
        texture_descriptor.setStorageMode(if self.supports_shared_storage {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Managed
        });
        let metal_texture =
            self.device.newTextureWithDescriptor(&texture_descriptor).expect("failed to create atlas texture");

        let texture_list = match kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        };

        let index = texture_list.free_list.pop();

        let atlas_texture = MetalAtlasTexture {
            id: AtlasTextureId { index: index.unwrap_or(texture_list.textures.len()) as u32, kind },
            allocator: BucketedAtlasAllocator::new(size_to_etagere(size)),
            metal_texture: AssertSend(metal_texture),
            live_atlas_keys: 0,
            dedicated: is_dedicated(tile_size),
        };

        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
            texture_list.textures.get_mut(ix)
        } else {
            texture_list.textures.push(Some(atlas_texture));
            texture_list.textures.last_mut()
        }
        .and_then(Option::as_mut)
        .expect("texture slot was just filled")
    }

    fn texture(&self, id: AtlasTextureId) -> Option<&MetalAtlasTexture> {
        let textures = match id.kind {
            AtlasTextureKind::Monochrome => &self.monochrome_textures,
            AtlasTextureKind::Polychrome => &self.polychrome_textures,
        };
        textures.textures.get(id.index as usize)?.as_ref()
    }
}

struct MetalAtlasTexture {
    id: AtlasTextureId,
    allocator: BucketedAtlasAllocator,
    metal_texture: AssertSend<Retained<Texture>>,
    live_atlas_keys: u32,
    /// Holds one large tile and takes no others.
    dedicated: bool,
}

impl MetalAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        let allocation = self.allocator.allocate(size_to_etagere(size))?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            bounds: Bounds { origin: point_from_etagere(allocation.rectangle.min), size },
            padding: 0,
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn upload(&self, bounds: Bounds<DevicePixels>, bytes: &[u8]) {
        let region = MTLRegion {
            origin: MTLOrigin { x: i32::from(bounds.origin.x) as usize, y: i32::from(bounds.origin.y) as usize, z: 0 },
            size: MTLSize {
                width: i32::from(bounds.size.width) as usize,
                height: i32::from(bounds.size.height) as usize,
                depth: 1,
            },
        };
        // Safety: `bytes` holds a full tile of `bytes_per_pixel` pixels, and
        // the region lies within the texture the tile was allocated from.
        unsafe {
            self.metal_texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                NonNull::new(bytes.as_ptr().cast_mut()).expect("texture bytes are non-null").cast(),
                bounds.size.width.to_bytes(self.bytes_per_pixel()) as usize,
            );
        }
    }

    fn bytes_per_pixel(&self) -> u8 {
        match self.metal_texture.pixelFormat() {
            MTLPixelFormat::A8Unorm | MTLPixelFormat::R8Unorm => 1,
            MTLPixelFormat::RGBA8Unorm | MTLPixelFormat::BGRA8Unorm => 4,
            _ => unreachable!("unsupported atlas pixel format"),
        }
    }

    const fn decrement_ref_count(&mut self) {
        self.live_atlas_keys -= 1;
    }

    const fn is_unreferenced(&self) -> bool {
        self.live_atlas_keys == 0
    }
}

/// Whether a tile is too large to share a page with others.
fn is_dedicated(tile_size: Size<DevicePixels>) -> bool {
    const MAX_SHARED_TILE_SIZE: DevicePixels = DevicePixels(512);
    tile_size.width > MAX_SHARED_TILE_SIZE || tile_size.height > MAX_SHARED_TILE_SIZE
}

fn size_to_etagere(size: Size<DevicePixels>) -> etagere::Size {
    etagere::Size::new(size.width.into(), size.height.into())
}

fn point_from_etagere(value: etagere::Point) -> Point<DevicePixels> {
    Point { x: DevicePixels::from(value.x), y: DevicePixels::from(value.y) }
}

struct AssertSend<T>(T);

impl<T> Deref for AssertSend<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for AssertSend<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

unsafe impl<T> Send for AssertSend<T> {}

#[cfg(test)]
mod tests {
    use gpui::AtlasBackend as _;
    use gpui::AtlasTextureKind;
    use gpui::AtlasTextureList;
    use gpui::DevicePixels;
    use gpui::Size;
    use objc2_metal::MTLCreateSystemDefaultDevice;
    use objc2_metal::MTLTexture as _;

    use super::MetalAtlasTextures;

    #[test]
    fn oversize_tiles_do_not_allocate_a_page() {
        let mut textures = MetalAtlasTextures {
            device: MTLCreateSystemDefaultDevice().expect("metal device"),
            supports_shared_storage: false,
            monochrome_textures: AtlasTextureList::default(),
            polychrome_textures: AtlasTextureList::default(),
        };

        let wide = Size { width: DevicePixels(0x4001), height: DevicePixels(8) };
        let tall = Size { width: DevicePixels(8), height: DevicePixels(0x4001) };
        assert!(textures.allocate(wide, AtlasTextureKind::Polychrome).is_none());
        assert!(textures.allocate(tall, AtlasTextureKind::Monochrome).is_none());
        assert!(textures.polychrome_textures.textures.is_empty());
        assert!(textures.monochrome_textures.textures.is_empty());

        let small = Size { width: DevicePixels(8), height: DevicePixels(8) };
        assert!(textures.allocate(small, AtlasTextureKind::Polychrome).is_some());
        assert_eq!(textures.polychrome_textures.textures.len(), 1);
    }

    #[test]
    fn large_tiles_get_a_texture_of_their_own() {
        let mut textures = MetalAtlasTextures {
            device: MTLCreateSystemDefaultDevice().expect("metal device"),
            supports_shared_storage: false,
            monochrome_textures: AtlasTextureList::default(),
            polychrome_textures: AtlasTextureList::default(),
        };

        let small = Size { width: DevicePixels(512), height: DevicePixels(64) };
        let large = Size { width: DevicePixels(600), height: DevicePixels(64) };
        let small_tile = textures.allocate(small, AtlasTextureKind::Polychrome).unwrap();
        let large_tile = textures.allocate(large, AtlasTextureKind::Polychrome).unwrap();
        let other_small_tile = textures.allocate(small, AtlasTextureKind::Polychrome).unwrap();
        assert_eq!(small_tile.texture_id, other_small_tile.texture_id);
        assert_ne!(small_tile.texture_id, large_tile.texture_id);

        let texture = textures.texture(large_tile.texture_id).unwrap();
        assert_eq!((texture.metal_texture.width(), texture.metal_texture.height()), (600, 64));

        // Freeing the large tile frees its texture, whatever else is in the atlas.
        textures.remove(large_tile);
        assert!(textures.texture(large_tile.texture_id).is_none());
        assert!(textures.texture(small_tile.texture_id).is_some());
    }
}
