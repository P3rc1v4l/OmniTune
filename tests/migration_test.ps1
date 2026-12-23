<#
.SYNOPSIS
    CI only (it installs software): installs Update Center 1.7.0, updates it to the freshly built
    package the way the 1.x updater does, checks the result and uninstalls.
#>
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'This test changes the system and runs only on CI.' }
$root = Split-Path -Parent $PSScriptRoot
$version = (Get-Content (Join-Path $root 'VERSION') -Raw).Trim()
$zip = Join-Path $root "dist\UpdateCenter-v$version.zip"
$pf = $env:ProgramFiles
$ps = Join-Path $env:WINDIR 'System32\WindowsPowerShell\v1.0\powershell.exe'
$fail = @()
function Check { param([bool]$Ok, [string]$Name) if ($Ok) { Write-Host "ok   $Name" } else { Write-Host "FAIL $Name"; $script:fail += $Name } }

# ---- 1.7.0 as users have it
$old = Join-Path $env:RUNNER_TEMP 'old'
New-Item -ItemType Directory -Path $old -Force | Out-Null
Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/P3rc1v4l/UpdateCenter/releases/download/v1.7.0/UpdateCenter-v1.7.0.zip' -OutFile "$old\o.zip"
Expand-Archive "$old\o.zip" -DestinationPath "$old\x" -Force
& $ps -NoProfile -ExecutionPolicy Bypass -File "$old\x\Install.ps1" -Quiet -NoLaunch
Check (Test-Path "$pf\Update Center\VERSION") '1.7.0 installed'
$cfgPath = "$env:ProgramData\UpdateCenter\config.json"
$cfg = Get-Content $cfgPath -Raw | ConvertFrom-Json
$cfg.Language = 'en'
$cfg.ExcludedPackages = @('Mozilla.Firefox')
$cfg.Schedule.Type = 'Weekly'; $cfg.Schedule.Time = '07:30'; $cfg.Schedule.DayOfWeek = 'Friday'
$cfg | ConvertTo-Json -Depth 8 | Set-Content $cfgPath -Encoding UTF8

# ---- the 1.x self update: same checks, same staging folder, same installer call
$stage = "$pf\UpdateCenter-Update\$version\x"
Expand-Archive -Path $zip -DestinationPath $stage -Force
$versionFile = Get-ChildItem $stage -Recurse -Filter 'VERSION' | Select-Object -First 1
Check ($versionFile.DirectoryName -eq (Resolve-Path $stage).ProviderPath) 'VERSION in package root'
Check ((Get-Content $versionFile.FullName -Raw).Trim() -eq $version) 'version matches'
Check (Test-Path "$stage\src\UpdateEngine.ps1") '1.x completeness check passes'
$p = Start-Process -FilePath $ps -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$stage\Install.ps1`" -NoLaunch -Quiet"
Start-Sleep -Seconds 20
Get-Content "$pf\OmniTune-install.log" -ErrorAction SilentlyContinue

Check ($p.ExitCode -eq 0) 'installer exit code'
Check (Test-Path "$pf\OmniTune\OmniTune.exe") 'OmniTune installed'
Check (-not (Test-Path "$pf\Update Center")) 'old program folder removed'
Check (-not (Test-Path "$env:ProgramData\UpdateCenter")) 'old data folder removed'
Check (-not (Get-ScheduledTask -TaskPath '\UpdateCenter\' -ErrorAction SilentlyContinue)) 'old tasks removed'
$m = Get-Content "$env:ProgramData\OmniTune\machine.json" -Raw | ConvertFrom-Json
Check ($m.excluded -contains 'winget|Mozilla.Firefox') 'exclusions migrated'
Check ($m.schedule.time -eq '07:30' -and $m.schedule.weekday -eq 4 -and $m.schedule.frequency -eq 'Weekly') 'schedule migrated'
$task = Get-ScheduledTask -TaskPath '\OmniTune\' -ErrorAction SilentlyContinue
Check ([bool]$task -and $task.Actions[0].Arguments -eq '--scheduled') 'maintenance task registered'
$acl = (Get-Acl "$env:ProgramData\OmniTune").Access | Where-Object { $_.IdentityReference -like '*Users' -and ($_.FileSystemRights -band [Security.AccessControl.FileSystemRights]::Write) }
Check (-not $acl) 'data folder not writable for users'

# ---- a second install over 2.x (what the 2.x self update does), then uninstall
Expand-Archive -Path $zip -DestinationPath "$old\pkg2" -Force
$p = Start-Process -FilePath $ps -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$old\pkg2\Install.ps1`" -NoLaunch -Quiet"
Check ($p.ExitCode -eq 0 -and (Test-Path "$pf\OmniTune\OmniTune.exe")) 'reinstall over 2.x'
& $ps -NoProfile -ExecutionPolicy Bypass -File "$pf\OmniTune\Uninstall.ps1"
Start-Sleep -Seconds 12
Check (-not (Test-Path "$pf\OmniTune")) 'uninstalled'
Check (-not (Get-ScheduledTask -TaskPath '\OmniTune\' -ErrorAction SilentlyContinue)) 'task removed'

if ($fail) { throw "Migration test failed: $($fail -join ', ')" }
