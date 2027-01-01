# Для личной регистрации SoundCloud. Адрес возврата должен совпадать с REDIRECT в sc_oauth.
# После настройки перезапустите плеер. Не распространяйте файл с регистрацией.
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security
Write-Host 'Register this redirect URI in your own SoundCloud app: http://127.0.0.1:49512/sc/callback'
$id = (Read-Host 'Client ID').Trim()
if ($id -cnotmatch '\A[a-zA-Z0-9_-]{1,256}\z') { throw 'Invalid client ID' }
$dir = Join-Path $env:LOCALAPPDATA 'GoyMusic-Native'
$destination = Join-Path $dir 'sc-client.dpapi'
if (Test-Path -LiteralPath $destination) { throw 'Registration already exists. Move it aside before replacing it.' }
$secret = Read-Host 'Client secret' -AsSecureString
$ptr = [IntPtr]::Zero
$raw = $null
try {
    $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secret)
    $value = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr)
    if ($value -cnotmatch '\A[!-~]{1,2048}\z') { throw 'Invalid client secret' }
    $json = ConvertTo-Json -Compress -InputObject @{client_id=$id; client_secret=$value}
    $raw = [Text.Encoding]::UTF8.GetBytes($json)
    $entropy = [Text.Encoding]::ASCII.GetBytes('GoyMusic.SC.Client.1')
    $sealed = [Security.Cryptography.ProtectedData]::Protect($raw, $entropy, [Security.Cryptography.DataProtectionScope]::CurrentUser)
    [IO.Directory]::CreateDirectory($dir) | Out-Null
    $file = [IO.File]::Open($destination, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try { $file.Write($sealed, 0, $sealed.Length) } finally { $file.Dispose() }
} finally {
    if ($ptr -ne [IntPtr]::Zero) { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr) }
    if ($null -ne $raw) { [Array]::Clear($raw,0,$raw.Length) }
    $secret.Dispose()
    $value = $json = $null
}
Write-Host 'Registration saved. Restart the player and choose Sign in with SoundCloud.'
