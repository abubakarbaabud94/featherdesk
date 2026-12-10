<#
.SYNOPSIS
  Shared by the e2e scripts (dot-source it): a local server with the fake
  GitHub login, a client and its session code, the controller, and the
  client's request dialog.

  The fake server is built into target\fake-github so it never replaces a
  real release build. The controller runs with APPDATA in the log folder, so
  the fake login never touches your real one.
#>

Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class Fd {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowExW(IntPtr p, IntPtr after, string c, string t);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
}
"@

$FdRequestClass = "featherdesk.request"
$FdAllow = 201; $FdDeny = 202; $FdReport = 203

function Invoke-FdBuild([string]$Repo) {
  & cmd /c "cargo build --release -p featherdesk-client -p featherdesk-controller 2>&1" | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
  & cmd /c "cargo build --release -p featherdesk-server --features fake-github --target-dir `"$Repo\target\fake-github`" 2>&1" | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "cargo build (fake-github server) failed" }
}

# Starts the fake-GitHub server, offline (no relays, no address lookup, on
# loopback); returns @{ Process; Target }, Target being "<id>@127.0.0.1:<port>"
# for the apps' --server. $Extra lines go into the config (e.g. relays = [...]).
function Start-FdServer([string]$Repo, [string]$Log, [string]$Extra = 'relays = []') {
  $toml = "$Log\server.toml"
  $dir = $Log -replace '\\', '/'
  @"
secret_key_file = "$dir/server.key"
database = "$dir/server.db"
github_client_id = "unused-with-fake-github"
bind = "127.0.0.1:0"
address_lookup = false
$Extra
"@ | Set-Content -Path $toml -Encoding ascii
  Remove-Item "$Log\server.db" -ErrorAction SilentlyContinue
  $p = Start-Process "$Repo\target\fake-github\release\featherdesk-server.exe" -ArgumentList "--config", $toml `
    -RedirectStandardOutput "$Log\server.out" -RedirectStandardError "$Log\server.err" -PassThru -WindowStyle Hidden
  for ($i = 0; $i -lt 100; $i++) {
    Start-Sleep -Milliseconds 100
    $id = Select-String -Path "$Log\server.out" -Pattern "server id: (\S+)" -ErrorAction SilentlyContinue
    $addr = Select-String -Path "$Log\server.out" -Pattern "listening on .*?(127\.0\.0\.1:\d+)" -ErrorAction SilentlyContinue
    if ($id -and $addr) {
      $target = "$($id.Matches[0].Groups[1].Value)@$($addr.Matches[0].Groups[1].Value)"
      return @{ Process = $p; Target = $target }
    }
  }
  throw "the server printed no ID and address (see $Log\server.err)"
}

# Starts a client offline (or, with $Extra such as "--relay <url>", through
# that relay); its log (with the code lines) goes to $Log\$Name.err.
function Start-FdClient([string]$Repo, [string]$Log, [string]$Target, [string]$Name = "client", [string[]]$Extra = @("--no-relay")) {
  $env:RUST_LOG = "featherdesk_client=debug,info"
  $argv = @("--server", $Target) + $Extra
  Start-Process "$Repo\target\release\featherdesk-client.exe" -ArgumentList $argv `
    -RedirectStandardOutput "$Log\$Name.out" -RedirectStandardError "$Log\$Name.err" -PassThru -NoNewWindow
}

# Builds and starts the local dev relay (plain HTTP on loopback); returns
# @{ Process; Url }.
function Start-FdRelay([string]$Repo, [string]$Log) {
  & cmd /c "cargo build --release -p featherdesk-net --example dev-relay 2>&1" | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "cargo build (dev relay) failed" }
  $p = Start-Process "$Repo\target\release\examples\dev-relay.exe" `
    -RedirectStandardOutput "$Log\relay.out" -RedirectStandardError "$Log\relay.err" -PassThru -WindowStyle Hidden
  for ($i = 0; $i -lt 100; $i++) {
    Start-Sleep -Milliseconds 100
    $m = Select-String -Path "$Log\relay.out" -Pattern "relay: (\S+)" -ErrorAction SilentlyContinue
    if ($m) { return @{ Process = $p; Url = $m.Matches[0].Groups[1].Value } }
  }
  Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
  throw "the relay printed no URL (see $Log\relay.err)"
}

# The session codes the client has shown so far, oldest first, as "123456789K7QX".
function Get-FdCodes([string]$LogFile) {
  $m = Select-String -Path $LogFile -Pattern "code: (\d{3}) (\d{3}) (\d{3})\D+(\w{4})" -ErrorAction SilentlyContinue
  @($m | ForEach-Object { $g = $_.Matches[0].Groups; "$($g[1])$($g[2])$($g[3])$($g[4])" })
}

# Waits for a code newer than the first $Seen ones; returns it or $null.
function Wait-FdCode([string]$LogFile, [int]$Seen = 0, [int]$TimeoutS = 10) {
  $deadline = (Get-Date).AddSeconds($TimeoutS)
  while ((Get-Date) -lt $deadline) {
    $codes = @(Get-FdCodes $LogFile)
    if ($codes.Count -gt $Seen) { return $codes[-1] }
    Start-Sleep -Milliseconds 100
  }
  $null
}

# Starts the controller with --code, offline unless $Extra says otherwise
# (e.g. "--relay <url>", "--force-relay"); its log goes to $Log\$Name.err.
function Start-FdController([string]$Repo, [string]$Log, [string]$Target, [string]$Code, [string]$Name = "controller", [string[]]$Extra = @("--no-relay")) {
  $saved = $env:APPDATA
  $env:APPDATA = "$Log\appdata"
  New-Item -ItemType Directory -Force $env:APPDATA | Out-Null
  try {
    $argv = @("--server", $Target, "--code", $Code) + $Extra
    Start-Process "$Repo\target\release\featherdesk.exe" -ArgumentList $argv `
      -RedirectStandardOutput "$Log\$Name.out" -RedirectStandardError "$Log\$Name.err" -PassThru -NoNewWindow
  } finally { $env:APPDATA = $saved }
}

# Runs an admin command on the e2e server's database (see docs/dev/admin.md);
# returns its output, standard error included.
function Invoke-FdAdmin([string]$Repo, [string]$Log, [string[]]$Arguments) {
  $exe = "$Repo\target\fake-github\release\featherdesk-server.exe"
  $saved = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  try { $out = & $exe --config "$Log\server.toml" @Arguments 2>&1 | ForEach-Object { "$_" } }
  finally { $ErrorActionPreference = $saved }
  ($out | Out-String).Trim()
}

# The client's request dialog, waiting up to $TimeoutS; [IntPtr]::Zero if none.
function Find-FdRequest([int]$TimeoutS = 5) {
  $deadline = (Get-Date).AddSeconds($TimeoutS)
  do {
    $h = [Fd]::FindWindowW($FdRequestClass, "featherdesk request")
    if ($h -ne [IntPtr]::Zero) { return $h }
    Start-Sleep -Milliseconds 100
  } while ((Get-Date) -lt $deadline)
  [IntPtr]::Zero
}

# All label texts in the request dialog, joined by " | ".
function Get-FdRequestText([IntPtr]$Dialog) {
  $texts = @(); $child = [IntPtr]::Zero
  while ($true) {
    $child = [Fd]::FindWindowExW($Dialog, $child, "STATIC", [NullString]::Value)
    if ($child -eq [IntPtr]::Zero) { break }
    $sb = New-Object System.Text.StringBuilder 256
    [Fd]::GetWindowTextW($child, $sb, 256) | Out-Null
    if ($sb.Length -gt 0) { $texts += $sb.ToString() }
  }
  $texts -join " | "
}

function Invoke-FdClick([IntPtr]$Dialog, [int]$Id) {
  [Fd]::SendMessageW([Fd]::GetDlgItem($Dialog, $Id), 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null  # BM_CLICK
}

# Waits until $Pattern appears in $File; returns $true if it did.
function Wait-FdLog([string]$File, [string]$Pattern, [int]$TimeoutS = 5) {
  $deadline = (Get-Date).AddSeconds($TimeoutS)
  do {
    if (Select-String -Path $File -Pattern $Pattern -Quiet -ErrorAction SilentlyContinue) { return $true }
    Start-Sleep -Milliseconds 100
  } while ((Get-Date) -lt $deadline)
  $false
}

function Write-FdCheck([string]$Name, [bool]$Ok, [string]$Detail = "") {
  $word = if ($Ok) { "PASS" } else { "FAIL" }
  "${word}: $Name$(if ($Detail) { " ($Detail)" })"
  if (-not $Ok) { $script:FdFailed = $true }
}
