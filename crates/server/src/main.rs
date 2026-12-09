//! `featherdesk-server --config <file>`

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use featherdesk_net::{Identity, SignalListener};
use featherdesk_server::config::Config;
use featherdesk_server::github::GitHub;
use featherdesk_server::relay::Relay;
use featherdesk_server::rendezvous::serve_with;
use featherdesk_server::tcp::{TcpFront, Tunnels};
use featherdesk_server::store::Store;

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
    let store = Arc::new(Mutex::new(Store::open(&cfg.database).with_context(|| format!("cannot open {}", cfg.database.display()))?));
    let gh = github(&cfg)?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async {
        let listener = SignalListener::bind(cfg.listen, &id).with_context(|| format!("cannot listen on {}", cfg.listen))?;
        println!("fingerprint: {}", id.fingerprint());
        println!("listening on {}", listener.local_addr());
        let relay = match cfg.relay_listen {
            Some(addr) => {
                let relay = Relay::bind(addr).await.with_context(|| format!("cannot open the relay on {addr}"))?;
                println!("relay on {}", relay.local_addr());
                Some(relay)
            }
            None => None,
        };
        let tunnels = Tunnels::default();
        if cfg.tcp_fallback {
            let front = TcpFront::bind(cfg.listen, &id, listener.local_addr(), relay.clone(), tunnels.clone())
                .await
                .with_context(|| format!("cannot listen on TCP {}", cfg.listen))?;
            println!("tcp on {}", front.local_addr());
        }
        tokio::select! {
            _ = serve_with(listener, gh, store, relay, tunnels) => {}
            _ = tokio::signal::ctrl_c() => log::info!("stopping"),
        }
        Ok(())
    })
}

#[cfg(feature = "fake-github")]
fn github(_cfg: &Config) -> Result<Arc<dyn GitHub>> {
    log::warn!("FAKE GITHUB: every controller is logged in as @fake-helper. Tests only, never in public.");
    Ok(Arc::new(featherdesk_server::github::FakeGitHub))
}

#[cfg(not(feature = "fake-github"))]
fn github(cfg: &Config) -> Result<Arc<dyn GitHub>> {
    Ok(Arc::new(featherdesk_server::github::HttpGitHub::new(&cfg.github_client_id)?))
}
