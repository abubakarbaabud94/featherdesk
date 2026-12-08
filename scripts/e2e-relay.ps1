<#
.SYNOPSIS
  A session through the server's UDP relay, on one PC: the controller runs
  with --force-relay, the client clicks Allow, and the session must work
  through the relay; the server must log it as a relay session with bytes.
  Prints PASS/FAIL per check; exit code 1 if any failed.
#>
param([string]$Repo = (Split-Path $PSScriptRoot -Parent), [string]$Log = (Join-Path $env:TEMP "featherdesk-e2e-relay"))
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Log | Out-Null
Get-ChildItem $Log -Filter *.err -ErrorAction SilentlyContinue | Remove-Item
. "$PSScriptRoot\fd-common.ps1"
$script:FdFailed = $false

Invoke-FdBuild $Repo
$server = Start-FdServer $Repo $Log
$client = Start-FdClient $Repo $Log $server.Fingerprint
$clog = "$Log\client.err"
$ctl = $null
try {
  $code = Wait-FdCode $clog
  if (-not $code) { throw "the client showed no code (see $clog)" }
  $seen = @(Get-FdCodes $clog).Count
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $code "ctl" @("--force-relay")
  $dialog = Find-FdRequest 10
  Start-Sleep 3  # Allow is not clickable at once (as in e2e-session.ps1)
  if ($dialog -ne [IntPtr]::Zero) { Invoke-FdClick $dialog $FdAllow }
  Write-FdCheck "connected through the relay" (Wait-FdLog "$Log\ctl.err" "connected through the relay" 10)
  Write-FdCheck "the session runs (remote screen)" (Wait-FdLog "$Log\ctl.err" "remote screen" 5)
  # Let some video flow through the relay, then end the session.
  Start-Sleep 3
  if (-not $ctl.HasExited) { $ctl.CloseMainWindow() | Out-Null; $ctl.WaitForExit(5000) | Out-Null }

  $logged = Wait-FdLog "$Log\server.err" "session @fake-helper .* relay, [\d.]+ MB" 10
  $mb = 0.0
  if ($logged) {
    $m = Select-String -Path "$Log\server.err" -Pattern "session @fake-helper .* relay, ([\d.]+) MB" | Select-Object -Last 1
    $mb = [double]::Parse($m.Matches[0].Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture)
  }
  Write-FdCheck "server logs a relay session with bytes" ($logged -and $mb -gt 0) "$mb MB"
  $next = Wait-FdCode $clog $seen 10
  Write-FdCheck "client shows a new code" ([bool]$next) "$code -> $next"
} finally {
  if ($ctl -and -not $ctl.HasExited) { Stop-Process -Id $ctl.Id -ErrorAction SilentlyContinue }
  if (-not $client.HasExited) { $client.CloseMainWindow() | Out-Null; if (-not $client.WaitForExit(5000)) { Stop-Process -Id $client.Id } }
  Stop-Process -Id $server.Process.Id -ErrorAction SilentlyContinue
}
"logs: $Log"
if ($script:FdFailed) { exit 1 }
