//! `featherdesk-server --config <file>` serves; with an admin command after
//! it (see `admin::USAGE`), it works on the database and exits.

use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use featherdesk_net::{NetConfig, RelayUrl, Relays, SignalListener};
use featherdesk_server::admin;
use featherdesk_server::config::Config;
use featherdesk_server::github::GitHub;
use featherdesk_server::key::load_or_create_key;
use featherdesk_server::rendezvous::serve_limited;
use featherdesk_server::store::Store;

fn main() {
    env_logger::Builder::new().parse_filters(featherdesk_net::LOG_FILTER).parse_env("RUST_LOG").init();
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

/// The network settings of the config.
fn net_config(cfg: &Config) -> Result<NetConfig> {
    let relays = match &cfg.relays {
        None => Relays::N0,
        Some(list) if list.is_empty() => Relays::Off,
        Some(list) => Relays::Custom(
            list.iter().map(|u| u.parse::<RelayUrl>().with_context(|| format!("bad relay URL {u}"))).collect::<Result<Vec<_>>>()?,
        ),
    };
    Ok(NetConfig { relays, lookup: cfg.address_lookup, bind: cfg.bind, ..NetConfig::default() })
}

fn run() -> Result<()> {
    let (path, command) = parse_args()?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {path}"))?;
    let dir = std::path::Path::new(&path).parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let cfg = Config::from_toml(&text).with_context(|| format!("bad config {path}"))?.anchored(&dir);
    if !command.is_empty() {
        let store = Store::open(&cfg.database).with_context(|| format!("cannot open {}", cfg.database.display()))?;
        return admin::run(&store, &command, &mut std::io::stdout());
    }
    let key = load_or_create_key(&cfg.secret_key_file)?;
    let net = net_config(&cfg)?;
    let store = Arc::new(Mutex::new(Store::open(&cfg.database).with_context(|| format!("cannot open {}", cfg.database.display()))?));
    let gh = github(&cfg)?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async {
        let listener = SignalListener::bind(key, &net).await.context("cannot start the server's iroh endpoint")?;
        println!("server id: {}", listener.id());
        let addrs: Vec<String> = listener.local_addrs().iter().map(|a| a.to_string()).collect();
        println!("listening on {}", addrs.join(", "));
        if net.relays != Relays::Off {
            listener.ready().await;
        }
        tokio::spawn(prune_daily(store.clone(), cfg.limits.log_retention_days));
        tokio::select! {
            _ = serve_limited(listener, gh, store.clone(), cfg.limits.clone()) => {}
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
