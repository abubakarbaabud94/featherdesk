<#
.SYNOPSIS
  Sessions through the server's TCP relay, on one PC, in two rounds:
    A. both apps with --force-tcp (as when UDP is blocked on both sides);
    B. only the controller with --force-tcp (the server bridges the
       client's UDP relay end and the controller's TCP end).
  Each round: the client clicks Allow, the session must work through the
  TCP relay, the server must log it as a TCP relay session with bytes, and
  the client must show a new code afterwards.
  Prints PASS/FAIL per check; exit code 1 if any failed.
#>
param([string]$Repo = (Split-Path $PSScriptRoot -Parent), [string]$Log = (Join-Path $env:TEMP "featherdesk-e2e-tcp"))
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Log | Out-Null
Get-ChildItem $Log -Filter *.err -ErrorAction SilentlyContinue | Remove-Item
. "$PSScriptRoot\fd-common.ps1"
$script:FdFailed = $false

# One round: a fresh client (with $ClientExtra) and a controller with --force-tcp.
function Invoke-Round([string]$Round, [string]$Fp, [string[]]$ClientExtra) {
  $name = "client-$Round"
  $clog = "$Log\$name.err"
  $client = Start-FdClient $Repo $Log $Fp $name $ClientExtra
  $ctl = $null
  try {
    $code = Wait-FdCode $clog 0 15
    if (-not $code) { throw "round ${Round}: the client showed no code (see $clog)" }
    $seen = @(Get-FdCodes $clog).Count
    $before = @(Select-String -Path "$Log\server.err" -Pattern "session @fake-helper .* tcp relay" -ErrorAction SilentlyContinue).Count
    $ctl = Start-FdController $Repo $Log $Fp $code "ctl-$Round" @("--force-tcp")
    $dialog = Find-FdRequest 15
    Start-Sleep 3  # Allow is not clickable at once (as in e2e-session.ps1)
    if ($dialog -ne [IntPtr]::Zero) { Invoke-FdClick $dialog $FdAllow }
    Write-FdCheck "${Round}: connected through the TCP relay" (Wait-FdLog "$Log\ctl-$Round.err" "connected through the TCP relay" 15)
    Write-FdCheck "${Round}: the session runs (remote screen)" (Wait-FdLog "$Log\ctl-$Round.err" "remote screen" 5)
    # Let some video flow through the relay, then end the session.
    Start-Sleep 3
    if (-not $ctl.HasExited) { $ctl.CloseMainWindow() | Out-Null; $ctl.WaitForExit(5000) | Out-Null }

    $mb = 0.0; $logged = $false
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline) {
      $m = @(Select-String -Path "$Log\server.err" -Pattern "session @fake-helper .* tcp relay, ([\d.]+) MB" -ErrorAction SilentlyContinue)
      if ($m.Count -gt $before) {
        $logged = $true
        $mb = [double]::Parse($m[-1].Matches[0].Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture)
        break
      }
      Start-Sleep -Milliseconds 100
    }
    Write-FdCheck "${Round}: server logs a TCP relay session with bytes" ($logged -and $mb -gt 0) "$mb MB"
    $next = Wait-FdCode $clog $seen 10
    Write-FdCheck "${Round}: client shows a new code" ([bool]$next) "$code -> $next"
  } finally {
    if ($ctl -and -not $ctl.HasExited) { Stop-Process -Id $ctl.Id -ErrorAction SilentlyContinue }
    if (-not $client.HasExited) { $client.CloseMainWindow() | Out-Null; if (-not $client.WaitForExit(5000)) { Stop-Process -Id $client.Id } }
  }
}

Invoke-FdBuild $Repo
$server = Start-FdServer $Repo $Log
try {
  Invoke-Round "A" $server.Fingerprint @("--force-tcp")
  Invoke-Round "B" $server.Fingerprint @()
} finally {
  Stop-Process -Id $server.Process.Id -ErrorAction SilentlyContinue
}
"logs: $Log"
if ($script:FdFailed) { exit 1 }
