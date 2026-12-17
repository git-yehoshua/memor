<#
.SYNOPSIS
    Stop every running `memor serve` process.

.DESCRIPTION
    Finds memor.exe processes whose command line runs the `serve`
    subcommand (token match -- a vault path containing "serve" does not
    count) and stops them. `memor mcp`, `memor watch`, and one-shot
    commands are never touched.

    Equivalent to `memor serve --end` on a current binary, but works
    against older installed binaries too, which is why this script exists.

.PARAMETER Port
    Only stop serve processes bound to this port (parsed from `--port`
    in the command line; processes without `--port` use the default 8931).
    Omit to stop serve processes on all ports.

.EXAMPLE
    .\scripts\stop-serve.ps1
    Stop all memor serve processes.

.EXAMPLE
    .\scripts\stop-serve.ps1 -Port 8932 -WhatIf
    List the serve process on port 8932 without stopping it.
#>
[CmdletBinding(SupportsShouldProcess)]
param(
    [int]$Port
)

$ValueFlags = @('--vault', '--registry', '--bind', '--port', '--token')

function Test-ServeCommandLine {
    param([AllowEmptyString()][string]$Line)
    if ([string]::IsNullOrWhiteSpace($Line)) { return $false }
    # Drop the executable token (argv[0]), then scan tokens skipping the
    # value that follows each value-taking flag.
    $tokens = @($Line -split '\s+' | Where-Object { $_ -ne '' })
    if ($tokens.Count -lt 2) { return $false }
    $skipValue = $false
    foreach ($tok in $tokens[1..($tokens.Count - 1)]) {
        $t = $tok.Trim('"')
        if ($skipValue) { $skipValue = $false; continue }
        if ($ValueFlags -contains $t) { $skipValue = $true; continue }
        if ($t -eq 'serve') { return $true }
    }
    return $false
}

function Get-ServePort {
    param([string]$Line, [int]$DefaultPort = 8931)
    if ($Line -match '--port\s+(\d+)') { return [int]$Matches[1] }
    return $DefaultPort
}

# The CIM query is read-only; scope it out of -WhatIf so module-load
# alias chatter doesn't leak into dry-run output.
$oldWhatIf = $WhatIfPreference
$WhatIfPreference = $false
try {
    $targets = @(Get-CimInstance Win32_Process -Filter "Name='memor.exe'" |
        Where-Object { Test-ServeCommandLine $_.CommandLine })
}
finally {
    $WhatIfPreference = $oldWhatIf
}

if ($PSBoundParameters.ContainsKey('Port')) {
    $targets = @($targets | Where-Object { (Get-ServePort $_.CommandLine) -eq $Port })
}

if ($targets.Count -eq 0) {
    Write-Host 'No running `memor serve` process found.'
    exit 0
}

foreach ($p in $targets) {
    Write-Host ("memor serve  PID {0}  port {1}  {2}" -f $p.ProcessId, (Get-ServePort $p.CommandLine), $p.CommandLine)
    if ($PSCmdlet.ShouldProcess("memor serve PID $($p.ProcessId)", 'Stop-Process')) {
        Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
        Write-Host "stopped memor serve (PID $($p.ProcessId))"
    }
}
