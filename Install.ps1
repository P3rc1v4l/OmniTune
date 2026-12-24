<#
.SYNOPSIS
    Installs or upgrades OmniTune: copies the program to Program Files (admin protected), takes over
    settings and history from Update Center 1.x, registers the maintenance task and creates the
    shortcuts. The 1.x installation is removed only after the new one has been verified.
.PARAMETER NoLaunch
    Do not open the app afterwards (it is reopened anyway if it was open before the upgrade).
.PARAMETER Quiet
    Used by the self update (of 1.x and 2.x) and by Alerion Hub: waits for a running operation,
    no console output.
#>
[CmdletBinding()]
param([switch]$NoLaunch, [switch]$Quiet)

# First of all: an elevated PowerShell must not load modules from folders a normal user can write
# to (Documents comes first by default). No cmdlet may run before this line.
$env:PSModulePath = "$PSHOME\Modules"
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$system32 = [Environment]::GetFolderPath('System')
$ps = Join-Path $system32 'WindowsPowerShell\v1.0\powershell.exe'

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $argList = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    if ($NoLaunch) { $argList += ' -NoLaunch' }
    if ($Quiet) { $argList += ' -Quiet' }
    Start-Process -FilePath $ps -Verb RunAs -ArgumentList $argList
    exit 0
}
$programFiles = [Environment]::GetFolderPath('ProgramFiles')
$programData = [Environment]::GetFolderPath('CommonApplicationData')
$target = Join-Path $programFiles 'OmniTune'
$staged = "$target.new"
$backup = "$target.bak"
$dataDir = Join-Path $programData 'OmniTune'
$legacyDirs = @((Join-Path $programFiles 'Update Center'), (Join-Path $programFiles 'ALERION Update'))
$legacyData = Join-Path $programData 'UpdateCenter'
$installLog = Join-Path $programFiles 'OmniTune-install.log'
$uninstallKey = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\OmniTune'

function Say { param([string]$Text, [string]$Color = 'Gray') if (-not $Quiet) { Write-Host $Text -ForegroundColor $Color } }
function Write-InstallLog { param([string]$Text) try { Add-Content -LiteralPath $installLog -Value ("{0:yyyy-MM-dd HH:mm:ss}  {1}" -f (Get-Date), $Text) -Encoding UTF8 } catch { } }
function Stop-Install {
    param([string]$Text, [int]$Code = 1)
    Write-InstallLog "ABORT: $Text"
    if (-not $Quiet) { Write-Host $Text -ForegroundColor Red }
    exit $Code
}
try { if ((Test-Path -LiteralPath $installLog) -and (Get-Item -LiteralPath $installLog).Length -gt 512KB) { Remove-Item -LiteralPath $installLog -Force } } catch { }
Write-InstallLog "Install from $here (quiet=$Quiet)"
trap { Write-InstallLog ("ERROR: {0}`n{1}" -f $_.Exception.Message, $_.ScriptStackTrace); break }

# ------------------------------------------------------------------ preflight: never start from an incomplete package
foreach ($r in @('VERSION', 'Install.ps1', 'Uninstall.ps1', 'OmniTune.exe', 'src\UpdateEngine.ps1')) {
    $p = Join-Path $here $r
    if (-not (Test-Path -LiteralPath $p -PathType Leaf) -or (Get-Item -LiteralPath $p).Length -eq 0) {
        Stop-Install "Package incomplete: $r - nothing was changed." 2
    }
}
$version = (Get-Content -LiteralPath (Join-Path $here 'VERSION') -Raw).Trim()

# ------------------------------------------------------------------ wait for running operations (old and new)
$deadline = (Get-Date).AddMinutes($(if ($Quiet) { 60 } else { 1 }))
function Get-AppProcess {
    Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe' OR Name = 'OmniTune.exe'" | Where-Object {
        if ($_.ProcessId -eq $PID) { return $false }
        if ($_.Name -eq 'OmniTune.exe') { return ($_.ExecutablePath -like "$target\*") }
        $cl = $_.CommandLine
        return [bool]($cl -and @($legacyDirs | Where-Object { $cl -like "*$_\src\*" }).Count)
    }
}
while (@(Get-AppProcess | Where-Object { $_.CommandLine -like '*UpdateEngine.ps1*' -or $_.CommandLine -like '*--scheduled*' }).Count) {
    if ((Get-Date) -gt $deadline) { Stop-Install 'An update run is active - please try again when it has finished.' }
    Start-Sleep -Seconds 5
}
# Holds the run lock of the running 2.x app/worker; waits while it is busy.
$runLock = $null
$lockDir = Join-Path $dataDir 'private'
if (Test-Path -LiteralPath $lockDir) {
    while (-not $runLock) {
        try { $runLock = [IO.File]::Open((Join-Path $lockDir 'run.lock'), 'OpenOrCreate', 'ReadWrite', 'None') }
        catch {
            if ((Get-Date) -gt $deadline) { Stop-Install 'OmniTune is busy - please try again when it has finished.' }
            Start-Sleep -Seconds 5
        }
    }
}
$running = @(Get-AppProcess)
$wasOpen = @($running | Where-Object { ($_.Name -eq 'OmniTune.exe' -and $_.CommandLine -notlike '*--worker*' -and $_.CommandLine -notlike '*--notify*') -or $_.CommandLine -like '*Gui.ps1*' }).Count -gt 0
$running | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
if ($running.Count) { Start-Sleep -Seconds 1 }

# ------------------------------------------------------------------ copy next to the target, then swap
# A run that was interrupted between the two renames left only the backup: bring it back first.
if (-not (Test-Path -LiteralPath $target) -and (Test-Path -LiteralPath $backup)) {
    Rename-Item -LiteralPath $backup -NewName (Split-Path $target -Leaf)
}
foreach ($d in @($staged, $backup)) { if (Test-Path -LiteralPath $d) { Remove-Item -LiteralPath $d -Recurse -Force } }
New-Item -ItemType Directory -Path $staged | Out-Null
foreach ($item in @('OmniTune.exe', 'VERSION', 'Uninstall.ps1', 'Install.ps1', 'LICENSE', 'THIRD_PARTY_LICENSES.txt', 'README.md', 'CHANGELOG.md')) {
    $from = Join-Path $here $item
    if (Test-Path -LiteralPath $from) { Copy-Item -LiteralPath $from -Destination (Join-Path $staged $item) -Force }
}
Get-ChildItem -LiteralPath $staged -File | Unblock-File -ErrorAction SilentlyContinue

# The new program has to start and report the package version before anything is replaced.
$check = Join-Path $staged 'version.txt'
$p = Start-Process -FilePath (Join-Path $staged 'OmniTune.exe') -ArgumentList '--version' -WindowStyle Hidden -Wait -PassThru -RedirectStandardOutput $check
$reported = if (Test-Path -LiteralPath $check) { ([string](Get-Content -LiteralPath $check -Raw)).Trim() } else { '' }
Remove-Item -LiteralPath $check -Force -ErrorAction SilentlyContinue
if ($p.ExitCode -ne 0 -or $reported -ne $version) {
    Remove-Item -LiteralPath $staged -Recurse -Force -ErrorAction SilentlyContinue
    Stop-Install "The new program did not start correctly (exit $($p.ExitCode), version '$reported') - nothing was changed."
}

if (Test-Path -LiteralPath $target) { Rename-Item -LiteralPath $target -NewName (Split-Path $backup -Leaf) }
try {
    Rename-Item -LiteralPath $staged -NewName (Split-Path $target -Leaf)
} catch {
    if (Test-Path -LiteralPath $backup) { Rename-Item -LiteralPath $backup -NewName (Split-Path $target -Leaf) }
    Stop-Install "Could not put the new files in place: $($_.Exception.Message)"
}
$exe = Join-Path $target 'OmniTune.exe'
if ($runLock) { $runLock.Dispose(); $runLock = $null }

# ------------------------------------------------------------------ data folder, migration, task
$m = Start-Process -FilePath $exe -ArgumentList '--migrate' -WindowStyle Hidden -Wait -PassThru
if ($m.ExitCode -ne 0) {
    Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $backup) { Rename-Item -LiteralPath $backup -NewName (Split-Path $target -Leaf) }
    Stop-Install 'Settings could not be prepared - the previous version was kept.'
}
Remove-Item -LiteralPath $backup -Recurse -Force -ErrorAction SilentlyContinue
$s = Start-Process -FilePath $exe -ArgumentList '--apply-schedule' -WindowStyle Hidden -Wait -PassThru
if ($s.ExitCode -ne 0) { Write-InstallLog 'WARN: maintenance task could not be registered' }

# ------------------------------------------------------------------ shortcuts and Apps & Features
$shell = New-Object -ComObject WScript.Shell
$desktop = [Environment]::GetFolderPath('Desktop')
$startMenu = Join-Path $programData 'Microsoft\Windows\Start Menu\Programs'
foreach ($dir in @($desktop, $startMenu)) {
    $lnk = $shell.CreateShortcut((Join-Path $dir 'OmniTune.lnk'))
    $lnk.TargetPath = $exe
    $lnk.WorkingDirectory = $target
    $lnk.Description = 'OmniTune - updates, cleanup and Windows optimisation'
    $lnk.Save()
}
New-Item -Path $uninstallKey -Force | Out-Null
$props = @{
    DisplayName     = 'OmniTune'
    DisplayVersion  = $version
    Publisher       = 'ALERION Studios'
    DisplayIcon     = $exe
    InstallLocation = $target
    UninstallString = "`"$ps`" -NoProfile -ExecutionPolicy Bypass -File `"$target\Uninstall.ps1`""
}
foreach ($k in $props.Keys) { New-ItemProperty -Path $uninstallKey -Name $k -Value $props[$k] -PropertyType String -Force | Out-Null }
New-ItemProperty -Path $uninstallKey -Name NoModify -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name NoRepair -Value 1 -PropertyType DWord -Force | Out-Null

# ------------------------------------------------------------------ remove 1.x (the new version is installed)
foreach ($tp in @('\UpdateCenter\', '\ALERION\')) {
    Get-ScheduledTask -TaskPath $tp -ErrorAction SilentlyContinue |
        Where-Object { $_.TaskName -like 'Update Center*' -or $_.TaskName -like 'ALERION*' } |
        ForEach-Object { Unregister-ScheduledTask -TaskPath $tp -TaskName $_.TaskName -Confirm:$false -ErrorAction SilentlyContinue }
}
foreach ($dir in @($desktop, $startMenu)) {
    foreach ($name in @('Update Center.lnk', 'ALERION Update.lnk')) { Remove-Item -LiteralPath (Join-Path $dir $name) -Force -ErrorAction SilentlyContinue }
}
foreach ($key in @('UpdateCenter', 'ALERION Update')) {
    Remove-Item "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$key" -Recurse -Force -ErrorAction SilentlyContinue
}
if ((Test-Path -LiteralPath $legacyData) -and (Test-Path -LiteralPath (Join-Path $dataDir 'machine.json'))) {
    # rd removes links (also ones planted inside) without following them; Remove-Item would follow.
    Start-Process -FilePath (Join-Path $system32 'cmd.exe') -ArgumentList "/d /c rd /s /q `"$legacyData`"" -WindowStyle Hidden -Wait
}
# The old program folders may contain the running 1.x script: delete them from a detached process.
$gone = @($legacyDirs) + @((Join-Path $programFiles 'Update Center.bak'))
$staging = @((Join-Path $programFiles 'UpdateCenter-Update'), (Join-Path $programFiles 'OmniTune-Update'))
$gone += $staging
$list = (@($gone | Where-Object { Test-Path -LiteralPath $_ }) | ForEach-Object { "'$($_ -replace "'", "''")'" }) -join ','
if ($list) {
    $cmd = "Start-Sleep -Seconds 8; foreach (`$d in @($list)) { Remove-Item -LiteralPath `$d -Recurse -Force -ErrorAction SilentlyContinue }"
    Start-Process -FilePath $ps -WindowStyle Hidden -WorkingDirectory $system32 -ArgumentList "-NoProfile -Command $cmd"
}

Write-InstallLog "Installed version $version"
Say "OmniTune $version installed." Green
# Through Explorer, so the window starts without administrator rights.
if (-not $NoLaunch -or $wasOpen) { Start-Process -FilePath (Join-Path ([Environment]::GetFolderPath('Windows')) 'explorer.exe') -ArgumentList "`"$exe`"" }
