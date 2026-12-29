//! GPU rasterisation for the common, flat part of a display list.
//!
//! The CPU rasteriser remains the reference implementation for effects which need
//! offscreen groups, arbitrary transforms, borders, shadows or tiling. This module
//! handles ordered fills, gradients, glyphs and images in one GPU pass. A frame that
//! uses anything else returns [`GpuError::Unsupported`] and the caller can use the CPU
//! path without changing the picture.

use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::Duration;

#[cfg(target_os = "macos")]
use std::ffi::{c_char, c_void, CStr};

use bytemuck::{Pod, Zeroable};
use frits_core::geometry::{Pt, Rect};
use frits_core::paint::{DisplayList, PaintItem};
use frits_core::style::Corners;
use rustc_hash::FxHashMap;

use crate::raster::Frame;

const MAX_CLIPS: usize = 4;
const MAX_STOPS: usize = 4;
const KIND_FILL: u32 = 0;
const KIND_GRADIENT: u32 = 1;
const KIND_TEXT: u32 = 2;
const KIND_IMAGE: u32 = 3;
const FLAG_SAMPLED: u32 = 1;
// Keep the allocation bounded even for a malicious page with thousands of images.
const MAX_ATLAS_PIXELS: u64 = 64 * 1024 * 1024;
const TILE_SIZE: u32 = 128;
const TILE_STRIDE: u32 = 256;
const GPU_TIMEOUT: Duration = Duration::from_millis(250);
const METAL_RETRY_TIMEOUT: Duration = Duration::from_millis(100);

// wgpu 30 configures Metal layers with `allowsNextDrawableTimeout(false)` and
// ignores the timeout passed to `get_current_texture`. These two properties are
// the only AppKit-independent way to keep an off-screen layer's acquisition
// bounded when its delegate cannot supply an NSWindow.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
type ObjcBool = bool;

#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
type ObjcBool = i8;

#[cfg(target_os = "macos")]
#[link(name = "objc")]
extern "C" {
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    #[link_name = "objc_msgSend"]
    fn objc_msgSend_bool(target: *mut c_void, selector: *mut c_void, value: ObjcBool);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn objc_bool(value: bool) -> bool {
    // Apple Silicon uses C _Bool for Objective-C BOOL.
    value
}

#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
fn objc_bool(value: bool) -> i8 {
    // x86_64 macOS uses a signed char for Objective-C BOOL.
    value as i8
}

#[cfg(target_os = "macos")]
fn set_metal_bool(layer: usize, name: &'static CStr, value: bool) {
    // SAFETY: both selectors are immutable NUL-terminated literals and `layer`
    // is the retained CAMetalLayer supplied by the browser. `objc_bool` keeps
    // the argument type aligned with the target's Objective-C BOOL.
    unsafe {
        let selector = sel_registerName(name.as_ptr());
        if !selector.is_null() {
            objc_msgSend_bool(layer as *mut c_void, selector, objc_bool(value));
        }
    }
}

#[cfg(target_os = "macos")]
fn prepare_metal_layer(layer: usize) {
    set_metal_bool(layer, c"setAllowsNextDrawableTimeout:", true);
    set_metal_bool(layer, c"setPresentsWithTransaction:", false);
}

#[cfg(not(target_os = "macos"))]
fn prepare_metal_layer(_layer: usize) {}

/// Why a frame could not be rendered by the GPU path.
#[derive(Debug)]
pub enum GpuError {
    /// The display list needs CPU group/effect semantics, or the current
    /// surface is temporarily unavailable and should be retried later.
    Unsupported(&'static str),
    /// Device creation, submission or readback failed.
    Failed(String),
}

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "GPU raster does not support {what}"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for GpuError {}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TileUniform {
    index_offset: u32,
    index_count: u32,
    pad0: u32,
    pad1: u32,
}

/// The Rust layout is the WGSL `Item` layout. The final two words are explicit
/// padding: WGSL rounds a storage structure to its 16-byte alignment, while Rust's
/// `repr(C)` structure has four-byte alignment.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuItem {
    rect: [f32; 4],
    src: [f32; 4],
    color: [f32; 4],
    radii: [f32; 4],
    params: [f32; 4],
    stop_offsets: [[f32; 4]; MAX_STOPS],
    stop_colors: [[f32; 4]; MAX_STOPS],
    clips: [[f32; 4]; MAX_CLIPS],
    clip_radii: [[f32; 4]; MAX_CLIPS],
    kind: u32,
    clip_count: u32,
    pad: [u32; 2],
}

impl GpuItem {
    fn new(kind: u32, rect: Rect, color: [f32; 4]) -> Self {
        let mut item = Self::zeroed();
        item.kind = kind;
        item.rect = [rect.x, rect.y, rect.w, rect.h];
        item.color = color;
        item
    }
}

#[derive(Clone, Copy)]
struct DeviceClip {
    rect: Rect,
    radii: Corners,
}

struct Source<'a> {
    width: u32,
    height: u32,
    rgba: &'a [u8],
}

struct PackedAtlas {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    placements: Vec<(u32, u32)>,
}

struct Prepared {
    items: Vec<GpuItem>,
    atlas: PackedAtlas,
}

struct TileInfo {
    offset: u32,
    count: u32,
}

struct TiledCommands {
    indices: Vec<u32>,
    tiles: Vec<TileInfo>,
    tiles_x: u32,
}

/// Resources which must stay alive until the command buffer is submitted.
struct RenderBatch {
    _tile_buffer: wgpu::Buffer,
    _item_buffer: wgpu::Buffer,
    _index_buffer: wgpu::Buffer,
    _atlas: wgpu::Texture,
    _atlas_view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    tiled: TiledCommands,
    backdrop: [f32; 4],
}

/// A lazily-created GPU device and pipeline. It is owned by one engine tab, so a
/// tab close releases its device without sharing a queue with another tab.
///
/// Fields are dropped in declaration order. The surface and queue go first;
/// Metal's queue destructor can wait for the GPU, so the device and instance
/// must remain alive until that wait has finished. The pipelines and bind group
/// layout are released before the device they reference.
pub struct GpuRenderer {
    metal_surface: Option<Arc<wgpu::Surface<'static>>>,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    metal_pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    device: Arc<wgpu::Device>,
    instance: wgpu::Instance,
    adapter: Arc<wgpu::Adapter>,
    metal_surface_layer: usize,
    metal_configuration: Option<wgpu::SurfaceConfiguration>,
}

impl GpuRenderer {
    fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    fn poll_wait(
        &self,
        submission_index: Option<wgpu::SubmissionIndex>,
    ) -> Result<wgpu::PollStatus, GpuError> {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index,
                timeout: Some(GPU_TIMEOUT),
            })
            .map_err(|error| GpuError::Failed(format!("GPU polling failed: {error}")))
    }

    fn wait_for_submission(&self, submission: wgpu::SubmissionIndex) -> Result<(), GpuError> {
        let status = self.poll_wait(Some(submission))?;
        if status.wait_finished() {
            Ok(())
        } else {
            Err(GpuError::Failed(format!(
                "GPU submission did not finish: {status:?}"
            )))
        }
    }

    fn drain_queue(&self) -> Result<(), GpuError> {
        let status = self.poll_wait(None)?;
        if status.is_queue_empty() {
            Ok(())
        } else {
            Err(GpuError::Failed(format!(
                "GPU queue did not become idle: {status:?}"
            )))
        }
    }

    /// Create a device without requiring an async runtime.
    ///
    /// The caller owns the thread running this call. In particular, the engine's
    /// GPU worker bounds initialization so a backend which never completes a
    /// request cannot stall the tab's render thread.
    pub fn new() -> Result<Self, GpuError> {
        Self::initialize()
    }

    fn initialize() -> Result<Self, GpuError> {
        // wgpu tries Vulkan before Metal on macOS. Adapter selection happens
        // before the Core Animation layer exists, so choosing another backend
        // here would make the later Metal surface incompatible with the device.
        #[cfg(target_vendor = "apple")]
        let backends = wgpu::Backends::METAL;
        #[cfg(not(target_vendor = "apple"))]
        let backends = wgpu::Backends::all();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let (adapter, device, queue) = block_on(async {
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    force_fallback_adapter: false,
                    compatible_surface: None,
                    apply_limit_buckets: false,
                })
                .await
                .map_err(|error| GpuError::Failed(format!("no GPU adapter: {error}")))?;
            let descriptor = wgpu::DeviceDescriptor {
                label: Some("frits GPU raster"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            };
            let (device, queue) = adapter
                .request_device(&descriptor)
                .await
                .map_err(|error| GpuError::Failed(format!("cannot create GPU device: {error}")))?;
            Ok::<_, GpuError>((adapter, device, queue))
        })?;

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frits GPU raster bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("frits GPU raster pipeline"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("frits GPU raster shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu.wgsl").into()),
        });
        let pipeline = make_pipeline(
            &device,
            &pipeline_layout,
            &shader,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let metal_pipeline = make_pipeline(
            &device,
            &pipeline_layout,
            &shader,
            wgpu::TextureFormat::Bgra8Unorm,
        );
        Ok(Self {
            metal_surface: None,
            queue,
            pipeline,
            metal_pipeline,
            bind_group_layout,
            device: Arc::new(device),
            instance,
            adapter: Arc::new(adapter),
            metal_surface_layer: 0,
            metal_configuration: None,
        })
    }
}

fn make_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("frits GPU raster pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

struct ThreadWake(thread::Thread);

impl std::task::Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut future = Box::pin(future);
    let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => thread::park_timeout(std::time::Duration::from_millis(1)),
        }
    }
}

struct CommandBuilder<'a> {
    origin: Pt,
    scale: f32,
    pinned: bool,
    fixed: Vec<bool>,
    clips: Vec<DeviceClip>,
    items: Vec<GpuItem>,
    sources: Vec<Source<'a>>,
    source_ids: FxHashMap<(usize, u32, u32, usize), usize>,
}

impl<'a> CommandBuilder<'a> {
    fn new(origin: Pt, scale: f32) -> Self {
        Self {
            origin,
            scale,
            pinned: false,
            fixed: Vec::new(),
            clips: Vec::new(),
            items: Vec::new(),
            sources: Vec::new(),
            source_ids: FxHashMap::default(),
        }
    }

    fn shift(&self) -> Pt {
        if self.pinned {
            Pt::ZERO
        } else {
            self.origin
        }
    }

    fn dev(&self, rect: Rect) -> Rect {
        let rect = rect.norm();
        let at = self.shift();
        Rect::new(
            (rect.x - at.x) * self.scale,
            (rect.y - at.y) * self.scale,
            rect.w * self.scale,
            rect.h * self.scale,
        )
    }

    fn dev_len(&self, value: f32) -> f32 {
        value * self.scale
    }

    fn dev_radii(&self, radii: Corners) -> Corners {
        Corners {
            tl: self.dev_len(radii.tl),
            tr: self.dev_len(radii.tr),
            br: self.dev_len(radii.br),
            bl: self.dev_len(radii.bl),
        }
    }

    fn source(&mut self, width: u32, height: u32, rgba: &'a [u8]) -> Result<usize, GpuError> {
        let bytes = width as u64 * height as u64 * 4;
        if width == 0 || height == 0 || bytes > rgba.len() as u64 {
            return Err(GpuError::Unsupported("an invalid image or glyph sheet"));
        }
        let key = (rgba.as_ptr() as usize, width, height, rgba.len());
        if let Some(index) = self.source_ids.get(&key) {
            return Ok(*index);
        }
        let index = self.sources.len();
        self.sources.push(Source {
            width,
            height,
            rgba,
        });
        self.source_ids.insert(key, index);
        Ok(index)
    }

    fn push(&mut self, mut item: GpuItem) -> Result<(), GpuError> {
        if self.clips.len() > MAX_CLIPS {
            return Err(GpuError::Unsupported("more than four nested clips"));
        }
        item.clip_count = self.clips.len() as u32;
        for (index, clip) in self.clips.iter().enumerate() {
            item.clips[index] = [clip.rect.x, clip.rect.y, clip.rect.w, clip.rect.h];
            item.clip_radii[index] = [clip.radii.tl, clip.radii.tr, clip.radii.br, clip.radii.bl];
        }
        self.items.push(item);
        Ok(())
    }
}

impl<'a> CommandBuilder<'a> {
    fn item(
        &mut self,
        item: &'a PaintItem,
        atlas: Option<&'a frits_core::paint::Atlas>,
    ) -> Result<(), GpuError> {
        match item {
            PaintItem::Fill { rect, color, radii } => {
                let device = self.dev(*rect);
                if device.is_empty() || color.a == 0 {
                    return Ok(());
                }
                let mut gpu = GpuItem::new(KIND_FILL, device, color.to_premul_f32());
                let device_radii = self.dev_radii(*radii);
                gpu.radii = [
                    device_radii.tl,
                    device_radii.tr,
                    device_radii.br,
                    device_radii.bl,
                ];
                if radii.any() || !self.clips.is_empty() {
                    gpu.params[2] = FLAG_SAMPLED as f32;
                }
                self.push(gpu)
            }
            PaintItem::Gradient {
                rect,
                radii,
                angle,
                stops,
            } => {
                if stops.is_empty() {
                    return Ok(());
                }
                if stops.len() > MAX_STOPS {
                    return Err(GpuError::Unsupported("more than four gradient stops"));
                }
                let device = self.dev(*rect);
                if device.is_empty() {
                    return Ok(());
                }
                let mut line = stops
                    .iter()
                    .map(|(offset, color)| (*offset, color.to_premul_f32()))
                    .collect::<Vec<_>>();
                line.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                let mut gpu = GpuItem::new(KIND_GRADIENT, device, [0.0; 4]);
                let device_radii = self.dev_radii(*radii);
                gpu.radii = [
                    device_radii.tl,
                    device_radii.tr,
                    device_radii.br,
                    device_radii.bl,
                ];
                gpu.params = [angle.to_radians(), line.len() as f32, 1.0, 0.0];
                for (index, (offset, color)) in line.into_iter().enumerate() {
                    gpu.stop_offsets[index] = [offset, 0.0, 0.0, 0.0];
                    gpu.stop_colors[index] = color;
                }
                self.push(gpu)
            }
            PaintItem::Text(run) => {
                let Some(atlas) = atlas else {
                    return Ok(());
                };
                if run.color.a == 0 || run.quads.is_empty() {
                    return Ok(());
                }
                let source = self.source(atlas.width, atlas.height, atlas.rgba.as_slice())?;
                for quad in &run.quads {
                    let src = quad.src.norm();
                    let dst = self.dev(quad.dst);
                    if src.is_empty() || dst.is_empty() {
                        continue;
                    }
                    let mut gpu = GpuItem::new(KIND_TEXT, dst, run.color.to_premul_f32());
                    gpu.src = [src.x, src.y, src.w, src.h];
                    gpu.params[3] = (source + 1) as f32;
                    self.push(gpu)?;
                }
                Ok(())
            }

            PaintItem::Image(image) => {
                let bits = &image.bits;
                if bits.raster_scale > 1 {
                    return Err(GpuError::Unsupported("supersampled vector images"));
                }
                if bits.current_color.is_some() && image.tint.is_some() {
                    return Err(GpuError::Unsupported("currentColor images"));
                }
                let src = bits.raster_source(image.src).norm();
                let dst = self.dev(image.rect);
                if src.is_empty() || dst.is_empty() {
                    return Ok(());
                }
                let source = self.source(
                    bits.raster_width(),
                    bits.raster_height(),
                    bits.rgba.as_slice(),
                )?;
                let mut gpu = GpuItem::new(KIND_IMAGE, dst, [1.0; 4]);
                gpu.src = [src.x, src.y, src.w, src.h];
                gpu.params[3] = (source + 1) as f32;
                self.push(gpu)
            }
            PaintItem::PushClip(clip) => {
                self.clips.push(DeviceClip {
                    rect: self.dev(clip.rect),
                    radii: self.dev_radii(clip.radii),
                });
                if self.clips.len() > MAX_CLIPS {
                    return Err(GpuError::Unsupported("more than four nested clips"));
                }
                Ok(())
            }
            PaintItem::PopClip => self
                .clips
                .pop()
                .map(|_| ())
                .ok_or(GpuError::Unsupported("an unmatched clip pop")),
            PaintItem::PushFixed => {
                self.fixed.push(self.pinned);
                self.pinned = true;
                Ok(())
            }
            PaintItem::PopFixed => {
                self.pinned = self
                    .fixed
                    .pop()
                    .ok_or(GpuError::Unsupported("an unmatched fixed pop"))?;
                Ok(())
            }
            PaintItem::Shadow { .. }
            | PaintItem::Border { .. }
            | PaintItem::Line { .. }
            | PaintItem::TextShadow { .. }
            | PaintItem::Tile { .. }
            | PaintItem::PushOpacity(_)
            | PaintItem::PopOpacity
            | PaintItem::PushTextClip(_)
            | PaintItem::PopTextClip
            | PaintItem::PushTransform(_)
            | PaintItem::PopTransform => {
                Err(GpuError::Unsupported("group or effect paint commands"))
            }
        }
    }
}

fn next_power_of_two(value: u32) -> u32 {
    value.max(1).checked_next_power_of_two().unwrap_or(1 << 31)
}

fn pack_sources(sources: &[Source<'_>], max_dimension: u32) -> Result<PackedAtlas, GpuError> {
    let max_dimension = max_dimension.max(1);
    if sources.is_empty() {
        return Ok(PackedAtlas {
            width: 1,
            height: 1,
            rgba: vec![255, 255, 255, 255],
            placements: Vec::new(),
        });
    }
    let total_area = sources.iter().try_fold(0u64, |area, source| {
        area.checked_add(source.width as u64 * source.height as u64)
    });
    let Some(total_area) = total_area else {
        return Err(GpuError::Unsupported("an atlas size overflow"));
    };
    if total_area > MAX_ATLAS_PIXELS {
        return Err(GpuError::Unsupported("an atlas larger than the budget"));
    }
    let widest = sources.iter().map(|source| source.width).max().unwrap_or(1);
    let mut width = widest
        .max((total_area as f64).sqrt() as u32)
        .min(max_dimension);
    width = next_power_of_two(width).min(max_dimension);

    loop {
        let mut placements = vec![(0, 0); sources.len()];
        let (mut x, mut y, mut shelf_height) = (0u32, 0u32, 0u32);
        let mut failed = false;
        for (index, source) in sources.iter().enumerate() {
            if source.width > width || source.height > max_dimension {
                failed = true;
                break;
            }
            if x > 0 && x.saturating_add(source.width) > width {
                x = 0;
                y = y.saturating_add(shelf_height);
                shelf_height = 0;
            }
            if y.saturating_add(source.height) > max_dimension {
                failed = true;
                break;
            }
            placements[index] = (x, y);
            x = x.saturating_add(source.width);
            shelf_height = shelf_height.max(source.height);
        }
        let height = y.saturating_add(shelf_height);
        if !failed && height <= max_dimension {
            let len = width as usize * height as usize * 4;
            let mut rgba = vec![0; len];
            for (source, (left, top)) in sources.iter().zip(placements.iter()) {
                let row_bytes = source.width as usize * 4;
                for row in 0..source.height as usize {
                    let from = row * row_bytes;
                    let to = (((*top as usize + row) * width as usize + *left as usize) * 4)
                        .min(rgba.len());
                    rgba[to..to + row_bytes].copy_from_slice(&source.rgba[from..from + row_bytes]);
                }
            }
            return Ok(PackedAtlas {
                width,
                height,
                rgba,
                placements,
            });
        }
        if width == max_dimension {
            return Err(GpuError::Unsupported("images do not fit in one atlas"));
        }
        width = width.saturating_mul(2).min(max_dimension);
    }
}

fn prepare(
    list: &DisplayList,
    origin: Pt,
    scale: f32,
    max_dimension: u32,
) -> Result<Prepared, GpuError> {
    let mut builder = CommandBuilder::new(origin, scale);
    for item in &list.items {
        builder.item(item, list.atlas.as_deref())?;
    }
    if !builder.clips.is_empty() || !builder.fixed.is_empty() {
        return Err(GpuError::Unsupported("an unclosed paint scope"));
    }
    let atlas = pack_sources(&builder.sources, max_dimension)?;
    for item in &mut builder.items {
        if item.kind != KIND_TEXT && item.kind != KIND_IMAGE {
            continue;
        }
        let source = item.params[3] as usize;
        if source == 0 || source > atlas.placements.len() {
            return Err(GpuError::Unsupported("an invalid atlas reference"));
        }
        let (left, top) = atlas.placements[source - 1];
        item.src[0] += left as f32;
        item.src[1] += top as f32;
    }
    Ok(Prepared {
        items: builder.items,
        atlas,
    })
}

impl RenderBatch {
    fn new(
        renderer: &GpuRenderer,
        list: &DisplayList,
        origin: Pt,
        device_width: u32,
        device_height: u32,
        scale: f32,
        opaque: bool,
    ) -> Result<Self, GpuError> {
        let limits = renderer.device.limits();
        let prepared = prepare(list, origin, scale, limits.max_texture_dimension_2d)?;
        let tiled = tile_commands(&prepared.items, device_width, device_height)?;
        let item_bytes = prepared.items.len() as u64 * std::mem::size_of::<GpuItem>() as u64;
        let index_bytes = tiled.indices.len() as u64 * std::mem::size_of::<u32>() as u64;
        if item_bytes > limits.max_storage_buffer_binding_size
            || index_bytes > limits.max_storage_buffer_binding_size
            || item_bytes > limits.max_buffer_size
            || index_bytes > limits.max_buffer_size
        {
            return Err(GpuError::Unsupported(
                "too many paint commands for one buffer",
            ));
        }
        let tile_buffer_size = tiled.tiles.len() * TILE_STRIDE as usize;
        let tile_buffer = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frits GPU tile commands"),
            size: tile_buffer_size as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut tile_bytes = vec![0; tile_buffer_size];
        for (index, tile) in tiled.tiles.iter().enumerate() {
            let uniform = TileUniform {
                index_offset: tile.offset,
                index_count: tile.count,
                pad0: 0,
                pad1: 0,
            };
            let at = index * TILE_STRIDE as usize;
            let bytes = bytemuck::bytes_of(&uniform);
            tile_bytes[at..at + bytes.len()].copy_from_slice(bytes);
        }
        renderer
            .queue
            .write_buffer(&tile_buffer, 0, tile_bytes.as_slice());
        let item_buffer = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frits GPU paint commands"),
            size: (prepared.items.len().max(1) * std::mem::size_of::<GpuItem>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !prepared.items.is_empty() {
            renderer.queue.write_buffer(
                &item_buffer,
                0,
                bytemuck::cast_slice(prepared.items.as_slice()),
            );
        }
        let index_buffer = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frits GPU tile indices"),
            size: (tiled.indices.len().max(1) * std::mem::size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !tiled.indices.is_empty() {
            renderer.queue.write_buffer(
                &index_buffer,
                0,
                bytemuck::cast_slice(tiled.indices.as_slice()),
            );
        }
        let atlas = renderer.create_atlas(&prepared.atlas)?;
        let atlas_view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
        let tile_binding_size = wgpu::BufferSize::new(std::mem::size_of::<TileUniform>() as u64)
            .ok_or_else(|| GpuError::Failed("invalid tile binding size".into()))?;
        let bind_group = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frits GPU raster bindings"),
                layout: &renderer.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &tile_buffer,
                            offset: 0,
                            size: Some(tile_binding_size),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: item_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: index_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&atlas_view),
                    },
                ],
            });
        let mut backdrop = list.backdrop.to_premul_f32();
        if opaque {
            let alpha = backdrop[3];
            for channel in &mut backdrop[..3] {
                *channel = (*channel + 1.0 - alpha).min(1.0);
            }
            backdrop[3] = 1.0;
        }
        Ok(Self {
            _tile_buffer: tile_buffer,
            _item_buffer: item_buffer,
            _index_buffer: index_buffer,
            _atlas: atlas,
            _atlas_view: atlas_view,
            bind_group,
            tiled,
            backdrop,
        })
    }

    fn encode(
        &self,
        pipeline: &wgpu::RenderPipeline,
        target_view: &wgpu::TextureView,
        device_width: u32,
        device_height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), GpuError> {
        let backdrop = self.backdrop;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("frits GPU raster pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: backdrop[0] as f64,
                        g: backdrop[1] as f64,
                        b: backdrop[2] as f64,
                        a: backdrop[3] as f64,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        for (index, tile) in self.tiled.tiles.iter().enumerate() {
            if tile.count == 0 {
                continue;
            }
            let tile_x = index as u32 % self.tiled.tiles_x;
            let tile_y = index as u32 / self.tiled.tiles_x;
            let x = tile_x * TILE_SIZE;
            let y = tile_y * TILE_SIZE;
            let tile_width = TILE_SIZE.min(device_width - x);
            let tile_height = TILE_SIZE.min(device_height - y);
            let dynamic_offset = u32::try_from(index * TILE_STRIDE as usize)
                .map_err(|_| GpuError::Unsupported("too many raster tiles"))?;
            pass.set_scissor_rect(x, y, tile_width, tile_height);
            pass.set_bind_group(0, &self.bind_group, &[dynamic_offset]);
            pass.draw(0..3, 0..1);
        }
        Ok(())
    }
}

impl GpuRenderer {
    /// Render a display list into a straight-alpha RGBA frame at the requested
    /// CSS-pixel dimensions. The GPU works in premultiplied alpha; readback is
    /// converted back just like `Buf::into_frame`.
    pub fn render(
        &mut self,
        list: &DisplayList,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<Frame, GpuError> {
        let (pixels, device_width, device_height, scale) =
            self.render_raw(list, origin, width, height, scale)?;
        Ok(into_frame(
            &pixels,
            device_width,
            device_height,
            width,
            height,
            scale,
        ))
    }

    /// Render at the device resolution instead of averaging back to CSS pixels.
    /// A high-DPI view can keep its logical size separately without throwing
    /// away the detail that the GPU just rasterised.
    pub fn render_device(
        &mut self,
        list: &DisplayList,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<Frame, GpuError> {
        let (pixels, device_width, device_height, _) =
            self.render_raw(list, origin, width, height, scale)?;
        Ok(into_frame(
            &pixels,
            device_width,
            device_height,
            device_width,
            device_height,
            1.0,
        ))
    }

    fn render_raw(
        &mut self,
        list: &DisplayList,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<(Vec<u8>, u32, u32, f32), GpuError> {
        if width == 0 || height == 0 {
            return Err(GpuError::Failed("frame target has no size".into()));
        }
        let scale = if scale.is_finite() {
            scale.clamp(0.01, 16.0)
        } else {
            1.0
        };
        let device_width = ((width as f32 * scale).ceil() as u32).max(1);
        let device_height = ((height as f32 * scale).ceil() as u32).max(1);
        let limits = self.device.limits();
        if device_width > limits.max_texture_dimension_2d
            || device_height > limits.max_texture_dimension_2d
        {
            return Err(GpuError::Unsupported(
                "a frame larger than the GPU texture limit",
            ));
        }
        let batch = RenderBatch::new(
            self,
            list,
            origin,
            device_width,
            device_height,
            scale,
            false,
        )?;

        let target = self.create_target(device_width, device_height)?;
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let row_bytes = device_width as u64 * 4;
        let padded_row_bytes = (row_bytes.div_ceil(256) * 256) as u32;
        let readback_size = padded_row_bytes as u64 * device_height as u64;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frits GPU readback"),
            size: readback_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frits GPU raster encoder"),
            });
        batch.encode(
            &self.pipeline,
            &target_view,
            device_width,
            device_height,
            &mut encoder,
        )?;
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: Some(device_height),
                },
            },
            wgpu::Extent3d {
                width: device_width,
                height: device_height,
                depth_or_array_layers: 1,
            },
        );
        let submission = self.queue().submit(Some(encoder.finish()));
        let pixels = self.readback(
            &readback,
            padded_row_bytes,
            device_width,
            device_height,
            submission,
        )?;
        Ok((pixels, device_width, device_height, scale))
    }
}

impl GpuRenderer {
    #[cfg(target_vendor = "apple")]
    fn configure_metal_surface(
        &self,
        surface: &Arc<wgpu::Surface<'static>>,
        configuration: &wgpu::SurfaceConfiguration,
    ) -> Result<(), GpuError> {
        if configuration.width == 0 || configuration.height == 0 {
            return Err(GpuError::Failed("empty Metal surface configuration".into()));
        }
        let capabilities = surface.get_capabilities(self.adapter.as_ref());
        if !capabilities.formats.contains(&configuration.format)
            || !capabilities
                .present_modes
                .contains(&configuration.present_mode)
            || !capabilities.alpha_modes.contains(&configuration.alpha_mode)
            || !capabilities
                .usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        {
            return Err(GpuError::Unsupported(
                "the Metal surface does not support this frame configuration",
            ));
        }
        // wgpu 30's configure waits for idle internally and has no timeout
        // argument. The GPU worker bounds this entire operation; if the driver
        // never returns, that worker is detached rather than blocking the tab.
        self.drain_queue()?;
        surface.configure(self.device.as_ref(), configuration);
        Ok(())
    }

    #[cfg(target_vendor = "apple")]
    fn acquire_metal_texture(
        &self,
        surface: &Arc<wgpu::Surface<'static>>,
        layer: usize,
        configuration: &wgpu::SurfaceConfiguration,
    ) -> Result<wgpu::SurfaceTexture, GpuError> {
        let retry_deadline = std::time::Instant::now() + METAL_RETRY_TIMEOUT;
        loop {
            // configure() disables this property. Set it again immediately
            // before every acquisition, including off-screen layers whose
            // delegate cannot provide an NSWindow to wgpu. wgpu 30 ignores its
            // acquisition timeout on Metal, so the GPU worker bounds this call.
            prepare_metal_layer(layer);
            let current = surface.get_current_texture();
            match current {
                wgpu::CurrentSurfaceTexture::Success(texture)
                | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => return Ok(texture),
                wgpu::CurrentSurfaceTexture::Occluded => {
                    // Occlusion is temporary: use the CPU path for this frame,
                    // but leave the worker available for a later visible frame.
                    return Err(GpuError::Unsupported("Metal surface is occluded"));
                }
                wgpu::CurrentSurfaceTexture::Timeout => {
                    return Err(GpuError::Failed(
                        "Metal drawable acquisition timed out".into(),
                    ));
                }
                wgpu::CurrentSurfaceTexture::Outdated => {
                    if std::time::Instant::now() >= retry_deadline {
                        return Err(GpuError::Failed("Metal surface remained outdated".into()));
                    }
                    self.configure_metal_surface(surface, configuration)?;
                    thread::sleep(Duration::from_millis(1));
                }
                other => {
                    return Err(GpuError::Failed(format!(
                        "Metal surface is not available: {other:?}"
                    )));
                }
            }
        }
    }

    /// Present a frame directly into an existing Core Animation Metal layer.
    /// `width` and `height` are CSS pixels; `scale` is the device-pixel ratio,
    /// just as it is for [`GpuRenderer::render`]. The layer must remain alive
    /// until this renderer is dropped because the surface is cached.
    ///
    /// A timeout enforced by the engine's outer worker is not a cancellation of
    /// this call. If the driver returns late, the layer can receive a late frame;
    /// the browser keeps that layer below the CPU fallback or hidden until a
    /// matching completion authorizes it.
    #[cfg(target_vendor = "apple")]
    pub fn render_metal(
        &mut self,
        list: &DisplayList,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
        layer: usize,
    ) -> Result<(), GpuError> {
        if width == 0 || height == 0 || layer == 0 {
            return Err(GpuError::Failed("invalid Metal frame target".into()));
        }
        let scale = if scale.is_finite() {
            scale.clamp(0.01, 16.0)
        } else {
            1.0
        };
        let device_width = ((width as f32 * scale).ceil() as u32).max(1);
        let device_height = ((height as f32 * scale).ceil() as u32).max(1);
        let limits = self.device.limits();
        if device_width > limits.max_texture_dimension_2d
            || device_height > limits.max_texture_dimension_2d
        {
            return Err(GpuError::Unsupported(
                "a frame larger than the GPU texture limit",
            ));
        }
        let batch = RenderBatch::new(self, list, origin, device_width, device_height, scale, true)?;
        if self.metal_surface.is_none() || self.metal_surface_layer != layer {
            // Dropping the old surface here keeps its layer alive until wgpu
            // has released it. This runs only on the GPU worker thread.
            self.metal_surface = None;
            self.metal_configuration = None;
            let surface = unsafe {
                self.instance
                    .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
                        layer as *mut std::ffi::c_void,
                    ))
            }
            .map_err(|error| GpuError::Failed(format!("cannot create Metal surface: {error}")))?;
            self.metal_surface = Some(Arc::new(surface));
            self.metal_surface_layer = layer;
        }
        let configuration = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Bgra8Unorm,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: device_width,
            height: device_height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: Vec::new(),
        };
        let needs_configuration = self.metal_configuration.as_ref().is_none_or(|old| {
            old.width != configuration.width || old.height != configuration.height
        });
        if needs_configuration {
            let surface = self
                .metal_surface
                .as_ref()
                .ok_or_else(|| GpuError::Failed("Metal surface was not created".into()))?;
            self.configure_metal_surface(surface, &configuration)?;
            self.metal_configuration = Some(configuration.clone());
        }
        let surface = self
            .metal_surface
            .as_ref()
            .ok_or_else(|| GpuError::Failed("Metal surface was not created".into()))?;
        let surface_texture = self.acquire_metal_texture(surface, layer, &configuration)?;
        let target_view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frits Metal raster encoder"),
            });
        batch.encode(
            &self.metal_pipeline,
            &target_view,
            device_width,
            device_height,
            &mut encoder,
        )?;
        let submission = self.queue().submit(Some(encoder.finish()));
        // Do not present until submission has completed. If polling times out,
        // dropping the texture discards it instead of letting a late frame
        // overwrite the CPU fallback or a newer frame.
        self.wait_for_submission(submission)?;
        self.queue().present(surface_texture);
        Ok(())
    }

    #[cfg(not(target_vendor = "apple"))]
    pub fn render_metal(
        &mut self,
        _list: &DisplayList,
        _origin: Pt,
        _width: u32,
        _height: u32,
        _scale: f32,
        _layer: usize,
    ) -> Result<(), GpuError> {
        Err(GpuError::Unsupported("Metal layer target"))
    }

    fn create_atlas(&self, atlas: &PackedAtlas) -> Result<wgpu::Texture, GpuError> {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frits GPU glyph/image atlas"),
            size: wgpu::Extent3d {
                width: atlas.width,
                height: atlas.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &atlas.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(atlas.width * 4),
                rows_per_image: Some(atlas.height),
            },
            wgpu::Extent3d {
                width: atlas.width,
                height: atlas.height,
                depth_or_array_layers: 1,
            },
        );
        Ok(texture)
    }

    fn create_target(&self, width: u32, height: u32) -> Result<wgpu::Texture, GpuError> {
        if width == 0 || height == 0 {
            return Err(GpuError::Failed("empty GPU render target".into()));
        }
        Ok(self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frits GPU frame target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }))
    }

    fn readback(
        &self,
        buffer: &wgpu::Buffer,
        padded_row_bytes: u32,
        width: u32,
        height: u32,
        submission: wgpu::SubmissionIndex,
    ) -> Result<Vec<u8>, GpuError> {
        let (sender, receiver) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result.map_err(|error| error.to_string()));
            });
        self.wait_for_submission(submission)?;
        receiver
            .recv_timeout(GPU_TIMEOUT)
            .map_err(|error| GpuError::Failed(format!("GPU readback callback failed: {error}")))?
            .map_err(GpuError::Failed)?;
        let mut pixels = vec![0; width as usize * height as usize * 4];
        {
            let view = buffer
                .slice(..)
                .get_mapped_range()
                .map_err(|error| GpuError::Failed(format!("cannot map GPU readback: {error}")))?;
            for row in 0..height as usize {
                let from = row * padded_row_bytes as usize;
                let to = from + width as usize * 4;
                let out = row * width as usize * 4;
                pixels[out..out + width as usize * 4].copy_from_slice(&view[from..to]);
            }
        }
        buffer.unmap();
        Ok(pixels)
    }
}

fn block(c: u32, scale: f32, limit: u32) -> (u32, u32) {
    let lo = ((c as f32 * scale).floor().max(0.0) as u32).min(limit);
    let hi = (((c + 1) as f32 * scale).ceil().min(limit as f32) as u32).clamp(lo, limit);
    (lo, hi)
}

fn into_frame(
    pixels: &[u8],
    device_width: u32,
    device_height: u32,
    width: u32,
    height: u32,
    scale: f32,
) -> Frame {
    let mut rgba = vec![0; width as usize * height as usize * 4];
    for cy in 0..height {
        for cx in 0..width {
            let (x0, x1) = block(cx, scale, device_width);
            let (y0, y1) = block(cy, scale, device_height);
            let mut acc = [0.0f32; 4];
            let mut count = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let at = ((y * device_width + x) * 4) as usize;
                    for channel in 0..4 {
                        acc[channel] += pixels[at + channel] as f32 / 255.0;
                    }
                    count += 1;
                }
            }
            if count == 0 {
                continue;
            }
            let count = count as f32;
            let alpha = (acc[3] / count).clamp(0.0, 1.0);
            let byte = |value: f32| {
                let color = if alpha > 0.0 {
                    (value / count / alpha).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (color * 255.0 + 0.5) as u8
            };
            let at = ((cy * width + cx) * 4) as usize;
            rgba[at] = byte(acc[0]);
            rgba[at + 1] = byte(acc[1]);
            rgba[at + 2] = byte(acc[2]);
            rgba[at + 3] = (alpha * 255.0 + 0.5) as u8;
        }
    }
    Frame {
        width,
        height,
        rgba,
    }
}

fn tile_commands(items: &[GpuItem], width: u32, height: u32) -> Result<TiledCommands, GpuError> {
    let tiles_x = width.div_ceil(TILE_SIZE).max(1);
    let tiles_y = height.div_ceil(TILE_SIZE).max(1);
    let tile_count = (tiles_x as usize)
        .checked_mul(tiles_y as usize)
        .ok_or(GpuError::Unsupported("too many raster tiles"))?;
    let mut per_tile = vec![Vec::<u32>::new(); tile_count];
    for (item_index, item) in items.iter().enumerate() {
        let mut bounds = Rect::new(item.rect[0], item.rect[1], item.rect[2], item.rect[3]).norm();
        for clip in &item.clips[..item.clip_count as usize] {
            let clip_rect = Rect::new(clip[0], clip[1], clip[2], clip[3]).norm();
            let Some(intersection) = bounds.intersect(&clip_rect) else {
                bounds = Rect::ZERO;
                break;
            };
            bounds = intersection;
        }
        if bounds.is_empty() {
            continue;
        }
        let x0 = ((bounds.x / TILE_SIZE as f32).floor().max(0.0) as u32).min(tiles_x);
        let y0 = ((bounds.y / TILE_SIZE as f32).floor().max(0.0) as u32).min(tiles_y);
        let x1 = ((bounds.right() / TILE_SIZE as f32).ceil().max(0.0) as u32).min(tiles_x);
        let y1 = ((bounds.bottom() / TILE_SIZE as f32).ceil().max(0.0) as u32).min(tiles_y);
        for tile_y in y0..y1 {
            for tile_x in x0..x1 {
                per_tile[tile_y as usize * tiles_x as usize + tile_x as usize]
                    .push(item_index as u32);
            }
        }
    }
    let mut indices = Vec::new();
    let mut tiles = Vec::with_capacity(tile_count);
    for tile in per_tile {
        let offset = u32::try_from(indices.len())
            .map_err(|_| GpuError::Unsupported("too many tile indices"))?;
        let count = u32::try_from(tile.len())
            .map_err(|_| GpuError::Unsupported("too many commands in one tile"))?;
        indices.extend(tile);
        tiles.push(TileInfo { offset, count });
    }
    Ok(TiledCommands {
        indices,
        tiles,
        tiles_x,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_core::color::Color;
    use frits_core::paint::{
        Atlas, Clip, DisplayList, GlyphQuad, ImageBits, ImageInstance, PaintItem, TextRun,
    };
    use frits_core::style::Corners;

    fn fill(x: f32, y: f32, w: f32, h: f32, color: Color) -> PaintItem {
        PaintItem::Fill {
            rect: Rect::new(x, y, w, h),
            color,
            radii: Corners::ZERO,
        }
    }

    #[test]
    fn gpu_matches_cpu_for_ordered_fills() {
        let Ok(mut renderer) = GpuRenderer::new() else {
            eprintln!("no GPU adapter; CPU fallback remains covered by the engine tests");
            return;
        };
        let mut list = DisplayList::new();
        list.backdrop = Color::WHITE;
        list.items = vec![
            fill(0.0, 0.0, 16.0, 8.0, Color::rgb(255, 0, 0)),
            fill(4.0, 2.0, 8.0, 4.0, Color::rgb(0, 0, 255)),
        ];
        let expected = crate::raster::render_scaled(&list, Pt::ZERO, 16, 8, 1.0);
        let actual = renderer
            .render(&list, Pt::ZERO, 16, 8, 1.0)
            .expect("GPU smoke frame");
        assert_eq!(actual.width, expected.width);
        assert_eq!(actual.height, expected.height);
        assert_eq!(actual.rgba, expected.rgba);

        let expected = crate::raster::render_device(&list, Pt::ZERO, 16, 8, 2.0);
        let actual = renderer
            .render_device(&list, Pt::ZERO, 16, 8, 2.0)
            .expect("GPU device-resolution smoke frame");
        assert_eq!((actual.width, actual.height), (32, 16));
        assert_eq!(actual.width, expected.width);
        assert_eq!(actual.height, expected.height);
        let difference = expected
            .rgba
            .iter()
            .zip(actual.rgba.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(difference <= 3, "GPU device frame differs by {difference}");
    }

    #[test]
    fn effects_are_refused_instead_of_changed() {
        let mut list = DisplayList::new();
        list.items.push(PaintItem::PushOpacity(0.5));
        let error = match prepare(&list, Pt::ZERO, 1.0, 4096) {
            Err(error) => error,
            Ok(_) => panic!("opacity needs a group"),
        };
        assert!(matches!(error, GpuError::Unsupported(_)));
    }

    #[test]
    fn gpu_matches_cpu_for_supported_paint_and_scale() {
        let Ok(mut renderer) = GpuRenderer::new() else {
            return;
        };
        let atlas = Atlas::new(
            2,
            2,
            vec![
                255, 255, 255, 255, 255, 255, 255, 128, 255, 255, 255, 0, 255, 255, 255, 255,
            ],
        );
        let image = ImageBits {
            width: 2,
            height: 2,
            raster_scale: 1,
            rgba: Arc::new(vec![
                255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 255, 255, 255, 0,
            ]),
            src: String::new(),
            current_color: None,
        };
        let mut list = DisplayList::new();
        list.backdrop = Color::WHITE;
        list.atlas = Some(Arc::new(atlas));
        list.items = vec![
            PaintItem::Gradient {
                rect: Rect::new(0.0, 0.0, 16.0, 8.0),
                radii: Corners::ZERO,
                angle: 90.0,
                stops: vec![(0.0, Color::rgb(255, 0, 0)), (1.0, Color::rgb(0, 0, 255))],
            },
            PaintItem::PushClip(Clip {
                rect: Rect::new(1.0, 1.0, 14.0, 6.0),
                radii: Corners::ZERO,
            }),
            PaintItem::Fill {
                rect: Rect::new(2.0, 1.0, 5.0, 5.0),
                color: Color::rgba(0, 255, 0, 180),
                radii: Corners::all(1.0),
            },
            PaintItem::Text(TextRun {
                color: Color::rgb(255, 255, 0),
                quads: vec![GlyphQuad {
                    dst: Rect::new(8.0, 2.0, 2.0, 2.0),
                    src: Rect::new(0.0, 0.0, 2.0, 2.0),
                }],
                chars: 1,
            }),
            PaintItem::Image(ImageInstance {
                rect: Rect::new(11.0, 2.0, 2.0, 2.0),
                bits: Arc::new(image),
                src: Rect::new(0.0, 0.0, 2.0, 2.0),
                tint: None,
            }),
            PaintItem::PopClip,
        ];
        for scale in [1.0, 2.0] {
            let expected = crate::raster::render_scaled(&list, Pt::ZERO, 16, 8, scale);
            let actual = renderer
                .render(&list, Pt::ZERO, 16, 8, scale)
                .expect("GPU supported-paint frame");
            let difference = expected
                .rgba
                .iter()
                .zip(actual.rgba.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(
                difference <= 3,
                "GPU and CPU differ by {difference} at scale {scale}"
            );
        }
    }
    #[test]
    fn gpu_matches_cpu_across_tiles() {
        let Ok(mut renderer) = GpuRenderer::new() else {
            return;
        };
        let atlas = Atlas::new(1, 1, vec![255, 255, 255, 255]);
        let mut list = DisplayList::new();
        list.backdrop = Color::WHITE;
        list.atlas = Some(Arc::new(atlas));
        for index in 0..64 {
            let x = (index % 16) as f32 * 16.0;
            let y = (index / 16) as f32 * 32.0;
            list.items.push(fill(
                x,
                y,
                16.0,
                32.0,
                Color::rgb((index * 37) as u8, 80, 180),
            ));
        }
        for index in 0..256 {
            let x = (index % 32) as f32 * 8.0;
            let y = (index / 32) as f32 * 32.0 + 4.0;
            list.items.push(PaintItem::Text(TextRun {
                color: Color::rgb(20, 20, 20),
                quads: vec![GlyphQuad {
                    dst: Rect::new(x, y, 4.0, 4.0),
                    src: Rect::new(0.0, 0.0, 1.0, 1.0),
                }],
                chars: 1,
            }));
        }
        let expected = crate::raster::render_scaled(&list, Pt::ZERO, 256, 256, 1.0);
        let actual = renderer
            .render(&list, Pt::ZERO, 256, 256, 1.0)
            .expect("multi-tile GPU frame");
        let difference = expected
            .rgba
            .iter()
            .zip(actual.rgba.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(difference <= 3, "multi-tile difference was {difference}");
    }
}
