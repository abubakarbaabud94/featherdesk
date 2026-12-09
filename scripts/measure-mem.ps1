<#
.SYNOPSIS
  Samples a process's private working set (Task Manager's "Memory" column) once per second.
.EXAMPLE
  .\scripts\measure-mem.ps1 -Name featherdesk-client -Seconds 60 -LimitMB 90
#>
param(
    [Parameter(Mandatory = $true)][string]$Name,
    [int]$Seconds = 60,
    [double]$LimitMB = 0
)

# The performance class, not Get-Counter: counter names are translated on
# non-English Windows, class and property names are not. Instance "name" is
# the first process of that name, as Get-Counter's "\Process(name)" was.
$samples = @()
for ($i = 0; $i -lt $Seconds; $i++) {
    $p = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "Name='$Name'" -ErrorAction SilentlyContinue
    if ($p) {
        $samples += [double]$p.WorkingSetPrivate / 1MB
    }
    Start-Sleep -Seconds 1
}
if ($samples.Count -eq 0) {
    Write-Error "process '$Name' not found"
    exit 2
}
$stats = $samples | Measure-Object -Minimum -Maximum -Average
# Invariant culture: "86.0", whatever the Windows number format (mem-check reads it).
[string]::Format([cultureinfo]::InvariantCulture, "{0}: min {1:F1} MB, avg {2:F1} MB, max {3:F1} MB ({4} samples)", $Name, $stats.Minimum, $stats.Average, $stats.Maximum, $samples.Count)
if ($LimitMB -gt 0 -and $stats.Maximum -gt $LimitMB) {
    "over the limit of $LimitMB MB"
    exit 1
}
exit 0
