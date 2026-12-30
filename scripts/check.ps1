<#
.SYNOPSIS
Runs every check that a pull request has to pass. CI runs this same script.
#>
$ErrorActionPreference = 'Stop'

function Invoke-Cargo {
    Write-Host "==> cargo $args" -ForegroundColor Cyan
    & cargo @args
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED ($LASTEXITCODE): cargo $args" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    Invoke-Cargo fmt --all --check
    Invoke-Cargo clippy --workspace --all-targets '--' -D warnings
    Invoke-Cargo test --workspace
    Invoke-Cargo build --release
}
finally {
    Pop-Location
}
Write-Host 'All checks passed.' -ForegroundColor Green
