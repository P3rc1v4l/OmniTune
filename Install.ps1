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
param([switch]$NoLaunch, [switch]$Quiet, [string]$Target, [switch]$Unattended)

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
    if ($Unattended) { $argList += ' -Unattended' }
    if ($Target) { $argList += " -Target `"$($Target.TrimEnd('\'))`"" }
    Start-Process -FilePath $ps -Verb RunAs -ArgumentList $argList
    exit 0
}
$programFiles = [Environment]::GetFolderPath('ProgramFiles')
$programData = [Environment]::GetFolderPath('CommonApplicationData')
$defaultTarget = Join-Path $programFiles 'OmniTune'
$rootKey = 'HKLM:\SOFTWARE\OmniTune'
$record = Get-ItemProperty -Path $rootKey -ErrorAction SilentlyContinue
$oldRoot = if ($record) { [string]$record.Root } else { '' }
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

# ------------------------------------------------------------------ where to: asked once, then remembered
# <root>\app holds the program, <root>\data what only administrators change, <root>\user\<sid> the rest.
function Get-RootProblem {
    param([string]$Path)
    if ($Path -notmatch '^[A-Za-z]:\\') { return 'Bitte einen vollen Pfad auf einem Laufwerk angeben.' }
    $drive = [IO.DriveInfo]::new($Path.Substring(0, 3))
    if ($drive.DriveType -ne 'Fixed' -or $drive.DriveFormat -ne 'NTFS') { return 'Nur fest eingebaute NTFS-Laufwerke.' }
    $windows = [Environment]::GetFolderPath('Windows')
    if ($Path.Equals($windows, 'OrdinalIgnoreCase') -or $Path.StartsWith("$windows\", 'OrdinalIgnoreCase')) { return 'Nicht in den Windows-Ordner.' }
    for ($d = [IO.DirectoryInfo]::new($Path); $d.Parent; $d = $d.Parent) {
        if ($d.Exists -and ($d.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return "Verkn$([char]0x00fc)pfter Ordner im Pfad: $($d.FullName)" }
    }
    if ((Test-Path -LiteralPath $Path) -and (Get-ChildItem -LiteralPath $Path -Force | Where-Object { @('app', 'app.new', 'app.bak', 'data', 'user', 'install.log') -notcontains $_.Name })) {
        return "Der Ordner enth$([char]0x00e4)lt andere Dateien."
    }
    return $null
}
function Resolve-Root {
    param([string]$Path)
    $full = [IO.Path]::GetFullPath($Path.Trim().Trim('"')).TrimEnd('\')
    if ((Split-Path $full -Leaf) -ne 'OmniTune') { $full = Join-Path $full 'OmniTune' }
    return $full
}
# A normal program must not be able to swap a folder above the installation: what runs from there
# runs with administrator rights. Only this folder itself is affected, not what is inside.
function Protect-Parent {
    param([string]$Path)
    $admins = [Security.Principal.SecurityIdentifier]'S-1-5-32-544'
    $trusted = @('S-1-5-18', 'S-1-5-32-544', 'S-1-3-0')
    # Delete, delete children, change permissions, take ownership, generic all
    $bad = 0x40 -bor 0x10000 -bor 0x40000 -bor 0x80000 -bor 0x10000000
    for ($d = [IO.DirectoryInfo]::new($Path).Parent; $d -and $d.Parent; $d = $d.Parent) {
        $acl = $d.GetAccessControl('Access, Owner')
        $owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
        $open = @($acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | Where-Object {
                $_.AccessControlType -eq 'Allow' -and $trusted -notcontains $_.IdentityReference.Value -and
                -not ($_.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -and
                ([int]$_.FileSystemRights -band $bad)
            })
        $ownerOpen = -not ($trusted -contains $owner -or $owner -like 'S-1-5-80-956008885-*')
        if (-not $open.Count -and -not $ownerOpen) { continue }
        # Kept so the change can be undone by hand.
        $before = $d.GetAccessControl('Access, Owner').GetSecurityDescriptorSddlForm('Access, Owner')
        Write-InstallLog "Protecting $($d.FullName), rights before: $before"
        $kept = "$rootKey\ProtectedFolders"
        if (-not (Test-Path $kept)) { New-Item -Path $kept -Force | Out-Null }
        if ($null -eq (Get-ItemProperty -Path $kept -Name $d.FullName -ErrorAction SilentlyContinue)) {
            New-ItemProperty -Path $kept -Name $d.FullName -Value $before -PropertyType String | Out-Null
        }
        Write-Host "Protecting $($d.FullName) - please wait ..."
        $acl.SetAccessRuleProtection($true, $true)
        $d.SetAccessControl($acl)
        $acl = $d.GetAccessControl('Access, Owner')
        foreach ($r in @($acl.GetAccessRules($true, $false, [Security.Principal.SecurityIdentifier]))) {
            if ($r.AccessControlType -ne 'Allow' -or $trusted -contains $r.IdentityReference.Value) { continue }
            if (($r.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -or -not ([int]$r.FileSystemRights -band $bad)) { continue }
            [void]$acl.RemoveAccessRuleSpecific($r)
            $kept = [Security.AccessControl.FileSystemRights]([int]$r.FileSystemRights -band (-bnot $bad))
            if ($kept) { $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($r.IdentityReference, $kept, 'Allow')) }
            if ($r.InheritanceFlags) {
                $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($r.IdentityReference, $r.FileSystemRights, $r.InheritanceFlags, 'InheritOnly', 'Allow'))
            }
        }
        $acl.SetOwner($admins)
        $d.SetAccessControl($acl)
    }
}
function Show-FolderDialog {
    # $Probe is for the test: it gets the form's controls once the window is up.
    param([string]$Default, [int]$TimeoutMs = 600000, [scriptblock]$Probe)
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    [Windows.Forms.Application]::EnableVisualStyles()
    $de = [Globalization.CultureInfo]::CurrentUICulture.TwoLetterISOLanguageName -eq 'de'
    $a = [string][char]0x00e4; $o = [string][char]0x00f6; $u = [string][char]0x00fc; $sz = [string][char]0x00df
    $f = New-Object Windows.Forms.Form
    $f.Text = if ($de) { "OmniTune $version installieren" } else { "Install OmniTune $version" }
    $f.ClientSize = '560,222'; $f.FormBorderStyle = 'FixedDialog'; $f.MaximizeBox = $false; $f.MinimizeBox = $false
    $f.StartPosition = 'CenterScreen'; $f.TopMost = $true; $f.Font = New-Object Drawing.Font('Segoe UI', 9)
    $label = New-Object Windows.Forms.Label
    $label.Text = if ($de) {
        "Wohin soll OmniTune? Programm und Daten liegen dort zusammen in einem Ordner.`n`nLiegt er au${sz}erhalb von `"Programme`", d${u}rfen den Ordner dar${u}ber danach nur noch Administratoren umbenennen oder l${o}schen. Sein Inhalt beh${a}lt seine Rechte. Bei gro${sz}en Ordnern kann das einige Minuten dauern."
    } else {
        "Where should OmniTune go? Program and data stay together in one folder.`n`nOutside `"Program Files`", only administrators can rename or delete the folder above it afterwards. What is inside keeps its rights. For large folders this can take some minutes."
    }
    $label.SetBounds(16, 14, 528, 88)
    $box = New-Object Windows.Forms.TextBox
    $box.Text = $Default; $box.SetBounds(16, 114, 420, 24)
    $browse = New-Object Windows.Forms.Button
    $browse.Text = if ($de) { 'Ordner...' } else { 'Browse...' }; $browse.SetBounds(444, 113, 100, 27)
    $browse.Add_Click({
            $pick = New-Object Windows.Forms.FolderBrowserDialog
            if ($pick.ShowDialog($f) -eq 'OK') { $box.Text = Resolve-Root $pick.SelectedPath }
        })
    $problem = New-Object Windows.Forms.Label
    $problem.ForeColor = 'Firebrick'; $problem.SetBounds(16, 146, 528, 20)
    $ok = New-Object Windows.Forms.Button
    $ok.Text = if ($de) { 'Installieren' } else { 'Install' }; $ok.SetBounds(248, 176, 116, 30)
    $ok.Add_Click({
            $path = try { Resolve-Root $box.Text } catch { '' }
            $why = if ($path -eq $defaultTarget) { $null } else { Get-RootProblem $path }
            if ($why) { $problem.Text = $why } else { $f.Tag = $path; $f.DialogResult = 'OK' }
        })
    $keep = New-Object Windows.Forms.Button
    $keep.Text = if ($de) { 'Standard (Programme)' } else { 'Default (Program Files)' }
    $keep.SetBounds(372, 176, 172, 30); $keep.DialogResult = 'Cancel'
    $keep.Add_Click({ $f.Tag = $defaultTarget })
    $f.Controls.AddRange(@($label, $box, $browse, $problem, $ok, $keep))
    $f.AcceptButton = $ok
    # Nobody there: carry on with the usual place and ask again next time.
    $timer = New-Object Windows.Forms.Timer
    $timer.Interval = $TimeoutMs
    $timer.Add_Tick({ $f.Close() })
    $timer.Start()
    if ($Probe) { $f.Add_Shown({ & $Probe @{ Form = $f; Box = $box; Ok = $ok; Keep = $keep; Problem = $problem } }) }
    [void]$f.ShowDialog()
    $timer.Dispose()
    return $f.Tag
}
$root = $oldRoot
$remember = $false
if (-not $root) {
    $choice = $null
    $unattended = $Unattended -or [bool](Get-CimInstance Win32_Process -Filter "Name = 'OmniTune.exe'" | Where-Object { $_.CommandLine -like '*--scheduled*' })
    if ($Target) {
        $choice = Resolve-Root $Target
        if ($choice -ne $defaultTarget) {
            $why = Get-RootProblem $choice
            if ($why) { Stop-Install "Target not usable: $why" 3 }
        }
    } elseif (-not ($record -and $record.Asked) -and -not $unattended -and -not $env:GITHUB_ACTIONS -and [Environment]::UserInteractive) {
        $suggest = if (Test-Path -LiteralPath 'D:\Installationen') { 'D:\Installationen\OmniTune' } else { $defaultTarget }
        $choice = Show-FolderDialog $suggest
    }
    if ($choice) {
        $remember = $true
        if ($choice -ne $defaultTarget) { $root = $choice }
    }
}
if ($root) {
    $target = Join-Path $root 'app'
    $dataDir = Join-Path $root 'data'
} else {
    $target = $defaultTarget
    $dataDir = Join-Path $programData 'OmniTune'
}
$staged = "$target.new"
$backup = "$target.bak"
# Where the installed version lives now (the same place unless it is being moved).
$oldTarget = if ($oldRoot) { Join-Path $oldRoot 'app' } else { $defaultTarget }
$oldData = if ($oldRoot) { Join-Path $oldRoot 'data' } else { Join-Path $programData 'OmniTune' }
if ($root -and -not $oldRoot) {
    # New chosen folder: closed to normal programs before anything is written into it.
    Protect-Parent $root
    New-Item -ItemType Directory -Path $root -Force | Out-Null
    $icacls = Join-Path $system32 'icacls.exe'
    & $icacls $root /setowner '*S-1-5-32-544' /q | Out-Null
    & $icacls $root /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-32-545:(OI)(CI)RX' /q | Out-Null
    if ($LASTEXITCODE -ne 0) { Stop-Install 'The chosen folder could not be protected.' }
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $mine = Join-Path $root "user\$sid"
    New-Item -ItemType Directory -Path $mine -Force | Out-Null
    & $icacls $mine /grant "*${sid}:(OI)(CI)M" /q | Out-Null
}
# From here on the log lives next to the program.
if ($root -and (Test-Path -LiteralPath $root)) { $installLog = Join-Path $root 'install.log' }

# ------------------------------------------------------------------ wait for running operations (old and new)
$deadline = (Get-Date).AddMinutes($(if ($Quiet) { 60 } else { 1 }))
function Get-AppProcess {
    Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe' OR Name = 'OmniTune.exe'" | Where-Object {
        if ($_.ProcessId -eq $PID) { return $false }
        if ($_.Name -eq 'OmniTune.exe') {
            $path = [string]$_.ExecutablePath
            return [bool](@($target, $oldTarget) | Where-Object { $path.StartsWith("$_\", 'OrdinalIgnoreCase') })
        }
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
$lockDir = Join-Path $oldData 'private'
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
# The program reads the chosen folder from here; --migrate then moves the data into it.
if ($remember) {
    # -Force on an existing key would empty it, the kept rights included.
    if (-not (Test-Path $rootKey)) { New-Item -Path $rootKey -Force | Out-Null }
    New-ItemProperty -Path $rootKey -Name Asked -Value 1 -PropertyType DWord -Force | Out-Null
    if ($root) { New-ItemProperty -Path $rootKey -Name Root -Value $root -PropertyType String -Force | Out-Null }
}

# ------------------------------------------------------------------ data folder, migration, task
$m = Start-Process -FilePath $exe -ArgumentList '--migrate' -WindowStyle Hidden -Wait -PassThru
if ($m.ExitCode -ne 0) {
    Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $backup) { Rename-Item -LiteralPath $backup -NewName (Split-Path $target -Leaf) }
    if ($remember) { Remove-ItemProperty -Path $rootKey -Name Root, Asked -ErrorAction SilentlyContinue }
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

# The program has moved: the old copy goes.
if ($oldTarget -ne $target -and (Test-Path -LiteralPath $oldTarget)) {
    Start-Process -FilePath (Join-Path $system32 'cmd.exe') -ArgumentList "/d /c rd /s /q `"$oldTarget`"" -WindowStyle Hidden -Wait
}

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
