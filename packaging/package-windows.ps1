<#
.SYNOPSIS
  Packages GitRust for Windows (x64 or ARM64): Portable ZIP, MSI (WiX v4), NSIS setup, and .sha256 checksums.
#>
param(
    [string]$Version = "0.1.0",
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64",
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

$CleanVersion = $Version.TrimStart("v", "V")
$RootDir = Split-Path -Parent $PSScriptRoot
Push-Location $RootDir

try {
    Write-Host "[GitRust] Building release binary for $Target..."
    cargo build --release --target $Target -p gitrust-app
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

    $BinPath = Join-Path $RootDir "target\$Target\release\gitrust-app.exe"
    if (-not (Test-Path $BinPath)) {
        throw "Release binary not found at $BinPath"
    }

    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
    $ResolvedOut = (Resolve-Path $OutDir).Path

    function Write-Sha256Sidecar([string]$FilePath) {
        $hash = (Get-FileHash -Path $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
        $name = Split-Path -Leaf $FilePath
        Set-Content -Path "$FilePath.sha256" -Value "$hash  $name" -Encoding Ascii
        Write-Host "[GitRust] SHA-256 ($name): $hash"
    }

    # 1. Portable ZIP
    $StageDir = Join-Path $ResolvedOut "stage-win-$Arch"
    if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
    New-Item -ItemType Directory -Path $StageDir -Force | Out-Null
    Copy-Item $BinPath (Join-Path $StageDir "gitrust.exe")
    if (Test-Path (Join-Path $RootDir "LICENSE")) {
        Copy-Item (Join-Path $RootDir "LICENSE") (Join-Path $StageDir "LICENSE.txt")
    }

    $ZipPath = Join-Path $ResolvedOut "gitrust-$CleanVersion-windows-$Arch.zip"
    if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
    Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal
    Write-Sha256Sidecar $ZipPath

    # 2. MSI via WiX Toolset v4 (if installed)
    $IconPath = Join-Path $RootDir "crates\gitrust-app\assets\gitrust.ico"
    $WixCmd = Get-Command wix -ErrorAction SilentlyContinue
    if ($WixCmd) {
        $MsiPath = Join-Path $ResolvedOut "gitrust-$CleanVersion-windows-$Arch.msi"
        $WixArch = if ($Arch -eq "arm64") { "arm64" } else { "x64" }
        & wix build (Join-Path $PSScriptRoot "windows\gitrust.wxs") `
            -arch $WixArch `
            -d "ProductVersion=$CleanVersion" `
            -d "BinaryPath=$(Join-Path $StageDir 'gitrust.exe')" `
            -d "IconPath=$IconPath" `
            -o $MsiPath
        if ($LASTEXITCODE -eq 0 -and (Test-Path $MsiPath)) {
            Write-Sha256Sidecar $MsiPath
        }
    } else {
        Write-Host "[GitRust] WiX v4 not found; skipping MSI generation (portable ZIP created)."
    }

    # 3. NSIS Installer (if makensis is installed)
    $NsisCmd = Get-Command makensis -ErrorAction SilentlyContinue
    if ($NsisCmd) {
        $NsisOut = Join-Path $ResolvedOut "gitrust-$CleanVersion-windows-$Arch-setup.exe"
        & makensis `
            "/DVERSION=$CleanVersion" `
            "/DARCH=$Arch" `
            "/DBINARY_PATH=$(Join-Path $StageDir 'gitrust.exe')" `
            "/DICON_PATH=$IconPath" `
            "/DOUT_FILE=$NsisOut" `
            (Join-Path $PSScriptRoot "windows\installer.nsi")
        if ($LASTEXITCODE -eq 0 -and (Test-Path $NsisOut)) {
            Write-Sha256Sidecar $NsisOut
        }
    } else {
        Write-Host "[GitRust] NSIS (makensis) not found; skipping NSIS installer."
    }

    Remove-Item -Recurse -Force $StageDir
    Write-Host "[GitRust] Windows packaging complete -> $ResolvedOut"
}
finally {
    Pop-Location
}
