# Running a server: limits, the log and the admin CLI (Plan 6)

The server keeps a small record so that a person who runs a public server can see
abuse and stop it. Everything below lives in the server's SQLite database
(`database` in `featherdesk-server.toml`).

## What is logged

One row per request that reached a client (`sessions` table):

- the controller's GitHub id, and when the request ended;
- how it ended: `allowed`, `denied`, `reported`, `wrong code`, `cancelled` or
  `client left`;
- for an allowed session: how long it ran, its path (`direct`, `relay` or
  `tcp relay`) and how many bytes went through the relay.

Never the content: screens, input and the session code stay end-to-end encrypted
between the two PCs and are never seen by the server. The client's IP address is not
logged either. A request the server refuses (see below) is not logged.

Reports (`reports` table) keep the reported GitHub id, the reporter's IP address and
the time.

**Retention:** rows and reports older than `log_retention_days` (90) are deleted when
the server starts and once a day after that.

## Limits

In a `[limits]` table of the config; every key is optional:

| Key | Default | What it does |
|---|---|---|
| `min_account_age_days` | 30 | GitHub accounts younger than this cannot sign in |
| `requests_per_day` | 50 | requests one account may send in 24 hours |
| `relay_minutes_per_day` | 120 | relayed minutes one account may use in 24 hours; after that, sessions go direct or fail |
| `logins_per_ip_per_hour` | 10 | sign-ins started from one IP address in an hour |
| `tunnels_per_ip` | 32 | open TCP tunnels from one IP address |
| `max_tunnels` | 1000 | open TCP tunnels in all |
| `log_retention_days` | 90 | days the log and the reports are kept |

"24 hours" and "an hour" are rolling windows. Requests still waiting for an answer
count toward `requests_per_day`. The relay budget is checked when a session is
allowed, counting the minutes of the account's relayed sessions still running; an
account may also have at most 2 relayed sessions running at once. A session that was
given the relay keeps it until it ends, even past the budget. A refused controller is told why, for
example "you have reached this server's limit of 50 requests in 24 hours; try again
later". The person being helped never sees a refused request.

## The admin CLI

Run on the server machine, with the same config file the server uses; it works while
the server runs. Whoever can run it there is the admin.

```powershell
featherdesk-server --config featherdesk-server.toml reports
featherdesk-server --config featherdesk-server.toml sessions <user>
featherdesk-server --config featherdesk-server.toml block <user>
featherdesk-server --config featherdesk-server.toml unblock <user>
```

`<user>` is a GitHub login (with or without `@`, any case) or a GitHub id. The user must
have signed in to this server once.

| Command | Example output |
|---|---|
| `reports` | `@octo (id 583231): 2 report(s), last 2026-12-09 10:14 UTC, blocked` |
| `sessions octo` | `2026-12-09 10:12 UTC  allowed  tcp relay  36 s  17.9 MB` (newest first, at most 20) |
| `block octo` | `blocked @octo (id 583231); they are signed out and cannot log in` |
| `unblock octo` | `unblocked @octo (id 583231)` |

With no reports, `reports` prints `no reports`. A bad command line prints the usage and
exits with 2; an unknown user exits with 1.

A blocked account is signed out at once (its tokens are deleted). It cannot sign in
again ("this GitHub account is blocked on this server"), and a session it already has
open is not cut.

## Handling a report

1. `reports` lists reported accounts, most reports first.
2. `sessions <user>` shows what that account did: many short `denied` or `reported`
   requests in a row is the usual sign of someone trying their luck.
3. `block <user>`. If it was a mistake, `unblock <user>`.
