#requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('\A(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\z')][string]$Version,
    [Parameter(Mandatory)][string]$OutFile,
    [string]$TargetDir = (Join-Path $PSScriptRoot '../target'),
    [switch]$WriteFeed,
    [ValidateNotNullOrEmpty()][string]$Assets
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows -or [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -ne 'X64') {
    throw 'Windows x64 required'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$base = $ExecutionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath
if ($Assets) {
    $Assets = [IO.Path]::GetFullPath($Assets, $base)
    if (-not [IO.Directory]::Exists($Assets)) { throw 'Missing offline assets' }
}
$zip = [IO.Path]::GetFullPath($OutFile, $base)
$target = [IO.Path]::GetFullPath($TargetDir, $base)
if ([IO.Path]::GetExtension($zip) -ne '.zip' -or (Test-Path -LiteralPath $zip)) {
    throw 'Choose a new ZIP path'
}
$destination = [IO.Path]::GetDirectoryName($zip)
[void][IO.Directory]::CreateDirectory($destination)
foreach ($part in $Version.Split('.')) { [void][uint32]::Parse($part) }
if ($WriteFeed) {
    $filename = "GoyMusic-Standalone-$Version.zip"
    $feed = Join-Path $destination 'latest-native.yml'
    if ([IO.Path]::GetFileName($zip) -cne $filename -or (Test-Path -LiteralPath $feed)) {
        throw "Choose a new release folder and use $filename"
    }
}

# Читаем только проверенные файлы из архивов дистрибутива без запуска интерпретатора.
function Get-VerifiedAsset([string]$Name, [string]$Url, [string]$Digest) {
    $file = Join-Path $work $Name
    if ($Assets) {
        $path = Join-Path $Assets $Name
        if ((Get-Item -LiteralPath $path -Force).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
            throw "Unexpected link for $Name"
        }
        [IO.File]::Copy([IO.Path]::GetFullPath($path, $base), $file)
    } else {
        Invoke-WebRequest -Uri $Url -OutFile $file -TimeoutSec 120 -MaximumRetryCount 2
    }
    if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $Digest) {
        throw "Unexpected SHA256 for $Name"
    }
    return $file
}

function Add-WheelAssets([string]$Name, [string]$Package, [string]$Digest, [hashtable]$Files) {
    $url = ''
    if (-not $Assets) {
        $index = Invoke-RestMethod -Uri "https://pypi.org/pypi/$Package/json" -TimeoutSec 30 -MaximumRetryCount 2
        $matchesFound = @($index.urls | Where-Object { $_.filename -ceq $Name -and $_.digests.sha256 -eq $Digest })
        if ($matchesFound.Count -ne 1 -or $matchesFound[0].url -cnotlike 'https://files.pythonhosted.org/*') {
            throw "Missing pinned distribution for $Name"
        }
        $url = $matchesFound[0].url
    }
    $archive = [IO.Compression.ZipFile]::OpenRead((Get-VerifiedAsset $Name $url $Digest))
    try {
        foreach ($entry in $Files.Keys) {
            $source = $archive.GetEntry($entry)
            if (-not $source -or $source.Length -le 0 -or $source.Length -gt 125MB) {
                throw "Invalid entry $entry"
            }
            $output = Join-Path $work $Files[$entry]
            [IO.Compression.ZipFileExtensions]::ExtractToFile($source, $output)
            $payload.Add($Files[$entry], $output)
        }
    } finally { $archive.Dispose() }
}

function Write-VerifiedPackage {
    $temporary = Join-Path $work 'standalone.zip'
    $expected = @{}
    $archive = [IO.Compression.ZipFile]::Open($temporary, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($name in $payload.Keys) {
            $file = $payload[$name]
            $expected[$name] = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file, $name)
        }
    } finally { $archive.Dispose() }
    $check = [IO.Compression.ZipFile]::OpenRead($temporary)
    try {
        if ($check.Entries.Count -ne $expected.Count) { throw 'Unexpected archive contents' }
        foreach ($entry in $check.Entries) {
            $stream = $entry.Open()
            try { $actual = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
            finally { $stream.Dispose() }
            if ($actual -ne $expected[$entry.FullName]) { throw "Invalid archive entry $($entry.FullName)" }
            $expected.Remove($entry.FullName)
        }
        if ($expected.Count) { throw 'Incomplete package' }
    } finally { $check.Dispose() }
    [IO.File]::Move($temporary, $zip, $false)
}

$old = $env:GOYMUSIC_NATIVE_VERSION
try {
    $env:GOYMUSIC_NATIVE_VERSION = $Version
    $options = @('--manifest-path', (Join-Path $PSScriptRoot '../Cargo.toml'), '--bin', 'goymusic-native',
        '--release', '--locked', '--features', 'standalone', '--target-dir', $target, '--message-format=json-render-diagnostics')
    if ($Assets) { $options += '--offline' }
    # Берем путь текущей сборки у Cargo, включая случай отдельного target в локальной конфигурации.
    $outputs = @(& cargo build @options | ForEach-Object {
        if ($_ -cmatch '"executable":"') {
            $item = ConvertFrom-Json -InputObject $_ -AsHashtable
            if ($item.reason -eq 'compiler-artifact' -and $item.target.name -eq 'goymusic-native' -and
                $item.target.kind -contains 'bin' -and $item.features -contains 'standalone') {
                $item.executable
            }
        }
    })
    if ($LASTEXITCODE -or $outputs.Count -ne 1) { throw 'Native build failed' }
} finally { $env:GOYMUSIC_NATIVE_VERSION = $old }

$exe = $outputs[0]
if ((Get-Item -LiteralPath $exe).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
    throw 'Unexpected executable link'
}
$reader = [IO.BinaryReader]::new([IO.File]::OpenRead($exe))
try {
    if ($reader.ReadUInt16() -ne 0x5a4d) { throw 'Missing DOS header' }
    $reader.BaseStream.Position = 0x3c
    $reader.BaseStream.Position = $reader.ReadUInt32()
    if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
        throw 'Expected an x64 Windows executable'
    }
} finally { $reader.Dispose() }
$payload = [ordered]@{'goymusic-native.exe' = $exe}
$work = Join-Path $destination ('.package-' + [guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Path $work)
try {
    [void][IO.Directory]::CreateDirectory((Join-Path $work 'tools/ffmpeg-licenses'))
    Add-WheelAssets 'certifi-2026.11.20-py3-none-any.whl' 'certifi/2026.11.20' '7422df25243767b9877031a2248cb14d09ddac9beee846f4cef3d5c9191d488f' @{
        'certifi/cacert.pem' = 'cacert.pem'
        'certifi-2026.11.20.dist-info/licenses/LICENSE' = 'tools/certifi-LICENSE.txt'
    }
    Add-WheelAssets 'imageio_ffmpeg-0.8.2-py3-none-win_amd64.whl' 'imageio-ffmpeg/0.8.2' 'c5d528e1daa9c17c71d7a600c31e1a0983ca739a20dd014159b2b7431b0b1ea7' @{
        'imageio_ffmpeg/binaries/ffmpeg-win-x86_64-v9.0.2.exe' = 'tools/ffmpeg.exe'
        'imageio_ffmpeg-0.8.2.dist-info/licenses/LICENSE' = 'tools/ffmpeg-licenses/imageio-LICENSE.txt'
    }
    $notices = @{
        'LICENSE.md' = '2E1D16C72FD74E12063776371DA757322F8B77589386532F4FD8634BDE7DE1AF'
        'COPYING.GPLv2' = '8177F97513213526DF2CF6184D8FF986C675AFB514D4E68A404010521B880643'
        'COPYING.GPLv3' = '8CEB4B9EE5ADEDDE47B31E975C1D90C73AD27B6B165A1DCD80C7C545EB65B903'
        'COPYING.LGPLv2.1' = '246041B6ECF9BC32D718A62C57877C78B5EB397B6467E74ED7AE2626AB189C30'
        'COPYING.LGPLv3' = 'DA7EABB7BAFDF7D3AE5E9F223AA5BDC1EECE45AC569DC21B3B037520B4464768'
    }
    foreach ($name in $notices.Keys) {
        $file = Get-VerifiedAsset $name "https://raw.githubusercontent.com/FFmpeg/FFmpeg/n9.0.2/$name" $notices[$name]
        $payload.Add("tools/ffmpeg-licenses/$name", $file)
    }
    $info = Join-Path $work 'BUILD.txt'
    @('Unmodified FFmpeg from https://pypi.org/project/imageio-ffmpeg/0.8.2/',
      'Upstream source https://github.com/FFmpeg/FFmpeg/tree/n9.0.2',
      'CA certificates from https://pypi.org/project/certifi/2026.11.20/') |
        Set-Content -LiteralPath $info -Encoding utf8NoBOM
    foreach ($option in '-version', '-L') {
        & $payload['tools/ffmpeg.exe'] $option 2>&1 | Add-Content -LiteralPath $info -Encoding utf8NoBOM
        if ($LASTEXITCODE) { throw 'Decoder check failed' }
    }
    $payload.Add('tools/ffmpeg-licenses/BUILD.txt', $info)
    $marker = Join-Path $work 'goymusic-standalone.version'
    [IO.File]::WriteAllText($marker, "GoyMusic-Standalone/1`n$Version`n")
    $payload.Add('goymusic-standalone.version', $marker)
    Write-VerifiedPackage
    if ($WriteFeed) {
        $hash = [Convert]::ToBase64String([Convert]::FromHexString((Get-FileHash $zip -Algorithm SHA512).Hash))
        $bytes = (Get-Item -LiteralPath $zip).Length
        $lines = @("version: $Version", 'files:', "  - url: $filename", "    sha512: $hash",
            "    size: $bytes", "path: $filename", "sha512: $hash")
        $source = Join-Path $work 'latest-native.yml'
        [IO.File]::WriteAllLines($source, [string[]]$lines)
        [IO.File]::Move($source, $feed, $false)
    }
    Get-FileHash -LiteralPath $zip -Algorithm SHA256
} finally {
    $dir = Get-Item -LiteralPath $work -Force -ErrorAction SilentlyContinue
    if ($dir -and $dir.Parent.FullName -eq [IO.Path]::TrimEndingDirectorySeparator($destination) -and
        $dir.Name -cmatch '^\.package-[0-9a-f]{32}$' -and
        -not $dir.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $dir.FullName -Recurse -Force
    }
}
