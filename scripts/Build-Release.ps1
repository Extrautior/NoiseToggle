[CmdletBinding()]
param(
    [string]$Version,
    [string]$OutputDirectory = 'dist',
    [string]$ClipStudioSetup,
    [switch]$AllowUnpinnedForTesting,
    [string]$NoticesPath,
    [string]$LicensePath,
    [string]$CargoTargetDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$Manifest = Join-Path $Root 'Cargo.toml'
$BundleManifest = Join-Path $Root 'packaging/clip-studio-bundle.json'
if (-not (Test-Path -LiteralPath $Manifest -PathType Leaf)) {
    throw "Workspace manifest not found: $Manifest"
}
if (-not (Test-Path -LiteralPath $BundleManifest -PathType Leaf)) {
    throw "Clip Studio bundle manifest not found: $BundleManifest"
}

function Find-Cargo {
    $command = Get-Command cargo -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    $candidate = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe'
    if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    throw 'cargo was not found on PATH or under USERPROFILE/.cargo/bin.'
}

$Cargo = Find-Cargo

function Invoke-Cargo {
    param([string[]]$Arguments)
    # Cargo writes progress to stderr. Windows PowerShell 5.1 wraps native stderr
    # in NativeCommandError, which becomes terminating under ErrorActionPreference
    # 'Stop', so relax the preference only for the native invocation.
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & $Cargo @Arguments 2>&1
        $code = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previous
    }
    $output | ForEach-Object { Write-Host ([string]$_) }
    if ($code -ne 0) {
        throw "cargo $($Arguments[0]) failed with exit code $code"
    }
}

function Get-Sha256 {
    param([string]$Path)
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToUpperInvariant()
}

function Test-PeX64 {
    param([string]$Path)
    $stream = $null
    $reader = $null
    try {
        $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
        $reader = [IO.BinaryReader]::new($stream)
        if ($reader.ReadUInt16() -ne 0x5A4D) { return $false }
        $stream.Position = 0x3C
        $pe = $reader.ReadInt32()
        if ($pe -lt 0x40 -or $pe -gt ($stream.Length - 24)) { return $false }
        $stream.Position = $pe
        if ($reader.ReadUInt32() -ne 0x00004550) { return $false }
        return ($reader.ReadUInt16() -eq 0x8664)
    }
    catch {
        return $false
    }
    finally {
        if ($reader) { $reader.Dispose() } elseif ($stream) { $stream.Dispose() }
    }
}

function Add-BundleFile {
    param(
        [Collections.Generic.List[object]]$Files,
        [string]$RelativeName,
        [int]$Component,
        [string]$SourcePath
    )
    if (-not (Test-Path -LiteralPath $SourcePath -PathType Leaf)) {
        throw "Packaged file not found: $SourcePath"
    }
    if ($RelativeName.Length -eq 0 -or $RelativeName.Length -gt 160) {
        throw "Invalid bundle path length: $RelativeName"
    }
    $Files.Add([pscustomobject]@{
        RelativeName = $RelativeName
        Component = $Component
        SourcePath = [IO.Path]::GetFullPath($SourcePath)
        Length = ([IO.FileInfo]::new($SourcePath)).Length
        Sha256 = Get-Sha256 -Path $SourcePath
    })
}

function Write-InstallerBundle {
    param(
        [string]$Path,
        [Collections.Generic.List[object]]$Files
    )
    $stream = [IO.File]::Open($Path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    $writer = [IO.BinaryWriter]::new($stream, [Text.UTF8Encoding]::new($false), $true)
    try {
        $writer.Write([Text.Encoding]::ASCII.GetBytes('NTSPKG01'))
        $writer.Write([uint16]1)
        $writer.Write([uint16]0)
        $writer.Write([uint32]$Files.Count)
        foreach ($file in $Files) {
            $name = [Text.Encoding]::UTF8.GetBytes($file.RelativeName)
            $writer.Write([uint16]$name.Length)
            $writer.Write([uint16]$file.Component)
            $writer.Write([uint64]$file.Length)
            $hashBytes = [byte[]]::new(32)
            for ($i = 0; $i -lt 32; $i++) {
                $hashBytes[$i] = [Convert]::ToByte($file.Sha256.Substring($i * 2, 2), 16)
            }
            $writer.Write($hashBytes)
            $writer.Write($name)
            $source = [IO.File]::Open($file.SourcePath, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
            try { $source.CopyTo($stream) } finally { $source.Dispose() }
        }
        $writer.Write([Text.Encoding]::ASCII.GetBytes('NTSPEND1'))
        $writer.Flush()
        $stream.Flush($true)
    }
    finally {
        $writer.Dispose()
        $stream.Dispose()
    }
}

if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    throw 'OutputDirectory must not be empty.'
}
$outFull = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath(
    $(if ([IO.Path]::IsPathRooted($OutputDirectory)) { $OutputDirectory } else { Join-Path $Root $OutputDirectory }))
if (-not (Test-Path -LiteralPath $outFull)) {
    New-Item -ItemType Directory -Path $outFull -Force | Out-Null
}

if ([string]::IsNullOrWhiteSpace($NoticesPath)) { $NoticesPath = Join-Path $Root 'THIRD_PARTY_NOTICES.md' }
if ([string]::IsNullOrWhiteSpace($LicensePath)) { $LicensePath = Join-Path $Root 'LICENSE' }
$NoticesPath = [IO.Path]::GetFullPath($NoticesPath)
$LicensePath = [IO.Path]::GetFullPath($LicensePath)
if (-not (Test-Path -LiteralPath $NoticesPath -PathType Leaf)) {
    throw "THIRD_PARTY_NOTICES.md not found: $NoticesPath (pass -NoticesPath)."
}
$hasLicense = Test-Path -LiteralPath $LicensePath -PathType Leaf

$bundle = Get-Content -LiteralPath $BundleManifest -Raw | ConvertFrom-Json
foreach ($property in @('version', 'asset', 'url', 'sha256', 'size')) {
    if (-not ($bundle.PSObject.Properties.Name -contains $property)) {
        throw "clip-studio-bundle.json is missing '$property'."
    }
}
if ($bundle.asset -notmatch '^NoiseToggleClipStudio-.+-x64-Setup\.exe$') {
    throw "clip-studio-bundle.json asset is not a Clip Studio setup name: $($bundle.asset)"
}
$unpinned = ([string]$bundle.sha256).ToUpperInvariant() -eq 'TO-BE-PINNED'

$downloadDirectory = $null
$clipSetupPath = $null
if (-not [string]::IsNullOrWhiteSpace($ClipStudioSetup)) {
    $clipSetupPath = [IO.Path]::GetFullPath($ClipStudioSetup)
    if (-not (Test-Path -LiteralPath $clipSetupPath -PathType Leaf)) {
        throw "Clip Studio setup not found: $clipSetupPath"
    }
    if ($unpinned) {
        if (-not $AllowUnpinnedForTesting) {
            throw 'clip-studio-bundle.json sha256 is TO-BE-PINNED; supply -AllowUnpinnedForTesting with -ClipStudioSetup for a private test build.'
        }
        Write-Warning 'Embedding an unpinned Clip Studio setup for private testing.'
    }
    else {
        $actualSize = ([IO.FileInfo]::new($clipSetupPath)).Length
        if ($actualSize -ne [int64]$bundle.size) {
            throw "Clip Studio setup size $actualSize does not match the pinned $($bundle.size)."
        }
        $actualSha = Get-Sha256 -Path $clipSetupPath
        if ($actualSha -ne ([string]$bundle.sha256).ToUpperInvariant()) {
            throw "Clip Studio setup SHA256 $actualSha does not match the pinned $($bundle.sha256)."
        }
    }
}
else {
    if ($unpinned) {
        throw 'clip-studio-bundle.json sha256 is TO-BE-PINNED; pin the released Clip Studio setup or pass -ClipStudioSetup with -AllowUnpinnedForTesting.'
    }
    $downloadDirectory = Join-Path $env:TEMP ("noisetoggle-clip-studio-download-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $downloadDirectory | Out-Null
    $clipSetupPath = Join-Path $downloadDirectory $bundle.asset
    Invoke-WebRequest -UseBasicParsing -Uri ([string]$bundle.url) -OutFile $clipSetupPath
    $actualSize = ([IO.FileInfo]::new($clipSetupPath)).Length
    if ($actualSize -ne [int64]$bundle.size) {
        throw "Downloaded Clip Studio setup size $actualSize does not match the pinned $($bundle.size)."
    }
    $actualSha = Get-Sha256 -Path $clipSetupPath
    if ($actualSha -ne ([string]$bundle.sha256).ToUpperInvariant()) {
        throw "Downloaded Clip Studio setup SHA256 $actualSha does not match the pinned $($bundle.sha256)."
    }
}
if (-not (Test-PeX64 -Path $clipSetupPath)) {
    throw "Clip Studio setup is not x64 PE: $clipSetupPath"
}

$oldTarget = [Environment]::GetEnvironmentVariable('CARGO_TARGET_DIR', 'Process')
$oldPayload = [Environment]::GetEnvironmentVariable('NOISETOGGLE_INSTALLER_PAYLOAD', 'Process')
$updateBundle = $null
$combinedBundle = $null
$targetDir = $null
Push-Location $Root
try {
    if (-not [string]::IsNullOrWhiteSpace($CargoTargetDirectory)) {
        $env:CARGO_TARGET_DIR = $CargoTargetDirectory
    }
    $metadataText = (& $Cargo metadata --manifest-path $Manifest --format-version 1 --no-deps --locked) -join [Environment]::NewLine
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed with exit code $LASTEXITCODE" }
    $metadata = $metadataText | ConvertFrom-Json
    $appPackage = @($metadata.packages | Where-Object { $_.name -eq 'noisetoggle' })
    if ($appPackage.Count -ne 1) { throw 'Workspace package noisetoggle not found exactly once.' }
    if ([string]::IsNullOrWhiteSpace($Version)) { $Version = [string]$appPackage[0].version }
    if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version must be plain semver (got '$Version')." }

    $installerPackage = @($metadata.packages | Where-Object { $_.name -eq 'noisetoggle-installer' })
    if ($installerPackage.Count -ne 1) { throw 'Workspace package noisetoggle-installer not found exactly once.' }
    if (-not ($installerPackage[0].features.PSObject.Properties.Name -contains 'packaged')) {
        throw 'noisetoggle-installer does not expose the packaged feature.'
    }

    $targetDir = [IO.Path]::GetFullPath([string]$metadata.target_directory)
    $releaseDir = Join-Path $targetDir 'release'
    $appPath = Join-Path $releaseDir 'NoiseToggle.exe'
    $setupBuilt = Join-Path $releaseDir 'NoiseToggleSetup.exe'

    Invoke-Cargo -Arguments @('build', '--manifest-path', $Manifest, '--release', '--locked', '-p', 'noisetoggle', '--bin', 'NoiseToggle')
    if (-not (Test-Path -LiteralPath $appPath -PathType Leaf)) { throw "Expected application binary not found: $appPath" }
    if (-not (Test-PeX64 -Path $appPath)) { throw "NoiseToggle executable is not x64 PE: $appPath" }

    $baseFiles = [Collections.Generic.List[object]]::new()
    Add-BundleFile -Files $baseFiles -RelativeName 'NoiseToggle.exe' -Component 1 -SourcePath $appPath
    Add-BundleFile -Files $baseFiles -RelativeName 'THIRD_PARTY_NOTICES.md' -Component 1 -SourcePath $NoticesPath
    if ($hasLicense) {
        Add-BundleFile -Files $baseFiles -RelativeName 'LICENSE' -Component 1 -SourcePath $LicensePath
    }

    $runId = [Guid]::NewGuid().ToString('N')
    $updateBundle = Join-Path $targetDir "noisetoggle-installer-update-$runId.ntpkg"
    Write-InstallerBundle -Path $updateBundle -Files $baseFiles
    [Environment]::SetEnvironmentVariable('NOISETOGGLE_INSTALLER_PAYLOAD', $updateBundle, 'Process')
    Invoke-Cargo -Arguments @('build', '--manifest-path', $Manifest, '--release', '--locked', '-p', 'noisetoggle-installer', '--bin', 'NoiseToggleSetup', '--features', 'noisetoggle-installer/packaged')
    if (-not (Test-Path -LiteralPath $setupBuilt -PathType Leaf)) { throw "Expected installer binary not found: $setupBuilt" }
    $updateOut = Join-Path $outFull "NoiseToggle-$Version-x64-Update.exe"
    Copy-Item -LiteralPath $setupBuilt -Destination $updateOut -Force

    $combinedFiles = [Collections.Generic.List[object]]::new()
    foreach ($file in $baseFiles) { $combinedFiles.Add($file) }
    Add-BundleFile -Files $combinedFiles -RelativeName ([string]$bundle.asset) -Component 2 -SourcePath $clipSetupPath
    $combinedBundle = Join-Path $targetDir "noisetoggle-installer-combined-$runId.ntpkg"
    Write-InstallerBundle -Path $combinedBundle -Files $combinedFiles
    [Environment]::SetEnvironmentVariable('NOISETOGGLE_INSTALLER_PAYLOAD', $combinedBundle, 'Process')
    Invoke-Cargo -Arguments @('build', '--manifest-path', $Manifest, '--release', '--locked', '-p', 'noisetoggle-installer', '--bin', 'NoiseToggleSetup', '--features', 'noisetoggle-installer/packaged')
    if (-not (Test-Path -LiteralPath $setupBuilt -PathType Leaf)) { throw "Expected installer binary not found: $setupBuilt" }
    $setupOut = Join-Path $outFull "NoiseToggle-$Version-x64-Setup.exe"
    Copy-Item -LiteralPath $setupBuilt -Destination $setupOut -Force

    $appOut = Join-Path $outFull "NoiseToggle-$Version-x64.exe"
    Copy-Item -LiteralPath $appPath -Destination $appOut -Force

    foreach ($artifact in @($appOut, $updateOut, $setupOut)) {
        if (-not (Test-PeX64 -Path $artifact)) { throw "Not a valid x64 PE file: $artifact" }
        Write-Host ("SHA256 {0}  {1}" -f (Get-Sha256 -Path $artifact), $artifact)
    }
    Write-Host "NoiseToggle release artifacts written to $outFull"
}
finally {
    [Environment]::SetEnvironmentVariable('NOISETOGGLE_INSTALLER_PAYLOAD', $oldPayload, 'Process')
    [Environment]::SetEnvironmentVariable('CARGO_TARGET_DIR', $oldTarget, 'Process')
    Pop-Location
    foreach ($generated in @($updateBundle, $combinedBundle)) {
        if ($generated -and (Test-Path -LiteralPath $generated -PathType Leaf)) {
            $generatedFull = [IO.Path]::GetFullPath($generated)
            $targetRoot = [IO.Path]::GetFullPath([string]$targetDir) + [IO.Path]::DirectorySeparatorChar
            if ($generatedFull.StartsWith($targetRoot, [StringComparison]::OrdinalIgnoreCase)) {
                Remove-Item -LiteralPath $generatedFull -Force
            }
        }
    }
    if ($downloadDirectory -and (Test-Path -LiteralPath $downloadDirectory -PathType Container)) {
        Remove-Item -LiteralPath $downloadDirectory -Recurse -Force
    }
}
