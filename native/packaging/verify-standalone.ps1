#requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('\A(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\z')][string]$Version,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$TargetDir = (Join-Path $PSScriptRoot '../target'),
    [ValidateNotNullOrEmpty()][string]$Assets
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($Version -eq '0.0.0') { throw '0.0.0 is reserved for the update test' }
$base = $ExecutionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath
$target = [IO.Path]::GetFullPath($TargetDir, $base)
$destination = [IO.Path]::GetFullPath($OutputDirectory, $base)
if (Test-Path -LiteralPath $destination) { throw 'Choose a new output directory' }
$filename = "GoyMusic-Standalone-$Version.zip"
$zip = Join-Path $destination $filename
$pack = @{ Version = $Version; OutFile = $zip; TargetDir = $target; WriteFeed = $true }
$options = @('test', '--release', '--locked', '--bin', 'goymusic-native', '--features', 'standalone',
    '--manifest-path', (Join-Path $PSScriptRoot '../Cargo.toml'), '--target-dir', $target)
if ($Assets) {
    $pack.Assets = $Assets
    $options += '--offline'
}
& (Join-Path $PSScriptRoot 'standalone.ps1') @pack

$previous = @{}
foreach ($key in 'GOYMUSIC_NATIVE_VERSION', 'GOYMUSIC_TEST_PACKAGE', 'GOYMUSIC_EXPECTED_VERSION',
    'GOYMUSIC_TEST_FFMPEG', 'GOYMUSIC_CHECK_DESKTOP') {
    $previous[$key] = [Environment]::GetEnvironmentVariable($key)
}
$decoder = Join-Path $destination 'ffmpeg.exe'
try {
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        [IO.Compression.ZipFileExtensions]::ExtractToFile($archive.GetEntry('tools/ffmpeg.exe'), $decoder)
    } finally { $archive.Dispose() }

    $env:GOYMUSIC_TEST_FFMPEG = $decoder
    $env:GOYMUSIC_TEST_PACKAGE = $destination
    $env:GOYMUSIC_EXPECTED_VERSION = $Version
    $env:GOYMUSIC_CHECK_DESKTOP = $null
    # Временный предшественник для проверки обновления существует только в тестовой сборке.
    $env:GOYMUSIC_NATIVE_VERSION = '0.0.0'
    & cargo @options
    if ($LASTEXITCODE) { throw 'Standalone tests failed' }
    & cargo @options -- --ignored --exact release_check::portable::smoke::generated_package_updates_and_starts
    if ($LASTEXITCODE -or -not (Test-Path -LiteralPath (Join-Path $destination 'settings.png') -PathType Leaf)) {
        throw 'Standalone update failed to start the player'
    }
    $digest = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
    [IO.File]::WriteAllText((Join-Path $destination 'SHA256SUMS'), "$digest  $filename`n")
} finally {
    foreach ($key in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previous[$key])
    }
    if ([IO.File]::Exists($decoder)) { Remove-Item -LiteralPath $decoder -Force }
}
