<#
.SYNOPSIS
    Authenticode-signs files (SHA-256, RFC 3161 timestamp). See docs/CODE_SIGNING.md.
.EXAMPLE
    .\tools\sign.ps1 -PfxPath cert.pfx -Files target\release\OmniTune.exe     # password: env SIGN_PFX_PASSWORD
.EXAMPLE
    .\tools\sign.ps1 -CertThumbprint ABCD... -Files dist\OmniTune-Setup-v2.0.0.exe
#>
[CmdletBinding(DefaultParameterSetName = 'Pfx')]
param(
    [Parameter(Mandatory)][string[]]$Files,
    [Parameter(ParameterSetName = 'Pfx', Mandatory)][string]$PfxPath,
    [Parameter(ParameterSetName = 'Thumb', Mandatory)][string]$CertThumbprint,
    [string]$TimestampServer = 'http://timestamp.digicert.com'
)
$ErrorActionPreference = 'Stop'

if ($PSCmdlet.ParameterSetName -eq 'Pfx') {
    if (-not $env:SIGN_PFX_PASSWORD) { throw 'Set env SIGN_PFX_PASSWORD (PFX password).' }
    $password = New-Object System.Security.SecureString
    foreach ($c in $env:SIGN_PFX_PASSWORD.ToCharArray()) { $password.AppendChar($c) }
    $cert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2(
        (Resolve-Path -LiteralPath $PfxPath).ProviderPath, $password,
        [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::EphemeralKeySet)
} else {
    $thumb = $CertThumbprint.Replace(' ', '')
    $cert = Get-ChildItem Cert:\CurrentUser\My, Cert:\LocalMachine\My -ErrorAction SilentlyContinue |
        Where-Object { $_.Thumbprint -eq $thumb -and $_.HasPrivateKey } | Select-Object -First 1
    if (-not $cert) { throw "No certificate with private key and thumbprint $thumb." }
}
if (-not $cert.HasPrivateKey) { throw 'The certificate has no private key.' }

foreach ($file in $Files) {
    $path = (Resolve-Path -LiteralPath $file).ProviderPath
    $result = Set-AuthenticodeSignature -FilePath $path -Certificate $cert -HashAlgorithm SHA256 `
        -IncludeChain NotRoot -TimestampServer $TimestampServer
    if ($result.Status -ne 'Valid') { throw "Signing $path failed: $($result.Status) $($result.StatusMessage)" }
    Write-Host "Signed $path"
}
