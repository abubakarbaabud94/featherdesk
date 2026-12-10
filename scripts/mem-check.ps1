<#
.SYNOPSIS
  Measures every featherdesk process against the design's memory targets
  (Task Manager's "Memory", private working set) on one PC: server, client
  and controller idle, then the client and the controller during a session.
  Uses the release builds and the fake-GitHub server, like the e2e scripts.
  With -Relay, a local dev relay runs and the server and both apps use it
  (as shipped, every endpoint then keeps a relay connection); without it,
  everything is offline with no relays.
  Prints PASS/FAIL per row; exit code 1 if any failed.
#>
param(
  [string]$Repo = (Split-Path $PSScriptRoot -Parent),
  [string]$Log = (Join-Path $env:TEMP "featherdesk-mem-check"),
  [int]$Seconds = 15,
  [switch]$Relay
)
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Log | Out-Null
Get-ChildItem $Log -Filter *.err -ErrorAction SilentlyContinue | Remove-Item
. "$PSScriptRoot\fd-common.ps1"
$script:FdFailed = $false

# Highest private working set of $Name over $Seconds, in MB.
function Measure-FdMax([string]$Name) {
  $line = & "$PSScriptRoot\measure-mem.ps1" -Name $Name -Seconds $Seconds
  if ($line -notmatch 'max ([\d.]+) MB') { throw "measure-mem: $line" }
  [double]::Parse($Matches[1], [cultureinfo]::InvariantCulture)
}

function Write-FdRow([string]$What, [double]$Mb, [double]$Target) {
  Write-FdCheck ("{0}: {1:N1} MB (target {2} MB)" -f $What, $Mb, $Target) ($Mb -le $Target)
}

Invoke-FdBuild $Repo
$relayRun = $null; $net = @("--no-relay"); $serverExtra = 'relays = []'
if ($Relay) {
  $relayRun = Start-FdRelay $Repo $Log
  $net = @("--relay", $relayRun.Url); $serverExtra = "relays = [`"$($relayRun.Url)`"]"
  "relay: $($relayRun.Url)"
}
$server = Start-FdServer $Repo $Log $serverExtra
$client = Start-FdClient $Repo $Log $server.Target "client" $net
$idle = $null; $ctl = $null
try {
  $code = Wait-FdCode "$Log\client.err"
  if (-not $code) { throw "the client showed no code (see $Log\client.err)" }

  # Idle: the controller's start window, signed in, no code entered.
  $saved = $env:APPDATA; $env:APPDATA = "$Log\appdata"
  New-Item -ItemType Directory -Force $env:APPDATA | Out-Null
  try {
    $idle = Start-Process "$Repo\target\release\featherdesk.exe" -ArgumentList (@("--server", $server.Target) + $net) `
      -RedirectStandardOutput "$Log\idle.out" -RedirectStandardError "$Log\idle.err" -PassThru
  } finally { $env:APPDATA = $saved }
  if (-not (Wait-FdLog "$Log\idle.err" "signed in as" 10)) { throw "the controller did not sign in (see $Log\idle.err)" }
  Start-Sleep 2
  Write-FdRow "server idle" (Measure-FdMax "featherdesk-server") 15
  Write-FdRow "client idle (code shown)" (Measure-FdMax "featherdesk-client") 10
  Write-FdRow "controller idle (start window)" (Measure-FdMax "featherdesk") 15
  Stop-Process -Id $idle.Id -ErrorAction SilentlyContinue

  # During a session.
  $ctl = Start-FdController $Repo $Log $server.Target $code "ctl" $net
  $dialog = Find-FdRequest 10
  if ($dialog -eq [IntPtr]::Zero) { throw "no request dialog" }
  Invoke-FdClick $dialog $FdAllow
  if (-not (Wait-FdLog "$Log\ctl.err" "remote screen" 10)) { throw "no session (see $Log\ctl.err)" }
  Start-Sleep 3
  Write-FdRow "client in a session" (Measure-FdMax "featherdesk-client") 90
  Write-FdRow "controller in a session" (Measure-FdMax "featherdesk") 80
} finally {
  foreach ($p in @($idle, $ctl)) { if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id -ErrorAction SilentlyContinue } }
  if (-not $client.HasExited) { $client.CloseMainWindow() | Out-Null; if (-not $client.WaitForExit(5000)) { Stop-Process -Id $client.Id } }
  Stop-Process -Id $server.Process.Id -ErrorAction SilentlyContinue
  if ($relayRun) { Stop-Process -Id $relayRun.Process.Id -ErrorAction SilentlyContinue }
}
"logs: $Log"
if ($script:FdFailed) { exit 1 }
