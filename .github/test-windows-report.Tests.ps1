$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'test-windows.ps1')

function Assert-Rejected {
    param([scriptblock]$Action, [string]$Message)

    try {
        & $Action | Out-Null
    } catch {
        if ("$_" -notlike "*$Message*") {
            throw "Unexpected rejection: $_"
        }
        return
    }
    throw "Expected rejection containing: $Message"
}

$helper = 'audit_windows_tests::clipboard_lock_child_process'
$settingsHelper = 'app::settings_lifecycle_tests::settings_window_helper'
$acceptance = 'audit_windows_tests::clipboard_busy_fails_within_existing_retry_window_and_recovers'
$names = @(Get-ListedTestNames @('Compiling MouseInc-X', "${helper}: test", "${acceptance}: test", '2 tests, 0 benchmarks'))
if ($names.Count -ne 2) {
    throw 'Only libtest case names should be counted.'
}
Assert-Rejected { Get-WindowsTestInventory -Discovered $names -Ignored @() } 'incorrectly counted as passed'
Assert-Rejected { Get-WindowsTestInventory -Discovered @($acceptance) -Ignored @($acceptance) } 'Behavioral regression was not executed'
Assert-Rejected { Get-WindowsTestInventory -Discovered @() -Ignored @() } 'no cases were discovered'
Assert-Rejected { Get-WindowsTestInventory -Discovered @($names + $settingsHelper) -Ignored @($helper, $settingsHelper) } 'no executed parent test'
$inventory = Get-WindowsTestInventory -Discovered $names -Ignored @($helper)
if ($inventory.Acceptance.Count -ne 1 -or $inventory.Helpers.Count -ne 1 -or -not $inventory.Helpers[0].Reason) {
    throw 'Child fixtures must have explicit reasons and never count as acceptance passes.'
}
$valid = @('test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.10s')
$summary = Assert-WindowsTestResult -Lines $valid -ExpectedPassed 1 -ExpectedIgnored 1
if ($summary.Passed -ne 1 -or $summary.Ignored -ne 1) {
    throw 'Executed counts did not match the libtest summary.'
}
Assert-Rejected { Assert-WindowsTestResult -Lines $valid -ExpectedPassed 2 -ExpectedIgnored 0 } 'execution did not match discovery'
Assert-Rejected { Assert-WindowsTestResult -Lines @('test result: FAILED.') -ExpectedPassed 1 -ExpectedIgnored 1 } 'successful libtest result summary'
Write-Host 'Windows test report checks passed: fixture classification, missing/ignored cases, and actual execution counts.'
