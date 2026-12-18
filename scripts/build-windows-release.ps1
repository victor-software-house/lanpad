$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$cargoToml = Get-Content -Raw -Path 'Cargo.toml'
if ($cargoToml -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    throw 'Could not parse [workspace.package] version from Cargo.toml'
}
$version = $Matches[1]
$tag = "v$version"
$assetName = "lanpad_${version}_windows_x64.zip"

$PSNativeCommandUseErrorActionPreference = $false
$releaseJson = gh release view $tag --json isDraft,assets 2>$null
$releaseExit = $LASTEXITCODE
$PSNativeCommandUseErrorActionPreference = $true

if ($releaseExit -eq 0 -and $releaseJson) {
    $release = $releaseJson | ConvertFrom-Json
    $hasAsset = $release.assets | Where-Object { $_.name -eq $assetName }
    if (-not $release.isDraft -or $hasAsset) {
        Write-Host "Release $tag already published or already has $assetName; skipping Windows build."
        "built=false" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
        exit 0
    }
}

Write-Host "Building $assetName for $tag..."
cargo build --release --locked --bin lanpad

$outDir = 'dist-windows'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$zipPath = Join-Path $outDir $assetName
if (Test-Path $zipPath) {
    Remove-Item -Force $zipPath
}
Compress-Archive -Path 'target/release/lanpad.exe' -DestinationPath $zipPath

"built=true" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
"asset=$assetName" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
