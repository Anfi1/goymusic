param([switch]$UpdateParent)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or !$env:RUNNER_TEMP) {
    throw 'The Rust upgrade check requires a disposable GitHub Actions runner'
}

if ($UpdateParent) {
    # Отдельный процесс заменяет Rust-плеер в протоколе подтверждения и завершения.
    $start = [Diagnostics.ProcessStartInfo]::new($env:GOYMUSIC_CI_EXE, '--native-update')
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.Environment['GOYMUSIC_UPDATE_JOB'] = Split-Path $env:GOYMUSIC_CI_JOB -Leaf
    # Устаревшее предложение должно обновиться до кандидата за одно нажатие.
    $start.Environment['GOYMUSIC_UPDATE_VERSION'] = $env:PREVIOUS
    $helper = [Diagnostics.Process]::Start($start)
    Write-Output "Hidden update helper PID $($helper.Id)"
    $statusPath = Join-Path $env:GOYMUSIC_CI_JOB 'status'
    $deadline = (Get-Date).AddMinutes(4)
    $status = ''
    do {
        $helper.Refresh()
        if ($helper.MainWindowHandle -ne 0) { throw 'The update helper opened an Electron window' }
        if ($helper.HasExited) { throw "The update helper exited $($helper.ExitCode) before install approval (status: $status)" }
        if (Test-Path -LiteralPath $statusPath -PathType Leaf) {
            $status = (Get-Content -LiteralPath $statusPath -Raw).Trim()
        }
        if ($status -in 'error', 'current') { throw "Unexpected update helper status: $status" }
        if ($status -eq 'ready') {
            $downloadHash = (Get-FileHash -LiteralPath $env:GOYMUSIC_CI_INSTALLER -Algorithm SHA512).Hash
            if ($downloadHash -cne $env:GOYMUSIC_CI_SHA512) { throw 'Downloaded installer differs from the stable candidate' }
            [IO.File]::WriteAllBytes((Join-Path $env:GOYMUSIC_CI_JOB 'install'), [byte[]]@())
            exit 0
        }
        Start-Sleep -Milliseconds 100
    } while ((Get-Date) -lt $deadline)
    throw "The update helper did not become ready (status: $status)"
}

function Read-ReleaseVersion([string]$Path) {
    $info = (Get-Item -LiteralPath $Path).VersionInfo
    "$($info.ProductMajorPart).$($info.ProductMinorPart).$($info.ProductBuildPart)"
}

if ($env:PREVIOUS -notmatch '^\d+\.\d+\.\d+$' -or $env:EXPECTED -notmatch '^\d+\.\d+\.\d+$' -or
    [version]$env:PREVIOUS -ge [version]$env:EXPECTED) {
    throw 'Expected an older installed version and a newer release candidate'
}

$id = [guid]::NewGuid().ToString('N').Substring(0, 12)
$temp = (Resolve-Path -LiteralPath $env:RUNNER_TEMP).Path
$dir = Join-Path $temp "GoyMusic-rust-update-$id"
$shellBuild = Join-Path $temp "GoyMusic-updater-shell-$id"
$jobRoot = [IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'GoyMusic-Native'))
$job = Join-Path $jobRoot "update-$id"
$cacheName = "goymusic-ci-rust-updater-$id"
$cache = Join-Path $env:LOCALAPPDATA $cacheName
$profile = Join-Path $env:APPDATA 'goymusic'
$marker = Join-Path $profile 'player-mode.json'
$exe = Join-Path $dir 'GoyMusic.exe'
$native = Join-Path $dir 'resources/native/goymusic-native.exe'
$candidate = "GoyMusic-Setup-$env:EXPECTED.exe"
$download = Join-Path $cache "pending/$candidate"
$feed = $null
$parent = $null
$hadMarker = $false
$markerWritten = $false
$jobCreated = $false
try {
    $release = (Resolve-Path release).Path
    $manifest = Get-Content -LiteralPath "$release/latest.yml" -Raw
    $hash = (Get-FileHash -LiteralPath "$release/$candidate" -Algorithm SHA512).Hash
    $manifestHash = [Convert]::ToBase64String([Convert]::FromHexString($hash))
    if (!$manifest.Contains($manifestHash) -or !$manifest.Contains($candidate)) { throw 'Stable installer differs from latest.yml' }

    $previous = Join-Path $temp "GoyMusic-Setup-$env:PREVIOUS.exe"
    $setup = Start-Process $previous -ArgumentList '/S', "/D=$dir" -Wait -PassThru
    if ($setup.ExitCode -ne 0 -or (Read-ReleaseVersion $exe) -ne $env:PREVIOUS) {
        throw 'Failed to install the previous release'
    }

    # Предыдущий релиз может еще не содержать помощник. Упаковываем текущий код со старой версией.
    # EXE и ASAR копируем вместе, чтобы сохранить контроль целостности ASAR в Windows.
    npx electron-builder --dir --publish never "--config.extraMetadata.version=$env:PREVIOUS" "--config.directories.output=$shellBuild"
    if ($LASTEXITCODE -ne 0) { throw 'Failed to package the update helper with previous version metadata' }
    Copy-Item -LiteralPath "$shellBuild/win-unpacked/GoyMusic.exe" -Destination $exe -Force
    Copy-Item -LiteralPath "$shellBuild/win-unpacked/resources/app.asar" -Destination "$dir/resources/app.asar" -Force
    if ((Read-ReleaseVersion $exe) -ne $env:PREVIOUS) { throw 'Unexpected helper build version' }

    $configPath = Join-Path $dir 'resources/app-update.yml'
    $config = Get-Content -LiteralPath $configPath -Raw
    if ($config -notmatch '(?m)^provider: github\r?$' -or $config -notmatch '(?m)^updaterCacheDirName: ') {
        throw 'Unexpected previous update configuration'
    }
    $url = 'http://127.0.0.1:8766/'
    $config = $config -replace '(?m)^provider: github\r?$', "provider: generic`nurl: $url"
    ($config -replace '(?m)^updaterCacheDirName: .*$', "updaterCacheDirName: $cacheName") | Set-Content -LiteralPath $configPath
    $feed = Start-Process python -ArgumentList '-m', 'http.server', '8766', '--bind', '127.0.0.1' -WorkingDirectory $release -WindowStyle Hidden -PassThru
    $ready = $false
    for ($i = 0; $i -lt 30 -and !$ready; $i++) {
        if ($feed.HasExited) { throw "Local update feed exited $($feed.ExitCode)" }
        try {
            $response = Invoke-WebRequest "${url}latest.yml" -TimeoutSec 2
            $servedManifest = [Text.Encoding]::UTF8.GetString($response.RawContentStream.ToArray())
            $ready = $servedManifest.TrimStart([char]0xFEFF).Trim() -ceq $manifest.Trim()
        }
        catch { Start-Sleep -Milliseconds 250 }
    }
    if (!$ready) { throw 'Local update feed did not serve the release manifest' }

    $null = New-Item -ItemType Directory -Force -Path $profile, $jobRoot
    $null = New-Item -ItemType Directory -Path $job
    $jobCreated = $true
    $hadMarker = Test-Path -LiteralPath $marker
    if ($hadMarker) { $originalMarker = [IO.File]::ReadAllBytes($marker) }
    $markerWritten = $true
    [IO.File]::WriteAllText($marker, '{"mode":"rust"}')

    if (Get-Process GoyMusic, goymusic-native -ErrorAction SilentlyContinue | Where-Object Path -in $exe, $native) {
        throw 'Expected the test installation to be stopped before launching the update helper'
    }

    $start = [Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    foreach ($arg in '-NoProfile', '-NonInteractive', '-File', $PSCommandPath, '-UpdateParent') {
        $start.ArgumentList.Add($arg)
    }
    $start.Environment['GOYMUSIC_CI_EXE'] = $exe
    $start.Environment['GOYMUSIC_CI_JOB'] = $job
    $start.Environment['GOYMUSIC_CI_INSTALLER'] = $download
    $start.Environment['GOYMUSIC_CI_SHA512'] = $hash
    $parent = [Diagnostics.Process]::Start($start)

    $deadline = (Get-Date).AddMinutes(7)
    $nativePid = $null
    $previousPollPid = $null
    $runningSince = $null
    do {
        $parent.Refresh()
        if ($parent.HasExited -and $parent.ExitCode -ne 0) { throw "The test update parent exited $($parent.ExitCode)" }
        $electron = @(Get-Process GoyMusic -ErrorAction SilentlyContinue | Where-Object Path -eq $exe)
        if ($electron | Where-Object MainWindowHandle -ne 0) { throw 'An Electron window opened during the Rust update or relaunch' }
        $running = @(Get-Process goymusic-native -ErrorAction SilentlyContinue | Where-Object Path -eq $native)
        if ($parent.HasExited -and !$electron.Count -and $running.Count -eq 1) {
            if ($previousPollPid -ne $running[0].Id) {
                $previousPollPid = $running[0].Id
                $runningSince = Get-Date
            } elseif (((Get-Date) - $runningSince).TotalSeconds -ge 2) {
                $nativePid = $running[0].Id
                break
            }
        } else {
            $previousPollPid = $null
        }
        Start-Sleep -Milliseconds 250
    } while ((Get-Date) -lt $deadline)
    if (!$nativePid) { throw 'The update did not exit Electron and relaunch the installed Rust player' }
    if ((Read-ReleaseVersion $exe) -ne $env:EXPECTED) { throw 'Expected the in-place install to reach the stable candidate version' }

    foreach ($file in 'GoyMusic.exe', 'resources/app.asar', 'resources/native/goymusic-native.exe') {
        if ((Get-FileHash -LiteralPath "$dir/$file").Hash -cne (Get-FileHash -LiteralPath "$release/win-unpacked/$file").Hash) {
            throw "Installed candidate differs from the packaged release ($file)"
        }
    }
    if ((Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json).mode -ne 'rust') { throw 'Rust mode was lost during the upgrade' }
    Write-Output "Verified hidden Rust upgrade $env:PREVIOUS -> $env:EXPECTED (native PID $nativePid)"
} finally {
    try {
        foreach ($process in $parent, $feed) {
            if ($process -and !$process.HasExited) { Stop-Process -InputObject $process -Force -ErrorAction SilentlyContinue }
        }
        $processes = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
            $_.Path -and ($_.Path.StartsWith("$dir\", [StringComparison]::OrdinalIgnoreCase) -or $_.Path -eq $download)
        })
        $processes | Stop-Process -Force -ErrorAction SilentlyContinue
        $processes | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    } finally {
        if ($markerWritten) {
            if ($hadMarker) {
                [IO.File]::WriteAllBytes($marker, $originalMarker)
            } elseif (Test-Path -LiteralPath $marker) {
                Remove-Item -LiteralPath $marker
            }
        }
        if ($jobCreated -and (Test-Path -LiteralPath $job)) {
            $resolvedJob = (Resolve-Path -LiteralPath $job).Path
            if ($resolvedJob -cne (Join-Path $jobRoot "update-$id")) { throw 'Unexpected update job path' }
            Remove-Item -LiteralPath $resolvedJob -Recurse -Force
        }
    }
}

$uninstaller = Get-ChildItem -LiteralPath $dir -Filter 'Uninstall*.exe' | Select-Object -First 1
$uninstall = Start-Process $uninstaller.FullName -ArgumentList '/S', "_?=$dir" -Wait -PassThru
if ($uninstall.ExitCode -ne 0) { throw 'Rust upgrade smoke uninstall failed' }
