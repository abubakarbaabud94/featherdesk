<#
.SYNOPSIS
  Builds featherdesk and packages it in dist\: the two apps, the server, the
  docs, the licenses, SHA256SUMS.txt and a zip, plus a checksum file next to
  the zip to publish apart from it (e.g. in the release notes). Nothing is
  uploaded anywhere.

  With -Server and -Fingerprint, the apps have that server built in (double-
  click and go). Without them (the public release), they have none and are
  started with --server and --server-fingerprint.
.EXAMPLE
  .\scripts\release.ps1 -Server featherdesk.example.org:443 -Fingerprint 0123...cdef
.EXAMPLE
  .\scripts\release.ps1
#>
param(
  [string]$Server,
  [string]$Fingerprint,
  [string]$Out = "dist"
)
$ErrorActionPreference = "Stop"
$Repo = Split-Path $PSScriptRoot -Parent

$builtin = [bool]$Server
if ([bool]$Server -ne [bool]$Fingerprint) { Write-Error "give -Server and -Fingerprint together, or neither (no built-in server)" -ErrorAction Continue; exit 2 }
if ($builtin -and $Fingerprint -notmatch '^[0-9a-fA-F]{64}$') { Write-Error "the fingerprint must be 64 hex digits (the server prints it at start)" -ErrorAction Continue; exit 2 }
if ($builtin -and ($Server -notmatch '^[^\s:]+:\d{1,5}$' -or [int]($Server -replace '^.*:', '') -gt 65535)) { Write-Error "the server must be host:port, e.g. featherdesk.example.org:443" -ErrorAction Continue; exit 2 }

$version = (Select-String -Path "$Repo\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$name = "featherdesk-$version"
$dir = Join-Path $Out $name

# Set for this build only; cleared for a build without a server, so a value
# left in the shell cannot slip into the public release.
Remove-Item Env:FEATHERDESK_SERVER, Env:FEATHERDESK_SERVER_FINGERPRINT -ErrorAction SilentlyContinue
if ($builtin) {
  $env:FEATHERDESK_SERVER = $Server
  $env:FEATHERDESK_SERVER_FINGERPRINT = $Fingerprint.ToLower()
}
try {
  & cmd /c "cargo build --release -p featherdesk-client -p featherdesk-controller -p featherdesk-server --target-dir `"$Repo\target\dist`" 2>&1"
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
  Remove-Item Env:FEATHERDESK_SERVER, Env:FEATHERDESK_SERVER_FINGERPRINT -ErrorAction SilentlyContinue
}

Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $dir | Out-Null
foreach ($exe in "featherdesk-client.exe", "featherdesk.exe", "featherdesk-server.exe") {
  Copy-Item "$Repo\target\dist\release\$exe" $dir
}
foreach ($doc in "README.md", "README.id.md", "LICENSE-MIT", "LICENSE-APACHE", "docs\self-host.md", "docs\dev\server.example.toml") {
  if (Test-Path "$Repo\$doc") { Copy-Item "$Repo\$doc" $dir } else { Write-Warning "missing $doc" }
}
Get-ChildItem $dir -File | Where-Object Name -ne "SHA256SUMS.txt" | Sort-Object Name | ForEach-Object {
  "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())  $($_.Name)"
} | Set-Content "$dir\SHA256SUMS.txt" -Encoding ascii

$zip = Join-Path $Out "$name-windows-x64.zip"
Remove-Item $zip -ErrorAction SilentlyContinue
Compress-Archive -Path $dir -DestinationPath $zip
# The same checksums plus the zip's, outside the zip: a tampered zip could carry
# a matching SHA256SUMS.txt inside, so this copy is published separately.
$sums = Join-Path $Out "$name-SHA256SUMS.txt"
@("$((Get-FileHash $zip -Algorithm SHA256).Hash.ToLower())  $(Split-Path $zip -Leaf)") + (Get-Content "$dir\SHA256SUMS.txt") |
  Set-Content $sums -Encoding ascii

if ($builtin) { "server: $Server" } else { "server: none built in (start the apps with --server and --server-fingerprint)" }
foreach ($exe in "featherdesk-client.exe", "featherdesk.exe", "featherdesk-server.exe") {
  "{0}: {1:N0} KB" -f $exe, ((Get-Item "$dir\$exe").Length / 1KB)
}
"zip: $zip"
"checksums to publish: $sums"
if ((Get-Item "$dir\featherdesk-client.exe").Length -gt 5MB) { "featherdesk-client.exe is over 5 MB"; exit 1 }
