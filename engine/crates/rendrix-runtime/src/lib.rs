//! Native application sessions and window presentation.

#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub mod gamepad;
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
pub mod desktop_native;
#[cfg(not(target_arch = "wasm32"))]
pub mod present;
#[cfg(not(target_arch = "wasm32"))]
pub mod headless_native;
pub mod reload;
#[cfg(target_os = "ios")]
pub mod ios;
pub mod devtools;
pub mod inspector;
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub mod devtools_protocol;
pub mod rendering;
pub mod session;
pub mod shell;
pub mod spec;
#[cfg(not(target_arch = "wasm32"))]
pub mod window;

pub use session::Session;
