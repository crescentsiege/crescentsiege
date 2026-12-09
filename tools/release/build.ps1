<#
.SYNOPSIS
Builds the Windows release files: tools/release/build.ps1 windows-x86-64 [-Out DIR]

.DESCRIPTION
The Windows counterpart of tools/release/build.sh. On Windows x86-64 it writes to DIR:
  client.windows-x86-64\ and launcher.windows-x86-64\, the OPS-013 folder packages, and a .zip of each;
  CrescentSiege-<version>-windows-x86-64.zip, the player download, with cs-launcher.exe.

The version is the crate version shared by cs-client, cs-launcher, cs-pack and cs-server (cargo metadata).
DIR defaults to <cargo target dir>\dist\windows-x86-64. The script replaces only the outputs it writes.
Run tools/release/sums.sh DIR afterwards for SHA256SUMS.

The launcher compiles in CS_BUILD_URL and CS_BUILD_KEYS when they are set (docs/hosting.md). Set both or
neither. An empty value counts as unset.
#>
#Requires -Version 7
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('windows-x86-64')]
    [string] $Platform,
    [string] $Out
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Native {
    param([string] $Command, [string[]] $Arguments)
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Command $($Arguments -join ' ') failed with exit code $LASTEXITCODE" }
}

if (-not $IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw "build.ps1: $Platform builds natively on Windows x86-64"
}

# An empty variable would still reach the launcher's option_env! as set.
foreach ($name in 'CS_BUILD_URL', 'CS_BUILD_KEYS', 'CS_DEFAULT_REALM') {
    if ([string]::IsNullOrEmpty([Environment]::GetEnvironmentVariable($name))) {
        Remove-Item -Path "Env:$name" -ErrorAction SilentlyContinue
    }
}
$hasUrl = -not [string]::IsNullOrEmpty($env:CS_BUILD_URL)
$hasKeys = -not [string]::IsNullOrEmpty($env:CS_BUILD_KEYS)
if ($hasUrl -ne $hasKeys) { throw 'build.ps1: set both CS_BUILD_URL and CS_BUILD_KEYS, or neither' }

if ($Out -and -not [System.IO.Path]::IsPathRooted($Out)) { $Out = Join-Path (Get-Location).Path $Out }
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Set-Location $root

$metadata = (cargo metadata --no-deps --format-version 1) -join "`n"
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$metadata = $metadata | ConvertFrom-Json
$versions = @{}
foreach ($package in $metadata.packages) {
    if ($package.name -in 'cs-client', 'cs-launcher', 'cs-pack', 'cs-server') { $versions[$package.name] = $package.version }
}
if ($versions.Count -ne 4) { throw 'build.ps1: cargo metadata lacks one of cs-client, cs-launcher, cs-pack, cs-server' }
$distinct = @($versions.Values | Sort-Object -Unique)
if ($distinct.Count -ne 1) { throw "build.ps1: the programs have different versions: $($versions | Out-String)" }
$version = $distinct[0]
$targetDir = $metadata.target_directory
$bin = Join-Path $targetDir 'release'
if (-not $Out) { $Out = Join-Path $targetDir "dist\$Platform" }
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path

Write-Host "build.ps1: $Platform $version -> $Out"
if ($hasUrl) {
    Write-Host 'build.ps1: the launcher compiles in CS_BUILD_URL and CS_BUILD_KEYS'
} else {
    Write-Host 'build.ps1: CS_BUILD_URL and CS_BUILD_KEYS are not set; the launcher has no built-in build host'
}

Invoke-Native cargo @('build', '--release', '--locked', '-p', 'cs-client', '-p', 'cs-launcher')

$client = "client.$Platform"
$launcher = "launcher.$Platform"
$download = "CrescentSiege-$version-$Platform.zip"
foreach ($item in $client, $launcher, "$client-$version.zip", "$launcher-$version.zip", $download, 'SHA256SUMS') {
    $path = Join-Path $Out $item
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
}

# The OPS-013 descriptor, every file a raw client asset. UTF-8 without a byte order mark, LF line ends.
function Write-PackageToml([string] $Folder, [string] $Name) {
    $text = "name = `"$Name`"`nversion = `"$version`"`n`n[kinds]`nraw = [`"**`"]`n`n[roles]`nclient = [`"**`"]`n"
    [System.IO.File]::WriteAllText((Join-Path $Folder 'package.toml'), $text, [System.Text.UTF8Encoding]::new($false))
}

function New-Zip([string] $Path, [string] $Destination) {
    Compress-Archive -Path $Path -DestinationPath $Destination -CompressionLevel Optimal
    Write-Host "wrote $Destination"
}

# client.<platform>: bin\cs-client.exe, the formats it prints, and package.toml (PKG-062, OPS-013). The client
# loads nothing else beside its executable; portable.toml is the player's own choice.
$clientDir = Join-Path $Out $client
New-Item -ItemType Directory -Force -Path (Join-Path $clientDir 'bin') | Out-Null
Copy-Item -LiteralPath (Join-Path $bin 'cs-client.exe') -Destination (Join-Path $clientDir 'bin\cs-client.exe')
# cmd's redirection keeps the printed bytes unchanged; PowerShell's would re-encode them.
Push-Location $clientDir
try {
    Invoke-Native cmd.exe @('/d', '/c', 'bin\cs-client.exe --formats > formats.json')
} finally {
    Pop-Location
}
Get-Content -Raw -LiteralPath (Join-Path $clientDir 'formats.json') | ConvertFrom-Json | Out-Null
Write-PackageToml $clientDir $client
New-Zip $clientDir (Join-Path $Out "$client-$version.zip")

# launcher.<platform>: cs-launcher.exe at its root (PKG-062).
$launcherDir = Join-Path $Out $launcher
New-Item -ItemType Directory -Force -Path $launcherDir | Out-Null
Copy-Item -LiteralPath (Join-Path $bin 'cs-launcher.exe') -Destination (Join-Path $launcherDir 'cs-launcher.exe')
Write-PackageToml $launcherDir $launcher
New-Zip $launcherDir (Join-Path $Out "$launcher-$version.zip")

# The player download: the launcher alone.
New-Zip (Join-Path $launcherDir 'cs-launcher.exe') (Join-Path $Out $download)

Write-Host 'build.ps1: done'
