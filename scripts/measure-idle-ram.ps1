<#
.SYNOPSIS
Measures the memory of an idle termhaus.exe and fails if it is over the limit.

.DESCRIPTION
Launches the release build, leaves it idle and prints the WorkingSet64 and the PrivateMemorySize64
of termhaus.exe alone, without the console host and the shell that it starts. Both must be within
the limit. 1 MB is 1,048,576 bytes.

Build it first with: cargo build --release
#>
[CmdletBinding()]
param(
    # By default, termhaus.exe in the release directory of this workspace.
    [string] $ExePath,
    [ValidateRange(1, 3600)] [int] $IdleSeconds = 10,
    [ValidateRange(1, 1000000)] [int] $LimitMB = 100
)

$ErrorActionPreference = 'Stop'

if (-not $ExePath) {
    $manifest = Join-Path (Split-Path $PSScriptRoot -Parent) 'Cargo.toml'
    $metadata = & cargo metadata --no-deps --format-version 1 --manifest-path $manifest
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $ExePath = Join-Path ($metadata | ConvertFrom-Json).target_directory 'release\termhaus.exe'
}
if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    throw "$ExePath does not exist. Run: cargo build --release"
}

$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = $ExePath
$start.UseShellExecute = $false
# Debug builds are console programs, and their console would pass for the window of the app.
$start.CreateNoWindow = $true
$process = [System.Diagnostics.Process]::Start($start)
try {
    # Without a window there is nothing to measure, and a broken build would pass.
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ($process.MainWindowHandle -eq [IntPtr]::Zero) {
        if ($process.HasExited) { throw "termhaus.exe exited with code $($process.ExitCode)." }
        if ([DateTime]::UtcNow -gt $deadline) { throw 'termhaus.exe did not open a window.' }
        Start-Sleep -Milliseconds 100
        $process.Refresh()
    }

    Start-Sleep -Seconds $IdleSeconds
    $process.Refresh()
    if ($process.HasExited) { throw "termhaus.exe exited with code $($process.ExitCode)." }
    $workingSet = $process.WorkingSet64 / 1MB
    $private = $process.PrivateMemorySize64 / 1MB
}
finally {
    # Its job object takes the shell and the console host with it.
    if (-not $process.HasExited) {
        $process.Kill()
        $null = $process.WaitForExit(10000)
    }
}

# Always with a decimal point, whatever the language of Windows.
$format = { param($value) $value.ToString('F2', [cultureinfo]::InvariantCulture) }
Write-Output "$ExePath after $IdleSeconds s idle"
Write-Output "WorkingSet64:        $(& $format $workingSet) MB"
Write-Output "PrivateMemorySize64: $(& $format $private) MB"
if ([Math]::Max($workingSet, $private) -gt $LimitMB) {
    Write-Output "FAILED: over the limit of $LimitMB MB"
    exit 1
}
Write-Output "OK: within the limit of $LimitMB MB (the target is around 50 MB)"
exit 0
