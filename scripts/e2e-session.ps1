<#
.SYNOPSIS
  Session end to end on one PC through a local server with the fake GitHub
  login: nothing is shown before Allow; Allow starts the session; Deny is
  reported to the controller; a wrong code never shows a dialog and changes
  the client's code. Prints PASS/FAIL per check; exit code 1 if any failed.
#>
param([string]$Repo = (Split-Path $PSScriptRoot -Parent), [string]$Log = (Join-Path $env:TEMP "featherdesk-e2e-session"))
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
  # 1 + 2: a good code; nothing before Allow, then the session.
  $code = Wait-FdCode $clog
  if (-not $code) { throw "the client showed no code (see $clog)" }
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $code "ctl1"
  $dialog = Find-FdRequest 10
  Start-Sleep 3
  Write-FdCheck "no session before Allow" (-not (Select-String -Path "$Log\ctl1.err" -Pattern "remote screen" -Quiet))
  $text = if ($dialog -ne [IntPtr]::Zero) { Get-FdRequestText $dialog } else { "" }
  Write-FdCheck "request dialog names @fake-helper" ($text -match "@fake-helper") $text
  if ($dialog -ne [IntPtr]::Zero) { Invoke-FdClick $dialog $FdAllow }
  Write-FdCheck "Allow starts the session" (Wait-FdLog "$Log\ctl1.err" "remote screen" 5)
  $seen = @(Get-FdCodes $clog).Count
  if (-not $ctl.HasExited) { $ctl.CloseMainWindow() | Out-Null; $ctl.WaitForExit(5000) | Out-Null }

  # 3: Deny.
  $code = Wait-FdCode $clog $seen
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $code "ctl2"
  $dialog = Find-FdRequest 10
  $seen = @(Get-FdCodes $clog).Count
  if ($dialog -ne [IntPtr]::Zero) { Invoke-FdClick $dialog $FdDeny }
  Write-FdCheck "Deny is reported to the controller" (Wait-FdLog "$Log\ctl2.err" "They said no" 5)
  Write-FdCheck "no session after Deny" (-not (Select-String -Path "$Log\ctl2.err" -Pattern "remote screen" -Quiet))
  if (-not $ctl.HasExited) { $ctl.CloseMainWindow() | Out-Null; $ctl.WaitForExit(5000) | Out-Null }

  # 4: a wrong secret part.
  $code = Wait-FdCode $clog $seen
  $wrong = $code.Substring(0, 9) + $(if ($code.Substring(9) -eq "2222") { "3333" } else { "2222" })
  $seen = @(Get-FdCodes $clog).Count
  $ctl = Start-FdController $Repo $Log $server.Fingerprint $wrong "ctl3"
  $dialog = Find-FdRequest 5
  Write-FdCheck "wrong code shows no dialog" ($dialog -eq [IntPtr]::Zero)
  Write-FdCheck "wrong code is reported to the controller" (Wait-FdLog "$Log\ctl3.err" "Wrong code" 5)
  $next = Wait-FdCode $clog $seen 5
  Write-FdCheck "client shows a new code" ($next -and $next.Substring(0, 9) -ne $code.Substring(0, 9)) "$code -> $next"
} finally {
  if ($ctl -and -not $ctl.HasExited) { Stop-Process -Id $ctl.Id -ErrorAction SilentlyContinue }
  if (-not $client.HasExited) { $client.CloseMainWindow() | Out-Null; if (-not $client.WaitForExit(5000)) { Stop-Process -Id $client.Id } }
  Stop-Process -Id $server.Process.Id -ErrorAction SilentlyContinue
}
"logs: $Log"
if ($script:FdFailed) { exit 1 }
