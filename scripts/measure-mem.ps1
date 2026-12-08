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

$samples = @()
for ($i = 0; $i -lt $Seconds; $i++) {
    $c = Get-Counter "\Process($Name)\Working Set - Private" -ErrorAction SilentlyContinue
    if ($c) {
        $mb = ($c.CounterSamples | Measure-Object CookedValue -Sum).Sum / 1MB
        $samples += $mb
    }
    Start-Sleep -Seconds 1
}
if ($samples.Count -eq 0) {
    Write-Error "process '$Name' not found"
    exit 2
}
$stats = $samples | Measure-Object -Minimum -Maximum -Average
"{0}: min {1:N1} MB, avg {2:N1} MB, max {3:N1} MB ({4} samples)" -f $Name, $stats.Minimum, $stats.Average, $stats.Maximum, $samples.Count
if ($LimitMB -gt 0 -and $stats.Maximum -gt $LimitMB) {
    "over the limit of $LimitMB MB"
    exit 1
}
exit 0
