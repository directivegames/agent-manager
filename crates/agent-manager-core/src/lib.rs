//! Agent Manager's logic and storage. No UI code and no GPUI dependency:
//! everything that can be tested without a window lives here.

pub mod agent_info;
pub mod antigravity;
pub mod claude;
pub mod cleanup;
pub mod clipboard;
pub mod codex;
pub mod cursor;
pub mod edit;
pub mod gemini;
pub mod image;
pub mod sessions;
pub mod settings;
pub mod shared;
pub mod skill_updates;
pub mod tokens;
pub mod trash;
pub mod tree;
pub mod usage;

use std::path::PathBuf;

/// The folder Agent Manager keeps its files in. `AGENT_MANAGER_HOME` overrides
/// it, so tests and smoke tests do not touch the user's own files.
pub fn data_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("AGENT_MANAGER_HOME") {
        return PathBuf::from(home);
    }
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("agent-manager")
}
