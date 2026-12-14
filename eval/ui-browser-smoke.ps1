# Opt-in headless-browser smoke for the local web UI.
#
# Usage: pwsh ./eval/ui-browser-smoke.ps1   (from the repo root)
# Requires: a built binary (target/debug/memor), a scanned fixture vault, and
# Chrome or Edge plus Node. Skips cleanly (exit 0) when those are unavailable,
# so it is safe to run anywhere; CI's portable coverage lives in http-smoke.ps1.
#
# Checks real rendering/interaction: graph nodes/edges, orphan filter, search
# highlighting + Evidence drawer, node -> Note tab, scope cycle, Escape, and
# that the browser logged no errors.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $root) { $root = (Get-Location).Path }
$exeExt = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
$MemorBin = Join-Path (Join-Path (Join-Path $root "target") "debug") "memor$exeExt"
$vault = Join-Path $PSScriptRoot "vault"
$driver = Join-Path $PSScriptRoot "ui-browser-smoke.mjs"

$chrome = @(
    "C:\Program Files\Google\Chrome\Application\chrome.exe",
    "C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    "C:\Program Files\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $chrome) { Write-Host "SKIP ui-browser-smoke: Chrome/Edge not found"; exit 0 }
if (-not (Get-Command node -ErrorAction SilentlyContinue)) { Write-Host "SKIP ui-browser-smoke: node not found"; exit 0 }
if (-not (Test-Path $MemorBin)) { Write-Host "SKIP ui-browser-smoke: build the binary first"; exit 0 }
if (-not (Test-Path (Join-Path $vault ".memor"))) { Write-Host "SKIP ui-browser-smoke: scan eval/vault first"; exit 0 }

function Get-FreePort {
    $listener = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $freePort = $listener.LocalEndpoint.Port
    $listener.Stop()
    return $freePort
}

# Live-update checks create notes; run against a throwaway copy so the
# fixture vault stays pristine.
$liveVault = Join-Path ([System.IO.Path]::GetTempPath()) ("memor-ui-vault-" + [guid]::NewGuid().ToString("N"))
Copy-Item -Recurse -Force $vault $liveVault
$otherVault = Join-Path ([System.IO.Path]::GetTempPath()) ("memor-ui-vault2-" + [guid]::NewGuid().ToString("N"))
Copy-Item -Recurse -Force $vault $otherVault
Set-Content -LiteralPath (Join-Path $otherVault "notes\zz-vault-two.md") -Value "# Vault two`n`nsee [[notes/travel/japan.md]]`n" -Encoding utf8
& $MemorBin --vault $otherVault scan 2>$null | Out-Null
$registry = Join-Path ([System.IO.Path]::GetTempPath()) ("memor-ui-registry-" + [guid]::NewGuid().ToString("N") + ".json")
& $MemorBin --registry $registry vaults add $liveVault --name "Alpha" 2>$null | Out-Null
& $MemorBin --registry $registry vaults add $otherVault --name "Beta" 2>$null | Out-Null

$port = Get-FreePort
$cdp = Get-FreePort
$profile = Join-Path ([System.IO.Path]::GetTempPath()) ("memor-ui-" + [guid]::NewGuid().ToString("N"))
$log = Join-Path ([System.IO.Path]::GetTempPath()) "ui-browser-smoke-server.log"
$savedMemorVault = $env:MEMOR_VAULT
Remove-Item Env:MEMOR_VAULT -ErrorAction SilentlyContinue
$server = Start-Process -FilePath $MemorBin `
    -ArgumentList "--registry `"$registry`" serve --port $port" `
    -RedirectStandardOutput $log -NoNewWindow -PassThru
if ($null -ne $savedMemorVault) { $env:MEMOR_VAULT = $savedMemorVault }
$code = 1
$browser = $null
try {
    $ready = $false
    for ($i = 0; $i -lt 60 -and -not $ready; $i++) {
        Start-Sleep -Milliseconds 500
        try {
            $tcp = New-Object Net.Sockets.TcpClient
            $iar = $tcp.BeginConnect("127.0.0.1", $port, $null, $null)
            $ready = $iar.AsyncWaitHandle.WaitOne(300)
            $tcp.Close()
        } catch { $ready = $false }
    }
    if (-not $ready) { throw "server did not become ready" }

    $browser = Start-Process -FilePath $chrome -ArgumentList @(
        "--headless=new", "--disable-gpu", "--no-first-run",
        "--no-default-browser-check", "--remote-debugging-port=$cdp",
        "--user-data-dir=$profile", "about:blank"
    ) -PassThru
    Start-Sleep -Seconds 2
    node $driver "http://127.0.0.1:$port/" "http://127.0.0.1:$cdp" $MemorBin $liveVault $otherVault
    $code = $LASTEXITCODE
} finally {
    if ($browser) { taskkill /PID $browser.Id /T /F 2>$null | Out-Null }
    Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force $profile -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $liveVault -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $otherVault -ErrorAction SilentlyContinue
    Remove-Item -Force $registry -ErrorAction SilentlyContinue
}
if ($code -ne 0) { exit 1 }
Write-Host "UI browser smoke: all green"
