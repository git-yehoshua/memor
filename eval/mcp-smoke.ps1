# MCP stdio smoke test with a real JSON-RPC client (no SDK).
#
# Usage: pwsh ./eval/mcp-smoke.ps1   (from the repo root)
# Starts `memor --vault <abs eval vault> mcp`, speaks initialize + tools/list +
# tools/call (search, read_note, status), and validates the responses.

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
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) "memor-mcp-smoke"
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$inFile = Join-Path $tmp "in.jsonl"
$outFile = Join-Path $tmp "out.jsonl"
Remove-Item $outFile -ErrorAction SilentlyContinue

@(
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"smoke","version":"0.0.0"}}}'
    '{"jsonrpc":"2.0","method":"notifications/initialized"}'
    '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
    '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"roses pruning","limit":3}}}'
    '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"status","arguments":{}}}'
    '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"search","arguments":{"query":"roses pruning","limit":3,"provenance":true}}}'
    '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"get_context","arguments":{"query":"roses pruning","limit":2}}}'
    '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_notes","arguments":{}}}'
    '{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"list_notes","arguments":{"fields":"*","limit":1}}}'
    '{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"audit_log","arguments":{"after_id":0,"limit":3}}}'
    '{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"list_notes","arguments":{"since":"2999-01-01"}}}'
    '{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"audit_log","arguments":{"since":"2999-01-01T00:00:00Z"}}}'
    '{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"audit_log","arguments":{"since":"not-a-date"}}}'
) | Set-Content $inFile

$p = Start-Process -FilePath $MemorBin `
    -ArgumentList "--vault `"$vault`" mcp" `
    -RedirectStandardInput $inFile -RedirectStandardOutput $outFile `
    -NoNewWindow -PassThru
$p.WaitForExit(30000) | Out-Null
if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }

$lines = Get-Content $outFile | Where-Object { $_.Trim() -ne "" }
$resp = @{}
foreach ($l in $lines) {
    try { $m = $l | ConvertFrom-Json } catch { continue }
    if ($null -ne $m.id) { $resp[$m.id.ToString()] = $m }
}

$fail = 0
function Check($name, $cond) {
    if ($cond) { Write-Host "PASS $name" } else { Write-Host "FAIL $name"; $script:fail++ }
}

Check "initialize serverInfo=memor" ($resp["1"].result.serverInfo.name -eq "memor")
$tools = @($resp["2"].result.tools | ForEach-Object { $_.name })
# NOTE: if this count changes (new memor tool added), update the deny lists
# in ~/.config/opencode/agents/build.md (mutators) and notes.md accordingly.
Check "22 tools listed" ($tools.Count -eq 22)
foreach ($t in @("search", "read_note", "status", "checkpoint", "intake_vault", "create_note", "delete_note", "restore_note", "get_backlinks", "propose_link", "accept_link", "reject_link")) {
    Check "tool $t present" ($tools -contains $t)
}
$searchTool = @($resp["2"].result.tools | Where-Object { $_.name -eq "search" })[0]
Check "tools/list search guides misses" ($searchTool.description -match "indexed docs" -and $null -ne $searchTool.inputSchema.properties.per_note)
Check "tools/list search says not found" ($searchTool.description -match "not found")
Check "search schema exposes provenance" ($null -ne $searchTool.inputSchema.properties.provenance)
$ctxTool = @($resp["2"].result.tools | Where-Object { $_.name -eq "get_context" })[0]
Check "get_context schema exposes provenance" ($null -ne $ctxTool.inputSchema.properties.provenance)
Check "get_context schema exposes section toggles" ($null -ne $ctxTool.inputSchema.properties.include_rules -and $null -ne $ctxTool.inputSchema.properties.include_recent -and $null -ne $ctxTool.inputSchema.properties.include_audit)
$auditTool = @($resp["2"].result.tools | Where-Object { $_.name -eq "audit_log" })[0]
Check "audit_log schema exposes delta cursors" ($null -ne $auditTool.inputSchema.properties.since -and $null -ne $auditTool.inputSchema.properties.after_id)
$listTool = @($resp["2"].result.tools | Where-Object { $_.name -eq "list_notes" })[0]
Check "list_notes schema exposes since" ($null -ne $listTool.inputSchema.properties.since)
$cpTool = @($resp["2"].result.tools | Where-Object { $_.name -eq "checkpoint" })[0]
$cpProps = @($cpTool.inputSchema.properties.PSObject.Properties.Name)
$cpMissing = @(@("path", "commit", "branch", "summary", "verification", "follow_ups", "expected", "max_chunks", "time_budget_ms") | Where-Object { $cpProps -notcontains $_ })
Check "checkpoint schema carries structured note + bound fields" ($cpMissing.Count -eq 0)
$inTool = @($resp["2"].result.tools | Where-Object { $_.name -eq "intake_vault" })[0]
$inProps = @($inTool.inputSchema.properties.PSObject.Properties.Name)
$inMissing = @(@("max_chunks", "time_budget_ms") | Where-Object { $inProps -notcontains $_ })
Check "intake schema is bounded (max_chunks/time_budget_ms)" ($inMissing.Count -eq 0)
$searchText = ($resp["3"].result.content | ForEach-Object { $_.text }) -join "`n"
Check "search returns garden.md" ($searchText -match "projects/garden\.md")
$statusText = ($resp["4"].result.content | ForEach-Object { $_.text }) -join "`n"
Check "status returns note counts" ($statusText -match '"notes"')
Check "status leads with checkpoint summary" ($statusText -match '"summary"')
Check "status surfaces freshness and last_intake_at" ($statusText -match '"freshness"' -and $statusText -match '"last_intake_at"')
# Token audit 2026-12-30: MCP read payloads are compact by default.
$provText = ($resp["5"].result.content | ForEach-Object { $_.text }) -join "`n"
$ctxText = ($resp["6"].result.content | ForEach-Object { $_.text }) -join "`n"
$listText = ($resp["7"].result.content | ForEach-Object { $_.text }) -join "`n"
$listFullText = ($resp["8"].result.content | ForEach-Object { $_.text }) -join "`n"
Check "search default is compact (no ids/hashes)" ($searchText -notmatch '"content_hash"' -and $searchText -notmatch '"note_id"')
Check "search provenance=true returns audit fields" ($provText -match '"content_hash"' -and $provText -match '"revision_id"' -and $provText -match '"chunk_id"')
Check "search payload is compact JSON (no pretty indent)" ($searchText -notmatch "`n  ")
Check "get_context returns pack fields" ($ctxText -match '"freshness"' -and $ctxText -match '"standing_rules"' -and $ctxText -match '"hits"' -and $ctxText -match '"audit_tail"')
Check "get_context hits compact by default" ($ctxText -notmatch '"content_hash"')
Check "get_context rules are opt-in (default null)" ($ctxText -match '"standing_rules":null')
$listParsed = $listText | ConvertFrom-Json
$listCount = if ($listParsed -is [array]) { $listParsed.Count } else { 1 }
Check "list_notes default limit 20 + compact rows" ($listCount -eq 20 -and $listText -notmatch '"content_hash"' -and $listText -match '"updated_at"')
Check "list_notes fields=* returns full Note" ($listFullText -match '"content_hash"' -and $listFullText -match '"revision_id"')
# Delta cursors (D1-A): after_id returns entries; future since returns none; invalid since errors.
$auditDeltaText = ($resp["9"].result.content | ForEach-Object { $_.text }) -join "`n"
$auditDelta = $auditDeltaText | ConvertFrom-Json
$auditDeltaCount = if ($auditDelta -is [array]) { $auditDelta.Count } else { 1 }
Check "audit_log after_id returns delta entries" ($auditDeltaCount -eq 3 -and $auditDeltaText -match '"id"')
Check "list_notes since future is empty" ((($resp["10"].result.content | ForEach-Object { $_.text }) -join "`n").Trim() -eq "[]")
Check "audit_log since future is empty" ((($resp["11"].result.content | ForEach-Object { $_.text }) -join "`n").Trim() -eq "[]")
Check "audit_log invalid since is rejected" ($null -ne $resp["12"].error -and $resp["12"].error.message -match "invalid since")
$searchTextRaw = $searchText

# --- Read-only mode: mutators hidden + rejected, readers unaffected ---
$inRo = Join-Path $tmp "in-ro.jsonl"
$outRo = Join-Path $tmp "out-ro.jsonl"
Remove-Item $outRo -ErrorAction SilentlyContinue
@(
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"smoke","version":"0.0.0"}}}'
    '{"jsonrpc":"2.0","method":"notifications/initialized"}'
    '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
    '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"roses pruning","limit":3}}}'
    '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"create_note","arguments":{"path":"notes/should-not-exist.md","content":"x"}}}'
) | Set-Content $inRo

$pRo = Start-Process -FilePath $MemorBin `
    -ArgumentList "--vault `"$vault`" mcp --read-only" `
    -RedirectStandardInput $inRo -RedirectStandardOutput $outRo `
    -NoNewWindow -PassThru
$pRo.WaitForExit(30000) | Out-Null
if (-not $pRo.HasExited) { Stop-Process -Id $pRo.Id -Force }

$roLines = Get-Content $outRo | Where-Object { $_.Trim() -ne "" }
$ro = @{}
foreach ($l in $roLines) {
    try { $m = $l | ConvertFrom-Json } catch { continue }
    if ($null -ne $m.id) { $ro[$m.id.ToString()] = $m }
}
Check "search response carries freshness" ($searchTextRaw -match '"freshness"' -and $searchTextRaw -match '"hits"' -and $searchTextRaw -match '"last_intake_at"')
$roTools = @($ro["2"].result.tools | ForEach-Object { $_.name })
Check "read-only lists 14 tools" ($roTools.Count -eq 14)
foreach ($t in @("create_note", "update_note", "move_note", "delete_note", "restore_note", "supersede_note", "accept_link", "reject_link")) {
    Check "read-only hides $t" (-not ($roTools -contains $t))
}
Check "read-only keeps search" ($roTools -contains "search")
Check "read-only keeps propose_link" ($roTools -contains "propose_link")
Check "read-only keeps intake_vault" ($roTools -contains "intake_vault")
Check "read-only keeps checkpoint sync" ($roTools -contains "checkpoint")
$roSearch = ($ro["3"].result.content | ForEach-Object { $_.text }) -join "`n"
Check "read-only search still works" ($roSearch -match "projects/garden\.md")
$roErr = $ro["4"].error
Check "read-only create_note rejected (structured error)" ($null -ne $roErr -and $roErr.message -match "read-only")
if ($fail -gt 0) { exit 1 }
Write-Host "MCP stdio smoke: all green ($($lines.Count) response lines)"
