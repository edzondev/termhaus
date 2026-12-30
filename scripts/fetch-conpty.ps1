<#
.SYNOPSIS
Places Microsoft's conpty.dll and OpenConsole.exe beside termhaus.exe.

.DESCRIPTION
When they are there, Termhaus uses them instead of the console host included in Windows, which is
older. They come from the Microsoft.Windows.Console.ConPTY package of NuGet, built from the Windows
Terminal repository (MIT). The version is pinned by its hash, and both files must have a valid
signature from Microsoft.

To go back to the console host of Windows, delete the two files.
#>
[CmdletBinding()]
param(
    [ValidateSet('release', 'debug')] [string] $Configuration = 'release',
    # By default, the directory of termhaus.exe for the configuration.
    [string] $Destination
)

$ErrorActionPreference = 'Stop'

$package = 'microsoft.windows.console.conpty'
$version = '1.25.261218001'
$sha256 = '86E2D70F26646B6D717471D31D3C66651DE9C2D96FD3E893A798E1682C9054ED'
$files = [ordered]@{
    'conpty.dll'      = 'runtimes/win-x64/native/conpty.dll'
    'OpenConsole.exe' = 'build/native/runtimes/x64/OpenConsole.exe'
}

if (-not $Destination) {
    $manifest = Join-Path (Split-Path $PSScriptRoot -Parent) 'Cargo.toml'
    $metadata = & cargo metadata --no-deps --format-version 1 --manifest-path $manifest
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $Destination = Join-Path ($metadata | ConvertFrom-Json).target_directory $Configuration
}

$temp = Join-Path ([IO.Path]::GetTempPath()) "termhaus-conpty-$([Guid]::NewGuid())"
$null = New-Item -ItemType Directory -Path $temp
try {
    $archive = Join-Path $temp 'package.zip'
    $uri = "https://api.nuget.org/v3-flatcontainer/$package/$version/$package.$version.nupkg"
    Add-Type -AssemblyName System.Net.Http
    $http = New-Object System.Net.Http.HttpClient
    try {
        # For the whole download. The one of Invoke-WebRequest doesn't cover a stalled transfer.
        $http.Timeout = [TimeSpan]::FromMinutes(2)
        $bytes = $http.GetByteArrayAsync($uri).GetAwaiter().GetResult()
    }
    finally {
        $http.Dispose()
    }
    [IO.File]::WriteAllBytes($archive, $bytes)
    $actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
    if ($actual -ne $sha256) { throw "Unexpected hash for ${uri}: $actual" }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        foreach ($name in $files.Keys) {
            $entry = $zip.GetEntry($files[$name])
            if (-not $entry) { throw "The package does not contain $($files[$name])." }
            $file = Join-Path $temp $name
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $file)
            $signature = Get-AuthenticodeSignature -LiteralPath $file
            if ($signature.Status -ne 'Valid' -or
                $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
                throw "$name does not have a valid signature from Microsoft."
            }
        }
    }
    finally {
        $zip.Dispose()
    }

    $null = New-Item -ItemType Directory -Path $Destination -Force
    foreach ($name in $files.Keys) {
        Copy-Item -LiteralPath (Join-Path $temp $name) -Destination $Destination -Force
    }
}
finally {
    Remove-Item -LiteralPath $temp -Recurse -Force
}
Write-Output "ConPTY $version is in $Destination"
