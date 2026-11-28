# HTTP service smoke test (M5): real MCP-over-SSE against `brain serve`.
#
# Usage: .\eval\http-smoke.ps1
# Checks: loopback serve boots, initialize handshake (session id), tools/call
# search returns evidence, evil Origin rejected, non-loopback bind refused.

$ErrorActionPreference = "Stop"
$root = (Get-Location).Path
$vault = Join-Path $root "eval\vault"
$port = 8937
$base = "http://127.0.0.1:$port/mcp"
$fail = 0
function Check($name, $cond) {
    if ($cond) { Write-Host "PASS $name" } else { Write-Host "FAIL $name"; $script:fail++ }
}

# 0. Refuse dangerous binds (cmd /c so nonzero exits don't throw).
$brain = Join-Path $root "target\debug\brain.exe"
cmd /c "`"$brain`" --vault `"$vault`" serve --bind 0.0.0.0 >nul 2>&1"
Check "0.0.0.0 bind refused without token" ($LASTEXITCODE -ne 0)
cmd /c "`"$brain`" --vault `"$vault`" serve --bind not-an-ip >nul 2>&1"
Check "garbage bind IP refused" ($LASTEXITCODE -ne 0)

# 1. Boot the service.
$log = Join-Path $PWD "http-smoke.log"
Remove-Item $log -ErrorAction SilentlyContinue
$p = Start-Process -FilePath (Join-Path $root "target\debug\brain.exe") `
    -ArgumentList "--vault `"$vault`" serve --port $port" `
    -RedirectStandardOutput $log -NoNewWindow -PassThru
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
    Check "service boots on loopback" $ready

    $json = @{ ContentType = "application/json" }
    function Post($body, $extraHeaders = @{}) {
        $h = @{ Accept = "application/json, text/event-stream" } + $extraHeaders
        Invoke-WebRequest -Method Post -Uri $base -Headers $h -Body $body @json -UseBasicParsing
    }
    function RpcData($resp) {
        $data = @($resp.Content -split "`n" | Where-Object { $_ -match "^data: " } | ForEach-Object { $_ -replace "^data: ", "" })
        if ($data.Count -eq 0) { return $null }
        $data[-1] | ConvertFrom-Json
    }

    # 2. Initialize.
    $init = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"http-smoke","version":"0.0.0"}}}'
    $r1 = Post $init
    $session = $r1.Headers["Mcp-Session-Id"]
    if ($session -is [array]) { $session = $session[0] }
    Check "initialize ok + session id" ($r1.StatusCode -eq 200 -and $session)
    Invoke-WebRequest -Method Post -Uri $base -Headers @{ Accept = "application/json, text/event-stream"; "Mcp-Session-Id" = $session } `
        -Body '{"jsonrpc":"2.0","method":"notifications/initialized"}' @json -UseBasicParsing | Out-Null

    # 3. tools/call search (warm model path).
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $r3 = Post '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search","arguments":{"query":"roses pruning","limit":3}}}' @{ "Mcp-Session-Id" = $session }
    $sw.Stop()
    $msg = RpcData $r3
    $text = ($msg.result.content | ForEach-Object { $_.text }) -join "`n"
    Check "search returns garden.md" ($text -match "projects/garden\.md")
    Write-Host ("warm search latency: {0} ms (vs ~350 ms cold per-call)" -f $sw.ElapsedMilliseconds)
    Check "warm search under 5 s" ($sw.ElapsedMilliseconds -lt 5000)

    # 4. Evil origin rejected.
    try {
        Post '{"jsonrpc":"2.0","id":9,"method":"tools/list","params":{}}' @{ Origin = "http://evil.example"; "Mcp-Session-Id" = $session } | Out-Null
        Check "evil Origin rejected" $false
    } catch {
        Check "evil Origin rejected" ($_.Exception.Response.StatusCode.value__ -eq 403)
    }
} finally {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
if ($fail -gt 0) { exit 1 }
Write-Host "HTTP smoke: all green"

# --- Token auth on a second instance (M4 hardening proof) ---
$port2 = 8938
$p2 = Start-Process -FilePath (Join-Path $root "target\debug\brain.exe") `
    -ArgumentList "--vault `"$vault`" serve --port $port2 --token s3cret-test" `
    -RedirectStandardOutput "$tmp\token.log" -NoNewWindow -PassThru
try {
    $up = $false
    for ($i = 0; $i -lt 60 -and -not $up; $i++) {
        Start-Sleep -Milliseconds 500
        try {
            $tcp = New-Object Net.Sockets.TcpClient
            $iar = $tcp.BeginConnect("127.0.0.1", $port2, $null, $null)
            $up = $iar.AsyncWaitHandle.WaitOne(300)
            $tcp.Close()
        } catch { $up = $false }
    }
    Check "token server boots" $up
    $base2 = "http://127.0.0.1:$port2/mcp"
    $init2 = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"http-smoke","version":"0.0.0"}}}'
    try {
        Invoke-WebRequest -Method Post -Uri $base2 -Headers @{ Accept = "application/json, text/event-stream" } -Body $init2 -ContentType "application/json" -UseBasicParsing | Out-Null
        Check "missing token rejected" $false
    } catch {
        Check "missing token rejected" ($_.Exception.Response.StatusCode.value__ -eq 401)
    }
    $h = @{ Accept = "application/json, text/event-stream"; Authorization = "Bearer wrong" }
    try {
        Invoke-WebRequest -Method Post -Uri $base2 -Headers $h -Body $init2 -ContentType "application/json" -UseBasicParsing | Out-Null
        Check "wrong token rejected" $false
    } catch {
        Check "wrong token rejected" ($_.Exception.Response.StatusCode.value__ -eq 401)
    }
    $h = @{ Accept = "application/json, text/event-stream"; Authorization = "Bearer s3cret-test" }
    $r = Invoke-WebRequest -Method Post -Uri $base2 -Headers $h -Body $init2 -ContentType "application/json" -UseBasicParsing
    $sess = $r.Headers["Mcp-Session-Id"]; if ($sess -is [array]) { $sess = $sess[0] }
    Check "correct token accepted" ($r.StatusCode -eq 200 -and $sess)
} finally {
    Stop-Process -Id $p2.Id -Force -ErrorAction SilentlyContinue
}
if ($fail -gt 0) { exit 1 }
Write-Host "HTTP token smoke: all green"
