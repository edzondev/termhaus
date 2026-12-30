<#
.SYNOPSIS
Packs the release build in a ZIP file, with Microsoft's conpty.dll and OpenConsole.exe beside
termhaus.exe.

.DESCRIPTION
The three have to stay together: termhaus.exe only looks for conpty.dll in its own directory, and so
does conpty.dll for OpenConsole.exe. Without them, Termhaus uses the console host of Windows, which
is older.

Writes target\dist\termhaus-<version>-x86_64-pc-windows-msvc.zip, with a directory of the same name
inside.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    & cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed.' }
    $metadata = & cargo metadata --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $metadata = $metadata | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -EQ 'termhaus').version

    $name = "termhaus-$version-x86_64-pc-windows-msvc"
    $directory = Join-Path $metadata.target_directory "dist\$name"
    if (Test-Path -LiteralPath $directory) {
        Remove-Item -LiteralPath $directory -Recurse -Force
    }
    $null = New-Item -ItemType Directory -Path $directory
    Copy-Item -LiteralPath (Join-Path $metadata.target_directory 'release\termhaus.exe') $directory
    Copy-Item -LiteralPath 'LICENSE', 'THIRD-PARTY-NOTICES.txt' $directory
    & (Join-Path $PSScriptRoot 'fetch-conpty.ps1') -Destination $directory

    $archive = "$directory.zip"
    Compress-Archive -LiteralPath $directory -DestinationPath $archive -Force

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        $packed = $zip.Entries | ForEach-Object { $_.FullName.Replace('\', '/') }
    }
    finally {
        $zip.Dispose()
    }
    foreach ($file in 'termhaus.exe', 'conpty.dll', 'OpenConsole.exe') {
        if ("$name/$file" -notin $packed) { throw "$archive does not contain $file." }
    }
    Write-Output "Package: $archive"
    $packed | ForEach-Object { Write-Output "  $_" }
}
finally {
    Pop-Location
}
