mod accounts;
mod agent;
mod config;
mod gui;
mod patch;

use agent::Backend;
use anyhow::{bail, Result};
use std::path::PathBuf;

const HELP: &str = "Servo — a servo-styled coding assistant (plugin for Nano.AI)

USAGE: servo [PROJECT_DIR] [--backend claude|kilo|opencode|copilot|anaconda]

Config: ~/.config/servo-ai/config.toml";

fn main() -> Result<()> {
    let cfg = config::Config::load()?;
    let mut project: Option<PathBuf> = None;
    let mut backend: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--backend" | "-b" => backend = args.next(),
            _ if project.is_none() => project = Some(PathBuf::from(a)),
            _ => bail!("unexpected argument \"{a}\"\n\n{HELP}"),
        }
    }
    let id = backend
        .or_else(|| cfg.backend.clone())
        .unwrap_or_else(|| "claude".into());
    let backend =
        Backend::from_id(&id).ok_or_else(|| anyhow::anyhow!("unknown backend \"{id}\""))?;
    let project = match project {
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    gui::run(cfg, project, backend)
}
