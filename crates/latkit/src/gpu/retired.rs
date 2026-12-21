//! The GPU memory latkit holds, and what it no longer needs. Every buffer and texture is made
//! here and counted as held until it is destroyed, so [`Retired::held`] is what latkit has on the
//! GPU, whatever holds it.
//!
//! In a browser, a dropped buffer or texture keeps its memory
//! until JavaScript collects the object, which a page whose work runs in wasm may not do for a long
//! time. So every buffer and texture latkit replaces, or stops using, is retired here, and in a
//! page destroyed once no command still being recorded can use it: after the page's animation
//! frame submits its work, or between frames. Work already submitted still completes. Destroying it
//! sooner would invalidate commands still being recorded. Natively, a retired buffer or texture is
//! dropped at once, and wgpu frees it once no command that uses it remains.
//!
//! A small upload or parameter buffer that no pass reads any more rests here instead. In a page it
//! is handed out again from the same point on, to be rewritten, so parameters that change every
//! frame create and destroy nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_arch = "wasm32")]
use std::sync::{Mutex, PoisonError};

use super::work::{Count, Counters};

/// A buffer or texture latkit no longer needs.
pub(crate) enum Gone {
    Buffer(wgpu::Buffer),
    Texture(wgpu::Texture),
}

impl Gone {
    /// The bytes it holds on the GPU.
    fn bytes(&self) -> u64 {
        match self {
            Gone::Buffer(buffer) => buffer.size(),
            Gone::Texture(texture) => texture_bytes(texture),
        }
    }
}

/// The bytes `texture` holds on the GPU: every texel of every level and sample.
fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    let texel = u64::from(texture.format().block_copy_size(None).unwrap_or(4)) * u64::from(texture.sample_count());
    (0..texture.mip_level_count())
        .map(|level| {
            let size = texture.size().mip_level_size(level, texture.dimension());
            u64::from(size.width) * u64::from(size.height) * u64::from(size.depth_or_array_layers) * texel
        })
        .sum()
}

impl From<wgpu::Buffer> for Gone {
    fn from(buffer: wgpu::Buffer) -> Gone {
        Gone::Buffer(buffer)
    }
}

impl From<wgpu::Texture> for Gone {
    fn from(texture: wgpu::Texture) -> Gone {
        Gone::Texture(texture)
    }
}

/// The bytes held, and the buffers and textures retired, in a page until they are destroyed. Cheap
/// to clone: clones share one count and one list.
#[derive(Clone)]
pub(crate) struct Retired {
    /// Bytes of every buffer and texture made and not destroyed.
    held: Arc<AtomicU64>,
    #[cfg(target_arch = "wasm32")]
    waiting: Arc<Mutex<Waiting>>,
    counters: Arc<Counters>,
}

/// What a page holds until no command still being recorded can use it.
#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct Waiting {
    gone: Vec<Gone>,
    /// Upload and parameter buffers rested since the last [`Retired::destroy`].
    resting: Vec<wgpu::Buffer>,
    /// Upload and parameter buffers free to rewrite.
    free: Vec<wgpu::Buffer>,
}

/// At most 64 KiB free to rewrite, shared by pass parameters and small ordered uploads.
#[cfg(target_arch = "wasm32")]
const MAX_REUSE_BYTES: u64 = 512;
#[cfg(target_arch = "wasm32")]
const FREE: usize = 128;

impl Retired {
    pub(crate) fn new(counters: Arc<Counters>) -> Retired {
        #[cfg(target_arch = "wasm32")]
        #[expect(clippy::arc_with_non_send_sync, reason = "WebGL objects stay on the page's single thread")]
        let waiting = Arc::new(Mutex::new(Waiting::default()));
        Retired {
            held: Arc::default(),
            #[cfg(target_arch = "wasm32")]
            waiting,
            counters,
        }
    }

    /// The bytes latkit holds on the GPU: every buffer and texture made and not destroyed.
    pub(crate) fn held(&self) -> u64 {
        self.held.load(Ordering::Relaxed)
    }

    /// Counts `bytes` made on the GPU as held.
    pub(crate) fn hold(&self, bytes: u64) {
        self.held.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Counts `bytes` as destroyed, and no longer held.
    fn destroyed(&self, bytes: u64) {
        self.counters.add(Count::Destroyed, bytes);
        let _ = self.held.try_update(Ordering::Relaxed, Ordering::Relaxed, |held| Some(held.saturating_sub(bytes)));
    }

    /// Makes a texture, counted as held.
    #[expect(clippy::disallowed_methods, reason = "the counted creation")]
    pub(crate) fn texture(&self, device: &wgpu::Device, desc: &wgpu::TextureDescriptor<'_>) -> wgpu::Texture {
        let texture = device.create_texture(desc);
        self.hold(texture_bytes(&texture));
        texture
    }

    /// Makes a texture that is an array whatever its layer count, counted as held. A browser picks
    /// a texture's target from its descriptor, which has none for an array of one layer.
    #[cfg_attr(not(target_arch = "wasm32"), expect(clippy::disallowed_methods, reason = "the counted creation"))]
    pub(crate) fn array_texture(&self, device: &wgpu::Device, desc: &wgpu::TextureDescriptor<'_>) -> wgpu::Texture {
        #[cfg(target_arch = "wasm32")]
        let texture = super::gl::array_texture(device, desc);
        #[cfg(not(target_arch = "wasm32"))]
        let texture = device.create_texture(desc);
        self.hold(texture_bytes(&texture));
        texture
    }

    /// Makes a buffer, counted as held.
    #[expect(clippy::disallowed_methods, reason = "the counted creation")]
    pub(crate) fn buffer(&self, device: &wgpu::Device, desc: &wgpu::BufferDescriptor<'_>) -> wgpu::Buffer {
        let buffer = device.create_buffer(desc);
        self.hold(buffer.size());
        buffer
    }

    /// Makes a buffer holding `bytes`, counted as held.
    #[expect(clippy::disallowed_methods, reason = "the counted creation")]
    pub(crate) fn buffer_of(
        &self,
        device: &wgpu::Device,
        label: &str,
        bytes: &[u8],
        usage: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        let buffer =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytes, usage });
        self.hold(buffer.size());
        buffer
    }

    /// Retires `gone`: in a page, to be destroyed once no command still being recorded can use it,
    /// and natively, dropped now. Either way it counts as destroyed.
    pub(crate) fn retire(&self, gone: impl Into<Gone>) {
        let gone = gone.into();
        #[cfg(target_arch = "wasm32")]
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner).gone.push(gone);
        #[cfg(not(target_arch = "wasm32"))]
        self.destroyed(gone.bytes());
    }

    /// Rests `buffer`, a small upload or parameter buffer no later pass reads. In a page,
    /// [`rested`](Retired::rested) hands it out again once no command still being recorded can
    /// read it. Natively it is retired.
    pub(crate) fn rest(&self, buffer: wgpu::Buffer) {
        #[cfg(target_arch = "wasm32")]
        if buffer.size() <= MAX_REUSE_BYTES {
            self.waiting.lock().unwrap_or_else(PoisonError::into_inner).resting.push(buffer);
            return;
        }
        self.retire(buffer);
    }

    /// A rested buffer of `bytes` bytes that no command can still read, to rewrite. `None` when
    /// there is none, and natively.
    #[cfg_attr(not(target_arch = "wasm32"), expect(clippy::unused_self, reason = "a page keeps them"))]
    pub(crate) fn rested(&self, bytes: u64, usage: wgpu::BufferUsages) -> Option<wgpu::Buffer> {
        #[cfg(target_arch = "wasm32")]
        {
            if bytes > MAX_REUSE_BYTES {
                return None;
            }
            let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let at = waiting.free.iter().position(|buffer| buffer.size() == bytes && buffer.usage() == usage)?;
            Some(waiting.free.swap_remove(at))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (bytes, usage);
            None
        }
    }

    /// Destroys everything retired, counted as destroyed, and frees the buffers rested to be
    /// rewritten. Call it only where no command still being recorded can use them: after the
    /// page's animation frame submits its work, or between frames.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn destroy(&self) {
        let gone = {
            let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let resting = std::mem::take(&mut waiting.resting);
            waiting.free.extend(resting);
            let over = waiting.free.len().saturating_sub(FREE);
            let mut gone = std::mem::take(&mut waiting.gone);
            gone.extend(waiting.free.drain(..over).map(Gone::Buffer));
            gone
        };
        if gone.is_empty() {
            return;
        }
        let mut bytes = 0;
        for gone in gone {
            bytes += gone.bytes();
            match gone {
                Gone::Buffer(buffer) => buffer.destroy(),
                Gone::Texture(texture) => texture.destroy(),
            }
        }
        self.destroyed(bytes);
    }
}
