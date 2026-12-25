//! Kernel: understand a codebase before you change it.
//!
//! The CLI (`src/main.rs`) is a thin shell over this library, so the same
//! engine can later serve the MCP server and the GitHub Action.

pub mod walk;
