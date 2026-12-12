//! Terminal UI for multi-agent sandbox interaction.

pub mod app;
pub mod commands;
pub mod event;
pub mod frame_pacer;
pub mod grid;
pub mod host_capacity;
pub mod renderer;
pub mod run;
pub mod terminal;
pub mod tests;
pub mod text_input;
pub mod theme;
pub mod upload;
pub mod validation;

#[cfg(test)]
mod latency_test;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod vm_test;
