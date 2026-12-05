//! `keepers analyse <dir>`: the whole pipeline in one command. It takes the same settings as
//! `keepers cull` and prints the same `keepers.cull/1` document; each stage reuses its cache, so
//! analysing a folder again is quick.

use keepers_core::error::{ErrorDocument, ExitCode};

use super::cull::{self, CullArgs};
use super::scan::Context;

/// Runs the command exactly as `keepers cull`.
pub fn run(
    args: &CullArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    cull::run(args, json, ctx)
}
