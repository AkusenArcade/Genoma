//! Pictures made by somebody else and drawn here without a copy: a client's
//! buffer (a dmabuf), read where it lies on the GPU.

use std::{collections::HashMap, os::fd::OwnedFd};

/// A one-plane dmabuf, as `zwp_linux_dmabuf_v1` describes it.
pub struct Dmabuf {
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    /// `DRM_FORMAT_*`.
    pub fourcc: u32,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
}

pub enum External {
    Dmabuf(Dmabuf),
    /// Premultiplied BGRA rows (`wl_shm`'s ARGB8888), tight.
    Pixels { width: u32, height: u32, data: Vec<u8> },
}

/// The DRM formats this draws, and the texture format that reads each.
pub const FORMATS: [(u32, wgpu::TextureFormat, ash::vk::Format); 6] = [
    (u32::from_le_bytes(*b"AR24"), wgpu::TextureFormat::Bgra8Unorm, ash::vk::Format::B8G8R8A8_UNORM),
    (u32::from_le_bytes(*b"XR24"), wgpu::TextureFormat::Bgra8Unorm, ash::vk::Format::B8G8R8A8_UNORM),
    (u32::from_le_bytes(*b"AB24"), wgpu::TextureFormat::Rgba8Unorm, ash::vk::Format::R8G8B8A8_UNORM),
    (u32::from_le_bytes(*b"XB24"), wgpu::TextureFormat::Rgba8Unorm, ash::vk::Format::R8G8B8A8_UNORM),
    (u32::from_le_bytes(*b"AB30"), wgpu::TextureFormat::Rgb10a2Unorm, ash::vk::Format::A2B10G10R10_UNORM_PACK32),
    (u32::from_le_bytes(*b"XB30"), wgpu::TextureFormat::Rgb10a2Unorm, ash::vk::Format::A2B10G10R10_UNORM_PACK32),
];

/// Whether a format's alpha byte means nothing.
pub fn opaque(fourcc: u32) -> bool {
    fourcc.to_le_bytes()[0] == b'X'
}

/// The (format, modifier) pairs a client may allocate with: sampled here,
/// in one plane.
pub(crate) fn formats(instance: &wgpu::Instance, adapter: &wgpu::Adapter) -> Vec<(u32, u64)> {
    let mut out = Vec::new();
    unsafe {
        let Some(hal) = adapter.as_hal::<wgpu::hal::api::Vulkan>() else { return out };
        let Some(vk) = instance.as_hal::<wgpu::hal::api::Vulkan>() else { return out };
        let raw = vk.shared_instance().raw_instance();
        let physical = hal.raw_physical_device();
        for (fourcc, _, format) in FORMATS {
            let mut list = ash::vk::DrmFormatModifierPropertiesListEXT::default();
            let mut props = ash::vk::FormatProperties2::default().push_next(&mut list);
            raw.get_physical_device_format_properties2(physical, format, &mut props);
            let count = list.drm_format_modifier_count as usize;
            let mut all = vec![ash::vk::DrmFormatModifierPropertiesEXT::default(); count];
            let mut list = ash::vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut all);
            let mut props = ash::vk::FormatProperties2::default().push_next(&mut list);
            raw.get_physical_device_format_properties2(physical, format, &mut props);
            for m in all {
                if m.drm_format_modifier_plane_count == 1 && m.drm_format_modifier_tiling_features.contains(ash::vk::FormatFeatureFlags::SAMPLED_IMAGE) {
                    out.push((fourcc, m.drm_format_modifier));
                }
            }
        }
    }
    out
}

fn describe(width: u32, height: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("external"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    }
}

/// A dmabuf as a texture, to be read (`target` false) or drawn into.
pub(crate) fn import(device: &wgpu::Device, b: Dmabuf, target: bool) -> Result<wgpu::Texture, String> {
    let (_, format, _) = *FORMATS.iter().find(|f| f.0 == b.fourcc).ok_or_else(|| format!("format {:#x}", b.fourcc))?;
    let (usage, hal_usage, state) = if target {
        // Drawn into, or a frame drawn elsewhere copied in (`draw_into`'s
        // canvas, which frosted glass reads).
        (
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
            wgpu::wgt::TextureUses::COLOR_TARGET | wgpu::wgt::TextureUses::COPY_DST,
            wgpu::wgt::TextureUses::UNINITIALIZED,
        )
    } else {
        (wgpu::TextureUsages::TEXTURE_BINDING, wgpu::wgt::TextureUses::RESOURCE, wgpu::wgt::TextureUses::RESOURCE)
    };
    let desc = describe(b.width, b.height, format, usage);
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: None,
        size: desc.size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: desc.dimension,
        format,
        usage: hal_usage,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    unsafe {
        let hal = device.as_hal::<wgpu::hal::api::Vulkan>().ok_or("not Vulkan")?;
        let texture = hal.texture_from_dmabuf_fd(b.fd, &hal_desc, b.modifier, b.stride.into(), b.offset.into()).map_err(|e| e.to_string())?;
        drop(hal);
        Ok(device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(texture, &desc, state))
    }
}

/// What has been brought in: each buffer once, and the keys pictures are
/// drawn by. A buffer drawn into again is a new key on the same texture.
#[derive(Default)]
pub(crate) struct Externals {
    buffers: HashMap<u64, wgpu::TextureView>,
    keys: HashMap<u64, u64>,
}

impl Externals {
    pub(crate) fn bring(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, buffer: u64, what: External) -> Result<(), String> {
        let texture = match what {
            External::Dmabuf(b) => import(device, b, false)?,
            External::Pixels { width, height, data } => {
                let desc = describe(width, height, wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
                let t = device.create_texture(&desc);
                queue.write_texture(
                    t.as_image_copy(),
                    &data,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
                    desc.size,
                );
                t
            }
        };
        self.buffers.insert(buffer, texture.create_view(&Default::default()));
        Ok(())
    }

    pub(crate) fn name(&mut self, key: u64, buffer: u64) {
        self.keys.insert(key, buffer);
    }

    pub(crate) fn unname(&mut self, key: u64) {
        self.keys.remove(&key);
    }

    pub(crate) fn drop_buffer(&mut self, buffer: u64) {
        self.buffers.remove(&buffer);
        self.keys.retain(|_, b| *b != buffer);
    }

    pub(crate) fn view(&self, key: u64) -> Option<&wgpu::TextureView> {
        self.buffers.get(self.keys.get(&key)?)
    }
}
