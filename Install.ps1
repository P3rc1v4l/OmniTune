<#
.SYNOPSIS
    Hands over to the installer built into OmniTune.exe. Alerion Hub and the self update of
    OmniTune up to 3.2.0 start this file; there is no installation logic in here.
#>
[CmdletBinding()]
param([switch]$NoLaunch, [switch]$Quiet, [string]$Target, [switch]$Unattended)

# First of all: an elevated PowerShell must not load modules from folders a normal user can write
# to (Documents comes first by default).
$env:PSModulePath = "$PSHOME\Modules"
$exe = [IO.Path]::Combine($PSScriptRoot, 'OmniTune.exe')
$info = [Diagnostics.ProcessStartInfo]::new()
$info.FileName = $exe
$info.UseShellExecute = $false
$list = '--install'
if ($NoLaunch) { $list += ' --no-launch' }
if ($Quiet) { $list += ' --quiet' }
if ($Unattended) { $list += ' --unattended' }
if ($Target) { $list += ' --target "' + $Target.TrimEnd('\') + '"' }
$info.Arguments = $list
$process = [Diagnostics.Process]::Start($info)
$process.WaitForExit()
exit $process.ExitCode
