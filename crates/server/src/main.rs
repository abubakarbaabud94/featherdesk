//! `featherdesk-server --config <file>`

use std::path::Path;

use anyhow::{Context, Result, bail};
use featherdesk_net::Identity;
use featherdesk_server::config::Config;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run() {
        eprintln!("featherdesk-server: {e:#}");
        std::process::exit(1);
    }
}

fn parse_args() -> Result<String> {
    let mut config = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => config = Some(args.next().context("--config needs a file")?),
            "-h" | "--help" => {
                println!("usage: featherdesk-server --config <file.toml>   (see docs/dev/server.example.toml)");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    config.context("missing --config <file.toml>")
}

/// Loads the server identity, creating it on first start.
fn load_identity(path: &Path) -> Result<Identity> {
    if path.exists() {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        return Ok(Identity::from_pem(&text)?);
    }
    let id = Identity::generate();
    std::fs::write(path, id.to_pem()).with_context(|| format!("cannot write {}", path.display()))?;
    log::info!("created a new server identity in {}", path.display());
    Ok(id)
}

fn run() -> Result<()> {
    let path = parse_args()?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {path}"))?;
    let cfg = Config::from_toml(&text).with_context(|| format!("bad config {path}"))?;
    let id = load_identity(&cfg.identity_file)?;
    println!("fingerprint: {}", id.fingerprint());
    Ok(())
}
