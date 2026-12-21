# Eval battery runner: FTS-only vs vector-only vs hybrid (§14 of the design doc).
#
# Usage: pwsh ./eval/run.ps1 [-Vault eval/vault] [-Limit 5]   (from the repo root)
# Output: eval/results.json + category/mode summary table on stdout.
#
# Each `memor search` invocation cold-loads the embedding model, so `ms`
# includes model load (~1s). Warm persistent-service latency (M5) will be lower.

param([string]$Vault = "eval/vault", [int]$Limit = 5)

$ErrorActionPreference = "Stop"
# NOTE: $IsWindows does not exist on Windows PowerShell 5.1, so detect
# Windows via $env:OS (== "Windows_NT" on Windows, unset on Linux/macOS).
$root = Split-Path -Parent $PSScriptRoot
if (-not $root) { $root = (Get-Location).Path }
$exeExt = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
# Single binary definition for this script: every invocation below uses $MemorBin.
$MemorBin = Join-Path (Join-Path (Join-Path $root "target") "debug") "memor$exeExt"
$questions = Get-Content (Join-Path $root "eval\questions.json") -Raw | ConvertFrom-Json

$results = @()
foreach ($q in $questions) {
    foreach ($mode in @("fts", "vector", "hybrid")) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $out = & $MemorBin --vault $Vault search $q.question --limit $Limit --mode $mode 2>$null
        $sw.Stop()
        if ($LASTEXITCODE -ne 0) {
            $results += [pscustomobject]@{ id = $q.id; category = $q.category; mode = $mode; error = $out; ms = $sw.ElapsedMilliseconds }
            continue
        }
        $resp = $out | ConvertFrom-Json
        $hits = if ($null -eq $resp) { @() } elseif ($resp -is [array]) { $resp } else { @($resp.hits) }
        if ($null -eq $hits) { $hits = @() }
        if ($hits -isnot [array]) { $hits = @($hits) }
        $topPaths = @($hits | Select-Object -First 5 -ExpandProperty path)
        $expectedHit = $false
        foreach ($ep in $q.expected_paths) { if ($topPaths -contains $ep) { $expectedHit = $true } }
        # Citation check: every substantive word of the snippet must occur in the
        # file (snippets are verbatim excerpts with <mark>/ellipsis markers).
        $citeOk = $true
        foreach ($h in $hits) {
            $fp = Join-Path $Vault $h.path
            if (-not (Test-Path $fp)) { $citeOk = $false; break }
            $lowBody = (Get-Content $fp -Raw).ToLower()
            $words = @((($h.snippet -replace "<[^>]+>", "") -split "[^a-zA-Z0-9_]+") | Where-Object { $_.Length -ge 4 })
            foreach ($w in $words) {
                if (-not $lowBody.Contains($w.ToLower())) { $citeOk = $false; break }
            }
            if (-not $citeOk) { break }
        }
        # Heading check on first hit when the question pins headings:
        # the expected path must equal (or be a suffix of) the actual path.
        $headOk = $true
        if ($q.expected_headings.Count -gt 0 -and $hits.Count -gt 0) {
            $headOk = $false
            $actual = ($hits[0].heading_path -join " / ")
            foreach ($eh in $q.expected_headings) {
                $want = ($eh -join " / ")
                if ($actual -eq $want -or $actual.EndsWith("/ " + $want)) { $headOk = $true }
            }
        }
        $top1 = if ($hits.Count -gt 0) { $hits[0] } else { $null }
        $top3 = @($hits | Select-Object -First 3 | ForEach-Object { "$($_.method)=$([math]::Round($_.score, 4))" }) -join " | "
        $results += [pscustomobject]@{
            id = $q.id; category = $q.category; mode = $mode
            hits = $hits.Count; top5 = ($topPaths -join ",")
            top1_score = if ($top1) { [math]::Round($top1.score, 4) } else { $null }
            top1_method = if ($top1) { $top1.method } else { $null }
            top3 = $top3
            expected_in_top5 = $expectedHit; citations_ok = $citeOk; heading_ok = $headOk
            ms = $sw.ElapsedMilliseconds
        }
    }
}

$results | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $root "eval\results.json")

Write-Host ("{0,-19} {1,-7} {2,-4} {3,-7} {4,-7} {5,-7} {6,-7}" -f "category", "mode", "n", "top5", "cite", "head", "p50ms")
foreach ($cat in ($results.category | Sort-Object -Unique)) {
    foreach ($mode in @("fts", "vector", "hybrid")) {
        $rows = @($results | Where-Object { $_.category -eq $cat -and $_.mode -eq $mode -and $null -eq $_.error })
        if ($rows.Count -eq 0) { continue }
        $top5 = @($rows | Where-Object { $_.expected_in_top5 }).Count
        $cite = @($rows | Where-Object { $_.citations_ok }).Count
        $head = @($rows | Where-Object { $_.heading_ok }).Count
        $ms = @($rows | ForEach-Object { $_.ms } | Sort-Object)
        $p50 = $ms[[int]($ms.Count / 2)]
        Write-Host ("{0,-19} {1,-7} {2,-4} {3,-7} {4,-7} {5,-7} {6,-7}" -f $cat, $mode, $rows.Count, "$top5/$($rows.Count)", "$cite/$($rows.Count)", "$head/$($rows.Count)", $p50)
    }
}
$errs = @($results | Where-Object { $null -ne $_.error })
if ($errs.Count -gt 0) { Write-Host "`nERRORS:"; $errs | ForEach-Object { Write-Host ("  {0} {1}: {2}" -f $_.id, $_.mode, $_.error) } }
