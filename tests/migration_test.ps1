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
Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/P3rc1v4l/OmniTune/releases/download/v1.7.0/UpdateCenter-v1.7.0.zip' -OutFile "$old\o.zip"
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
$p = Start-Process -FilePath $ps -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$old\pkg2\Install.ps1`" -NoLaunch -Quiet -Target `"$pf\OmniTune`""
Check ($p.ExitCode -eq 0 -and (Test-Path "$pf\OmniTune\OmniTune.exe")) 'reinstall over 2.x'

# ---- a real unattended run of the installed program (takes the run lock)
$machine = "$env:ProgramData\OmniTune\machine.json"
$m = Get-Content $machine -Raw | ConvertFrom-Json
$m.schedule.install_updates = $false
$m.schedule.cleanup = @('temp-user')
[IO.File]::WriteAllText($machine, ($m | ConvertTo-Json -Depth 8))
$p = Start-Process -FilePath "$pf\OmniTune\OmniTune.exe" -ArgumentList '--scheduled' -Wait -PassThru
$last = Get-ChildItem "$env:ProgramData\OmniTune\history\*.json" | Sort-Object { [long]$_.BaseName } | Select-Object -Last 1
$entry = Get-Content $last.FullName -Raw -Encoding UTF8 | ConvertFrom-Json
Write-Host (Get-Content $last.FullName -Raw -Encoding UTF8)
Check ($p.ExitCode -eq 0) 'scheduled run exit code'
Check (@($entry.report.outcomes | Where-Object { $_.status -eq 'Failed' }).Count -eq 0 -and @($entry.report.outcomes).Count -gt 0 -and $entry.module -ne 'Overview') 'scheduled cleanup really ran'

# ---- the window, started with administrator rights, must not crash (101 = panic)
$w = Start-Process -FilePath "$pf\OmniTune\OmniTune.exe" -PassThru
Start-Sleep -Seconds 15
if ($w.HasExited) {
    Write-Host "window exited with $($w.ExitCode) (no OpenGL on this machine is possible)"
    Check ($w.ExitCode -ne 101) 'window did not panic'
} else {
    Write-Host 'ok   window stays open'
    Stop-Process -Id $w.Id -Force
}

# ---- the question itself, loaded out of the installer (CI never gets to see it otherwise)
$ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $root 'Install.ps1'), [ref]$null, [ref]$null)
foreach ($fn in $ast.FindAll({ param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and @('Get-RootProblem', 'Resolve-Root', 'Show-FolderDialog') -contains $n.Name }, $true)) {
    Invoke-Expression $fn.Extent.Text
}
$defaultTarget = "$pf\OmniTune"
New-Item -ItemType Directory -Path (Join-Path $root 'dist-dialog') -Force | Out-Null
$shot = Join-Path $root 'dist-dialog\folder-dialog.png'
$got = Show-FolderDialog 'C:\OmniDialog\x' 60000 {
    param($d)
    $bitmap = New-Object Drawing.Bitmap($d.Form.Width, $d.Form.Height)
    $d.Form.DrawToBitmap($bitmap, (New-Object Drawing.Rectangle(0, 0, $d.Form.Width, $d.Form.Height)))
    $bitmap.Save($shot)
    $d.Ok.PerformClick()
}
Check ($got -eq 'C:\OmniDialog\x\OmniTune') "dialog: install returns the folder ($got)"
$got = Show-FolderDialog 'C:\OmniDialog' 60000 { param($d) $d.Keep.PerformClick() }
Check ($got -eq $defaultTarget) "dialog: default returns Program Files ($got)"
$got = Show-FolderDialog 'C:\OmniDialog' 1500
Check ($null -eq $got) 'dialog: nobody there returns nothing'

# ---- move into a chosen folder below one that normal users may rename (like D:\Installationen)
$base = 'C:\OmniTest'
New-Item -ItemType Directory -Path "$base\Installationen" -Force | Out-Null
# The shape of D:\Installationen: owned by a normal account, separate entries for the folder itself
# and for what lies below it.
$chars = [char[]](65..90) + [char[]](97..122)
$secret = ConvertTo-SecureString ((-join (Get-Random -InputObject $chars -Count 16)) + '7!') -AsPlainText -Force
New-LocalUser -Name 'omniowner' -Password $secret | Out-Null
& icacls.exe "$base\Installationen" /inheritance:r /grant '*S-1-5-32-544:(F)' '*S-1-5-32-544:(OI)(CI)(IO)(F)' '*S-1-5-18:(F)' '*S-1-5-18:(OI)(CI)(IO)(F)' '*S-1-5-11:(M)' '*S-1-5-11:(OI)(CI)(IO)(M)' '*S-1-5-32-545:(RX)' '*S-1-5-32-545:(OI)(CI)(IO)(RX)' /q | Out-Null
New-Item -ItemType Directory -Path "$base\Installationen\Game\save" -Force | Out-Null
Set-Content "$base\Installationen\Game\save\file.txt" 'keep'
Set-Content "$base\Installationen\sibling.txt" 'keep'
& icacls.exe "$base\Installationen" /setowner omniowner /q | Out-Null
function Rights { param([string]$Path) ((Get-Acl -LiteralPath $Path).Access | ForEach-Object { "$($_.IdentityReference) $([int]$_.FileSystemRights) $($_.InheritanceFlags) $($_.PropagationFlags) $($_.AccessControlType)" } | Sort-Object) -join '; ' }
$neighbours = @('Game', 'Game\save', 'Game\save\file.txt', 'sibling.txt') | ForEach-Object { "$base\Installationen\$_" }
$rightsBefore = @($neighbours | ForEach-Object { Rights $_ })
$before = (Get-ChildItem "$env:ProgramData\OmniTune\history\*.json").Count
$p = Start-Process -FilePath $ps -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$old\pkg2\Install.ps1`" -NoLaunch -Quiet -Target `"$base\Installationen`""
$r = "$base\Installationen\OmniTune"
Get-Content "$r\install.log" -ErrorAction SilentlyContinue
Check ($p.ExitCode -eq 0 -and (Test-Path "$r\app\OmniTune.exe")) 'moved into the chosen folder'
Check (-not (Test-Path "$pf\OmniTune\OmniTune.exe")) 'old program folder gone after the move'
Check (-not (Test-Path "$env:ProgramData\OmniTune\machine.json")) 'old data gone after the move'
Check ((Get-ChildItem "$r\data\history\*.json").Count -eq $before -and (Test-Path "$r\data\machine.json")) 'history and settings moved'
$task = Get-ScheduledTask -TaskPath '\OmniTune\' -ErrorAction SilentlyContinue
Check ([bool]$task -and $task.Actions[0].Execute.Trim('"') -eq "$r\app\OmniTune.exe") 'task points to the new place'
$c = Start-Process -FilePath "$r\app\OmniTune.exe" -ArgumentList '--check-install' -Wait -PassThru
Check ($c.ExitCode -eq 0) 'the moved copy may elevate'
$w = @((Get-Acl "$base\Installationen").Access | Where-Object { $_.IdentityReference -like '*Authenticated Users' -and $_.PropagationFlags -ne 'InheritOnly' -and ($_.FileSystemRights -band [Security.AccessControl.FileSystemRights]::Delete) })
Check (-not $w.Count) 'the folder above can no longer be renamed by users'
Check ((Get-Acl "$base\Installationen").Owner -notlike '*omniowner') 'the folder above has a protected owner'
$rightsAfter = @($neighbours | ForEach-Object { Rights $_ })
Check (($rightsBefore -join '|') -eq ($rightsAfter -join '|')) 'neighbour rights unchanged'
Write-Host "before: $($rightsBefore -join ' | ')"
Write-Host "after:  $($rightsAfter -join ' | ')"
Check ([bool](Get-Content "$pf\OmniTune-install.log" | Select-String 'rights before')) 'old rights logged'
Check ([bool](Get-ItemProperty 'HKLM:\SOFTWARE\OmniTune\ProtectedFolders' -Name "$base\Installationen" -ErrorAction SilentlyContinue)) 'old rights kept in the registry'
$p = Start-Process -FilePath $ps -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$old\pkg2\Install.ps1`" -NoLaunch -Quiet"
Check ($p.ExitCode -eq 0 -and (Test-Path "$r\data\machine.json") -and -not (Test-Path "$pf\OmniTune\OmniTune.exe")) 'update stays in the chosen folder'
& $ps -NoProfile -ExecutionPolicy Bypass -File "$r\app\Uninstall.ps1"
Start-Sleep -Seconds 12
Check (-not (Test-Path $r)) 'chosen folder removed'
Check (Test-Path "$base\Installationen\sibling.txt") 'neighbours untouched'
Check (-not (Get-ItemProperty 'HKLM:\SOFTWARE\OmniTune' -Name Root -ErrorAction SilentlyContinue)) 'location record removed'
$p = Start-Process -FilePath $ps -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$old\pkg2\Install.ps1`" -NoLaunch -Quiet"
Check ($p.ExitCode -eq 0 -and (Test-Path "$pf\OmniTune\OmniTune.exe")) 'default place again'

# ---- the installer as the self update starts it, while the run lock is held
$env:OMNI_PACKAGE = $zip
Push-Location $root
cargo test -p omni-sys --locked live_installer_waits -- --ignored --nocapture
Check ($LASTEXITCODE -eq 0) 'self update installer waits for the lock and installs'
Pop-Location
Remove-Item Env:\OMNI_PACKAGE
Start-Sleep -Seconds 20
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if (-not (Test-Path $run)) { New-Item $run -Force | Out-Null }
Set-ItemProperty $run -Name 'OmniTune Updates' -Value "`"$pf\OmniTune\OmniTune.exe`" --notify"
& $ps -NoProfile -ExecutionPolicy Bypass -File "$pf\OmniTune\Uninstall.ps1"
Start-Sleep -Seconds 12
Check (-not (Test-Path "$pf\OmniTune")) 'uninstalled'
Check (-not (Get-ScheduledTask -TaskPath '\OmniTune\' -ErrorAction SilentlyContinue)) 'task removed'
Check (-not (Get-ItemProperty $run -Name 'OmniTune Updates' -ErrorAction SilentlyContinue)) 'sign-in entry removed'

if ($fail) { throw "Migration test failed: $($fail -join ', ')" }
