param(
    [string]$CliPath = "D:\Documents\code\mars_rust\target-scan\debug\mars-cli.exe",
    [string]$Root = "D:\Documents\code\mars_rust\examples\mipstest",
    [int]$TimeoutSeconds = 30,
    [string]$SummaryPath = "D:\Documents\code\mars_rust\reports\mipstest-timebox-summary.json",
    [string]$DetailsPath = "D:\Documents\code\mars_rust\reports\mipstest-timebox-details.json"
)

$ErrorActionPreference = "Stop"

function Get-SuiteName {
    param([System.IO.FileInfo]$File)

    return (Split-Path (Split-Path $File.DirectoryName -Parent) -Leaf)
}

function Invoke-Assemble {
    param(
        [System.IO.FileInfo]$File,
        [string]$CliPath,
        [int]$TimeoutSeconds
    )

    $jsonPath = Join-Path $script:tempDir ("scan-" + [guid]::NewGuid().ToString("N") + ".json")
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    $process = Start-Process `
        -FilePath $CliPath `
        -ArgumentList @("--json", "--json-output", $jsonPath, "assemble", "--summary-only", $File.FullName) `
        -NoNewWindow `
        -PassThru

    $timedOut = -not ($process.WaitForExit($TimeoutSeconds * 1000))
    if ($timedOut) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        try {
            $process.WaitForExit()
        } catch {
        }
    }

    $stopwatch.Stop()
    $exitCode = $null
    if (-not $timedOut) {
        $process.Refresh()
        $exitCode = $process.ExitCode
    }

    $stdoutText = if (Test-Path $jsonPath) { [string](Get-Content -Raw $jsonPath) } else { "" }
    Remove-Item $jsonPath -ErrorAction SilentlyContinue

    $status = "ok"
    $diagnosticsCount = 0
    $binaryStatements = $null
    $messages = @()
    $note = $null

    if ($timedOut) {
        $status = "timeout"
        $note = "Timed out after $TimeoutSeconds seconds"
    } elseif ($null -ne $exitCode -and $exitCode -ne 0) {
        $status = "process_error"
        $note = "CLI exited with code $exitCode"
    } else {
        try {
            $report = $stdoutText | ConvertFrom-Json
            $diagnosticsCount = @($report.diagnostics).Count
            $binaryStatements = [int]$report.binary_statements
            $messages = @($report.diagnostics | ForEach-Object { [string]$_.message })
            if ($diagnosticsCount -gt 0) {
                $status = "diagnostics"
            }
        } catch {
            $status = "invalid_json"
            $note = $_.Exception.Message
        }
    }

    [pscustomobject]@{
        File = $File.FullName
        Suite = Get-SuiteName $File
        Status = $status
        ElapsedMs = [int][Math]::Round($stopwatch.Elapsed.TotalMilliseconds)
        DiagnosticsCount = $diagnosticsCount
        BinaryStatements = $binaryStatements
        ExitCode = $exitCode
        Note = $note
        Messages = $messages
    }
}

if (-not (Test-Path $CliPath)) {
    throw "CLI not found: $CliPath"
}

$summaryDir = Split-Path $SummaryPath -Parent
$detailsDir = Split-Path $DetailsPath -Parent
if ($summaryDir) {
    New-Item -ItemType Directory -Force -Path $summaryDir | Out-Null
}
if ($detailsDir) {
    New-Item -ItemType Directory -Force -Path $detailsDir | Out-Null
}
$tempRoot = if ($detailsDir) {
    $detailsDir
} elseif ($summaryDir) {
    $summaryDir
} else {
    $PSScriptRoot
}
$tempDir = Join-Path $tempRoot ".scan-tmp"
New-Item -ItemType Directory -Force -Path $tempDir | Out-Null

$files = Get-ChildItem $Root -Recurse -Filter *.S | Sort-Object FullName
$results = New-Object System.Collections.Generic.List[object]
$topErrors = @{}

foreach ($file in $files) {
    $result = Invoke-Assemble -File $file -CliPath $CliPath -TimeoutSeconds $TimeoutSeconds
    $results.Add($result)

    foreach ($message in $result.Messages) {
        if ($topErrors.ContainsKey($message)) {
            $topErrors[$message]++
        } else {
            $topErrors[$message] = 1
        }
    }
}

$suiteRows = $results |
    Group-Object Suite |
    Sort-Object Name |
    ForEach-Object {
        $items = $_.Group
        [pscustomobject]@{
            Suite = $_.Name
            Total = $items.Count
            Ok = @($items | Where-Object { $_.Status -eq "ok" }).Count
            Diagnostics = @($items | Where-Object { $_.Status -eq "diagnostics" }).Count
            Timeout = @($items | Where-Object { $_.Status -eq "timeout" }).Count
            ProcessError = @($items | Where-Object { $_.Status -eq "process_error" }).Count
            InvalidJson = @($items | Where-Object { $_.Status -eq "invalid_json" }).Count
            AvgElapsedMs = [int][Math]::Round((($items | Measure-Object -Property ElapsedMs -Average).Average))
            MaxElapsedMs = ($items | Measure-Object -Property ElapsedMs -Maximum).Maximum
        }
    }

$summary = [pscustomobject]@{
    GeneratedAt = Get-Date -Format "yyyy-MM-dd HH:mm:ss"
    TimeoutSeconds = $TimeoutSeconds
    CliPath = $CliPath
    Root = $Root
    Total = $results.Count
    Ok = @($results | Where-Object { $_.Status -eq "ok" }).Count
    Diagnostics = @($results | Where-Object { $_.Status -eq "diagnostics" }).Count
    Timeout = @($results | Where-Object { $_.Status -eq "timeout" }).Count
    ProcessError = @($results | Where-Object { $_.Status -eq "process_error" }).Count
    InvalidJson = @($results | Where-Object { $_.Status -eq "invalid_json" }).Count
    Slowest = @($results | Sort-Object ElapsedMs -Descending | Select-Object -First 20 File, Suite, Status, ElapsedMs, DiagnosticsCount)
    BySuite = $suiteRows
    TopErrors = @($topErrors.GetEnumerator() | Sort-Object Value -Descending | Select-Object -First 25 @{ Name = "Message"; Expression = { $_.Key } }, @{ Name = "Count"; Expression = { $_.Value } })
}

$summary | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 $SummaryPath
$results | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 $DetailsPath

Write-Host "Summary saved to $SummaryPath"
Write-Host "Details saved to $DetailsPath"
Write-Host ""
$summary | ConvertTo-Json -Depth 6
