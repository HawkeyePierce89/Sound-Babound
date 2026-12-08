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
// The view's painted widgets take these up (Task 6 on); until then only
// the tests and the device block read most of them.
#[cfg_attr(not(test), allow(dead_code))]
pub mod style;
// The theme uses the colours and the type scale; the painted widgets take
// up the radii and the captions' spacing (Task 6 on), and only the tests
// read the contrast helpers.
#[cfg_attr(not(test), allow(dead_code))]
pub mod tokens;
pub mod view;
