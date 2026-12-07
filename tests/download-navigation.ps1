# Windows PowerShell 7, Python 3 and an interactive desktop; run after building the release executable.
param([string]$Python = 'python')

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$exe = Join-Path $root 'target/release/light-browser.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "Build the release executable first: $exe" }

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class NavigationTest {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
}
'@

function Wait-For($description, [scriptblock]$probe, [int]$seconds = 20) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        try {
            $result = & $probe
            if ($result) { return $result }
        } catch [Windows.Automation.ElementNotAvailableException] {
            # WebView2 replaces UIA nodes while navigating or rendering the chrome.
        }
        Start-Sleep -Milliseconds 150
    } while ($timer.Elapsed.TotalSeconds -lt $seconds)
    throw "Timed out waiting for $description"
}

function Find-Ui($name, $controlType = $null) {
    $condition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::NameProperty, $name)
    if ($null -ne $controlType) {
        $typeCondition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::ControlTypeProperty, $controlType)
        $condition = [Windows.Automation.AndCondition]::new(
            [Windows.Automation.Condition[]]@($condition, $typeCondition))
    }
    $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $condition)
}

function Invoke-Ui($name, $controlType) {
    $item = Wait-For "enabled $name" {
        $entry = Find-Ui $name $controlType
        if ($null -ne $entry -and $entry.Current.IsEnabled) { $entry }
    }
    $action = $null
    if ($item.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$action)) {
        $action.Invoke()
    } else {
        # Chromium may expose aria-expanded controls without the Invoke pattern.
        [NavigationTest]::SetForegroundWindow($hwnd) | Out-Null
        $item.SetFocus()
        Wait-For "focused $name" { $item.Current.HasKeyboardFocus } 5 | Out-Null
        [System.Windows.Forms.SendKeys]::SendWait(' ')
    }
}

function Get-Address {
    $address = Find-Ui 'Address and search' ([Windows.Automation.ControlType]::Edit)
    if ($null -ne $address) {
        $address.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
    }
}

function Assert-Navigation($url, $marker, $canGoBack, [bool]$canGoForward) {
    Wait-For "$url, page link '$marker', Back=$canGoBack and Forward=$canGoForward" {
        $back = Find-Ui 'Back' ([Windows.Automation.ControlType]::Button)
        $forward = Find-Ui 'Forward' ([Windows.Automation.ControlType]::Button)
        $markerFound = $null -eq $marker -or $null -ne (Find-Ui $marker ([Windows.Automation.ControlType]::Hyperlink))
        (Get-Address) -like $url -and $markerFound -and $null -ne $back -and $null -ne $forward -and
            ($null -eq $canGoBack -or $back.Current.IsEnabled -eq $canGoBack) -and $forward.Current.IsEnabled -eq $canGoForward
    } | Out-Null
}

function Open-Address([string]$url) {
    $log = Join-Path $profile 'LightBrowser/browser.log'
    $requestCount = @(Select-String -LiteralPath $log -SimpleMatch 'navigation-request id=').Count
    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        [NavigationTest]::SetForegroundWindow($hwnd) | Out-Null
        $address = Find-Ui 'Address and search' ([Windows.Automation.ControlType]::Edit)
        $address.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($url)
        $address.SetFocus()
        Wait-For 'focused address input' { $address.Current.HasKeyboardFocus -and (Get-Address) -eq $url } 5 | Out-Null
        [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
        Start-Sleep -Milliseconds 700
        if (@(Select-String -LiteralPath $log -SimpleMatch 'navigation-request id=').Count -gt $requestCount) { return }
    }
    throw 'WebView2 address field did not receive Enter'
}

# Resolve the real interpreter (also supports installations with .bat/.cmd shims).
$interpreter = & $Python -c 'import sys; print(sys.executable)'
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $interpreter)) { throw 'Python 3 is required' }

$run = Join-Path $root ".toolchain/download-navigation-$([guid]::NewGuid().ToString('N'))"
$profile = Join-Path $run 'appdata'
$temp = Join-Path $run 'temp'
$downloads = Join-Path $run 'downloads'
New-Item -ItemType Directory -Force $profile, $temp, $downloads | Out-Null

$server = $browser = $null
$passed = $false
try {
    $serve = [Diagnostics.ProcessStartInfo]::new($interpreter)
    $serve.UseShellExecute = $false
    $serve.CreateNoWindow = $true
    $serve.ArgumentList.Add((Join-Path $PSScriptRoot 'download_fixture.py'))
    $serve.ArgumentList.Add($run)
    $server = [Diagnostics.Process]::Start($serve)
    $ready = Join-Path $run 'ready.json'
    Wait-For 'loopback fixture readiness' {
        if ($server.HasExited) { throw "Fixture exited with code $($server.ExitCode)" }
        Test-Path -LiteralPath $ready
    } | Out-Null
    $fixture = Get-Content -LiteralPath $ready -Raw | ConvertFrom-Json
    $base = "http://127.0.0.1:$($fixture.port)"

    # ShellExecute can hang with a test-local LOCALAPPDATA; leave the parent environment alone.
    $start = [Diagnostics.ProcessStartInfo]::new($exe)
    $start.UseShellExecute = $false
    $start.Environment['LOCALAPPDATA'] = $profile
    $start.Environment['TEMP'] = $temp
    $start.Environment['TMP'] = $temp
    $start.Environment['LIGHT_BROWSER_DOWNLOAD_DIR'] = $downloads
    $browser = [Diagnostics.Process]::Start($start)
    $hwnd = Wait-For 'Light Browser window' {
        $browser.Refresh()
        if ($browser.HasExited) { throw "Browser exited with code $($browser.ExitCode)" }
        if ($browser.MainWindowTitle -eq 'Light Browser startup error') { throw 'Browser startup error' }
        if ($browser.MainWindowTitle -eq 'Light Browser' -and $browser.MainWindowHandle -ne 0) {
            $browser.MainWindowHandle
        }
    }
    $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
    $button = [Windows.Automation.ControlType]::Button
    $link = [Windows.Automation.ControlType]::Hyperlink

    # Wait for the initial homepage address; no assertion depends on Bing's rendered content.
    Assert-Navigation 'https://www.bing.com/*' $null $false $false

    $first = "$base/first"
    $second = "$base/second"
    Open-Address $first
    Assert-Navigation $first 'Visit second fixture page' $null $false
    Invoke-Ui 'Visit second fixture page' $link
    Assert-Navigation $second 'Download fixture file' $true $false
    Invoke-Ui 'Back' $button
    Assert-Navigation $first 'Visit second fixture page' $null $true
    Invoke-Ui 'Forward' $button
    Assert-Navigation $second 'Download fixture file' $true $false
    Write-Output 'Navigation and toolbar enabled-state checks passed.'
    # Keep the panel open for both downloads; WebView2's accessibility provider
    # can briefly hide the toolbar focus when the page controller changes bounds.
    Invoke-Ui 'Downloads' $button
    Wait-For 'empty Downloads panel' { Find-Ui 'No downloads' } | Out-Null
    # The visual navigation stripe is aria-hidden, so UIA cannot assert its animation.
    Write-Output 'Skipped navigation stripe: not exposed through UI Automation.'

    Invoke-Ui 'Download fixture file' $link
    Wait-For "download row $($fixture.name)" { Find-Ui $fixture.name } | Out-Null
    Wait-For 'Complete status in Downloads panel' { Find-Ui 'Complete' } 60 | Out-Null
    $saved = Join-Path $downloads $fixture.name
    Wait-For "completed download and matching SHA-256 at $saved" {
        if ((Test-Path -LiteralPath $saved -PathType Leaf) -and
            (Get-Item -LiteralPath $saved).Length -eq $fixture.length) {
            try { (Get-FileHash -LiteralPath $saved -Algorithm SHA256).Hash -eq $fixture.sha256 }
            catch [IO.IOException] { $false } # Destination may still be open for writing.
        }
    } 60 | Out-Null

    $rangeLog = Join-Path $run 'ranges.jsonl'
    Wait-For 'at least two non-overlapping served download ranges' {
        if (-not (Test-Path -LiteralPath $rangeLog)) { return $false }
        # Exclude one-byte capability probes; require actual data from distinct segments.
        $ranges = @(Get-Content -LiteralPath $rangeLog | ConvertFrom-Json |
            Where-Object { $_.end -gt $_.start } | Sort-Object -Property end)
        $ranges.Count -ge 2 -and @($ranges | Where-Object { $_.start -gt $ranges[0].end }).Count -gt 0
    } | Out-Null
    Write-Output 'Download panel, saved contents and HTTP ranges verified.'

    # Use another origin so Chromium's automatic multiple-download policy cannot
    # interfere with this second, independent transfer under UI Automation.
    $nativeUrl = "http://localhost:$($fixture.port)/second"
    Open-Address $nativeUrl
    Wait-For 'native fixture page' { (Get-Address) -eq $nativeUrl -and (Find-Ui 'Download local blob' $button) } | Out-Null
    Invoke-Ui 'Download local blob' $button
    Wait-For 'native WebView2 download completion' {
        $null -ne (Find-Ui 'blob-download.txt') -and $null -ne (Find-Ui 'Complete · WebView2')
    } 20 | Out-Null
    $nativeFile = Join-Path $downloads 'blob-download.txt'
    if ((Get-Content -LiteralPath $nativeFile -Raw) -cne "Light Browser native blob fixture`n") {
        throw 'Native fallback saved contents do not match the fixture'
    }
    Write-Output 'Native WebView2 blob fallback and saved contents verified.'
    $passed = $true
} finally {
    if ($null -ne $browser) {
        if (-not $browser.HasExited) {
            $closed = $browser.CloseMainWindow()
            if (-not $closed -or -not $browser.WaitForExit(5000)) {
                $browser.Kill($true)
                $browser.WaitForExit()
            }
        }
        $browser.Dispose()
    }
    if ($null -ne $server) {
        if (-not $server.HasExited) { $server.Kill(); $server.WaitForExit() }
        $server.Dispose()
    }
    if ($passed) { Remove-Item -LiteralPath $run -Recurse -Force -ErrorAction SilentlyContinue }
    else { Write-Output "Fixture and browser logs retained in $run" }
}
