<#
.SYNOPSIS
    Release helpers for NoiseToggle.

.DESCRIPTION
    Keeps the GitHub Actions release workflow small and keeps the manifest,
    signing and checksum steps testable from a developer shell.

    Actions:
      ValidateTag             Fail unless -Tag is a stable vMAJOR.MINOR.PATCH
                              tag equal to [workspace.package].version in
                              Cargo.toml. Prints the bare version to stdout.
      Prepare                 Build update-manifest.json from the dist
                              executables, sign it with UPDATE_SIGNING_KEY,
                              verify it against the public key embedded in the
                              app source (via release-tool pubkey and
                              release-tool verify), then write
                              SHA256SUMS.txt, bundled-clip-studio.txt and the
                              asset lists used by the workflow.
      ExtractNotes            Write the matching "## [x.y.z]" CHANGELOG.md
                              section to a notes file. The file is empty when
                              no section exists so the workflow can fall back
                              to GitHub-generated notes.
      AppendBundleNotes       Append dist/bundled-clip-studio.txt to a release
                              notes file.
      VerifyAssets            Compare the expected asset names with the names
                              reported by `gh release view --json assets`.
      VerifyClipStudioBundle  Download the pinned Clip Studio release metadata
                              and setup, verify the update-manifest.json
                              signature with the Clip Studio public key, and
                              require the manifest asset to match
                              packaging/clip-studio-bundle.json. Prints the
                              verified setup path.

    -SkipSign supports local dry-runs; it writes the manifest and checksums but
    no signature.

    Compatible with Windows PowerShell 5.1 and PowerShell 7+.
#>
[CmdletBinding()]
param(
    [ValidateSet('Prepare', 'ValidateTag', 'ExtractNotes', 'AppendBundleNotes', 'VerifyAssets', 'VerifyClipStudioBundle')]
    [string]$Action = 'Prepare',

    [string]$Version,
    [string]$Tag,

    [string]$DistDirectory = 'dist',
    [string]$OutputDirectory,
    [string]$ReleaseTool,

    [string]$PublicKeyFile = 'crates/noisetoggle/src/update_key.rs',
    [string]$CargoToml = 'Cargo.toml',
    [string]$Changelog = 'CHANGELOG.md',
    [string]$NotesFile = 'notes.md',

    [string]$BundleJson = 'packaging/clip-studio-bundle.json',
    [string]$BundledInfoFile = 'dist/bundled-clip-studio.txt',
    [string]$WorkDirectory,
    [string]$ClipStudioPublicKey = 'oehoMRtbX4pmih/1vlKoz5KhGom3euiAxKyZBCrzdFI=',
    [string]$ClipStudioRepository = 'Extrautior/ClipStudio',

    [string]$ExpectedAssetsFile,
    [string]$ActualAssetsFile,

    [switch]$SkipSign
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path

function Resolve-RepoPath {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) { return $Path }
    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }
    return [System.IO.Path]::GetFullPath((Join-Path $RepoRoot $Path))
}

function Get-RepoRelativePath {
    param([string]$Path)
    $full = [System.IO.Path]::GetFullPath($Path)
    $root = $RepoRoot.TrimEnd('\', '/')
    if ($full.StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase)) {
        $relative = $full.Substring($root.Length) -replace '^[\\/]+', ''
        if ($relative.Length -gt 0) { return $relative }
    }
    return $full
}

function Write-Utf8NoBom {
    param([string]$Path, [string]$Text)
    $parent = Split-Path -Parent $Path
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Text, $encoding)
}

function Read-WorkspaceVersion {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Cargo workspace manifest not found: $Path"
    }
    $inSection = $false
    $found = $null
    foreach ($line in [System.IO.File]::ReadAllLines($Path)) {
        if ($line -match '^\s*\[([^\]]+)\]\s*$') {
            $inSection = ($Matches[1].Trim() -eq 'workspace.package')
            continue
        }
        if ($inSection -and $line -match '^\s*version\s*=\s*"([^"]+)"\s*(?:#.*)?$') {
            $found = $Matches[1]
            break
        }
    }
    if ([string]::IsNullOrWhiteSpace($found)) {
        throw "No version = 'x.y.z' entry found under [workspace.package] in $Path"
    }
    return $found
}

function Test-StableVersion {
    param([string]$Value, [string]$What)
    if ($Value -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
        throw "$What '$Value' is not a stable MAJOR.MINOR.PATCH version. Prerelease and build-metadata versions are not published by this workflow."
    }
}

function Get-ReleaseToolPath {
    $candidate = $ReleaseTool
    if ([string]::IsNullOrWhiteSpace($candidate)) {
        $candidate = Join-Path $RepoRoot 'target/release/release-tool.exe'
        if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            throw "release-tool not found at $candidate. Build it first: cargo build --release --locked -p release-tool"
        }
        return (Resolve-Path -LiteralPath $candidate).Path
    }
    $resolved = Resolve-RepoPath $candidate
    if (Test-Path -LiteralPath $resolved -PathType Leaf) {
        return (Resolve-Path -LiteralPath $resolved).Path
    }
    $command = Get-Command $candidate -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    throw "release-tool not found: $candidate"
}

function Invoke-ReleaseTool {
    param([string[]]$Arguments)
    & $script:ReleaseToolPath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "release-tool $($Arguments[0]) failed with exit code $LASTEXITCODE"
    }
}

function Get-EmbeddedPublicKey {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Embedded update public key source not found: $Path"
    }
    $text = [System.IO.File]::ReadAllText($Path)
    $match = [regex]::Match($text, 'UPDATE_PUBLIC_KEY_B64\s*:[^=]*=\s*"([A-Za-z0-9+/=]{43,48})"')
    if (-not $match.Success) {
        throw "Could not parse UPDATE_PUBLIC_KEY_B64 from $Path"
    }
    return $match.Groups[1].Value
}

function Read-BundlePin {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Clip Studio bundle pin not found: $Path"
    }
    try {
        $bundle = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    }
    catch {
        throw "Clip Studio bundle pin is not valid JSON: $Path ($($_.Exception.Message))"
    }
    $pinVersion = [string]$bundle.version
    Test-StableVersion -Value $pinVersion -What 'clip-studio-bundle.json version'
    $pinAsset = [string]$bundle.asset
    $expectedAsset = "NoiseToggleClipStudio-$pinVersion-x64-Setup.exe"
    if ($pinAsset -ne $expectedAsset) {
        throw "clip-studio-bundle.json asset '$pinAsset' does not match the expected name '$expectedAsset'."
    }
    $pinSha = [string]$bundle.sha256
    if ($pinSha -eq 'TO-BE-PINNED') {
        throw 'clip-studio-bundle.json sha256 is still TO-BE-PINNED. Pin the published Clip Studio setup before releasing NoiseToggle.'
    }
    if ($pinSha -notmatch '^[0-9a-fA-F]{64}$') {
        throw "clip-studio-bundle.json sha256 is not a 64-character hex digest: '$pinSha'."
    }
    $pinSize = [int64]$bundle.size
    if ($pinSize -le 0) {
        throw 'clip-studio-bundle.json size must be a positive byte count.'
    }
    $pinUrl = [string]$bundle.url
    if ($pinUrl -notmatch '^https://github\.com/Extrautior/ClipStudio/releases/download/') {
        throw "clip-studio-bundle.json url must point at https://github.com/Extrautior/ClipStudio/releases/download/: $pinUrl"
    }
    return [pscustomobject]@{
        version = $pinVersion
        asset   = $pinAsset
        sha256  = $pinSha.ToLowerInvariant()
        size    = $pinSize
        url     = $pinUrl
    }
}

function Invoke-ValidateTag {
    if ([string]::IsNullOrWhiteSpace($Tag)) {
        throw 'ValidateTag requires -Tag (for example v1.0.0).'
    }
    if ($Tag -notmatch '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
        throw "Tag '$Tag' is not a stable release tag of the form vMAJOR.MINOR.PATCH. Prereleases and build metadata are not published by this workflow."
    }
    $candidate = $Tag.Substring(1)
    $workspaceVersion = Read-WorkspaceVersion (Resolve-RepoPath $CargoToml)
    Test-StableVersion -Value $workspaceVersion -What 'workspace.package.version'
    if ($workspaceVersion -ne $candidate) {
        throw "Tag '$Tag' does not match [workspace.package].version '$workspaceVersion' in $CargoToml."
    }
    Write-Output $candidate
}

function Get-BundledInfoText {
    param($Pin)
    return @(
        'Bundled Clip Studio for the NoiseToggle combined installer',
        "version: $($Pin.version)",
        "asset: $($Pin.asset)",
        "sha256: $($Pin.sha256)",
        "size: $($Pin.size)"
    ) -join "`n"
}

function Invoke-Prepare {
    $resolvedVersion = $Version
    if ([string]::IsNullOrWhiteSpace($resolvedVersion)) {
        $resolvedVersion = Read-WorkspaceVersion (Resolve-RepoPath $CargoToml)
    }
    Test-StableVersion -Value $resolvedVersion -What 'Version'

    $pin = Read-BundlePin (Resolve-RepoPath $BundleJson)

    $dist = Resolve-RepoPath $DistDirectory
    if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
        $outDir = $dist
    }
    else {
        $outDir = Resolve-RepoPath $OutputDirectory
    }
    if (-not (Test-Path -LiteralPath $dist -PathType Container)) {
        throw "Distribution directory not found: $dist"
    }
    if (-not (Test-Path -LiteralPath $outDir -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    }

    $setupName = "NoiseToggle-$resolvedVersion-x64-Setup.exe"
    $updateName = "NoiseToggle-$resolvedVersion-x64-Update.exe"
    $rawName = "NoiseToggle-$resolvedVersion-x64.exe"
    $setupPath = Join-Path $dist $setupName
    $updatePath = Join-Path $dist $updateName
    $rawPath = Join-Path $dist $rawName
    foreach ($required in @($setupPath, $updatePath, $rawPath)) {
        if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
            throw "Release asset not found: $required"
        }
    }

    $manifestPath = Join-Path $outDir 'update-manifest.json'
    $signaturePath = Join-Path $outDir 'update-manifest.json.sig'
    $sumsPath = Join-Path $outDir 'SHA256SUMS.txt'
    $bundledPath = Join-Path $outDir 'bundled-clip-studio.txt'
    $assetsListPath = Join-Path $outDir 'assets.txt'
    $expectedListPath = Join-Path $outDir 'expected-assets.txt'

    Invoke-ReleaseTool @(
        'manifest',
        '--app', 'noisetoggle',
        '--repo', 'Extrautior/NoiseToggle',
        '--version', $resolvedVersion,
        '--asset', "update-installer=$updatePath",
        '--asset', "full-installer=$setupPath",
        '--out', $manifestPath
    )

    if (-not $SkipSign) {
        if ([string]::IsNullOrWhiteSpace($env:UPDATE_SIGNING_KEY)) {
            throw 'The UPDATE_SIGNING_KEY secret is not configured for Extrautior/NoiseToggle. Add it under Settings > Secrets and variables > Actions before releasing.'
        }
        $resolvedPublicKeyFile = Resolve-RepoPath $PublicKeyFile
        $embeddedKey = Get-EmbeddedPublicKey $resolvedPublicKeyFile
        $derivedKey = (& $script:ReleaseToolPath 'pubkey' | Out-String).Trim()
        if ($LASTEXITCODE -ne 0) {
            throw "release-tool pubkey failed with exit code $LASTEXITCODE"
        }
        if ($derivedKey -ne $embeddedKey) {
            throw "UPDATE_SIGNING_KEY does not match the public key embedded in $resolvedPublicKeyFile (derived '$derivedKey', expected '$embeddedKey'). Refusing to release."
        }
        Invoke-ReleaseTool @('sign', '--manifest', $manifestPath, '--out', $signaturePath)
        Invoke-ReleaseTool @('verify', '--manifest', $manifestPath, '--sig', $signaturePath, '--public-key', $embeddedKey)
        Write-Output "Verified update manifest signature against the key in $resolvedPublicKeyFile"
    }

    Write-Utf8NoBom -Path $bundledPath -Text ((Get-BundledInfoText $pin) + "`n")

    $sumFiles = @($setupPath, $updatePath, $rawPath, $manifestPath)
    $assetPaths = @($setupPath, $updatePath, $rawPath, $manifestPath)
    if (-not $SkipSign) {
        $sumFiles += $signaturePath
        $assetPaths += $signaturePath
    }
    $sumFiles += $bundledPath
    $assetPaths += $bundledPath

    Invoke-ReleaseTool (@('sha256sums', '--out', $sumsPath) + $sumFiles)

    $assetPaths += $sumsPath
    $assetNames = @($assetPaths | ForEach-Object { Split-Path -Leaf $_ })
    $assetRelativePaths = @($assetPaths | ForEach-Object { Get-RepoRelativePath $_ })
    Write-Utf8NoBom -Path $assetsListPath -Text (($assetRelativePaths -join "`n") + "`n")
    Write-Utf8NoBom -Path $expectedListPath -Text (($assetNames -join "`n") + "`n")

    Write-Output "Prepared $($assetNames.Count) release assets for NoiseToggle $resolvedVersion in $outDir"
}

function Invoke-ExtractNotes {
    $resolvedVersion = $Version
    if ([string]::IsNullOrWhiteSpace($resolvedVersion)) {
        $resolvedVersion = Read-WorkspaceVersion (Resolve-RepoPath $CargoToml)
    }
    $changelogPath = Resolve-RepoPath $Changelog
    $notesPath = Resolve-RepoPath $NotesFile

    if (-not (Test-Path -LiteralPath $changelogPath -PathType Leaf)) {
        Write-Utf8NoBom -Path $notesPath -Text ''
        Write-Output "No $changelogPath; the workflow will use generated release notes."
        return
    }

    $lines = [System.IO.File]::ReadAllLines($changelogPath)
    $headingPattern = '^##\s+\[?\s*v?' + [regex]::Escape($resolvedVersion) + '\s*\]?(?:\s|$)'
    $start = -1
    for ($index = 0; $index -lt $lines.Count; $index++) {
        if ($lines[$index] -match $headingPattern) {
            $start = $index
            break
        }
    }

    if ($start -lt 0) {
        Write-Utf8NoBom -Path $notesPath -Text ''
        Write-Output "No '## [$resolvedVersion]' section in $changelogPath; the workflow will use generated release notes."
        return
    }

    $body = New-Object System.Collections.Generic.List[string]
    for ($index = $start + 1; $index -lt $lines.Count; $index++) {
        if ($lines[$index] -match '^##\s') { break }
        $body.Add($lines[$index])
    }
    $text = (($body -join "`n").Trim())
    if ($text.Length -gt 0) { $text = $text + "`n" }
    Write-Utf8NoBom -Path $notesPath -Text $text
    Write-Output "Wrote release notes from $changelogPath to $notesPath"
}

function Invoke-AppendBundleNotes {
    $notesPath = Resolve-RepoPath $NotesFile
    $bundledPath = Resolve-RepoPath $BundledInfoFile
    if (-not (Test-Path -LiteralPath $bundledPath -PathType Leaf)) {
        throw "Bundled Clip Studio information not found: $bundledPath (run Prepare first)."
    }
    $bundledText = ([System.IO.File]::ReadAllText($bundledPath)).Trim()
    $notesText = ''
    if (Test-Path -LiteralPath $notesPath -PathType Leaf) {
        $notesText = ([System.IO.File]::ReadAllText($notesPath)).Trim()
    }
    $section = "### Bundled Clip Studio`n`n" + $bundledText
    if ($notesText.Length -gt 0) {
        $combined = $notesText + "`n`n---`n`n" + $section + "`n"
    }
    else {
        $combined = $section + "`n"
    }
    Write-Utf8NoBom -Path $notesPath -Text $combined
    Write-Output "Appended bundled Clip Studio information to $notesPath"
}

function Read-AssetList {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Asset list not found: $Path"
    }
    $names = New-Object System.Collections.Generic.List[string]
    foreach ($line in [System.IO.File]::ReadAllLines($Path)) {
        $value = $line.Trim()
        if ($value.Length -gt 0) { $names.Add($value) }
    }
    return $names
}

function Invoke-VerifyAssets {
    if ([string]::IsNullOrWhiteSpace($ExpectedAssetsFile)) { throw 'VerifyAssets requires -ExpectedAssetsFile.' }
    if ([string]::IsNullOrWhiteSpace($ActualAssetsFile)) { throw 'VerifyAssets requires -ActualAssetsFile.' }
    $expected = @(Read-AssetList (Resolve-RepoPath $ExpectedAssetsFile))
    $actual = @(Read-AssetList (Resolve-RepoPath $ActualAssetsFile))

    if (($expected | Sort-Object -Unique).Count -ne $expected.Count) {
        throw 'The expected asset list contains duplicate names.'
    }
    if (($actual | Sort-Object -Unique).Count -ne $actual.Count) {
        throw 'The uploaded release contains duplicate asset names.'
    }

    $differences = @(Compare-Object -ReferenceObject @($expected | Sort-Object) -DifferenceObject @($actual | Sort-Object) -CaseSensitive)
    if ($differences.Count -gt 0) {
        $details = ($differences | ForEach-Object {
                $label = if ($_.SideIndicator -eq '<=') { 'missing from release' } else { 'unexpected in release' }
                "  ${label}: $($_.InputObject)"
            }) -join [Environment]::NewLine
        throw ("Uploaded release assets do not match the expected set:" + [Environment]::NewLine + $details)
    }
    Write-Output "Verified $($expected.Count) uploaded release asset names."
}

function Invoke-VerifyClipStudioBundle {
    $pin = Read-BundlePin (Resolve-RepoPath $BundleJson)
    if ([string]::IsNullOrWhiteSpace($WorkDirectory)) {
        $work = Join-Path ([System.IO.Path]::GetTempPath()) 'clip-studio-bundle'
    }
    else {
        $work = Resolve-RepoPath $WorkDirectory
    }
    $downloadDir = Join-Path $work 'download'
    if (Test-Path -LiteralPath $downloadDir) {
        Remove-Item -LiteralPath $downloadDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $downloadDir | Out-Null

    $tag = "v$($pin.version)"
    $downloadArguments = @(
        'release', 'download', $tag,
        '--repo', $ClipStudioRepository,
        '--dir', $downloadDir,
        '--clobber',
        '--pattern', 'update-manifest.json',
        '--pattern', 'update-manifest.json.sig',
        '--pattern', [string]$pin.asset
    )
    & gh @downloadArguments
    if ($LASTEXITCODE -ne 0) {
        throw "Could not download the pinned Clip Studio release $tag from $ClipStudioRepository (exit code $LASTEXITCODE)."
    }

    $manifestPath = Join-Path $downloadDir 'update-manifest.json'
    $signaturePath = Join-Path $downloadDir 'update-manifest.json.sig'
    $setupPath = Join-Path $downloadDir ([string]$pin.asset)
    foreach ($required in @($manifestPath, $signaturePath, $setupPath)) {
        if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
            throw "Pinned Clip Studio release $tag is missing $required."
        }
    }

    Invoke-ReleaseTool @('verify', '--manifest', $manifestPath, '--sig', $signaturePath, '--public-key', $ClipStudioPublicKey) | ForEach-Object { Write-Host $_ }

    try {
        $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    }
    catch {
        throw "Clip Studio update-manifest.json is not valid JSON ($($_.Exception.Message))."
    }

    if ([int]$manifest.schema -ne 1) { throw "Clip Studio manifest schema is not 1." }
    if ([string]$manifest.app -ne 'clip-studio') { throw "Clip Studio manifest app is '$($manifest.app)', expected 'clip-studio'." }
    if ([string]$manifest.repository -ne $ClipStudioRepository) { throw "Clip Studio manifest repository is '$($manifest.repository)', expected '$ClipStudioRepository'." }
    if ([string]$manifest.version -ne [string]$pin.version) { throw "Clip Studio manifest version is '$($manifest.version)', expected '$($pin.version)'." }
    if ([string]$manifest.tag -ne $tag) { throw "Clip Studio manifest tag is '$($manifest.tag)', expected '$tag'." }

    $entries = @($manifest.assets | Where-Object { [string]$_.kind -eq 'update-installer' })
    if ($entries.Count -ne 1) {
        throw "Clip Studio manifest must contain exactly one update-installer asset; found $($entries.Count)."
    }
    $entry = $entries[0]
    if ([string]$entry.name -ne [string]$pin.asset) {
        throw "Clip Studio manifest update-installer name '$($entry.name)' does not match the pinned '$($pin.asset)'."
    }
    if ([string]$entry.arch -ne 'x64') {
        throw "Clip Studio manifest update-installer arch is '$($entry.arch)', expected 'x64'."
    }
    if (([string]$entry.sha256).ToLowerInvariant() -ne $pin.sha256) {
        throw "Clip Studio manifest update-installer sha256 '$($entry.sha256)' does not match the pinned '$($pin.sha256)'."
    }
    if ([int64]$entry.size -ne $pin.size) {
        throw "Clip Studio manifest update-installer size '$($entry.size)' does not match the pinned '$($pin.size)'."
    }

    $actualSize = (Get-Item -LiteralPath $setupPath).Length
    if ($actualSize -ne $pin.size) {
        throw "Downloaded Clip Studio setup size $actualSize does not match the pinned $($pin.size)."
    }
    $actualSha = (Get-FileHash -LiteralPath $setupPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualSha -ne $pin.sha256) {
        throw "Downloaded Clip Studio setup sha256 $actualSha does not match the pinned $($pin.sha256)."
    }

    Write-Output $setupPath
}

$script:ReleaseToolPath = $null
if ($Action -ne 'ValidateTag' -and $Action -ne 'ExtractNotes' -and $Action -ne 'AppendBundleNotes' -and $Action -ne 'VerifyAssets') {
    $script:ReleaseToolPath = Get-ReleaseToolPath
}

switch ($Action) {
    'ValidateTag' { Invoke-ValidateTag }
    'Prepare' { Invoke-Prepare }
    'ExtractNotes' { Invoke-ExtractNotes }
    'AppendBundleNotes' { Invoke-AppendBundleNotes }
    'VerifyAssets' { Invoke-VerifyAssets }
    'VerifyClipStudioBundle' { Invoke-VerifyClipStudioBundle }
}
