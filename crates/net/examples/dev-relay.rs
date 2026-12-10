//! A relay for tests on one PC, over plain HTTP (no certificate needed):
//! `cargo run -p featherdesk-net --example dev-relay`. Prints
//! `relay: http://127.0.0.1:<port>/` and runs until stopped. Never for real use.

use iroh_relay::server::{RelayConfig, Server, ServerConfig};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut cfg = ServerConfig::default();
    cfg.relay = Some(RelayConfig::new(std::net::SocketAddr::from(([127, 0, 0, 1], 0))));
    let server = Server::spawn(cfg).await.expect("cannot start the relay");
    println!("relay: http://{}/", server.http_addr().expect("http address"));
    let _ = tokio::signal::ctrl_c().await;
    drop(server);
}
