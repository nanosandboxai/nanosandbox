//! Slash command execution-side glue.
//!
//! Parsing, the help table and completion live in the FFI-free
//! [`nanosb_commands`] crate (shared with the desktop command palette) and are
//! re-exported here so TUI code is unchanged.

pub use nanosb_commands::{
    autocomplete, complete, format_help, format_supported_agents, parse, parse_command,
    parse_command_verbose, parse_command_with_icons, Command, CommandHelpEntry, Completion,
    CompletionCtx, ParseResult, HELP_ENTRIES, THEME_NAMES,
};
