//! Thin `#[tauri::command]` layer: validate → call the core → return a DTO.

pub mod agents;
pub mod app;
pub mod palette;
pub mod pty;
pub mod sandboxes;
pub mod workspace;
