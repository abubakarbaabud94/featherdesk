//! `featherdesk-server --config <file>` serves; with an admin command after
//! it (see `admin::USAGE`), it works on the database and exits.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use featherdesk_net::{Identity, SignalListener};
use featherdesk_server::admin;
use featherdesk_server::config::Config;
use featherdesk_server::github::GitHub;
use featherdesk_server::relay::Relay;
use featherdesk_server::rendezvous::serve_limited;
use featherdesk_server::tcp::{TcpFront, Tunnels};
use featherdesk_server::store::Store;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run() {
        if e.downcast_ref::<admin::UsageError>().is_some() {
            eprintln!("{e}");
            std::process::exit(2);
        }
        eprintln!("featherdesk-server: {e:#}");
        std::process::exit(1);
    }
}

/// The config file, and an admin command (empty to serve).
fn parse_args() -> Result<(String, Vec<String>)> {
    let mut config = None;
    let mut command = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => config = Some(args.next().context("--config needs a file")?),
            "-h" | "--help" => {
                println!("usage: featherdesk-server --config <file.toml>   (see docs/dev/server.example.toml)
{}", admin::USAGE);
                std::process::exit(0);
            }
            _ if a.starts_with('-') => bail!("unknown argument: {a}"),
            _ => command.push(a),
        }
    }
    Ok((config.context("missing --config <file.toml>")?, command))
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
    let (path, command) = parse_args()?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {path}"))?;
    let cfg = Config::from_toml(&text).with_context(|| format!("bad config {path}"))?;
    if !command.is_empty() {
        let store = Store::open(&cfg.database).with_context(|| format!("cannot open {}", cfg.database.display()))?;
        return admin::run(&store, &command, &mut std::io::stdout());
    }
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
        let tunnels = Tunnels::with_caps(cfg.limits.tunnels_per_ip, cfg.limits.max_tunnels);
        if cfg.tcp_fallback {
            let front = TcpFront::bind(cfg.listen, &id, listener.local_addr(), relay.clone(), tunnels.clone())
                .await
                .with_context(|| format!("cannot listen on TCP {}", cfg.listen))?;
            println!("tcp on {}", front.local_addr());
        }
        tokio::spawn(prune_daily(store.clone(), cfg.limits.log_retention_days));
        tokio::select! {
            _ = serve_limited(listener, gh, store.clone(), relay, tunnels, cfg.limits.clone()) => {}
            _ = tokio::signal::ctrl_c() => log::info!("stopping"),
        }
        Ok(())
    })
}

/// Deletes log rows and reports older than `days`, now and once a day.
async fn prune_daily(store: Arc<Mutex<Store>>, days: u32) {
    let mut every = tokio::time::interval(std::time::Duration::from_secs(86_400));
    loop {
        every.tick().await;
        let before = featherdesk_server::store::now() - i64::from(days) * 86_400;
        match store.lock().unwrap().prune(before) {
            Ok(0) => {}
            Ok(n) => log::info!("pruned {n} old log rows"),
            Err(e) => log::warn!("pruning the log: {e:#}"),
        }
    }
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
