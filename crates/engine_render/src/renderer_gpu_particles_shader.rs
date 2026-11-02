//! WGSL composition for the GPU particle pipeline. Depends only on `std` so the
//! standalone test build can include it without the renderer internals.

pub(super) fn shader() -> String {
    format!(
        "{}\n{}\n{}",
        include_str!("soft-depth.wgsl").replace("@group(3)", "@group(2)"),
        include_str!("oit-output.wgsl"),
        include_str!("gpu_particles.wgsl")
    )
}
