# HTTP service smoke test (M5): real MCP-over-SSE against `memor serve`.
#
# Usage: pwsh ./eval/http-smoke.ps1   (from the repo root)
# Checks: loopback serve boots, initialize handshake (session id), tools/call
# search returns evidence, evil Origin rejected, non-loopback bind refused,
# and the read-only web UI + /api/graph render valid nodes/edges.

$ErrorActionPreference = "Stop"
# Repo root resolves from this script's location so the script works
# regardless of the caller's working directory (local or CI).
# NOTE: $IsWindows does not exist on Windows PowerShell 5.1, so detect
# Windows via $env:OS (== "Windows_NT" on Windows, unset on Linux/macOS).
$root = Split-Path -Parent $PSScriptRoot
if (-not $root) { $root = (Get-Location).Path }
$exeExt = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
# Single binary definition for this script: every invocation below uses $MemorBin.
$MemorBin = Join-Path (Join-Path (Join-Path $root "target") "debug") "memor$exeExt"
$vault = Join-Path $PSScriptRoot "vault"

# Ports: ephemeral free ports by default (parallel-safe in CI); override the
# base with $env:MEMOR_SMOKE_PORT for a fixed, reproducible layout.
function Get-FreePort {
    $listener = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $freePort = $listener.LocalEndpoint.Port
    $listener.Stop()
    return $freePort
}
$portBase = if ($env:MEMOR_SMOKE_PORT) { [int]$env:MEMOR_SMOKE_PORT } else { $null }
$port = if ($portBase) { $portBase } else { Get-FreePort }
$base = "http://127.0.0.1:$port/mcp"
$fail = 0
function Check($name, $cond) {
    if ($cond) { Write-Host "PASS $name" } else { Write-Host "FAIL $name"; $script:fail++ }
}

# 0. Refuse dangerous binds (direct call; nonzero exits and stderr output from
# native commands are terminating under $ErrorActionPreference = "Stop" on
# Windows PowerShell 5.1, so relax the preference just for these probes).
$prevEap = $ErrorActionPreference
$ErrorActionPreference = "Continue"
& $MemorBin --vault "$vault" serve --bind 0.0.0.0 *> $null
$codeLoopback = $LASTEXITCODE
& $MemorBin --vault "$vault" serve --bind not-an-ip *> $null
$codeGarbage = $LASTEXITCODE
$ErrorActionPreference = $prevEap
Check "0.0.0.0 bind refused without token" ($codeLoopback -ne 0)
Check "garbage bind IP refused" ($codeGarbage -ne 0)

# 1. Boot the service.
$log = Join-Path ([System.IO.Path]::GetTempPath()) "http-smoke.log"
Remove-Item $log -ErrorAction SilentlyContinue
$p = Start-Process -FilePath $MemorBin `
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

    # 5. Normal-mode tools/list still exposes all 14 (guard against regressions).
    $rList = Post '{"jsonrpc":"2.0","id":10,"method":"tools/list","params":{}}' @{ "Mcp-Session-Id" = $session }
    $listMsg = RpcData $rList
    $names = @($listMsg.result.tools | ForEach-Object { $_.name })
    Check "normal mode lists 22 tools" ($names.Count -eq 22)

    # 6. Read-only local web UI + deterministic graph endpoint (same process).
    $uiUrl = "http://127.0.0.1:$port/"
    $ui = Invoke-WebRequest -Uri $uiUrl -UseBasicParsing
    Check "UI / serves HTML shell" ($ui.StatusCode -eq 200 -and $ui.Content -match 'id="drawer"' -and $ui.Content -match 'graphCanvas')
    Check "UI has graph filters" ($ui.Content -match 'data-f="orphan"')
    $g = Invoke-WebRequest -Uri ("${uiUrl}api/graph") -UseBasicParsing
    $graph = $g.Content | ConvertFrom-Json
    $nodes = @($graph.nodes)
    Check "graph returns nodes" ($nodes.Count -ge 20)
    $badPos = @($nodes | Where-Object { $_.x -lt 0 -or $_.x -gt 1000 -or $_.y -lt 0 -or $_.y -gt 700 })
    Check "graph positions inside viewbox" ($badPos.Count -eq 0)
    $ids = @{}
    foreach ($n in $nodes) { $ids[[string]$n.id] = $true }
    $badEdge = @($graph.edges | Where-Object { -not $ids.ContainsKey([string]$_.source) -or -not $ids.ContainsKey([string]$_.target) })
    Check "graph edges resolve to nodes" ($badEdge.Count -eq 0)
    $g2 = (Invoke-WebRequest -Uri ("${uiUrl}api/graph") -UseBasicParsing).Content | ConvertFrom-Json
    $nodes2 = @($g2.nodes)
    $stable = $true
    for ($i = 0; $i -lt $nodes.Count; $i++) {
        if ($nodes[$i].id -ne $nodes2[$i].id -or $nodes[$i].x -ne $nodes2[$i].x -or $nodes[$i].y -ne $nodes2[$i].y) {
            $stable = $false; break
        }
    }
    Check "graph positions stable across calls" $stable
    $st = (Invoke-WebRequest -Uri ("${uiUrl}api/status") -UseBasicParsing).Content | ConvertFrom-Json
    Check "UI status note count matches graph" ($st.notes -eq $nodes.Count)
} finally {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
if ($fail -gt 0) { exit 1 }
Write-Host "HTTP smoke: all green"

# --- Read-only mode on a third instance ---
$port3 = if ($portBase) { $portBase + 2 } else { Get-FreePort }
$base3 = "http://127.0.0.1:$port3/mcp"
$p3 = Start-Process -FilePath $MemorBin `
    -ArgumentList "--vault `"$vault`" serve --port $port3 --read-only" `
    -RedirectStandardOutput (Join-Path ([System.IO.Path]::GetTempPath()) "http-smoke-ro.log") -NoNewWindow -PassThru
try {
    $up3 = $false
    for ($i = 0; $i -lt 60 -and -not $up3; $i++) {
        Start-Sleep -Milliseconds 500
        try {
            $tcp = New-Object Net.Sockets.TcpClient
            $iar = $tcp.BeginConnect("127.0.0.1", $port3, $null, $null)
            $up3 = $iar.AsyncWaitHandle.WaitOne(300)
            $tcp.Close()
        } catch { $up3 = $false }
    }
    Check "read-only server boots" $up3
    function Post3($body, $extraHeaders = @{}) {
        $h = @{ Accept = "application/json, text/event-stream" } + $extraHeaders
        Invoke-WebRequest -Method Post -Uri $base3 -Headers $h -Body $body -ContentType "application/json" -UseBasicParsing
    }
    function RpcData3($resp) {
        $data = @($resp.Content -split "`n" | Where-Object { $_ -match "^data: " } | ForEach-Object { $_ -replace "^data: ", "" })
        if ($data.Count -eq 0) { return $null }
        $data[-1] | ConvertFrom-Json
    }
    $init3 = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"http-smoke-ro","version":"0.0.0"}}}'
    $r1 = Post3 $init3
    $sess3 = $r1.Headers["Mcp-Session-Id"]; if ($sess3 -is [array]) { $sess3 = $sess3[0] }
    Check "read-only initialize ok + session" ($r1.StatusCode -eq 200 -and $sess3)
    Invoke-WebRequest -Method Post -Uri $base3 -Headers @{ Accept = "application/json, text/event-stream"; "Mcp-Session-Id" = $sess3 } `
        -Body '{"jsonrpc":"2.0","method":"notifications/initialized"}' -ContentType "application/json" -UseBasicParsing | Out-Null
    $rL = Post3 '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' @{ "Mcp-Session-Id" = $sess3 }
    $lm = RpcData3 $rL
    $roNames = @($lm.result.tools | ForEach-Object { $_.name })
    Check "read-only lists 14 tools" ($roNames.Count -eq 14)
    Check "read-only hides create_note" (-not ($roNames -contains "create_note"))
    Check "read-only hides delete_note" (-not ($roNames -contains "delete_note"))
    Check "read-only hides accept_link" (-not ($roNames -contains "accept_link"))
    Check "read-only hides reject_link" (-not ($roNames -contains "reject_link"))
    Check "read-only keeps propose_link" ($roNames -contains "propose_link")
    Check "read-only keeps intake_vault" ($roNames -contains "intake_vault")
    Check "read-only keeps checkpoint sync" ($roNames -contains "checkpoint")
    $rS = Post3 '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"roses pruning","limit":3}}}' @{ "Mcp-Session-Id" = $sess3 }
    $sm = RpcData3 $rS
    $stext = ($sm.result.content | ForEach-Object { $_.text }) -join "`n"
    Check "read-only search still works" ($stext -match "projects/garden\.md")
    $rM = Post3 '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"create_note","arguments":{"path":"notes/should-not-exist.md","content":"x"}}}' @{ "Mcp-Session-Id" = $sess3 }
    $mm = RpcData3 $rM
    Check "read-only create_note rejected (structured error)" ($null -ne $mm.error -and $mm.error.message -match "read-only")
} finally {
    Stop-Process -Id $p3.Id -Force -ErrorAction SilentlyContinue
}
if ($fail -gt 0) { exit 1 }
Write-Host "HTTP read-only smoke: all green"

# --- Token auth on a second instance (M4 hardening proof) ---
$port2 = if ($portBase) { $portBase + 1 } else { Get-FreePort }
$p2 = Start-Process -FilePath $MemorBin `
    -ArgumentList "--vault `"$vault`" serve --port $port2 --token s3cret-test" `
    -RedirectStandardOutput (Join-Path ([System.IO.Path]::GetTempPath()) "token.log") -NoNewWindow -PassThru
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
