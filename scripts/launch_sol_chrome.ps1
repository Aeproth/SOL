<#
.SYNOPSIS
    Startar Google Chrome 159 med Remote Debugging (CDP port 9222) och en dedikerad, ihållande Sol-profil.
    Krävs eftersom Chrome >=136 blockerar port 9222 på standardprofilen ("User Data").
    Logga in på Discord EN gång i det här fönstret så kommer Sol ihåg sessionen permanent.
#>
param(
    [int]$Port = 9222,
    [string]$StartUrl = "https://discord.com/app",
    [switch]$Headless
)

$ErrorActionPreference = "Stop"
$solRoot = if ($env:SOL_ROOT) { $env:SOL_ROOT } else { Split-Path -Parent $PSScriptRoot }
$profileDir = Join-Path $solRoot "data\chrome-sol-profile"
New-Item -ItemType Directory -Force -Path $profileDir | Out-Null

# Strict URL validation to block CLI flag injection into Chrome!
$parsedUri = $null
if (-not [System.Uri]::TryCreate($StartUrl, [System.UriKind]::Absolute, [ref]$parsedUri) -or
    ($parsedUri.Scheme -ne "http" -and $parsedUri.Scheme -ne "https") -or
    ($StartUrl -match '[\s"\r\n]')) {
    Write-Error "Ogiltig StartUrl blockerad av säkerhetskontroll: $StartUrl"
    exit 1
}
$safeUrl = $parsedUri.AbsoluteUri

# Kolla om CDP redan svarar på porten
try {
    $ver = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/json/version" -TimeoutSec 1
    Write-Output "SOL_CHROME_CDP_READY port=$Port browser=$($ver.Browser)"
    exit 0
} catch {}

$chromePaths = @(
    "C:\Program Files\Google\Chrome\Application\chrome.exe",
    "C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe"
)
$chrome = $chromePaths | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $chrome) {
    Write-Error "Hittade inte Google Chrome."
    exit 1
}

$argStr = "--remote-debugging-port=$Port --user-data-dir=`"$profileDir`" --no-first-run --no-default-browser-check --disable-background-timer-throttling --disable-gpu"
if ($Headless) {
    $argStr += " --headless=new"
}
$argStr += " -- `"$safeUrl`""

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $chrome
$psi.Arguments = $argStr
$psi.UseShellExecute = $true
[System.Diagnostics.Process]::Start($psi) | Out-Null

for ($i = 0; $i -lt 25; $i++) {
    Start-Sleep -Milliseconds 300
    try {
        $ver = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/json/version" -TimeoutSec 1
        Write-Output "SOL_CHROME_CDP_READY port=$Port browser=$($ver.Browser) profile=$profileDir"
        exit 0
    } catch {}
}

Write-Error "Chrome startade men CDP svarade inte på port $Port inom 7.5s."
exit 1
