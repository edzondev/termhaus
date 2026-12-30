<#
.SYNOPSIS
Measures the memory of an idle termhaus.exe and fails if it reaches the limit.

.DESCRIPTION
Launches the release build, waits for its shell and leaves it idle. Then it prints the processes and
the WorkingSet64 and the PrivateMemorySize64 of termhaus.exe alone, without the shell and the console
host. Both must be under the limit. 1 MB is 1,048,576 bytes.

It also fails if the shell or its console host are not running as children of termhaus.exe, because
then it would not be measuring a terminal.

Build it first with: cargo build --release
#>
[CmdletBinding()]
param(
    # By default, termhaus.exe in the release directory of this workspace.
    [string] $ExePath,
    [ValidateRange(1, 3600)] [int] $IdleSeconds = 10,
    [ValidateRange(1, 1000000)] [int] $LimitMB = 100,
    # How long the shell can take to start, once the window is open.
    [ValidateRange(1, 3600)] [int] $ShellSeconds = 30
)

$ErrorActionPreference = 'Stop'

function Test-UnderLimit([long] $Bytes, [int] $LimitMB) {
    $Bytes -lt $LimitMB * 1MB
}

# Rounded down, so that nothing under the limit looks like the limit. Always with a decimal point,
# whatever the language of Windows.
function Format-MB([long] $Bytes) {
    ([Math]::Floor($Bytes * 100 / 1MB) / 100).ToString('F2', [cultureinfo]::InvariantCulture)
}

function Get-Child([System.Diagnostics.Process] $Parent, [scriptblock] $Filter) {
    Get-CimInstance Win32_Process -Filter "ParentProcessId = $($Parent.Id)" |
        # Windows reuses the numbers of processes. One that is older than its parent is not a child.
        Where-Object { $_.CreationDate -ge $Parent.StartTime } |
        Where-Object $Filter |
        Select-Object -First 1
}

function Assert-Running([System.Diagnostics.Process] $Process) {
    if ($Process.HasExited) { throw "termhaus.exe exited with code $($Process.ExitCode)." }
}

function Measure-IdleRam {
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
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while ($process.MainWindowHandle -eq [IntPtr]::Zero) {
            Assert-Running $process
            if ([DateTime]::UtcNow -gt $deadline) { throw 'termhaus.exe did not open a window.' }
            Start-Sleep -Milliseconds 100
            $process.Refresh()
        }

        $deadline = [DateTime]::UtcNow.AddSeconds($ShellSeconds)
        while ($true) {
            Assert-Running $process
            $shell = Get-Child $process { $_.Name -in 'pwsh.exe', 'powershell.exe' }
            # The one of a pseudo console. Debug builds have another for their own console.
            $consoleHost = Get-Child $process { $_.CommandLine -like '* --headless *' }
            if ($shell -and $consoleHost) { break }
            if ([DateTime]::UtcNow -gt $deadline) {
                $missing = if ($shell) { 'console host' } else { 'shell' }
                throw "termhaus.exe has no $missing."
            }
            Start-Sleep -Milliseconds 200
        }

        Start-Sleep -Seconds $IdleSeconds
        $process.Refresh()
        Assert-Running $process
        $workingSet = $process.WorkingSet64
        $private = $process.PrivateMemorySize64
        foreach ($child in $shell, $consoleHost) {
            $id = $child.ProcessId
            if (-not (Get-Child $process { $_.ProcessId -eq $id })) {
                throw "The $($child.Name) of termhaus.exe exited while it was idle."
            }
        }
    }
    finally {
        # The shell and the console host end with it.
        if (-not $process.HasExited) {
            $process.Kill()
            $null = $process.WaitForExit(10000)
        }
    }

    $parent = $process.Id
    $hostPath = $consoleHost.ExecutablePath -replace '^\\\\\?\\'
    Write-Output "termhaus.exe: PID $parent, $ExePath"
    Write-Output "Shell: PID $($shell.ProcessId), child of $parent, $($shell.ExecutablePath)"
    Write-Output "Console host: PID $($consoleHost.ProcessId), child of $parent, $hostPath"
    Write-Output "Memory of termhaus.exe after $IdleSeconds s idle:"
    Write-Output "WorkingSet64: $(Format-MB $workingSet) MB"
    Write-Output "PrivateMemorySize64: $(Format-MB $private) MB"
    if (-not (Test-UnderLimit ([Math]::Max($workingSet, $private)) $LimitMB)) {
        throw "it is not under $LimitMB MB."
    }
    Write-Output "OK: it is under $LimitMB MB (the target is around 50 MB)."
}

# The tests load the functions without running anything.
if ($MyInvocation.InvocationName -eq '.') { return }

try {
    Measure-IdleRam
}
catch {
    Write-Output "FAILED: $_"
    exit 1
}
exit 0
