<#
.SYNOPSIS
    Removes OmniTune (maintenance task, shortcuts, Apps & Features entry, program folder).
    Windows settings changed with the optimisation module stay as they are: revert them in the app
    before uninstalling if you want the previous values back.
.PARAMETER KeepData
    Keep settings, history and saved previous values in C:\ProgramData\OmniTune.
#>
[CmdletBinding()]
param([switch]$KeepData)

# No module may come from a folder a normal user can write to (see Install.ps1).
$env:PSModulePath = "$PSHOME\Modules"
$ErrorActionPreference = 'Stop'
$system32 = [Environment]::GetFolderPath('System')
$ps = Join-Path $system32 'WindowsPowerShell\v1.0\powershell.exe'
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $argList = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    if ($KeepData) { $argList += ' -KeepData' }
    Start-Process -FilePath $ps -Verb RunAs -ArgumentList $argList
    exit 0
}
$programFiles = [Environment]::GetFolderPath('ProgramFiles')
$programData = [Environment]::GetFolderPath('CommonApplicationData')
$target = Join-Path $programFiles 'OmniTune'
$exe = Join-Path $target 'OmniTune.exe'

# Never cut a running installation or cleanup: wait for the lock.
$lockDir = Join-Path $programData 'OmniTune\private'
if (Test-Path -LiteralPath $lockDir) {
    $lock = $null
    $deadline = (Get-Date).AddMinutes(10)
    while (-not $lock) {
        try { $lock = [IO.File]::Open((Join-Path $lockDir 'run.lock'), 'OpenOrCreate', 'ReadWrite', 'None') }
        catch {
            if ((Get-Date) -gt $deadline) {
                Write-Host 'OmniTune is busy - please try again when it has finished.' -ForegroundColor Red
                Start-Sleep -Seconds 5
                exit 1
            }
            Start-Sleep -Seconds 3
        }
    }
    $lock.Dispose()
}
Get-CimInstance Win32_Process -Filter "Name = 'OmniTune.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.ExecutablePath -like "$target\*" } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
Start-Sleep -Seconds 1
if (Test-Path -LiteralPath $exe) { Start-Process -FilePath $exe -ArgumentList '--remove-schedule' -WindowStyle Hidden -Wait }
foreach ($dir in @([Environment]::GetFolderPath('Desktop'), (Join-Path $programData 'Microsoft\Windows\Start Menu\Programs'))) {
    Remove-Item -LiteralPath (Join-Path $dir 'OmniTune.lnk') -Force -ErrorAction SilentlyContinue
}
Remove-Item 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\OmniTune' -Recurse -Force -ErrorAction SilentlyContinue
# The optional notification at sign-in (of the account that uninstalls).
Remove-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'OmniTune Updates' -ErrorAction SilentlyContinue
Remove-Item 'HKCU:\Software\Classes\AppUserModelId\ALERION.OmniTune' -Recurse -Force -ErrorAction SilentlyContinue
if (-not $KeepData) {
    foreach ($d in @((Join-Path $programData 'OmniTune'), (Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'OmniTune'))) {
        # rd does not follow links that may sit in these folders.
        if (Test-Path -LiteralPath $d) {
            Start-Process -FilePath (Join-Path $system32 'cmd.exe') -ArgumentList "/d /c rd /s /q `"$d`"" -WindowStyle Hidden -Wait
        }
    }
}
# This script lives in the folder it deletes: remove it from a detached process.
$targets = @($target, (Join-Path $programFiles 'OmniTune-Update'), "$target.bak", "$target.new")
$list = ($targets | ForEach-Object { "'$_'" }) -join ','
$cmd = "Start-Sleep -Seconds 2; foreach (`$t in @($list)) { for (`$i = 0; `$i -lt 5 -and (Test-Path -LiteralPath `$t); `$i++) { Remove-Item -LiteralPath `$t -Recurse -Force -ErrorAction SilentlyContinue; Start-Sleep -Seconds 1 } }"
Start-Process -FilePath $ps -WindowStyle Hidden -WorkingDirectory $system32 -ArgumentList "-NoProfile -Command $cmd"
Write-Host 'OmniTune removed (the program folder is deleted in a few seconds).' -ForegroundColor Green
