//! `IOSurface`-backed Metal/`wgpu` texture ring and the `wgpu` blit pipeline
//! that draws the selected ring slot inside `egui_wgpu`'s render pass.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use eframe::wgpu;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString};
use objc2_io_surface::{
    IOSurfaceRef, kIOSurfaceAllocSize, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow,
    kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_metal::{
    MTLDevice as _, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
    MTLTextureUsage,
};

use super::super::ring::{RING_LEN, RingState, aligned_iosurface_layout};
use super::cgl::{CglContext, GlFence, GlTarget, IoSurfaceGlTarget};

/// FourCC `'BGRA'` (`kCVPixelFormatType_32BGRA`), matching `MTLPixelFormat::BGRA8Unorm`.
const PIXEL_FORMAT_BGRA: i32 = u32::from_be_bytes(*b"BGRA") as i32;
const BYTES_PER_ELEMENT: i32 = 4;

const VIDEO_BLIT_WGSL: &str = r#"
struct UvRect {
    uv: vec4<f32>,
};

@group(0) @binding(0) var video_tex: texture_2d<f32>;
@group(0) @binding(1) var video_sampler: sampler;
@group(0) @binding(2) var<uniform> uv_rect: UvRect;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 4>(
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
    );
    var uvs = array<vec2<f32>, 4>(
        vec2<f32>(uv_rect.uv.x, uv_rect.uv.y),
        vec2<f32>(uv_rect.uv.z, uv_rect.uv.y),
        vec2<f32>(uv_rect.uv.x, uv_rect.uv.w),
        vec2<f32>(uv_rect.uv.z, uv_rect.uv.w),
    );
    var out: VsOut;
    out.pos = vec4<f32>(positions[idx], 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

fn linear_from_srgb(c: vec3<f32>) -> vec3<f32> {
    let cutoff = c < vec3<f32>(0.04045);
    let lower = c / vec3<f32>(12.92);
    let higher = pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

@fragment
fn fs_gamma(in: VsOut) -> @location(0) vec4<f32> {
    let color = textureSample(video_tex, video_sampler, in.uv);
    return vec4<f32>(color.rgb, 1.0);
}

@fragment
fn fs_linear(in: VsOut) -> @location(0) vec4<f32> {
    let color = textureSample(video_tex, video_sampler, in.uv);
    return vec4<f32>(linear_from_srgb(color.rgb), 1.0);
}
"#;

/// Shared `wgpu` blit pipeline stored once in `egui_wgpu::CallbackResources`.
pub(super) struct VideoBlitPipeline {
    pub(super) pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl VideoBlitPipeline {
    pub(super) fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("youtfast_video_blit"),
            source: wgpu::ShaderSource::Wgsl(VIDEO_BLIT_WGSL.into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("youtfast_video_bind_group_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(16),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("youtfast_video_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let fragment_entry = if target_format.is_srgb() {
            "fs_linear"
        } else {
            "fs_gamma"
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("youtfast_video_blit_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fragment_entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("youtfast_video_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        Self {
            pipeline,
            bind_group_layout,
            sampler,
        }
    }
}

/// RAII guard tracking an outstanding Metal GPU read of an `IOSurface` slot.
///
/// Moved into `wgpu::RenderPass::on_submitted_work_done` so the counter drops
/// both when the Metal submission completes on the GPU and if the pass is
/// dropped before submission.
pub(super) struct SlotReadGuard(Arc<AtomicUsize>);

impl SlotReadGuard {
    pub(super) fn acquire(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(counter))
    }
}

impl Drop for SlotReadGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// One `IOSurface` slot bound to both CGL (for `glBlitFramebuffer`) and
/// Metal/`wgpu` (for `egui_wgpu` sampling).
pub(super) struct IoSurfaceSlot {
    pub(super) gl_target: IoSurfaceGlTarget,
    /// Keeps the `IOSurface` alive for both GL and Metal.
    _surface: CFRetained<IOSurfaceRef>,
    /// Keeps the `wgpu::Texture` alive while its bind group is referenced.
    _texture: wgpu::Texture,
    pub(super) bind_group: wgpu::BindGroup,
    /// Number of Metal command buffers currently sampling this slot.
    pub(super) gpu_reads: Arc<AtomicUsize>,
}

impl IoSurfaceSlot {
    pub(super) fn is_consumer_busy(&self) -> bool {
        self.gpu_reads.load(Ordering::Acquire) > 0
    }
}

// SAFETY: `IOSurfaceRef` is a kernel-backed CoreFoundation handle with atomic
// retain/release designed for cross-thread sharing, and `IoSurfaceSlot` is
// exclusively owned inside `MetalInner`'s mutex with `gl_target` only accessed
// or deleted while that mutex is held and the owning CGL context is current.
unsafe impl Send for IoSurfaceSlot {}

/// All resolution-dependent GPU targets: mpv's GL FBO plus the 3-`IOSurface` ring.
pub(super) struct RingTarget {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) mpv_target: GlTarget,
    pub(super) slots: [IoSurfaceSlot; RING_LEN],
    pub(super) state: RingState<GlFence>,
    pub(super) uv_buffer: wgpu::Buffer,
}

impl RingTarget {
    /// # Safety
    ///
    /// `cgl` must be current on the calling thread.
    pub(super) unsafe fn new(
        cgl: &CglContext,
        device: &wgpu::Device,
        blit: &VideoBlitPipeline,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let uv_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("youtfast_video_uv_uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // SAFETY: caller holds `cgl` current.
        let mpv_target = unsafe { GlTarget::new(width, height)? };
        let mut built = Vec::with_capacity(RING_LEN);
        for _ in 0..RING_LEN {
            // SAFETY: caller holds `cgl` current.
            match unsafe { create_iosurface_slot(cgl, device, blit, &uv_buffer, width, height) } {
                Ok(slot) => built.push(slot),
                Err(error) => {
                    // SAFETY: `cgl` is current; clean up partial allocations before returning.
                    unsafe {
                        for slot in built {
                            slot.gl_target.delete();
                        }
                        mpv_target.delete();
                    }
                    return Err(error);
                }
            }
        }
        let slots: [IoSurfaceSlot; RING_LEN] = built
            .try_into()
            .unwrap_or_else(|_| unreachable!("built exactly RING_LEN slots"));
        Ok(Self {
            width,
            height,
            mpv_target,
            slots,
            state: RingState::default(),
            uv_buffer,
        })
    }

    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn delete(mut self) {
        // SAFETY: caller holds the owning CGL context current.
        unsafe {
            self.state.clear(|fence| fence.delete());
            for slot in self.slots {
                slot.gl_target.delete();
            }
            self.mpv_target.delete();
        }
    }
}

/// # Safety
///
/// `cgl` must be current on the calling thread.
unsafe fn create_iosurface_slot(
    cgl: &CglContext,
    device: &wgpu::Device,
    blit: &VideoBlitPipeline,
    uv_buffer: &wgpu::Buffer,
    width: u32,
    height: u32,
) -> Result<IoSurfaceSlot, String> {
    let (bytes_per_row, alloc_size) = aligned_iosurface_layout(width, height)
        .ok_or_else(|| format!("invalid IOSurface dimensions {width}x{height}"))?;
    let w_i32 = i32::try_from(width).map_err(|_| "IOSurface width exceeds i32".to_owned())?;
    let h_i32 = i32::try_from(height).map_err(|_| "IOSurface height exceeds i32".to_owned())?;

    let w_num = CFNumber::new_i32(w_i32);
    let h_num = CFNumber::new_i32(h_i32);
    let bpe_num = CFNumber::new_i32(BYTES_PER_ELEMENT);
    let bpr_num = CFNumber::new_i32(bytes_per_row);
    let size_num = CFNumber::new_i32(alloc_size);
    let fmt_num = CFNumber::new_i32(PIXEL_FORMAT_BGRA);

    // SAFETY: static CoreFoundation string constants exported by IOSurface.framework.
    let keys: [&CFString; 6] = unsafe {
        [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfaceBytesPerRow,
            kIOSurfaceAllocSize,
            kIOSurfacePixelFormat,
        ]
    };
    let values: [&CFNumber; 6] = [&w_num, &h_num, &bpe_num, &bpr_num, &size_num, &fmt_num];
    let props = CFDictionary::from_slices(&keys, &values);

    // SAFETY: `props` maps valid `kIOSurface*` CFString keys to CFNumber values.
    let surface = unsafe { IOSurfaceRef::new(props.as_ref()) }
        .ok_or_else(|| "IOSurfaceCreate returned null".to_owned())?;

    // SAFETY: caller holds `cgl` current; `surface` is stored in `IoSurfaceSlot`.
    let gl_target = unsafe { IoSurfaceGlTarget::new(cgl, &surface, width, height)? };

    let mtl_texture = {
        // SAFETY: `as_hal::<Metal>()` returns `None` unless backed by Metal;
        // the guard is dropped before calling back into `wgpu::Device`.
        let hal_device = match unsafe { device.as_hal::<wgpu::hal::api::Metal>() } {
            Some(hal_device) => hal_device,
            None => {
                // SAFETY: `cgl` is current.
                unsafe { gl_target.delete() };
                return Err("wgpu device is not backed by Metal".to_owned());
            }
        };
        // SAFETY: `width` and `height` are positive and clamped to device limits.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                width as usize,
                height as usize,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);
        match hal_device
            .raw_device()
            .newTextureWithDescriptor_iosurface_plane(&desc, &surface, 0)
        {
            Some(tex) => tex,
            None => {
                // SAFETY: `cgl` is current.
                unsafe { gl_target.delete() };
                return Err("Metal could not wrap IOSurface as MTLTexture".to_owned());
            }
        }
    };

    // SAFETY: `mtl_texture` was created from `device`'s Metal device with
    // matching `BGRA8Unorm` 2D dimensions and 1 mip / 1 layer.
    let hal_texture = unsafe {
        wgpu::hal::metal::Device::texture_from_raw(
            mtl_texture,
            wgpu::TextureFormat::Bgra8Unorm,
            MTLTextureType::Type2D,
            1,
            1,
            wgpu::hal::CopyExtent {
                width,
                height,
                depth: 1,
            },
            None,
        )
    };
    let wgpu_desc = wgpu::TextureDescriptor {
        label: Some("youtfast_mpv_iosurface"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    // SAFETY: `hal_texture` comes from `device` with matching `wgpu_desc` and
    // initialized `IOSurface` storage readable as a shader resource.
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu::hal::api::Metal>(
            hal_texture,
            &wgpu_desc,
            wgpu::TextureUses::RESOURCE,
        )
    };
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("youtfast_mpv_video_bind_group"),
        layout: &blit.bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&blit.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: uv_buffer.as_entire_binding(),
            },
        ],
    });

    Ok(IoSurfaceSlot {
        gl_target,
        _surface: surface,
        _texture: texture,
        bind_group,
        gpu_reads: Arc::new(AtomicUsize::new(0)),
    })
}
