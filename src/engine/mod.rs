//! Theme engine, vendored from `thm` so DeskBuddy applies themes in-process.
//! The config safety contract lives in `edit.rs`. See docs/superpowers/specs/.

pub mod color;
pub mod extract;
pub mod state;
pub mod edit;
pub mod hooks;
