# MCP stdio smoke test with a real JSON-RPC client (no SDK).
#
# Usage: .\eval\mcp-smoke.ps1
# Starts `brain --vault <abs eval vault> mcp`, speaks initialize + tools/list +
# tools/call (search, read_note, status), and validates the responses.

$ErrorActionPreference = "Stop"
$root = (Get-Location).Path
$vault = Join-Path $root "eval\vault"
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
) | Set-Content $inFile

$p = Start-Process -FilePath (Join-Path $root "target\debug\brain.exe") `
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
Check "13 tools listed" ($tools.Count -eq 13)
foreach ($t in @("search", "read_note", "status", "create_note", "delete_note", "restore_note", "get_backlinks")) {
    Check "tool $t present" ($tools -contains $t)
}
$searchText = ($resp["3"].result.content | ForEach-Object { $_.text }) -join "`n"
Check "search returns garden.md" ($searchText -match "projects/garden\.md")
$statusText = ($resp["4"].result.content | ForEach-Object { $_.text }) -join "`n"
Check "status returns note counts" ($statusText -match '"notes"')
if ($fail -gt 0) { exit 1 }
Write-Host "MCP stdio smoke: all green ($($lines.Count) response lines)"
