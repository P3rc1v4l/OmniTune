<#
.SYNOPSIS
    Online installer for OmniTune (formerly Update Center). Run in PowerShell:

        irm https://raw.githubusercontent.com/P3rc1v4l/UpdateCenter/main/get.ps1 | iex

    Downloads the latest release from GitHub, verifies its SHA-256 checksum, unpacks it to a
    temporary folder and starts the installer (one administrator prompt).
#>
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
$ps = [Environment]::GetFolderPath('System') + '\WindowsPowerShell\v1.0\powershell.exe'
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    # Elevate first, download afterwards: nothing that will run as administrator ever lies in a
    # folder other programs of this user can change.
    Start-Process -FilePath $ps -Verb RunAs -ArgumentList '-NoProfile -ExecutionPolicy Bypass -Command "$env:PSModulePath = $PSHOME + ''\Modules''; irm https://raw.githubusercontent.com/P3rc1v4l/UpdateCenter/main/get.ps1 | iex"'
    return
}
$env:PSModulePath = "$PSHOME\Modules"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13 } catch { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 }

$repo = 'P3rc1v4l/UpdateCenter'
$headers = @{ 'User-Agent' = 'OmniTune-Setup'; 'Accept' = 'application/vnd.github+json' }
Write-Host 'OmniTune - downloading the latest version ...' -ForegroundColor Cyan
$rel = Invoke-RestMethod -UseBasicParsing -Uri "https://api.github.com/repos/$repo/releases/latest" -Headers $headers
$tag = ([string]$rel.tag_name).TrimStart('v')
$zipAsset = @($rel.assets | Where-Object { $_.name -eq "UpdateCenter-v$tag.zip" }) | Select-Object -First 1
$shaAsset = @($rel.assets | Where-Object { $_.name -eq "UpdateCenter-v$tag.zip.sha256" }) | Select-Object -First 1
if (-not $zipAsset -or -not $shaAsset) { throw "Release v$tag has no UpdateCenter package." }
foreach ($a in @($zipAsset, $shaAsset)) { if (([uri]$a.browser_download_url).Host -ne 'github.com') { throw 'Unexpected download host.' } }

$work = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) ("OmniTune-Update\setup-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$zip = Join-Path $work 'UpdateCenter.zip'
Invoke-WebRequest -UseBasicParsing -Uri $zipAsset.browser_download_url -OutFile $zip -Headers $headers
$sha = (Invoke-WebRequest -UseBasicParsing -Uri $shaAsset.browser_download_url -Headers $headers).Content
if ($sha -is [byte[]]) { $sha = [Text.Encoding]::ASCII.GetString($sha) }
$expected = ([string]$sha).Trim().Split(' ')[0].ToLowerInvariant()
$actual = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
if ($expected -ne $actual) { throw 'Checksum mismatch - download rejected.' }
Write-Host "Version $tag verified (SHA-256 OK). Starting the installer ..." -ForegroundColor Green

$app = Join-Path $work 'app'
Expand-Archive -Path $zip -DestinationPath $app -Force
Get-ChildItem $app -Recurse -File | Unblock-File -ErrorAction SilentlyContinue
Start-Process -FilePath $ps -Wait -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$(Join-Path $app 'Install.ps1')`""
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
Write-Host 'Done. OmniTune is on your desktop and in the Start menu.' -ForegroundColor Green
