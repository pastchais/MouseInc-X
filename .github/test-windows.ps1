param(
    [switch]$NoDefaultFeatures,
    [ValidateSet('All', 'Audit')]
    [string]$Suite = 'All'
)

$ErrorActionPreference = 'Stop'

function Get-ListedTestNames {
    param([object[]]$Lines)

    foreach ($line in $Lines) {
        if ("$line" -match '^(?<name>[A-Za-z0-9_:]+): test$') {
            $Matches.name
        }
    }
}

function Get-WindowsTestInventory {
    param([string[]]$Discovered, [string[]]$Ignored)

    $fixtures = @{
        'audit_windows_tests::clipboard_lock_child_process' = @{
            Reason = 'Child-process fixture: requires clipboard owner handshake paths.'
            Parents = @(
                'audit_windows_tests::clipboard_busy_fails_within_existing_retry_window_and_recovers'
            )
        }
        'app::settings_lifecycle_tests::settings_window_helper' = @{
            Reason = 'Child-process fixture: requires settings window lifecycle handshake paths.'
            Parents = @(
                'app::settings_lifecycle_tests::external_settings_close_waits_for_window_completion_and_keeps_ipc_alive'
                'app::settings_lifecycle_tests::abnormal_external_settings_exit_keeps_the_core_running'
            )
        }
        'actions::background::tests::capture_child_arguments' = @{
            Reason = 'Child-process fixture: requires argument capture marker and output path.'
            Parents = @(
                'actions::background::tests::hidden_launch_preserves_path_and_special_arguments'
            )
        }
    }
    if ($Discovered.Count -eq 0) {
        throw 'Windows tests were not executed: no cases were discovered.'
    }
    foreach ($name in $Discovered) {
        if ($fixtures.ContainsKey($name) -and $name -notin $Ignored) {
            throw "Child-process fixture would be incorrectly counted as passed: $name"
        }
    }
    foreach ($name in $Ignored) {
        if ($name -notin $Discovered) {
            throw "Ignored test was absent from test discovery: $name"
        }
        if (-not $fixtures.ContainsKey($name)) {
            throw "Behavioral regression was not executed because it is ignored: $name"
        }
        foreach ($parent in $fixtures[$name].Parents) {
            if ($parent -notin $Discovered -or $parent -in $Ignored) {
                throw "Ignored child fixture has no executed parent test '$parent': $name"
            }
        }
    }
    $acceptance = @($Discovered | Where-Object { $_ -notin $Ignored })
    if ($acceptance.Count -eq 0) {
        throw 'Windows tests were not executed: only child-process fixtures were discovered.'
    }
    [pscustomobject]@{
        Acceptance = $acceptance
        Helpers = @($Ignored | ForEach-Object {
            [pscustomobject]@{ Name = $_; Reason = $fixtures[$_].Reason; Parents = $fixtures[$_].Parents }
        })
    }
}

function Assert-WindowsTestResult {
    param([object[]]$Lines, [int]$ExpectedPassed, [int]$ExpectedIgnored)

    $summaries = @($Lines | ForEach-Object {
        if ("$_" -match '^test result: ok\. (?<passed>\d+) passed; (?<failed>\d+) failed; (?<ignored>\d+) ignored;') {
            [pscustomobject]@{
                Passed = [int]$Matches.passed
                Failed = [int]$Matches.failed
                Ignored = [int]$Matches.ignored
            }
        }
    })
    if ($summaries.Count -eq 0) {
        throw 'Windows tests did not produce a successful libtest result summary.'
    }
    $summary = $summaries[-1]
    if ($summary.Passed -ne $ExpectedPassed -or $summary.Failed -ne 0 -or $summary.Ignored -ne $ExpectedIgnored) {
        throw "Windows test execution did not match discovery: expected $ExpectedPassed acceptance passes and $ExpectedIgnored excluded helpers; received $($summary.Passed) passed, $($summary.Failed) failed, $($summary.Ignored) ignored."
    }
    $summary
}

if ($MyInvocation.InvocationName -eq '.') {
    return
}

$label = if ($NoDefaultFeatures) { "$Suite / no-default-features" } else { "$Suite / default-features" }
$arguments = @('test', '--locked')
if ($NoDefaultFeatures) {
    $arguments += '--no-default-features'
}
if ($Suite -eq 'Audit') {
    $arguments += 'audit_windows_tests'
}
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $listed = @(& cargo @arguments -- --list 2>&1)
    if ($LASTEXITCODE -ne 0) {
        $listed | Write-Host
        throw 'Windows tests were not discoverable: cargo --list failed.'
    }
    $ignored = @(& cargo @arguments -- --ignored --list 2>&1)
    if ($LASTEXITCODE -ne 0) {
        $ignored | Write-Host
        throw 'Ignored Windows tests were not discoverable: cargo --ignored --list failed.'
    }
    $inventory = Get-WindowsTestInventory -Discovered @(Get-ListedTestNames $listed) -Ignored @(Get-ListedTestNames $ignored)
    Write-Host "Windows test inventory ($label): $($inventory.Acceptance.Count) acceptance cases; $($inventory.Helpers.Count) child-process fixtures excluded from pass counts."
    foreach ($helper in $inventory.Helpers) {
        Write-Host "Not independently executed: $($helper.Name). Reason: $($helper.Reason) Verified through: $($helper.Parents -join ', ')."
    }
    $output = @(& cargo @arguments -- --test-threads=1 2>&1 | ForEach-Object {
        Write-Host $_
        "$_"
    })
    if ($LASTEXITCODE -ne 0) {
        throw 'Windows acceptance tests failed; see test output.'
    }
    $summary = Assert-WindowsTestResult -Lines $output -ExpectedPassed $inventory.Acceptance.Count -ExpectedIgnored $inventory.Helpers.Count
    $report = @(
        "### Windows tests: $label"
        "Acceptance cases passed: $($summary.Passed)."
        "Child-process fixtures excluded from acceptance pass counts: $($summary.Ignored)."
        foreach ($helper in $inventory.Helpers) {
            "- Not independently executed: $($helper.Name). Reason: $($helper.Reason) Verified through: $($helper.Parents -join ', ')."
        }
    )
    $report | Write-Host
    if ($env:GITHUB_STEP_SUMMARY) {
        $report | Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY
    }
} catch {
    if ($env:GITHUB_STEP_SUMMARY) {
        "### Windows tests: $label`nNot completed: $_" | Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY
    }
    throw
} finally {
    Pop-Location
}
