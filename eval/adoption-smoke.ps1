# Adoption smoke: excludes, BOM, skipped report, single-pass embed, doctor clean.
# Throwaway temp vault only — never touches the committed fixture or real vault.
# Single binary definition for this script: every invocation below uses $MemorBin.

$root = Split-Path -Parent $PSScriptRoot
$exeExt = ""
if ($IsWindows -or $env:OS -like "*Windows*") { $exeExt = ".exe" }
$MemorBin = Join-Path (Join-Path (Join-Path $root "target") "debug") "memor$exeExt"

$failed = 0
function Check($name, $cond) {
  if ($cond) { Write-Output "PASS $name" } else { Write-Output "FAIL $name"; $script:failed++ }
}

$vault = Join-Path ([System.IO.Path]::GetTempPath()) ("memor-adopt-smoke-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path "$vault\docs", "$vault\node_modules\pkg", "$vault\.github" | Out-Null
$u8 = New-Object System.Text.UTF8Encoding $false
[System.IO.File]::WriteAllText("$vault\README.md", "# Smoke`n`nRoot.`n", $u8)
[System.IO.File]::WriteAllText("$vault\docs\setup.md", "# Setup`n`nPrinter.`n", $u8)
[System.IO.File]::WriteAllText("$vault\node_modules\pkg\r.md", "# Dep`n`nDep.`n", $u8)
[System.IO.File]::WriteAllText("$vault\.github\c.md", "# CI`n`nCI.`n", $u8)
[System.IO.File]::WriteAllText("$vault\note.txt", "plain", $u8)
$bom = New-Object System.Text.UTF8Encoding $true
[System.IO.File]::WriteAllText("$vault\docs\bom.md", "# Bom Title`n`nNeedle: kiwi-123.`n", $bom)

$init = & $MemorBin --vault $vault init 2>&1 | Out-String
# node_modules excluded by default; non-markdown counted; BOM title parsed.
Check "init skips node_modules" ($init -match "excluded dirs \d+")
Check "init counts non-markdown" ($init -match "non-markdown")
$paths = & $MemorBin --vault $vault list --limit 100 2>&1 | Out-String
Check "node_modules absent from list" ($paths -notmatch "node_modules")
Check ".github indexed by default" ($paths -match '\.github/c\.md')
Check "BOM title correct" ($paths -match '"title": "Bom Title"')

$hits = & $MemorBin --vault $vault search "kiwi-123" --mode fts --limit 3 2>&1 | Out-String
Check "BOM note searchable" ($hits -match "docs/bom\.md")

# .memorignore purges from the index only; file stays; verbose lists skips.
Set-Content -LiteralPath "$vault\.memorignore" -Value ".github`n" -Encoding UTF8
$scan = & $MemorBin --vault $vault scan --verbose 2>&1 | Out-String
Check "purge reported" ($scan -match "purged 1 newly-excluded")
Check "verbose lists skips" ($scan -match "skipped: ")
$paths2 = & $MemorBin --vault $vault list --limit 100 2>&1 | Out-String
Check "excluded purged from list" ($paths2 -notmatch '\.github/c\.md')
Check "excluded file intact" (Test-Path "$vault\.github\c.md")
$audit = & $MemorBin --vault $vault audit --limit 5 --op excluded_purge 2>&1 | Out-String
Check "excluded_purge audited" ($audit -match '\.github/c\.md')

# One embed run finishes everything; doctor clean (modulo no errors).
& $MemorBin --vault $vault embed 2>&1 | Out-Null
$doc = & $MemorBin --vault $vault doctor 2>&1 | Out-String
Check "doctor clean after one embed" ($doc -match '"ok": true')

Remove-Item -Recurse -Force $vault
if ($failed -gt 0) { Write-Output "ADOPTION SMOKE: $failed FAILURES"; exit 1 }
Write-Output "Adoption smoke: all green"
