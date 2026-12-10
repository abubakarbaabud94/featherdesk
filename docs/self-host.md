# Running your own featherdesk server

The server introduces the two apps to each other and checks the helper's GitHub login.
It never sees screens or input: sessions are end-to-end encrypted between the apps, and
since v0.2 they do not pass through the server at all.

Everything runs over [iroh](https://github.com/n0-computer/iroh): the apps reach the
server by its **ID** (a public key), not by an address. The server needs **no public IP
and no open port**: it can run on a PC at home behind a router or CGNAT. It only has
to stay on.

It is one binary and one config file, and uses a few MB of memory.

## 1. What you need

- An always-on machine: a home PC, a small server or a VPS. Windows or Linux.
- Outgoing internet access (UDP preferred; it works over HTTPS relays when UDP is blocked).
- A GitHub account, to register an OAuth app.

No port forwarding, no domain, no certificate.

## 2. Register a GitHub OAuth app

GitHub → Settings → Developer settings → OAuth Apps → **New OAuth App**. Any homepage
and callback URL will do; they are not used. Tick **Enable Device Flow**, then copy the
**Client ID**. No client secret is needed: do not create one.

## 3. Get the server

**Windows:** `featherdesk-server.exe` is in the release zip.

**Linux** (Debian or Ubuntu shown):

```sh
sudo apt install build-essential curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
git clone https://github.com/abubakarbaabud94/featherdesk
cd featherdesk
cargo build --release -p featherdesk-server
```

The binary is `target/release/featherdesk-server`. The C compiler is needed for the
SQLite library built into it. The Linux build is documented but has not yet been tried
on a real machine. If it fails, please open an issue.

## 4. Configure

Copy `server.example.toml` (in the zip, or `docs/dev/` in the repository) to
`featherdesk-server.toml` next to the server and set at least:

```toml
secret_key_file = "featherdesk-server.key"
database = "featherdesk.db"
github_client_id = "<your Client ID>"
```

Relative paths (`secret_key_file`, `database`) are taken from the folder of the config
file, not from where the server was started, so a service or scheduled task finds the
same key. If the key file is missing, the server creates a new one and says so on its
first line of output: that is a **new server ID**.

Other keys, all optional:

| Key | Default | What it does |
|---|---|---|
| `relays` | n0's public relays | relay URLs for apps that cannot reach each other directly; `[]` for none |
| `address_lookup` | `true` | publish the server's address so apps find it by its ID alone |
| `bind` | any address, random port | the server's socket, e.g. `"0.0.0.0:7000"` |

The `[limits]` table sets the safeguards for a public server: minimum GitHub account
age, requests per account per day and sign-ins per hour. The defaults suit most servers.
Each one is explained in `docs/dev/admin.md`. Note that the apps' iroh IDs are new on
every run, so the per-app sign-in limit only slows one run: one script making new IDs
can use up `logins_per_hour` for everyone until the hour passes.

On Linux, as a service user:

```sh
sudo useradd --system --home /var/lib/featherdesk --create-home featherdesk
sudo cp target/release/featherdesk-server /usr/local/bin/
sudo cp docs/dev/server.example.toml /etc/featherdesk-server.toml
```

with `secret_key_file = "/var/lib/featherdesk/featherdesk-server.key"` and
`database = "/var/lib/featherdesk/featherdesk.db"` in `/etc/featherdesk-server.toml`.

## 5. The server's ID

On its first start the server creates `secret_key_file` and prints:

```
server id: 3b6a27bc…(64 hex digits)
listening on 192.168.1.20:51820, [::]:51821
```

The ID is what the apps are built with: it both finds the server and proves it is
yours, so nobody can pose as it. **Keep the key file private and back it up.** If it is
lost or replaced, the ID changes and every copy of the apps you handed out stops
connecting. The port in "listening on" is random unless you set `bind`; it does not
need to be open.

## 6. Keep it running

**Windows:** run `featherdesk-server.exe --config featherdesk-server.toml`, for example
from Task Scheduler "At startup", or leave a console open.

**Linux (systemd):** `/etc/systemd/system/featherdesk-server.service`:

```ini
[Unit]
Description=featherdesk server
After=network-online.target
Wants=network-online.target

[Service]
User=featherdesk
ExecStart=/usr/local/bin/featherdesk-server --config /etc/featherdesk-server.toml
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now featherdesk-server
journalctl -u featherdesk-server | grep "server id"
```

## 7. Build the apps for your server

On a Windows PC with Rust installed, in a clone of the repository:

```powershell
.\scripts\release.ps1 -Server <the server id>
```

With your own relays, add `-Relays https://relay.example.org` (comma-separated for
several). This writes `dist\featherdesk-<version>-windows-x64.zip`, with these copies
built for your server:
- `featherdesk-client.exe` for the people you help;
- `featherdesk.exe` for helpers.

Both find your server on their own when double-clicked.

Checksums:
- `SHA256SUMS.txt` inside the zip lists each file's checksum.
- `featherdesk-<version>-SHA256SUMS.txt` next to the zip lists the zip's checksum and
  the same file checksums.

Publish that second file somewhere other than the zip, for example in the release notes,
so people can check their download against it.

## 8. Relays

When the two PCs cannot reach each other directly (both behind strict NATs, or UDP
blocked), the session goes through a relay. The relay sees only encrypted packets.

By default the apps and the server use n0's public relays. n0 describes them as
suitable for development and testing, and they are rate-limited: fine for helping a
friend now and then, not for a service many people rely on. For that, run your own
relay ([iroh-relay](https://github.com/n0-computer/iroh/tree/main/iroh-relay), which
does need a public address and a certificate) and list it in both places:

- `relays = ["https://relay.example.org"]` in the server config;
- `-Relays https://relay.example.org` when building the apps.

## 9. Administration

Reports, the metadata log, blocking an account and every limit are covered in
`docs/dev/admin.md`. The admin commands run on the server machine:

```sh
sudo -u featherdesk featherdesk-server --config /etc/featherdesk-server.toml reports
```

## 10. Updating

Stop the server, replace the binary, start it again. The database and the key file
stay, so the ID and the apps keep working. When a new version changes the protocol,
rebuild the apps as well (step 7) and hand out both new copies together:
- an app whose protocol differs from the server's is refused when it connects;
- a helper and a person whose apps are from different versions get as far as **Allow**,
  and then the session fails.

### From v0.1

v0.2 replaces the network layer, so:
- the config keys `listen`, `identity_file`, `relay_listen`, `tcp_fallback` and the
  limits `relay_minutes_per_day`, `logins_per_ip_per_hour`, `tunnels_per_ip`,
  `max_tunnels` are removed: the server refuses to start with them and names the key.
  Delete them and add `secret_key_file`;
- the old `server.pem` and its fingerprint are no longer used; the server gets a new ID;
- v0.1 apps cannot connect to a v0.2 server: build and hand out new apps (step 7);
- the database is kept and upgraded in place (users, logins, reports and the log stay).
- the ports you opened for v0.1 can be closed.
