# Build, sign and publish a release.
#   powershell -ExecutionPolicy Bypass -File scripts\publish.ps1 -Version 0.2.1
# Needs: cargo, an authenticated gh, and %USERPROFILE%\.rfo-signing\ed25519.key
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Notes = ""
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = "Stop"

$repo = "L1112233DDD/rfo-engine"
$root = Split-Path -Parent $PSScriptRoot

function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program $($Arguments -join ' ') failed with exit code $LASTEXITCODE"
    }
}

if ($Version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') {
    throw "Version must look like 1.2.3, got '$Version'"
}
foreach ($tool in "cargo", "gh") {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "$tool is not on PATH" }
}
$keyFile = Join-Path $env:USERPROFILE ".rfo-signing\ed25519.key"
if (-not (Test-Path -LiteralPath $keyFile)) { throw "Signing key not found: $keyFile" }

$manifestPath = Join-Path $root "Cargo.toml"
$lockPath = Join-Path $root "Cargo.lock"
$manifestBytes = [IO.File]::ReadAllBytes($manifestPath)
$lockBytes = [IO.File]::ReadAllBytes($lockPath)

$pattern = New-Object Text.RegularExpressions.Regex '(?s)(\[workspace\.package\][^\[]*?\bversion\s*=\s*")([^"]+)(")'
$text = [IO.File]::ReadAllText($manifestPath)
$match = $pattern.Match($text)
if (-not $match.Success) { throw "No [workspace.package] version in $manifestPath" }
$current = $match.Groups[2].Value
if ([version]$Version -le [version]$current) {
    throw "Version $Version must be newer than $current (launchers refuse downgrades)"
}

Push-Location -LiteralPath $root
$published = $false
try {
    Invoke-Checked gh @("auth", "status")

    $bumped = $pattern.Replace($text, ('${1}' + $Version + '${3}'), 1)
    [IO.File]::WriteAllText($manifestPath, $bumped, (New-Object Text.UTF8Encoding $true))

    Invoke-Checked cargo @("test", "-p", "rfo-launcher")
    Invoke-Checked cargo @("build", "--release", "-p", "rfo-launcher", "-p", "rfo-bridge")

    $release = Join-Path $root "target\release"
    $out = Join-Path $root "target\release-assets\v$Version"
    New-Item -ItemType Directory -Force -Path $out | Out-Null
    foreach ($name in "rfo_bridge.dll", "rfo-launcher.exe") {
        Copy-Item -LiteralPath (Join-Path $release $name) -Destination (Join-Path $out $name) -Force
    }
    Invoke-Checked (Join-Path $release "rfo-sign.exe") @("release", $out, $Version)

    $assets = "rfo_bridge.dll", "rfo-launcher.exe", "manifest.json", "manifest.sig" |
        ForEach-Object { Join-Path $out $_ }
    if (-not $Notes) { $Notes = "RFO Engine $Version" }
    Invoke-Checked gh (@("release", "create", "v$Version") + $assets +
        @("--repo", $repo, "--title", "v$Version", "--notes", $Notes, "--latest"))
    $published = $true
    Write-Host "Published v$Version to https://github.com/$repo/releases"
}
finally {
    if (-not $published) {
        [IO.File]::WriteAllBytes($manifestPath, $manifestBytes)
        [IO.File]::WriteAllBytes($lockPath, $lockBytes)
        Write-Warning "Not published; Cargo.toml and Cargo.lock restored."
    }
    Pop-Location
}
