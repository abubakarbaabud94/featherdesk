<#
.SYNOPSIS
  Admin CLI end to end on one PC through a local server with the fake GitHub
  login: an allowed session is logged, a Report is listed, a blocked account
  cannot sign in or reach the client, and unblocking lets it sign in again.
  Prints PASS/FAIL per check; exit code 1 if any failed.
#>
param([string]$Repo = (Split-Path $PSScriptRoot -Parent), [string]$Log = (Join-Path $env:TEMP "featherdesk-e2e-admin"))
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Log | Out-Null
Get-ChildItem $Log -Filter *.err -ErrorAction SilentlyContinue | Remove-Item
Remove-Item "$Log\appdata" -Recurse -ErrorAction SilentlyContinue
. "$PSScriptRoot\fd-common.ps1"
$script:FdFailed = $false

function Stop-FdController($ctl) {
  if ($ctl -and -not $ctl.HasExited) { $ctl.CloseMainWindow() | Out-Null; if (-not $ctl.WaitForExit(5000)) { Stop-Process -Id $ctl.Id } }
}

Invoke-FdBuild $Repo
$server = Start-FdServer $Repo $Log
$client = Start-FdClient $Repo $Log $server.Fingerprint
$clog = "$Log\client.err"
$ctl = $null
try {
  # 1: an allowed session is logged.
  $code = Wait-FdCode $clog
  if (-not $code) { throw "the client showed no code (see $clog)" }
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $code "ctl1"
  $dialog = Find-FdRequest 10
  $seen = @(Get-FdCodes $clog).Count
  if ($dialog -ne [IntPtr]::Zero) { Invoke-FdClick $dialog $FdAllow }
  Wait-FdLog "$Log\ctl1.err" "remote screen" 5 | Out-Null
  Stop-FdController $ctl
  Start-Sleep 1
  $out = Invoke-FdAdmin $Repo $Log @("sessions", "fake-helper")
  Write-FdCheck "sessions lists the allowed session" ($out -match "UTC  allowed  ") $out

  # 2: a Report is listed.
  $code = Wait-FdCode $clog $seen
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $code "ctl2"
  $dialog = Find-FdRequest 10
  $seen = @(Get-FdCodes $clog).Count
  if ($dialog -ne [IntPtr]::Zero) { Invoke-FdClick $dialog $FdReport }
  Wait-FdLog "$Log\ctl2.err" "They said no" 5 | Out-Null
  Stop-FdController $ctl
  $out = Invoke-FdAdmin $Repo $Log @("reports")
  Write-FdCheck "reports lists the report" ($out -match "^@fake-helper \(id \d+\): 1 report\(s\)") $out

  # 3: a blocked account cannot sign in, and the client sees nothing.
  $out = Invoke-FdAdmin $Repo $Log @("block", "fake-helper")
  $blocked = $out -match "^blocked @fake-helper"
  Remove-Item "$Log\appdata" -Recurse -ErrorAction SilentlyContinue
  $code = Wait-FdCode $clog $seen
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $code "ctl3"
  $refused = Wait-FdLog "$Log\ctl3.err" "blocked on this server" 10
  $dialog = Find-FdRequest 5
  Write-FdCheck "block refuses the login, no dialog" ($blocked -and $refused -and $dialog -eq [IntPtr]::Zero) $out
  Stop-FdController $ctl

  # 4: unblocking lets the account sign in again.
  $out = Invoke-FdAdmin $Repo $Log @("unblock", "fake-helper")
  $unblocked = $out -match "^unblocked @fake-helper"
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $code "ctl4"
  Write-FdCheck "unblock lets it sign in" ($unblocked -and (Wait-FdLog "$Log\ctl4.err" "signed in as @fake-helper" 10)) $out
} finally {
  if ($ctl -and -not $ctl.HasExited) { Stop-Process -Id $ctl.Id -ErrorAction SilentlyContinue }
  $d = Find-FdRequest 0
  if ($d -ne [IntPtr]::Zero) { Invoke-FdClick $d $FdDeny }
  if (-not $client.HasExited) { $client.CloseMainWindow() | Out-Null; if (-not $client.WaitForExit(5000)) { Stop-Process -Id $client.Id } }
  Stop-Process -Id $server.Process.Id -ErrorAction SilentlyContinue
}
"logs: $Log"
if ($script:FdFailed) { exit 1 }
