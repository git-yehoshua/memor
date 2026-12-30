# Meta-query task-cost battery: recency / timeline / enumeration / backlinks / dilemma.
#
# What retro #1 found: eval/ measures server accuracy + per-call ms, but not
# agent task cost (tool calls, output bytes ~= tokens, wall time) for meta
# queries. This script measures the CLI task cost directly.
#
# Usage: pwsh ./eval/meta-run.ps1 [-Vault eval/vault]   (from the repo root)
# Output: eval/meta-results.json + summary table on stdout.
#
# Per task it records: task_type, vault notes/chunks/DB bytes (via status),
# tool calls + params, wall ms, output chars + approx tokens (chars/4),
# correct?, and the ideal 1-2-call recipe. A task is correct only if all
# its checks pass AND it stays within max_tool_calls.

param([string]$Vault = "eval/vault")

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $root) { $root = (Get-Location).Path }
$exeExt = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
$MemorBin = Join-Path (Join-Path (Join-Path $root "target") "debug") "memor$exeExt"
$tasks = Get-Content (Join-Path $root "eval\meta-questions.json") -Raw | ConvertFrom-Json

function Run-Step($stepArgs) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $out = & $MemorBin --vault $Vault @stepArgs 2>&1
    $code = $LASTEXITCODE
    $sw.Stop()
    return @{ out = ($out -join "`n"); ms = $sw.ElapsedMilliseconds; code = $code }
}

# Vault baseline once (notes/chunks/DB bytes for every task row).
$stRaw = Run-Step @("status")
$stJson = $null
try { $stJson = $stRaw.out | ConvertFrom-Json } catch { $stJson = $null }
$baseNotes = if ($stJson) { $stJson.notes } else { $null }
$baseChunks = if ($stJson) { $stJson.chunks } else { $null }
$baseDb = if ($stJson) { $stJson.db_size_bytes } else { $null }

$results = @()
foreach ($t in $tasks) {
    $stepOutputs = @()
    $totalMs = 0
    $totalChars = 0
    $ok = $true
    $failReasons = @()
    $toolCalls = @($t.steps).Count

    if ($toolCalls -gt $t.checks.max_tool_calls) {
        $ok = $false
        $failReasons += "tool calls $toolCalls > max $($t.checks.max_tool_calls)"
    }

    $stepIdx = 0
    foreach ($step in $t.steps) {
        $r = Run-Step $step
        $totalMs += $r.ms
        $totalChars += $r.out.Length
        $stepOutputs += [pscustomobject]@{ args = ($step -join " "); ms = $r.ms; chars = $r.out.Length; code = $r.code; out = $r.out }
        if ($r.code -ne 0) {
            $ok = $false
            $failReasons += "step $stepIdx exit code $($r.code)"
        }
        $stepIdx++
    }

    # Per-task checks against step outputs (first step unless noted).
    $first = $stepOutputs[0]
    $firstJson = $null
    try { $firstJson = $first.out | ConvertFrom-Json } catch { $firstJson = $null }
    if ($null -eq $firstJson) { $arr = @() } elseif ($firstJson -is [array]) { $arr = $firstJson } else { $arr = @($firstJson) }

    if ($t.id -eq "recency-01") {
        if ($arr.Count -lt 1) { $ok = $false; $failReasons += "expected >=1 hit" }
        if ($first.out.Length -gt $t.checks.max_output_chars) { $ok = $false; $failReasons += "output $($first.out.Length) chars > max $($t.checks.max_output_chars)" }
        foreach ($f in $t.checks.must_have_fields) {
            if (-not ($first.out -match ('"' + $f + '"'))) { $ok = $false; $failReasons += "missing field $f" }
        }
        foreach ($f in $t.checks.must_not_have_fields) {
            if ($first.out -match ('"' + $f + '"')) { $ok = $false; $failReasons += "field $f should be projected out" }
        }
    }
    if ($t.id -eq "timeline-01") {
        if ($arr.Count -ne $t.checks.expect_count) { $ok = $false; $failReasons += "expected $($t.checks.expect_count) entries, got $($arr.Count)" }
        $ids = @($arr | ForEach-Object { $_.id })
        for ($i = 1; $i -lt $ids.Count; $i++) {
            if ($ids[$i] -ge $ids[$i - 1]) { $ok = $false; $failReasons += "audit ids not descending"; break }
        }
    }
    if ($t.id -eq "enum-01") {
        $listOut = $stepOutputs[1]
        $listJson = $null
        try { $listJson = $listOut.out | ConvertFrom-Json } catch { $listJson = $null }
        $listCount = if ($null -eq $listJson) { -1 } elseif ($listJson -is [array]) { $listJson.Count } else { 1 }
        if ($listCount -ne $baseNotes) { $ok = $false; $failReasons += "list count $listCount != status notes $baseNotes" }
    }
    if ($t.id -eq "backlinks-01") {
        if (-not ($first.out -match "notes/travel/japan.md")) { $ok = $false; $failReasons += "expected japan.md in backlinks" }
    }
    if ($t.id -eq "conflict-01") {
        foreach ($p in $t.checks.must_contain_paths) {
            $esc = [regex]::Escape($p)
            if (-not ($first.out -match $esc)) { $ok = $false; $failReasons += "missing path $p" }
        }
        if ($t.checks.require_conflict_hint -and -not ($first.out -match "conflict_hint")) { $ok = $false; $failReasons += "missing conflict_hint" }
        if ($t.checks.require_updated_at -and -not ($first.out -match "updated_at")) { $ok = $false; $failReasons += "missing updated_at" }
        if ($t.checks.require_backlink_count -and -not ($first.out -match "backlink_count")) { $ok = $false; $failReasons += "missing backlink_count" }
        if ($t.checks.require_conflict_hint -and ($first.out -match '"conflict_hint":\s*null')) { $ok = $false; $failReasons += "conflict_hint is null" }
    }
    if ($t.id -eq "dilemma-decision-01") {
        foreach ($p in $t.checks.must_contain_paths) {
            $esc = [regex]::Escape($p)
            if (-not ($first.out -match $esc)) { $ok = $false; $failReasons += "missing path $p" }
        }
        $topHit = if ($firstJson -and $firstJson.hits) { @($firstJson.hits)[0] } else { $null }
        if ($t.checks.require_conflict_hint -and ($null -eq $topHit -or $null -eq $topHit.conflict_hint)) { $ok = $false; $failReasons += "conflict_hint is null on top hit" }
        if ($t.checks.require_decision_hint -and -not ($first.out -match "decision record")) { $ok = $false; $failReasons += "missing decision hint" }
        if ($t.checks.require_decision_hint -and -not ($first.out -match "decision constraint")) { $ok = $false; $failReasons += "missing decision-constraint wording" }
    }

    if ($t.id -eq "prior-decision-01") {
        foreach ($p in $t.checks.must_contain_paths) {
            $esc = [regex]::Escape($p)
            if (-not ($first.out -match $esc)) { $ok = $false; $failReasons += "missing path $p" }
        }
        $topHit = if ($firstJson -and $firstJson.hits) { @($firstJson.hits)[0] } else { $null }
        $topIsDecision = $topHit -and (($topHit.path -match 'decision') -or ($topHit.title -match '(?i)decision'))
        # Decision-rank hint is only needed when a decision record is not already on top.
        if ($t.checks.require_conflict_hint -and -not $topIsDecision -and ($null -eq $topHit -or $null -eq $topHit.conflict_hint)) { $ok = $false; $failReasons += "conflict_hint is null on non-decision top hit" }
        if ($t.checks.require_decision_hint -and -not $topIsDecision -and -not ($first.out -match "decision constraint")) { $ok = $false; $failReasons += "missing decision-constraint wording (top hit was not the decision record)" }
        foreach ($f in $t.checks.require_pack_fields) {
            if (-not ($first.out -match ('"' + $f + '"'))) { $ok = $false; $failReasons += "missing pack field $f" }
        }
    }

    $results += [pscustomobject]@{
        id = $t.id; task_type = $t.task_type
        vault_notes = $baseNotes; vault_chunks = $baseChunks; vault_db_bytes = $baseDb
        tool_calls = $toolCalls
        tool_params = @($t.steps | ForEach-Object { $_ -join " " }) -join " ;; "
        wall_ms = $totalMs
        output_chars = $totalChars
        approx_tokens = [int][math]::Ceiling($totalChars / 4.0)
        correct = $ok
        fail_reasons = ($failReasons -join "; ")
        ideal = $t.ideal
    }
}

$results | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $root "eval\meta-results.json")

Write-Host ("{0,-13} {1,-12} {2,-5} {3,-8} {4,-8} {5,-7} {6}" -f "id", "task_type", "calls", "wall_ms", "chars", "~toks", "correct")
foreach ($r in $results) {
    Write-Host ("{0,-13} {1,-12} {2,-5} {3,-8} {4,-8} {5,-7} {6}" -f $r.id, $r.task_type, $r.tool_calls, $r.wall_ms, $r.output_chars, $r.approx_tokens, $r.correct)
}
$bad = @($results | Where-Object { -not $_.correct })
if ($bad.Count -gt 0) { Write-Host "`nFAILURES:"; $bad | ForEach-Object { Write-Host ("  {0}: {1}" -f $_.id, $_.fail_reasons) } }
Write-Host ("`nvault: {0} notes, {1} chunks, {2} bytes" -f $baseNotes, $baseChunks, $baseDb)
