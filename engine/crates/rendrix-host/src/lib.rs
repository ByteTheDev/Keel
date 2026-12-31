//! What an application sees of the engine: a view turned into a document, input turned into
//! events, and operations on canvases, 3D scenes, the GPU, media, windows and the desktop.
//!
//! [`App`] is the entry point. It has no language in it: `rendrix-keel` connects it to Keel.

pub mod a11y;
pub mod app;
pub mod canvas_ops;
pub mod desktop;
pub mod events;
pub mod forms;
pub mod host;
mod lifetime;
pub mod media;
pub mod presets;
pub mod scene3d;
pub mod shaders;
mod toplayer;
pub mod tree;
pub mod val;
pub mod video_pipeline;
pub mod webgpu;

pub use app::{App, TickInfo};
pub use events::{Delivery, EventData, Listener, Signal, Signals};
pub use host::{Clipboard, DialogOptions, GamepadState, Host, MemoryClipboard, WindowCommand};
pub use media::{MediaClock, MediaOutput};
pub use shaders::{ShaderSpec, Uniform};
pub use tree::{Drawing, VNode};
pub use val::Val;

#[cfg(test)]
mod tests;
