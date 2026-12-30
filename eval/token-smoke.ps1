# Token-budget smoke: MCP read payload ceilings (token audit 2026-12-30).
#
# Usage (from repo root):
#   pwsh ./eval/token-smoke.ps1
#   pwsh ./eval/token-smoke.ps1 -Vault "C:\Users\Admin\Documents\Notes" -Query "current direction status residual tasks"
#
# Sends one MCP stdio session (initialize + search/get_context/list_notes/audit_log
# with default arguments) and enforces token-lean payload ceilings. Ceilings are
# char counts (~chars/4 = approx tokens), tuned on the live Notes vault (115 notes)
# after the 2026-12-30 compact-defaults slice. Old defaults fail these ceilings:
# get_context 23k chars, search 15k, list_notes 50k, audit_log 22k.
param(
    [string]$Vault = "eval/vault",
    [string]$Query = "which rail pass for two weeks in Japan"
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $root) { $root = (Get-Location).Path }
$exeExt = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
$MemorBin = Join-Path (Join-Path (Join-Path $root "target") "debug") "memor$exeExt"
$vaultPath = if ([System.IO.Path]::IsPathRooted($Vault)) { $Vault } else { Join-Path $root $Vault }
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) "memor-token-smoke"
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$inFile = Join-Path $tmp "in.jsonl"
$outFile = Join-Path $tmp "out.jsonl"
Remove-Item $outFile -ErrorAction SilentlyContinue

$q = $Query | ConvertTo-Json -Compress
$searchArgs = "{`"query`":$q,`"limit`":10}"
$ctxArgs = "{`"query`":$q}"
@(
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"token-smoke","version":"0.0.0"}}}'
    '{"jsonrpc":"2.0","method":"notifications/initialized"}'
    ('{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search","arguments":' + $searchArgs + '}}')
    ('{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_context","arguments":' + $ctxArgs + '}}')
    '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_notes","arguments":{}}}'
    '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"audit_log","arguments":{}}}'
) | Set-Content $inFile

$p = Start-Process -FilePath $MemorBin `
    -ArgumentList "--vault `"$vaultPath`" mcp --read-only" `
    -RedirectStandardInput $inFile -RedirectStandardOutput $outFile `
    -NoNewWindow -PassThru
$p.WaitForExit(30000) | Out-Null
if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }

$resp = @{}
foreach ($l in (Get-Content $outFile | Where-Object { $_.Trim() -ne "" })) {
    try { $m = $l | ConvertFrom-Json } catch { continue }
    if ($null -ne $m.id) { $resp[$m.id.ToString()] = $m }
}
function Get-Text($id) {
    $r = $resp[$id.ToString()]
    if ($null -eq $r -or $null -eq $r.result) { return $null }
    return (($r.result.content | ForEach-Object { $_.text }) -join "`n")
}

$fail = 0
function Check($name, $cond, $detail) {
    if ($cond) { Write-Host ("PASS {0} ({1})" -f $name, $detail) }
    else { Write-Host ("FAIL {0} ({1})" -f $name, $detail); $script:fail++ }
}

$searchText = Get-Text 2
$ctxText = Get-Text 3
$listText = Get-Text 4
$auditText = Get-Text 5
Check "search default payload <= 9500 chars" ($null -ne $searchText -and $searchText.Length -le 9500) ("{0} chars, ~{1} toks" -f $searchText.Length, [int][math]::Ceiling($searchText.Length / 4))
Check "get_context default payload <= 8000 chars" ($null -ne $ctxText -and $ctxText.Length -le 8000) ("{0} chars, ~{1} toks" -f $ctxText.Length, [int][math]::Ceiling($ctxText.Length / 4))
Check "list_notes default payload <= 5000 chars" ($null -ne $listText -and $listText.Length -le 5000) ("{0} chars, ~{1} toks" -f $listText.Length, [int][math]::Ceiling($listText.Length / 4))
Check "audit_log default payload <= 5000 chars" ($null -ne $auditText -and $auditText.Length -le 5000) ("{0} chars, ~{1} toks" -f $auditText.Length, [int][math]::Ceiling($auditText.Length / 4))
Check "search default hits compact (no content_hash)" ($null -ne $searchText -and $searchText -notmatch '"content_hash"') "compact projection"
Check "get_context default omits standing rules" ($null -ne $ctxText -and $ctxText -match '"standing_rules":null') "include_rules=true is opt-in"
Check "get_context default hits compact (no content_hash)" ($null -ne $ctxText -and $ctxText -notmatch '"content_hash"') "compact projection"
if ($fail -gt 0) { exit 1 }
Write-Host "Token smoke: all green"
