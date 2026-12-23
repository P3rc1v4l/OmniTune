<#
.SYNOPSIS
    Builds the release files from target\release\OmniTune.exe: ZIP (+ the two 1.x asset names), SHA-256
    files and the Setup.exe. Package layout is what Install.ps1 and the 1.x self update expect.
#>
[CmdletBinding()]
param(
    [string]$Exe = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release\OmniTune.exe'),
    [string]$OutDir = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist'),
    [switch]$NoSetup
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = (Get-Content (Join-Path $root 'VERSION') -Raw).Trim()
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "VERSION is not major.minor.patch: $version" }
if (-not (Select-String -LiteralPath (Join-Path $root 'Cargo.toml') -Pattern "^version = `"$([regex]::Escape($version))`"" -Quiet)) {
    throw 'VERSION and the workspace version in Cargo.toml differ'
}
if (-not (Test-Path -LiteralPath $Exe)) { throw "Missing $Exe (cargo build --release)" }

# A fresh Windows has no Visual C++ runtime: the program must not depend on it.
if ([Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($Exe)) -match 'vcruntime\d+\.dll') {
    throw "$Exe needs the Visual C++ runtime (build with +crt-static)"
}

$stage = Join-Path $OutDir 'stage'
Remove-Item -LiteralPath $OutDir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path (Join-Path $stage 'src') -Force | Out-Null
Copy-Item -LiteralPath $Exe -Destination (Join-Path $stage 'OmniTune.exe')
foreach ($f in 'VERSION', 'Install.ps1', 'Uninstall.ps1', 'Install.cmd', 'LICENSE', 'THIRD_PARTY_LICENSES.txt', 'README.md', 'CHANGELOG.md') {
    Copy-Item -LiteralPath (Join-Path $root $f) -Destination (Join-Path $stage $f)
}
Copy-Item -LiteralPath (Join-Path $root 'packaging\legacy\UpdateEngine.ps1') -Destination (Join-Path $stage 'src\UpdateEngine.ps1')

# Entries with '/' separators (zip standard); PowerShell 5.1's Compress-Archive writes '\'.
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = Join-Path $OutDir "OmniTune-v$version.zip"
$prefix = (Resolve-Path $stage).ProviderPath.TrimEnd('\') + '\'
$archive = [IO.Compression.ZipFile]::Open($zip, [IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($file in Get-ChildItem -LiteralPath $stage -Recurse -File) {
        $entry = $file.FullName.Substring($prefix.Length).Replace('\', '/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file.FullName, $entry, [IO.Compression.CompressionLevel]::Optimal)
    }
} finally { $archive.Dispose() }
# Same package under the asset names installed 1.x versions and OmniTune up to 2.0.1 look for.
$legacy = "UpdateCenter-v$version.zip", "ALERION-Update-v$version.zip"
foreach ($name in $legacy) { Copy-Item -LiteralPath $zip -Destination (Join-Path $OutDir $name) }
foreach ($name in @("OmniTune-v$version.zip") + $legacy) {
    $hash = (Get-FileHash -LiteralPath (Join-Path $OutDir $name) -Algorithm SHA256).Hash.ToLower()
    "$hash  $name" | Out-File -LiteralPath (Join-Path $OutDir "$name.sha256") -Encoding ascii
}
if (-not $NoSetup) { & (Join-Path $PSScriptRoot 'build-setup.ps1') -Zip $zip -OutDir $OutDir }
Remove-Item -LiteralPath $stage -Recurse -Force
Get-ChildItem -LiteralPath $OutDir | ForEach-Object { Write-Host ("{0,12:N0}  {1}" -f $_.Length, $_.Name) }
