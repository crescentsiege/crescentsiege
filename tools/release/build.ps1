<#
.SYNOPSIS
Builds the Windows release files: tools/release/build.ps1 windows-x86-64 [-Out DIR]

.DESCRIPTION
The Windows counterpart of tools/release/build.sh. On Windows x86-64 it writes to DIR:
  client.windows-x86-64\ and launcher.windows-x86-64\, the OPS-013 folder packages, and a .zip of each;
  CrescentSiege-<version>-windows-x86-64.zip, the player download, with cs-launcher.exe;
  CrescentSiege-<version>-cs-pack-windows-x86-64.zip, -cs-server-windows-x86-64.zip,
  -client-windows-x86-64.zip and -cs-playtest-windows-x86-64.zip, the realm downloads.

The realm downloads are for people who run their own realm from the release (docs/hosting.md, "Run your own
realm from release binaries"), as in build.sh. Each one has a folder of the archive's own name at its root,
holding the program (or, for -client-, the client.windows-x86-64 folder package unchanged; for -cs-playtest-,
cs-playtest.exe with the cs-server.exe, cs-pack.exe, cs-client.exe and cs-launcher.exe it runs,
docs/playtest.md), LICENSE-APACHE, LICENSE-MIT and a README.txt made from tools/release/README.<tool>.txt.

The version is the crate version shared by cs-client, cs-launcher, cs-pack and cs-server (cargo metadata).
Before building anything, the script fails unless that version is newer than the last published one in
tools/release/published-version, because installed launchers update only to a newer version (LCH-024). To
rebuild the published version anyway, set CS_RELEASE_SAME_VERSION=1; an empty value counts as unset.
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

# The same check as tools/release/check-version.sh: the version must be newer than the one line of
# published-version that is neither blank nor a # comment, compared as MAJOR.MINOR.PATCH numbers.
$sameVersion = [Environment]::GetEnvironmentVariable('CS_RELEASE_SAME_VERSION')
if (-not [string]::IsNullOrEmpty($sameVersion) -and $sameVersion -ne '1') {
    throw "build.ps1: CS_RELEASE_SAME_VERSION must be 1 or empty, not '$sameVersion'"
}
$record = Join-Path $PSScriptRoot 'published-version'
if (-not (Test-Path -LiteralPath $record -PathType Leaf)) { throw "build.ps1: $record is missing" }
$recordLines = @(Get-Content -LiteralPath $record | ForEach-Object { $_.Trim() } |
        Where-Object { $_ -ne '' -and -not $_.StartsWith('#') })
if ($recordLines.Count -ne 1) {
    throw "build.ps1: $record must hold exactly one version line, found $($recordLines.Count)"
}
$published = $recordLines[0]
function Get-VersionParts([string] $Value) {
    if (-not ($Value -cmatch '\A(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\z')) {
        throw "build.ps1: '$Value' is not a MAJOR.MINOR.PATCH version"
    }
    return @(1..3 | ForEach-Object { [System.Numerics.BigInteger]::Parse($Matches[$_]) })
}
$versionParts = @(Get-VersionParts $version)
$publishedParts = @(Get-VersionParts $published)
$order = 0
for ($i = 0; $i -lt 3 -and $order -eq 0; $i++) { $order = $versionParts[$i].CompareTo($publishedParts[$i]) }
if ($order -lt 0) {
    throw ("build.ps1: release version $version is older than the published $published ($record). " +
        "Bump [workspace.package] version in Cargo.toml above $published.")
}
if ($order -eq 0) {
    if ($sameVersion -ne '1') {
        throw ("build.ps1: release version $version equals the published $published ($record). " +
            "Bump [workspace.package] version in Cargo.toml above $published, or set CS_RELEASE_SAME_VERSION=1 " +
            "to rebuild $published (installed launchers will not update to it).")
    }
    Write-Warning "CS_RELEASE_SAME_VERSION=1: building $version, which is already published."
    Write-Warning 'Installed launchers will NOT update themselves to this build (LCH-024); only a newer version reaches them.'
    Write-Warning 'Bump the workspace version unless that is intended.'
} else {
    Write-Host "build.ps1: release version $version is newer than the published $published"
}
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

Invoke-Native cargo @('build', '--release', '--locked', '-p', 'cs-client', '-p', 'cs-launcher', '-p', 'cs-pack',
    '-p', 'cs-server', '-p', 'cs-playtest')

$client = "client.$Platform"
$launcher = "launcher.$Platform"
$download = "CrescentSiege-$version-$Platform.zip"
$realmDownloads = @('cs-pack', 'cs-server', 'client', 'cs-playtest' |
        ForEach-Object { "CrescentSiege-$version-$_-$Platform.zip" })
$outputs = @($client, $launcher, "$client-$version.zip", "$launcher-$version.zip", $download, 'SHA256SUMS') + $realmDownloads
foreach ($item in $outputs) {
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

# New-RealmDownload <tool> <paths>: CrescentSiege-<version>-<tool>-<platform>.zip with the paths, the licences
# and README.txt from README.<tool>.txt in a folder of the same name. Directories are copied whole.
# The folders are put together under the target directory, as build.sh does, and removed afterwards.
$work = Join-Path $targetDir "release-work.$([guid]::NewGuid().ToString('N'))"
function New-RealmDownload([string] $Tool, [string[]] $Paths) {
    $name = "CrescentSiege-$version-$Tool-$Platform"
    $dir = Join-Path $work $name
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    foreach ($path in $Paths) { Copy-Item -LiteralPath $path -Destination $dir -Recurse }
    foreach ($licence in 'LICENSE-APACHE', 'LICENSE-MIT') {
        Copy-Item -LiteralPath (Join-Path $root $licence) -Destination $dir
    }
    $readme = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot "README.$Tool.txt"))
    $readme = $readme.Replace('@VERSION@', $version).Replace('@PLATFORM@', $Platform).Replace('@PACKAGE@', $client)
    [System.IO.File]::WriteAllText((Join-Path $dir 'README.txt'), $readme, [System.Text.UTF8Encoding]::new($false))
    New-Zip $dir (Join-Path $Out "$name.zip")
}
try {
    New-RealmDownload 'cs-pack' @(Join-Path $bin 'cs-pack.exe')
    New-RealmDownload 'cs-server' @((Join-Path $bin 'cs-server.exe'), (Join-Path $root 'deploy/server.example.toml'))
    # The same client package as client.<platform>-<version>.zip, for a realm's own build host.
    New-RealmDownload 'client' @($clientDir)
    # The local playtest from a release (docs/playtest.md): cs-playtest.exe uses the four programs beside it as
    # they are. It reads nothing else from the engine tree: its server configuration is built in.
    New-RealmDownload 'cs-playtest' @((Join-Path $bin 'cs-playtest.exe'), (Join-Path $bin 'cs-server.exe'),
        (Join-Path $bin 'cs-pack.exe'), (Join-Path $clientDir 'bin\cs-client.exe'),
        (Join-Path $launcherDir 'cs-launcher.exe'))
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host 'build.ps1: done'
