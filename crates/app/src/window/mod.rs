//! The main window. Only the view (the `view/` module) knows the UI
//! library and only the painter knows OpenGL; the model, the layout, the
//! design tokens, the style decisions, the key mapping and the auditions
//! are plain Rust.

pub mod audition;
pub mod device_block;
pub mod keys;
pub mod layout;
pub mod model;
pub mod painter;
pub mod report;
pub mod style;
pub mod tokens;
pub mod view;
