//! Domain contracts and the agent loop for Jiguang.
//!
//! The core drives models and tools through its own interfaces. Platform
//! implementations and any external I/O stay behind those interfaces.

pub mod completion;
pub mod context;
pub mod event;
pub mod memory;
pub mod model;
pub mod model_policy;
pub mod ports;
pub mod profile;
pub mod run;
pub mod solution;
pub mod task;
pub mod tool_specs;
pub mod tool_validation;
