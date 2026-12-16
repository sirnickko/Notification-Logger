<#
.SYNOPSIS
    Creates a self-signed dev certificate, builds the MSIX sparse package,
    signs it, and registers it against target\release for Package Identity.
#>
[CmdletBinding()]
param(
    [string]$ReleaseDir = (Join-Path $PSScriptRoot "target\release")
)

$ErrorActionPreference = "Stop"

function Find-SdkTool {
    param([Parameter(Mandatory)][string]$ToolName)

    $inPath = Get-Command $ToolName -ErrorAction SilentlyContinue
    if ($inPath) {
        return $inPath.Source
    }

    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $kitsRoot) {
        $found = Get-ChildItem -Path $kitsRoot -Filter $ToolName -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match "\\x64\\" } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) {
            return $found.FullName
        }
    }

    throw "Could not find '$ToolName'. Install the Windows 10/11 SDK (Desktop C++ / AppX tools) or add it to PATH."
}

$exePath = Join-Path $ReleaseDir "win-wa-logger.exe"
if (-not (Test-Path $exePath)) {
    throw "Release binary not found at '$exePath'. Run 'cargo build --release' first."
}

$manifestPath = Join-Path $PSScriptRoot "AppxManifest.xml"
$assetsDir = Join-Path $PSScriptRoot "Assets"
if (-not (Test-Path $manifestPath)) {
    throw "AppxManifest.xml not found at '$manifestPath'."
}
if (-not (Test-Path $assetsDir)) {
    throw "Assets directory not found at '$assetsDir'."
}

$makeAppx = Find-SdkTool -ToolName "makeappx.exe"
$signTool = Find-SdkTool -ToolName "signtool.exe"
Write-Host "Using makeappx: $makeAppx"
Write-Host "Using signtool: $signTool"

# 1. Create or reuse a self-signed code-signing certificate matching AppxManifest Publisher
$subject = "CN=WinWaLoggerDev"
$cert = Get-ChildItem -Path "Cert:\CurrentUser\My" |
    Where-Object {
        $_.Subject -eq $subject -and
        $_.EnhancedKeyUsageList.ObjectId -contains "1.3.6.1.5.5.7.3.3" -and
        $_.NotAfter -gt (Get-Date).AddDays(7)
    } |
    Sort-Object NotAfter -Descending |
    Select-Object -First 1

if (-not $cert) {
    Write-Host "Creating self-signed development certificate ($subject)..."
    $cert = New-SelfSignedCertificate `
        -Type Custom `
        -Subject $subject `
        -KeyUsage DigitalSignature `
        -FriendlyName "WinWaLogger Development Cert" `
        -CertStoreLocation "Cert:\CurrentUser\My" `
        -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
} else {
    Write-Host "Reusing existing development certificate: $($cert.Thumbprint)"
}

# Trust certificate in LocalMachine\Root when running as Administrator (required by AppXSVC for signed MSIX);
# otherwise trust in CurrentUser\Root and fall back to Developer Mode -Register if needed.
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)
$rootStorePath = if ($isAdmin) { "Cert:\LocalMachine\Root" } else { "Cert:\CurrentUser\Root" }
$alreadyTrusted = Get-ChildItem -Path $rootStorePath | Where-Object { $_.Thumbprint -eq $cert.Thumbprint }
if (-not $alreadyTrusted) {
    Write-Host "Trusting certificate in $rootStorePath..."
    $tempCer = Join-Path $env:TEMP "WinWaLoggerDev.cer"
    Export-Certificate -Cert $cert -FilePath $tempCer | Out-Null
    Import-Certificate -FilePath $tempCer -CertStoreLocation $rootStorePath | Out-Null
    Remove-Item $tempCer -Force -ErrorAction SilentlyContinue
}

# 2. Stage manifest + Assets and build the MSIX sparse package
$stagingDir = Join-Path $PSScriptRoot "target\sparse-pkg-staging"
$msixPath = Join-Path $PSScriptRoot "target\win-wa-logger.msix"

if (Test-Path $stagingDir) {
    Remove-Item $stagingDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $stagingDir | Out-Null
Copy-Item $manifestPath -Destination (Join-Path $stagingDir "AppxManifest.xml")
Copy-Item $assetsDir -Destination (Join-Path $stagingDir "Assets") -Recurse

Write-Host "Building MSIX sparse package..."
& $makeAppx pack /o /nv /d $stagingDir /p $msixPath
if ($LASTEXITCODE -ne 0) {
    throw "makeappx.exe failed with exit code $LASTEXITCODE."
}

Write-Host "Signing MSIX sparse package..."
& $signTool sign /fd SHA256 /sha1 $cert.Thumbprint $msixPath
if ($LASTEXITCODE -ne 0) {
    throw "signtool.exe failed with exit code $LASTEXITCODE."
}

# 3. Unregister any previous installation and register the sparse package
$existingPkg = Get-AppxPackage -Name "WinWaLogger.Desktop" -ErrorAction SilentlyContinue
if ($existingPkg) {
    Write-Host "Removing existing WinWaLogger.Desktop package..."
    $existingPkg | Remove-AppxPackage
}

$resolvedReleaseDir = (Resolve-Path $ReleaseDir).Path
Write-Host "Registering sparse package with ExternalLocation: $resolvedReleaseDir"
try {
    Add-AppxPackage -Path $msixPath -ExternalLocation $resolvedReleaseDir -ErrorAction Stop
} catch {
    $devMode = (Get-ItemProperty -Path "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" -ErrorAction SilentlyContinue).AllowDevelopmentWithoutDevLicense
    if ($devMode -eq 1) {
        Write-Warning "Signed MSIX registration requires LocalMachine\Root trust (Administrator). Developer Mode is enabled, registering loose AppxManifest.xml instead..."
        Add-AppxPackage -Register -Path $manifestPath -ExternalLocation $resolvedReleaseDir -ErrorAction Stop
    } else {
        throw "Package registration failed. Re-run this script in an Administrator PowerShell so the certificate can be trusted in Cert:\LocalMachine\Root, or enable Developer Mode in Windows Settings. Original error: $($_.Exception.Message)"
    }
}

Write-Host "`nDone! Sparse package registered." -ForegroundColor Green
Write-Host "Next steps:"
Write-Host "  1. Enable Notification Access in Windows Settings -> Privacy & security -> Notifications"
Write-Host "  2. Run: `"$resolvedReleaseDir\win-wa-logger.exe`""
