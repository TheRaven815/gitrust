<#
.SYNOPSIS
  Packages GitRust for Windows (x64 or ARM64): Portable ZIP (with bundled VC++ CRT DLLs),
  MSI (WiX v4), NSIS setup, and .sha256 checksums.
#>
param(
    [string]$Version = "0.5.2",
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64",
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$Profile = "release",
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

    $HostTriple = (& rustc -vV | Select-String '^host:\s*(.+)$' | ForEach-Object { $_.Matches[0].Groups[1].Value.Trim() } | Select-Object -First 1)
    $UseTargetFlag = -not ($HostTriple -and $HostTriple -eq $Target)
    $ProfileDir = if ($Profile -eq "dev") { "debug" } else { $Profile }

    $CargoArgs = @("build", "--locked")
    if ($Profile -eq "release") {
        $CargoArgs += "--release"
    } else {
        $CargoArgs += @("--profile", $Profile)
    }
    if ($UseTargetFlag) {
        $CargoArgs += @("--target", $Target)
    }
    $CargoArgs += @("-p", "gitrust-app")

    Write-Host "[GitRust] Building binary for $Target (profile: $Profile, host-reuse: $(-not $UseTargetFlag), --locked)..."
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

    $BinPath = if ($UseTargetFlag) {
        Join-Path $RootDir "target\$Target\$ProfileDir\gitrust-app.exe"
    } else {
        Join-Path $RootDir "target\$ProfileDir\gitrust-app.exe"
    }
    if (-not (Test-Path $BinPath)) {
        throw "Built binary not found at $BinPath"
    }

    function Find-MtExe {
        $cmd = Get-Command mt.exe -ErrorAction SilentlyContinue
        if ($cmd) { return $cmd.Source }

        $kitsRoot = Join-Path "${env:ProgramFiles(x86)}" "Windows Kits\10\bin"
        if (Test-Path $kitsRoot) {
            $found = Get-ChildItem -Path $kitsRoot -Recurse -Filter "mt.exe" -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match "\\x64\\mt\.exe$" } |
                Sort-Object FullName -Descending |
                Select-Object -First 1
            if ($found) { return $found.FullName }
        }
        return $null
    }

    # Embed our version-synced app.manifest (with longPathAware + SegmentHeap + PerMonitorV2)
    # into the GUI executable, overriding gpui.lib's default manifest that omits longPathAware.
    $MtExe = Find-MtExe
    $AppManifestSrc = Join-Path $RootDir "crates\gitrust-app\app.manifest"
    if ($MtExe -and (Test-Path $AppManifestSrc)) {
        $QuadVer = ($CleanVersion -split '[-+]')[0]
        $Parts = @($QuadVer -split '\.')
        while ($Parts.Count -lt 4) { $Parts += "0" }
        $ManifestQuad = ($Parts[0..3] -join '.')
        $Utf8NoBom = [System.Text.UTF8Encoding]::new($false)
        $ManifestXml = [System.IO.File]::ReadAllText($AppManifestSrc, $Utf8NoBom)
        # Note: static `[regex]::Replace(input, pattern, replacement, 1)` treats `1` as
        # `RegexOptions.IgnoreCase` and replaces EVERY `<assemblyIdentity>` (corrupting
        # `Microsoft.Windows.Common-Controls` v6.0.0.0 into `$ManifestQuad` and triggering
        # Windows Side-by-Side Event ID 33 at startup). Use the instance `.Replace(..., 1)`
        # overload so only the top-level application `<assemblyIdentity>` is updated.
        $IdentityRegex = [regex]::new('(?s)(<assemblyIdentity\b[^>]*?\bversion=")[^"]+(")')
        $ManifestXml = $IdentityRegex.Replace($ManifestXml, "`${1}$ManifestQuad`${2}", 1)

        # Validate the manifest XML before embedding so a broken edit can never ship.
        [xml]$ParsedManifest = $ManifestXml
        $NsMgr = New-Object System.Xml.XmlNamespaceManager($ParsedManifest.NameTable)
        $NsMgr.AddNamespace("asm", "urn:schemas-microsoft-com:asm.v1")
        $AppIdentity = $ParsedManifest.SelectSingleNode("/asm:assembly/asm:assemblyIdentity", $NsMgr)
        if (-not $AppIdentity -or $AppIdentity.GetAttribute("version") -ne $ManifestQuad) {
            throw "Failed to update top-level <assemblyIdentity> version to '$ManifestQuad' in app.manifest"
        }
        $ComCtlIdentity = $ParsedManifest.SelectSingleNode(
            "/asm:assembly/asm:dependency/asm:dependentAssembly/asm:assemblyIdentity[@name='Microsoft.Windows.Common-Controls']",
            $NsMgr
        )
        if (-not $ComCtlIdentity -or $ComCtlIdentity.GetAttribute("version") -ne "6.0.0.0") {
            $badVer = if ($ComCtlIdentity) { $ComCtlIdentity.GetAttribute("version") } else { "<missing>" }
            throw "Corrupted Microsoft.Windows.Common-Controls dependency version '$badVer' in manifest (must be 6.0.0.0)"
        }

        $TempManifest = Join-Path $env:TEMP "gitrust-release-$PID.manifest"
        try {
            [System.IO.File]::WriteAllText($TempManifest, $ManifestXml, $Utf8NoBom)
            & $MtExe -nologo -manifest $TempManifest "-outputresource:$BinPath;#1"
            if ($LASTEXITCODE -ne 0) {
                throw "mt.exe failed to embed app.manifest into $BinPath"
            }
            Write-Host "[GitRust] Embedded synced app.manifest (v$ManifestQuad, Common-Controls=6.0.0.0, longPathAware=true) via mt.exe"
        } finally {
            Remove-Item -LiteralPath $TempManifest -Force -ErrorAction SilentlyContinue
        }
    } else {
        Write-Warning "[GitRust] mt.exe or app.manifest not found; skipping GUI manifest override."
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

    function ConvertTo-WixVersion([string]$SemVer) {
        if ($SemVer -notmatch '^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$') {
            throw "Cannot derive numeric WiX ProductVersion from '$SemVer' (expected major.minor.patch[-prerelease])"
        }
        $major = [int]$Matches[1]
        $minor = [int]$Matches[2]
        $patch = [int]$Matches[3]
        if ($major -gt 255 -or $minor -gt 255 -or $patch -gt 65535) {
            throw "WiX ProductVersion components out of MSI range (major<=255, minor<=255, patch<=65535): $SemVer"
        }
        return "$major.$minor.$patch"
    }

    function Write-WixRuntimeFragment([string]$StagePath, [string]$OutFragmentPath) {
        $extraFiles = Get-ChildItem -Path $StagePath -File |
            Where-Object { $_.Name -ne "gitrust.exe" } |
            Sort-Object Name

        $sb = New-Object System.Text.StringBuilder
        [void]$sb.AppendLine('<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs">')
        [void]$sb.AppendLine('  <Fragment>')
        [void]$sb.AppendLine('    <ComponentGroup Id="BundledRuntimeComponents" Directory="INSTALLFOLDER">')
        $idx = 0
        foreach ($file in $extraFiles) {
            $idx++
            $safeToken = ($file.Name -replace '[^A-Za-z0-9_]', '_')
            $compId = "RuntimeComp_${idx}_${safeToken}"
            $fileId = "RuntimeFile_${idx}_${safeToken}"
            if ($compId.Length -gt 68) { $compId = $compId.Substring(0, 68) }
            if ($fileId.Length -gt 68) { $fileId = $fileId.Substring(0, 68) }
            $escapedSource = [System.Security.SecurityElement]::Escape($file.FullName)
            $escapedRegName = [System.Security.SecurityElement]::Escape($file.Name)
            [void]$sb.AppendLine("      <Component Id=`"$compId`" Guid=`"*`">")
            [void]$sb.AppendLine("        <File Id=`"$fileId`" Source=`"$escapedSource`" />")
            [void]$sb.AppendLine("        <RegistryValue Root=`"HKCU`" Key=`"Software\GitRust\Runtime`" Name=`"$escapedRegName`" Type=`"integer`" Value=`"1`" KeyPath=`"yes`" />")
            [void]$sb.AppendLine('      </Component>')
        }
        [void]$sb.AppendLine('    </ComponentGroup>')
        [void]$sb.AppendLine('  </Fragment>')
        [void]$sb.AppendLine('</Wix>')
        Set-Content -Path $OutFragmentPath -Value $sb.ToString() -Encoding UTF8
    }

    # 2. MSI via WiX Toolset v4 (if installed)
    $IconPath = Join-Path $RootDir "crates\gitrust-app\assets\gitrust.ico"
    $WixCmd = Get-Command wix -ErrorAction SilentlyContinue
    if ($WixCmd) {
        $MsiPath = Join-Path $ResolvedOut "gitrust-$CleanVersion-windows-$Arch.msi"
        $WixArch = if ($Arch -eq "arm64") { "arm64" } else { "x64" }
        $WixVersion = ConvertTo-WixVersion $CleanVersion
        $WixRuntimeFragment = Join-Path $ResolvedOut "runtime-components-$Arch.wxs"
        Write-WixRuntimeFragment -StagePath $StageDir -OutFragmentPath $WixRuntimeFragment
        try {
            & wix build `
                (Join-Path $PSScriptRoot "windows\gitrust.wxs") `
                $WixRuntimeFragment `
                -arch $WixArch `
                -d "ProductVersion=$WixVersion" `
                -d "BinaryPath=$(Join-Path $StageDir 'gitrust.exe')" `
                -d "IconPath=$IconPath" `
                -o $MsiPath
            if ($LASTEXITCODE -ne 0 -or -not (Test-Path $MsiPath)) {
                throw "WiX MSI build failed with exit code $LASTEXITCODE"
            }
            Write-Sha256Sidecar $MsiPath
        }
        finally {
            if (Test-Path $WixRuntimeFragment) { Remove-Item -Force $WixRuntimeFragment }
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
            "/DSTAGE_DIR=$StageDir" `
            "/DICON_PATH=$IconPath" `
            "/DOUT_FILE=$NsisOut" `
            (Join-Path $PSScriptRoot "windows\installer.nsi")
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path $NsisOut)) {
            throw "NSIS installer build failed with exit code $LASTEXITCODE"
        }
        Write-Sha256Sidecar $NsisOut
    } else {
        Write-Host "[GitRust] NSIS (makensis) not found; skipping NSIS installer."
    }

    Remove-Item -Recurse -Force $StageDir
    Write-Host "[GitRust] Windows packaging complete -> $ResolvedOut"
}
finally {
    Pop-Location
}
