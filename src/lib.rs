//! Kernel: understand a codebase before you change it.
//!
//! The CLI (`src/main.rs`) is a thin shell over this library, so the same
//! engine can later serve the MCP server and the GitHub Action.

pub mod git;
pub mod graph;
pub mod impact;
pub mod index;
pub mod mcp;
pub mod parse;
pub mod project;
pub mod query;
pub mod resolve;
pub mod scan;
pub mod symbols;
pub mod walk;
