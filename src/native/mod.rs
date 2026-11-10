//! Native code: loops whose body is only typed number instructions run as arm64
//! machine code on macOS. Everywhere else the interpreter runs everything.

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[cfg_attr(not(test), allow(dead_code))]
mod arm64;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[cfg_attr(not(test), allow(dead_code))]
mod mem;
