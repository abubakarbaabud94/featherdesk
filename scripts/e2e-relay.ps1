<#
.SYNOPSIS
  A session through a relay, on one PC: a local dev relay (plain HTTP), the
  server and both apps set to use it, and the controller with --force-relay
  (never direct). The client clicks Allow; the session must run through the
  relay. Prints PASS/FAIL per check; exit code 1 if any failed.
#>
param([string]$Repo = (Split-Path $PSScriptRoot -Parent), [string]$Log = (Join-Path $env:TEMP "featherdesk-e2e-relay"))
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Log | Out-Null
Get-ChildItem $Log -Filter *.err -ErrorAction SilentlyContinue | Remove-Item
. "$PSScriptRoot\fd-common.ps1"
$script:FdFailed = $false

Invoke-FdBuild $Repo
& cmd /c "cargo build --release -p featherdesk-net --example dev-relay 2>&1" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "cargo build (dev relay) failed" }
$relay = Start-Process "$Repo\target\release\examples\dev-relay.exe" `
  -RedirectStandardOutput "$Log\relay.out" -RedirectStandardError "$Log\relay.err" -PassThru -WindowStyle Hidden
$url = $null
for ($i = 0; $i -lt 100 -and -not $url; $i++) {
  Start-Sleep -Milliseconds 100
  $m = Select-String -Path "$Log\relay.out" -Pattern "relay: (\S+)" -ErrorAction SilentlyContinue
  if ($m) { $url = $m.Matches[0].Groups[1].Value }
}
if (-not $url) { Stop-Process -Id $relay.Id -ErrorAction SilentlyContinue; throw "the relay printed no URL (see $Log\relay.err)" }

$server = $null; $client = $null; $ctl = $null
try {
  $server = Start-FdServer $Repo $Log "relays = [`"$url`"]"
  $client = Start-FdClient $Repo $Log $server.Target "client" @("--relay", $url)
  $clog = "$Log\client.err"
  $code = Wait-FdCode $clog
  if (-not $code) { throw "the client showed no code (see $clog)" }
  $seen = @(Get-FdCodes $clog).Count
  $ctl = Start-FdController $Repo $Log $server.Target $code "ctl" @("--relay", $url, "--force-relay")
  $dialog = Find-FdRequest 15
  Start-Sleep 3  # Allow is not clickable at once (as in e2e-session.ps1)
  if ($dialog -ne [IntPtr]::Zero) { Invoke-FdClick $dialog $FdAllow }
  Write-FdCheck "connected through the relay" (Wait-FdLog "$Log\ctl.err" "connected \(relay\)" 15)
  Write-FdCheck "the session runs (remote screen)" (Wait-FdLog "$Log\ctl.err" "remote screen" 10)
  # Let some video flow through the relay, then end the session.
  Start-Sleep 3
  if (-not $ctl.HasExited) { $ctl.CloseMainWindow() | Out-Null; $ctl.WaitForExit(5000) | Out-Null }
  Write-FdCheck "the controller logs a relay session" (Wait-FdLog "$Log\ctl.err" "session ended: \d+ s, relay" 5)
  $next = Wait-FdCode $clog $seen 10
  Write-FdCheck "client shows a new code" ([bool]$next) "$code -> $next"
} finally {
  if ($ctl -and -not $ctl.HasExited) { Stop-Process -Id $ctl.Id -ErrorAction SilentlyContinue }
  if ($client -and -not $client.HasExited) { $client.CloseMainWindow() | Out-Null; if (-not $client.WaitForExit(5000)) { Stop-Process -Id $client.Id } }
  if ($server) { Stop-Process -Id $server.Process.Id -ErrorAction SilentlyContinue }
  Stop-Process -Id $relay.Id -ErrorAction SilentlyContinue
}
"logs: $Log"
if ($script:FdFailed) { exit 1 }
