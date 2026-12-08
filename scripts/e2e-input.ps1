<#
.SYNOPSIS
  Loopback input check: clicks a test text box through the controller, types "hi",
  then holds Shift through the controller and closes it; Shift must be released.
  Goes through a local server with the fake GitHub login (see fd-common.ps1).
  Moves the real mouse and needs an unlocked desktop.
#>
param([string]$Repo = (Split-Path $PSScriptRoot -Parent), [string]$Log = (Join-Path $env:TEMP "featherdesk-e2e"))
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Log | Out-Null
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool r);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vk);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
  public struct POINT { public int X, Y; }
  public struct RECT { public int Left, Top, Right, Bottom; }
}
"@
[W]::SetProcessDPIAware() | Out-Null
$sw = [W]::GetSystemMetrics(0); $sh = [W]::GetSystemMetrics(1)
"screen ${sw}x${sh}"

# Target: a text box on the left half that writes its text to a file.
$txt = "$Log\target.txt"; Remove-Item $txt -ErrorAction SilentlyContinue
$targetScript = @"
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()
`$f = New-Object System.Windows.Forms.Form
`$f.Text = 'fd-target'; `$f.StartPosition = 'Manual'; `$f.Left = 0; `$f.Top = 0; `$f.Width = 900; `$f.Height = 700
`$t = New-Object System.Windows.Forms.TextBox; `$t.Multiline = `$true; `$t.Dock = 'Fill'; `$t.Font = New-Object System.Drawing.Font('Segoe UI', 20)
`$t.Add_TextChanged({ Set-Content -Path '$txt' -Value `$t.Text -NoNewline })
`$f.Controls.Add(`$t); [System.Windows.Forms.Application]::Run(`$f)
"@
$target = Start-Process powershell -ArgumentList "-NoProfile","-WindowStyle","Hidden","-Command",$targetScript -PassThru
Start-Sleep 3

# Server (fake GitHub login), client, controller by session code, then Allow.
. "$PSScriptRoot\fd-common.ps1"
Invoke-FdBuild $Repo
$server = Start-FdServer $Repo $Log
$c = Start-FdClient $Repo $Log $server.Fingerprint "c"
$code = Wait-FdCode "$Log\c.err"
if (-not $code) { throw "the client showed no code (see $Log\c.err)" }
$k = Start-FdController $Repo $Log $server.Fingerprint $code "k"
$dialog = Find-FdRequest 10
if ($dialog -eq [IntPtr]::Zero) { throw "no request dialog" }
Invoke-FdClick $dialog $FdAllow
if (-not (Wait-FdLog "$Log\k.err" "remote screen" 10)) { throw "no session after Allow (see $Log\k.err)" }
Start-Sleep 2
$kh = [Fd]::FindWindowW("featherdesk.controller", [NullString]::Value)
$ch = [Fd]::FindWindowW("featherdesk.client", [NullString]::Value)
[W]::MoveWindow($kh, [int]($sw/2), 0, [int]($sw/2), [int]($sh/2), $true) | Out-Null
if ($ch -ne [IntPtr]::Zero) { [W]::MoveWindow($ch, $sw - 420, $sh - 220, 400, 170, $true) | Out-Null }
Start-Sleep 2

# Where screen point (400, 300) appears in the controller's client area.
$r = New-Object W+RECT; [W]::GetClientRect($kh, [ref]$r) | Out-Null
$cw = $r.Right; $chh = $r.Bottom
$fw = 1728; $fh = 1080
if ($cw * $fh -gt $chh * $fw) { $pw = [int]($fw * $chh / $fh); $ph = $chh } else { $pw = $cw; $ph = [int]($fh * $cw / $fw) }
$ox = [int](($cw - $pw) / 2); $oy = [int](($chh - $ph) / 2)
$px = $ox + [int](400 * ($pw - 1) / ($sw - 1)); $py = $oy + [int](300 * ($ph - 1) / ($sh - 1))
$lp = [IntPtr](($py -shl 16) -bor $px)
"controller client ${cw}x${chh}, picture ${pw}x${ph} at ($ox,$oy), click at ($px,$py)"
[W]::PostMessage($kh, 0x0200, [IntPtr]0, $lp) | Out-Null   # WM_MOUSEMOVE
[W]::PostMessage($kh, 0x0201, [IntPtr]1, $lp) | Out-Null   # WM_LBUTTONDOWN
# No pause: the controller must release its mouse capture before the client's
# injected click arrives, or (loopback only) the click comes back to it.
[W]::PostMessage($kh, 0x0202, [IntPtr]0, $lp) | Out-Null   # WM_LBUTTONUP
Start-Sleep -Milliseconds 500
$pt = New-Object W+POINT; [W]::GetCursorPos([ref]$pt) | Out-Null
$sb = New-Object System.Text.StringBuilder 256; [W]::GetWindowText([W]::GetForegroundWindow(), $sb, 256) | Out-Null
"cursor after click: ($($pt.X),$($pt.Y)), foreground: '$sb'"
function Key($scan, $vk) {
  [W]::PostMessage($kh, 0x0100, [IntPtr]$vk, [IntPtr](1 -bor ($scan -shl 16))) | Out-Null
  Start-Sleep -Milliseconds 50
  [W]::PostMessage($kh, 0x0101, [IntPtr]$vk, [IntPtr]([int64]1 -bor ($scan -shl 16) -bor 0xC0000000)) | Out-Null
  Start-Sleep -Milliseconds 50
}
Key 0x23 0x48   # H
Key 0x17 0x49   # I
Start-Sleep 1
$typed = Get-Content $txt -ErrorAction SilentlyContinue
"TYPED: '$typed' -> $(if ($typed -eq 'hi') { 'PASS' } else { 'FAIL' })"

# Hold Shift through the controller, then close the controller.
try {
  [W]::PostMessage($kh, 0x0100, [IntPtr]0x10, [IntPtr](1 -bor (0x2A -shl 16))) | Out-Null
  Start-Sleep -Milliseconds 500
  $held = ([W]::GetAsyncKeyState(0x10) -band 0x8000) -ne 0
  "shift held via controller: $held"
  $k.CloseMainWindow() | Out-Null
  $sw2 = [Diagnostics.Stopwatch]::StartNew()
  while ((([W]::GetAsyncKeyState(0x10) -band 0x8000) -ne 0) -and $sw2.ElapsedMilliseconds -lt 3000) { Start-Sleep -Milliseconds 20 }
  $up = ([W]::GetAsyncKeyState(0x10) -band 0x8000) -eq 0
  "shift released after controller closed: $up in $($sw2.ElapsedMilliseconds) ms -> $(if ($held -and $up -and $sw2.ElapsedMilliseconds -le 1000) { 'PASS' } else { 'FAIL' })"
} finally {
  [W]::keybd_event(0x10, 0x2A, 2, [UIntPtr]::Zero)  # make sure Shift is up
}
$k.WaitForExit(5000) | Out-Null
"exited: controller $($k.HasExited)"
Stop-Process -Id $target.Id -ErrorAction SilentlyContinue
# The client stays up with a new code after a session: close it and the server.
$c.CloseMainWindow() | Out-Null
if (-not $c.WaitForExit(5000)) { Stop-Process -Id $c.Id }
Stop-Process -Id $server.Process.Id -ErrorAction SilentlyContinue
"client log:"; Get-Content "$Log\c.err"
"controller log:"; Get-Content "$Log\k.err"
