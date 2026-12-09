# Running your own featherdesk server

The server introduces the two apps to each other, checks the helper's GitHub login,
and relays a session when the two PCs cannot reach each other directly. It never sees
screens or input: sessions are end-to-end encrypted between the apps.

It is one binary and one config file. A small VPS is enough: the server uses about
1–2 MB of memory.

## 1. What you need

- A VPS (or any always-on machine) with a **public IPv4 address**. featherdesk v1 is
  IPv4 only.
- These ports open in the firewall (and in the provider's panel, if it has one):

  | Port | Protocol | What for |
  |---|---|---|
  | 443 | UDP | the apps' link to the server (QUIC) |
  | 443 | TCP | the same, for networks that block UDP |
  | 47101 | UDP | the relay, when the two PCs cannot connect directly |

- A GitHub account, to register an OAuth app.

## 2. Register a GitHub OAuth app

GitHub → Settings → Developer settings → OAuth Apps → **New OAuth App**. Any homepage
and callback URL will do; they are not used. Tick **Enable Device Flow**, then copy the
**Client ID**. No client secret is needed: do not create one.

## 3. Build the server

On a Linux VPS (Debian or Ubuntu shown):

```sh
sudo apt install build-essential curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
git clone <the featherdesk repository URL> featherdesk
cd featherdesk
cargo build --release -p featherdesk-server
```

The binary is `target/release/featherdesk-server`. The C compiler is needed for the
SQLite library built into it. On Windows, `featherdesk-server.exe` is in the release zip.

The Linux build is documented but has not yet been tried on a real VPS. If it fails,
please open an issue.

## 4. Configure

```sh
sudo useradd --system --home /var/lib/featherdesk --create-home featherdesk
sudo cp target/release/featherdesk-server /usr/local/bin/
sudo cp docs/dev/server.example.toml /etc/featherdesk-server.toml
```

In `/etc/featherdesk-server.toml`, set:

```toml
listen = "0.0.0.0:443"
identity_file = "/var/lib/featherdesk/server.pem"
database = "/var/lib/featherdesk/featherdesk.db"
github_client_id = "<your Client ID>"
relay_listen = "0.0.0.0:47101"
tcp_fallback = true
```

The `[limits]` table sets the safeguards for a public server: minimum GitHub account
age, requests and relay minutes per account per day, and more. The defaults suit most
servers. Each one is explained in `docs/dev/admin.md`.

## 5. The server's identity

On its first start the server creates `identity_file` and prints:

```
fingerprint: 3f9a…(64 hex digits)
```

The apps pin this fingerprint, so nobody can pose as your server. **Keep the identity
file and back it up.** If it is lost or replaced, the fingerprint changes and every copy
of the apps you handed out stops connecting.

## 6. Run it as a service (systemd)

`/etc/systemd/system/featherdesk-server.service`:

```ini
[Unit]
Description=featherdesk server
After=network-online.target
Wants=network-online.target

[Service]
User=featherdesk
ExecStart=/usr/local/bin/featherdesk-server --config /etc/featherdesk-server.toml
Restart=on-failure
AmbientCapabilities=CAP_NET_BIND_SERVICE

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now featherdesk-server
journalctl -u featherdesk-server | grep fingerprint
```

`CAP_NET_BIND_SERVICE` lets the server use port 443 without running as root.

## 7. Build the apps for your server

On a Windows PC with Rust installed, in a clone of the repository:

```powershell
.\scripts\release.ps1 -Server your.server.example:443 -Fingerprint <the 64 hex digits>
```

This writes `dist\featherdesk-<version>-windows-x64.zip`, with these copies built for
your server:
- `featherdesk-client.exe` for the people you help;
- `featherdesk.exe` for helpers.

Both find your server on their own when double-clicked. A host name works as well as
an IP address. `SHA256SUMS.txt` lists each file's checksum.

## 8. Administration

Reports, the metadata log, blocking an account and every limit are covered in
`docs/dev/admin.md`. The admin commands run on the server machine:

```sh
sudo -u featherdesk featherdesk-server --config /etc/featherdesk-server.toml reports
```

## 9. Updating

```sh
git pull
cargo build --release -p featherdesk-server
sudo systemctl stop featherdesk-server
sudo cp target/release/featherdesk-server /usr/local/bin/
sudo systemctl start featherdesk-server
```

The database and the identity file stay, so the apps keep working. When a new version
changes the protocol, rebuild the apps as well (step 7). Apps and server of different
versions refuse to talk to each other.
