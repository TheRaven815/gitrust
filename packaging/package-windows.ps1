<#
.SYNOPSIS
  Packages GitRust for Windows (x64 or ARM64): Portable ZIP (with bundled VC++ CRT DLLs),
  MSI (WiX v4), NSIS setup, and .sha256 checksums.
#>
param(
    [string]$Version = "0.1.0",
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64",
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$OutDir = "dist",
    [switch]$SkipVersionCheck
)

$ErrorActionPreference = "Stop"

$CleanVersion = $Version.TrimStart("v", "V")
$RootDir = Split-Path -Parent $PSScriptRoot
Push-Location $RootDir

try {
    # Verify version consistency against workspace Cargo.toml
    if (-not $SkipVersionCheck) {
        $CargoToml = Get-Content -Raw (Join-Path $RootDir "Cargo.toml")
        if ($CargoToml -match '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
            $CargoVersion = $Matches[1]
            if ($CargoVersion -ne $CleanVersion) {
                throw "Version mismatch: requested '$CleanVersion' does not match Cargo.toml workspace version '$CargoVersion' (pass -SkipVersionCheck to override)"
            }
        }
    }

    Write-Host "[GitRust] Building release binary for $Target (--locked)..."
    cargo build --locked --release --target $Target -p gitrust-app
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

    function Find-DumpbinExe {
        $cmd = Get-Command dumpbin -ErrorAction SilentlyContinue
        if ($cmd) { return $cmd.Source }

        $vswhere = Join-Path "${env:ProgramFiles(x86)}" "Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path $vswhere) {
            $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
            if ($vsPath) {
                $found = Get-ChildItem -Path (Join-Path $vsPath "VC\Tools\MSVC") -Recurse -Filter "dumpbin.exe" -ErrorAction SilentlyContinue |
                    Where-Object { $_.FullName -match "Hostx64\\x64" } |
                    Select-Object -First 1
                if ($found) { return $found.FullName }
            }
        }
        return $null
    }

    function Copy-VcCrtDlls([string]$Binary, [string]$DestDir, [string]$TargetArch) {
        $crtPatterns = @(
            "^vcruntime140(_\d+)?\.dll$",
            "^msvcp140(_\d+)?\.dll$",
            "^concrt140\.dll$",
            "^vccorlib140\.dll$"
        )

        $neededDlls = New-Object System.Collections.Generic.HashSet[string] ([System.StringComparer]::OrdinalIgnoreCase)
        $dumpbin = Find-DumpbinExe
        if ($dumpbin) {
            Write-Host "[GitRust] Inspecting CRT DLL dependents via dumpbin: $dumpbin"
            $lines = & $dumpbin /nologo /dependents $Binary 2>$null
            foreach ($line in $lines) {
                $trimmed = $line.Trim()
                foreach ($pat in $crtPatterns) {
                    if ($trimmed -match $pat) {
                        [void]$neededDlls.Add($trimmed)
                    }
                }
            }
        } else {
            Write-Host "[GitRust] dumpbin not found; falling back to standard VC++ 14.x CRT DLL list."
            [void]$neededDlls.Add("vcruntime140.dll")
            [void]$neededDlls.Add("vcruntime140_1.dll")
        }

        if ($neededDlls.Count -eq 0) {
            Write-Host "[GitRust] No VC++ CRT DLL dependencies detected."
            return
        }

        $searchDirs = New-Object System.Collections.Generic.List[string]
        if ($env:VCToolsRedistDir) {
            $redistArch = if ($TargetArch -eq "arm64") { "arm64" } else { "x64" }
            $crtRedist = Get-ChildItem -Path (Join-Path $env:VCToolsRedistDir $redistArch) -Directory -Filter "Microsoft.VC*.CRT" -ErrorAction SilentlyContinue
            foreach ($d in $crtRedist) { $searchDirs.Add($d.FullName) }
        }
        $vswhere = Join-Path "${env:ProgramFiles(x86)}" "Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path $vswhere) {
            $vsPath = & $vswhere -latest -products * -property installationPath
            if ($vsPath) {
                $redistArch = if ($TargetArch -eq "arm64") { "arm64" } else { "x64" }
                $redistRoot = Join-Path $vsPath "VC\Redist\MSVC"
                if (Test-Path $redistRoot) {
                    $crtDirs = Get-ChildItem -Path $redistRoot -Recurse -Directory -Filter "Microsoft.VC*.CRT" -ErrorAction SilentlyContinue |
                        Where-Object { $_.FullName -match "\\$redistArch\\" }
                    foreach ($d in $crtDirs) { $searchDirs.Add($d.FullName) }
                }
            }
        }
        if ($TargetArch -eq "x64") {
            $searchDirs.Add((Join-Path $env:SystemRoot "System32"))
        }

        foreach ($dll in $neededDlls) {
            $copied = $false
            foreach ($dir in $searchDirs) {
                $candidate = Join-Path $dir $dll
                if (Test-Path $candidate) {
                    Copy-Item $candidate (Join-Path $DestDir $dll) -Force
                    Write-Host "[GitRust] Bundled CRT DLL: $dll (from $dir)"
                    $copied = $true
                    break
                }
            }
            if (-not $copied) {
                Write-Warning "[GitRust] Could not locate CRT DLL '$dll' for bundling."
            }
        }
    }

    # 1. Portable ZIP (with bundled VC++ CRT DLLs for clean Windows installs)
    $StageDir = Join-Path $ResolvedOut "stage-win-$Arch"
    if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
    New-Item -ItemType Directory -Path $StageDir -Force | Out-Null
    Copy-Item $BinPath (Join-Path $StageDir "gitrust.exe")
    Copy-VcCrtDlls -Binary $BinPath -DestDir $StageDir -TargetArch $Arch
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
