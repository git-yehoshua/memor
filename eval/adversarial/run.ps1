# Adversarial battery: crowding, duplicates, giant-file dilution (see battery README).
#
# Usage: pwsh ./eval/adversarial/run.ps1 [-Vault eval/adversarial/vault] [-Limit 5]   (from the repo root)
# Output: eval/adversarial/results.json + category/mode summary on stdout.
#
# The giant log-style file is GENERATED here from a fixed seed (System.Random(42))
# so the committed vault stays small: only the small notes are tracked, plus the
# frozen eval/adversarial/baseline.json. Generated files are git-ignored in situ.
# After generation the runner scans + embeds, then replays questions like eval/run.ps1.

param([string]$Vault = "eval/adversarial/vault", [int]$Limit = 5)

$ErrorActionPreference = "Stop"
# NOTE: $IsWindows does not exist on Windows PowerShell 5.1, so detect
# Windows via $env:OS (== "Windows_NT" on Windows, unset on Linux/macOS).
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $root) { $root = (Get-Location).Path }
$exeExt = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
# Single binary definition for this script: every invocation below uses $MemorBin.
$MemorBin = Join-Path (Join-Path (Join-Path $root "target") "debug") "memor$exeExt"
$advDir = Join-Path $root "eval/adversarial"
$questions = Get-Content (Join-Path $advDir "questions.json") -Raw | ConvertFrom-Json

# ---- 1. Deterministic filler generation (fixed seed; do NOT commit output) ----
$rng = New-Object System.Random(42)
$words = @("deploy","latency","retry","timeout","error","request","queue","worker","sync","restart","heartbeat","checkpoint","shard","replica","cache","backoff","throttle","rollout","probe","alert","dashboard","trace","metric","drain","supervisor","pool","settle")
$svcs = @("svc-a","svc-b","svc-c","svc-d","svc-e","svc-f")
$paras = @("# Session log", "")
for ($i = 0; $i -lt 1400; $i++) {
    $s1 = "$($svcs[$rng.Next($svcs.Count)]) deploy $($rng.Next(100,999)) finished: $($words[$rng.Next($words.Count)]) $($words[$rng.Next($words.Count)]) after $($rng.Next(0,6)) retries."
    $s2 = "Shard $($rng.Next(0,32)) checkpoint $($rng.Next(1000,9999)): $($words[$rng.Next($words.Count)]) $($words[$rng.Next($words.Count)]) steady, heartbeat ok."
    $s3 = "Queue depth $($rng.Next(0,5000)), $($words[$rng.Next($words.Count)]) $($words[$rng.Next($words.Count)]) within envelope, no page."
    $extra = ""
    if ($i % 175 -eq 37) { $extra = " ZetaBridgeClient appears in the client matrix for this ring." }
    if ($i % 8 -eq 3) { $extra = $extra + " P99 latency observed $($rng.Next(80,400))ms at the edge." }
    if ($i % 70 -eq 11) { $extra = $extra + " Operator note: restart the sync worker dashboard after deploy." }
    $paras += "$s1 $s2 $s3$extra"
    $paras += ""
}
$genPath = Join-Path $Vault "generated-log.md"
New-Item -ItemType Directory -Force -Path $Vault | Out-Null
$utf8 = New-Object System.Text.UTF8Encoding $false
# LF only: the chunker splits sections on "`n`n", so CRLF would collapse the
# whole log into a single chunk and the giant-file case would be vacuous.
[System.IO.File]::WriteAllText($genPath, ($paras -join "`n"), $utf8)
Write-Host ("generated {0} paragraphs -> {1}" -f 1400, $genPath)

# CRLF pair (written with explicit CRLF/LF bytes here so git autocrlf can
# never change them; both git-ignored): same paragraphs, different endings.
$crlfParas = @("# Meadow")
$sent = @("Irrigation runs at dawn for the tomato beds and the pepper rows beside them.", "Mulch before the dry spell to hold moisture in the soil all summer.", "The north gate latch sticks after rain and needs oil monthly.", "Compost tea brews for twenty-four hours before application.")
for ($i = 0; $i -lt 8; $i++) { $crlfParas += ($sent[$i % 4] + " " + $sent[($i + 1) % 4] + " " + $sent[($i + 2) % 4]) }
[System.IO.File]::WriteAllText((Join-Path $Vault "generated-crlf.md"), (($crlfParas -join "`r`n`r`n") + "`r`n"), $utf8)
[System.IO.File]::WriteAllText((Join-Path $Vault "generated-crlf-control.md"), (($crlfParas -join "`n`n") + "`n"), $utf8)
Write-Host "generated CRLF pair (8 paragraphs each)"

# ---- 2. Index (scan + embed; embed failure degrades vector legs, recorded below) ----
# NOTE: native stderr under $ErrorActionPreference=Stop throws on 2>&1, so
# relax the preference around the index commands only.
$prevEap = $ErrorActionPreference
$ErrorActionPreference = "Continue"
# `init` (not `scan`): identical rescan when initialized, plus bootstrap on
# a fresh clone where `.memor/memor.db` is absent (gated commands refuse).
& $MemorBin --vault $Vault init 2>&1 | Out-String | Write-Host
& $MemorBin --vault $Vault embed 2>&1 | Out-String | Write-Host
$ErrorActionPreference = $prevEap

# ---- 3. Replay questions x modes (same machinery as eval/run.ps1) ----
# Per-question `per_note` overrides the CLI default; `per_note_variants`
# runs the question once per value, suffixed `@pN` (cap-cost escape hatch).
$results = @()
foreach ($q in $questions) {
    $qlim = $Limit
    if ($q.limit) { $qlim = [int]$q.limit }
    $pnVars = @($null)
    if ($q.per_note_variants) { $pnVars = @($q.per_note_variants) }
    elseif ($q.per_note -ne $null) { $pnVars = @([int]$q.per_note) }
    foreach ($pn in $pnVars) {
        $qid = $q.id
        $pnArgs = @()
        if ($pn -ne $null) { $qid = "$($q.id)@p$pn"; $pnArgs = @("--per-note", "$pn") }
        foreach ($mode in @("fts", "vector", "hybrid")) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $out = & $MemorBin --vault $Vault search $q.question --limit $qlim --mode $mode @pnArgs 2>$null
        $sw.Stop()
        if ($LASTEXITCODE -ne 0) {
            $results += [pscustomobject]@{ id = $qid; category = $q.category; mode = $mode; error = $out; ms = $sw.ElapsedMilliseconds }
            continue
        }
        $resp = $out | ConvertFrom-Json
        $hits = if ($null -eq $resp) { @() } elseif ($resp -is [array]) { $resp } else { @($resp.hits) }
        if ($null -eq $hits) { $hits = @() }
        if ($hits -isnot [array]) { $hits = @($hits) }
        $topPaths = @($hits | Select-Object -First 5 -ExpandProperty path)
        $expectedHit = $false
        foreach ($ep in $q.expected_paths) { if ($topPaths -contains $ep) { $expectedHit = $true } }
        $snipOk = $true
        if ($q.snippet_contains) {
            $snipOk = $false
            foreach ($h in $hits) {
                if (($h.snippet -replace "<[^>]+>", "") -match [regex]::Escape($q.snippet_contains)) { $snipOk = $true; break }
            }
        }
        $moreOnExpected = $null
        foreach ($h in $hits) {
            if ($q.expected_paths -contains $h.path) { $moreOnExpected = $h.more_in_note; break }
        }
        $citeOk = $true
        foreach ($h in $hits) {
            $fp = Join-Path $Vault $h.path
            if (-not (Test-Path $fp)) { $citeOk = $false; break }
            $lowBody = (Get-Content $fp -Raw).ToLower()
            $words2 = @(($h.snippet -replace "<[^>]+>", "") -split "[^a-zA-Z0-9_]+" | Where-Object { $_.Length -ge 4 })
            foreach ($w in $words2) {
                if (-not $lowBody.Contains($w.ToLower())) { $citeOk = $false; break }
            }
            if (-not $citeOk) { break }
        }
        $headOk = $true
        if ($q.expected_headings.Count -gt 0 -and $hits.Count -gt 0) {
            $headOk = $false
            $actual = ($hits[0].heading_path -join " / ")
            foreach ($eh in $q.expected_headings) {
                $want = ($eh -join " / ")
                if ($actual -eq $want -or $actual.EndsWith("/ " + $want)) { $headOk = $true }
            }
        }
        $distinctNotes = @($hits | ForEach-Object { $_.path } | Sort-Object -Unique).Count
        $top1 = if ($hits.Count -gt 0) { $hits[0] } else { $null }
        $results += [pscustomobject]@{
            id = $qid; category = $q.category; mode = $mode
            hits = $hits.Count; distinct_notes = $distinctNotes; top5 = ($topPaths -join ",")
            top1_path = if ($top1) { $top1.path } else { $null }
            top1_score = if ($top1) { [math]::Round($top1.score, 4) } else { $null }
            expected_in_top5 = $expectedHit; citations_ok = $citeOk; heading_ok = $headOk
            snippet_ok = $snipOk; more_on_expected = $moreOnExpected
            ms = $sw.ElapsedMilliseconds
        }
        }
    }
}

$results | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $advDir "results.json")

Write-Host ("{0,-22} {1,-7} {2,-4} {3,-7} {4,-7} {5,-7} {6,-7}" -f "category", "mode", "n", "top5", "cite", "head", "p50ms")
foreach ($cat in ($results.category | Sort-Object -Unique)) {
    foreach ($mode in @("fts", "vector", "hybrid")) {
        $rows = @($results | Where-Object { $_.category -eq $cat -and $_.mode -eq $mode -and $null -eq $_.error })
        if ($rows.Count -eq 0) { continue }
        $top5 = @($rows | Where-Object { $_.expected_in_top5 }).Count
        $cite = @($rows | Where-Object { $_.citations_ok }).Count
        $head = @($rows | Where-Object { $_.heading_ok }).Count
        $ms = @($rows | ForEach-Object { $_.ms } | Sort-Object)
        $p50 = $ms[[int]($ms.Count / 2)]
        Write-Host ("{0,-22} {1,-7} {2,-4} {3,-7} {4,-7} {5,-7} {6,-7}" -f $cat, $mode, $rows.Count, "$top5/$($rows.Count)", "$cite/$($rows.Count)", "$head/$($rows.Count)", $p50)
    }
}
# Dedicated count assert (condition 2): top-10 over 10 distinct notes must return 10 hits.
foreach ($mode in @("fts", "vector", "hybrid")) {
    $r = @($results | Where-Object { $_.id -eq "count-10" -and $_.mode -eq $mode })[0]
    if ($r -and $null -eq $r.error) {
        Write-Host ("count-10 {0}: hits={1} distinct_notes={2} (want 10/10)" -f $mode, $r.hits, $r.distinct_notes)
    }
}
# Cap-cost asserts: quarry answer hidden at default cap, surfaced uncapped (fts gated).
foreach ($mode in @("fts", "vector", "hybrid")) {
    $capped = @($results | Where-Object { $_.id -eq "capcost-01@p2" -and $_.mode -eq $mode })[0]
    $open = @($results | Where-Object { $_.id -eq "capcost-01@p0" -and $_.mode -eq $mode })[0]
    if ($capped -and $open -and $null -eq $capped.error -and $null -eq $open.error) {
        Write-Host ("capcost-01 {0}: capped more_on_expected={1} snippet_ok={2}; uncapped snippet_ok={3}" -f $mode, $capped.more_on_expected, $capped.snippet_ok, $open.snippet_ok)
    }
}
$errs = @($results | Where-Object { $null -ne $_.error })
if ($errs.Count -gt 0) { Write-Host "`nERRORS:"; $errs | ForEach-Object { Write-Host ("  {0} {1}: {2}" -f $_.id, $_.mode, $_.error) } }
