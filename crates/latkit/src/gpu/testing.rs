//! Device setup shared by the private GPU tests and the public renderer suite.

use super::Gpu;

#[track_caller]
pub(crate) fn gpu() -> Gpu {
    pollster::block_on(Gpu::new()).expect("GPU tests require a graphics adapter")
}
