# Run under PowerShell 7 with the test player already in the intended steady state.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateRange(1,2147483647)][int]$ProcessId,
    [Parameter(Mandatory)][string]$OutputCsv,
    [ValidateRange(1,86400)][int]$Seconds = 300
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'This collector needs Windows and PowerShell 7.' }
$player = Get-Process -Id $ProcessId
if ($player.ProcessName -notin 'FengBroMusic','FBNetodia') { throw 'Unexpected process name.' }
$cores = [int](Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors
if ($cores -le 0) { throw 'Cannot normalize CPU usage.' }
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputCsv)
$stream = [IO.File]::Open($destination, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::Read)
$writer = [IO.StreamWriter]::new($stream)
try {
    $writer.WriteLine('elapsed_s,cpu_percent,gpu_percent,working_set_bytes,private_bytes')
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $previous = 0.0
    $player.Refresh()
    $cpuTime = $player.TotalProcessorTime.TotalSeconds
    $gpuAvailable = $true
    while ($previous -lt $Seconds) {
        $delay = [math]::Ceiling(1000 * ($previous + 1.0 - $watch.Elapsed.TotalSeconds))
        if ($delay -gt 0) { Start-Sleep -Milliseconds $delay }
        $player.Refresh()
        if ($player.HasExited) { throw 'Player exited before the measurement finished.' }
        $now = $watch.Elapsed.TotalSeconds
        $total = $player.TotalProcessorTime.TotalSeconds
        $cpu = 100 * ($total - $cpuTime) / (($now - $previous) * $cores)
        $cpuTime = $total
        $previous = $now
        $gpu = ''
        if ($gpuAvailable) {
            try {
                $engines = Get-CimInstance -ClassName Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -Filter "Name LIKE 'pid_${ProcessId}_%'" |
                    Where-Object { $_.Name -match "^pid_${ProcessId}_" -and $null -ne $_.UtilizationPercentage }
                $peak = ($engines | Measure-Object -Property UtilizationPercentage -Maximum).Maximum
                if ($null -ne $peak) { $gpu = [string]$peak }
            } catch {
                Write-Warning 'GPU counters unavailable. Leaving GPU readings blank.'
                $gpuAvailable = $false
            }
        }
        $writer.WriteLine([string]::Format([Globalization.CultureInfo]::InvariantCulture,
            '{0:F6},{1:F6},{2},{3},{4}', $now, $cpu, $gpu, $player.WorkingSet64, $player.PrivateMemorySize64))
        $writer.Flush()
    }
} finally {
    $writer.Dispose()
    $player.Dispose()
}
