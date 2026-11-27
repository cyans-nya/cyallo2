//! The Cyallo extension for Zed. It adds the language and starts the
//! `cyallo lsp` language server, whose semantic tokens do the highlighting.

use zed_extension_api::{self as zed, LanguageServerId, Result};

/// The binary that Zed looks for on the `PATH`.
const SERVER_BINARY: &str = "cyallo";

/// The argument that makes the binary run as a language server.
const SERVER_ARGUMENT: &str = "lsp";

struct CyalloExtension;

impl zed::Extension for CyalloExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        // The Zed API reports errors as text, so this one is a string.
        let command = worktree.which(SERVER_BINARY).ok_or_else(|| {
            format!("`{SERVER_BINARY}` is not on the PATH; run `cargo install --path .` in the Cyallo repository")
        })?;
        Ok(zed::Command {
            command,
            args: vec![SERVER_ARGUMENT.to_owned()],
            env: Vec::new(),
        })
    }
}

zed::register_extension!(CyalloExtension);
