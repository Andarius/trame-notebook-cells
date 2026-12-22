// The plugin as its own program; composed into Trame, `mod.rs` is used alone.
mod plugins {
    pub(crate) use trame_plugin as api;
}
#[path = "mod.rs"]
mod plugin;

fn main() -> std::process::ExitCode {
    trame_plugin::serve(&plugin::PLUGIN)
}
