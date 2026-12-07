# Launch a real WebView2 host, exercise a tab cycle and verify its event log.
param([switch]$BlockedLog)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:LOCALAPPDATA = Join-Path $root $(if ($BlockedLog) { '.toolchain/smoke-blocked-log' } else { '.toolchain/smoke-data' })
$env:TEMP = Join-Path $root '.toolchain/tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force $env:LOCALAPPDATA, $env:TEMP | Out-Null
if ($BlockedLog) {
    # A directory at the log path blocks the file without changing permissions.
    New-Item -ItemType Directory -Force (Join-Path $env:LOCALAPPDATA 'LightBrowser/browser.log') | Out-Null
}
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
[StructLayout(LayoutKind.Sequential)]
public struct WinRect { public int Left, Top, Right, Bottom; }
[StructLayout(LayoutKind.Sequential)]
public struct WinPoint { public int X, Y; }
public static class BrowserTest {
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hwnd, int x, int y, int width, int height, bool repaint);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hwnd, int command);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out WinRect rect);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out WinRect rect);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hwnd, ref WinPoint point);
}
'@
# Start-Process uses ShellExecute, which can hang with a test-local LOCALAPPDATA.
$start = [System.Diagnostics.ProcessStartInfo]::new((Join-Path $root 'target/release/light-browser.exe'))
$start.UseShellExecute = $false
$browser = [System.Diagnostics.Process]::Start($start)
try {
    Start-Sleep -Seconds 4
    for ($attempt = 0; $attempt -lt 10; $attempt++) {
        $browser.Refresh()
        if ($browser.HasExited -or $browser.MainWindowTitle -eq 'Light Browser' -or
            $browser.MainWindowTitle -eq 'Light Browser startup error') { break }
        Start-Sleep -Seconds 1
    }
    if ($browser.HasExited -or $browser.MainWindowHandle -eq 0 -or
        $browser.MainWindowTitle -ne 'Light Browser') { throw "Browser window did not start: $($browser.MainWindowTitle)" }
    $hwnd = $browser.MainWindowHandle
    $outer = [WinRect]::new()
    $origin = [WinPoint]::new()
    if (-not [BrowserTest]::GetWindowRect($hwnd, [ref]$outer) -or
        -not [BrowserTest]::ClientToScreen($hwnd, [ref]$origin) -or
        $origin.X -ne $outer.Left -or $origin.Y -ne $outer.Top) {
        throw 'Custom titlebar does not occupy the frame on first launch'
    }
    $windowElement = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
    $newButtonCondition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::NameProperty, 'New tab')
    $newButton = $null
    for ($attempt = 0; $attempt -lt 12 -and $null -eq $newButton; $attempt++) {
        $newButton = $windowElement.FindFirst([Windows.Automation.TreeScope]::Descendants, $newButtonCondition)
        if ($null -eq $newButton) { Start-Sleep -Milliseconds 500 }
    }
    if ($null -eq $newButton) { throw 'New tab button did not render' }
    if ($BlockedLog) {
        [BrowserTest]::PostMessage($hwnd, 0x0010, [UIntPtr]::Zero, [IntPtr]::Zero) | Out-Null
        if (-not $browser.WaitForExit(8000) -or $browser.ExitCode -ne 0) { throw 'Browser did not close cleanly' }
        Write-Output 'Blocked-log startup passed (WebView2 toolbar rendered)'
        return
    }
    $newButton.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke() # Real toolbar click
    Start-Sleep -Seconds 3
    [BrowserTest]::PostMessage($hwnd, 0x0312, [UIntPtr]203, [IntPtr]::Zero) | Out-Null # Next tab
    Start-Sleep -Seconds 1
    [BrowserTest]::PostMessage($hwnd, 0x0312, [UIntPtr]203, [IntPtr]::Zero) | Out-Null # Next tab
    Start-Sleep -Seconds 1
    foreach ($width in @(360, 840, 300)) {
        $height = if ($width -eq 300) { 180 } else { 540 }
        if (-not [BrowserTest]::MoveWindow($hwnd, 50, 50, $width, $height, $true)) { throw 'Resize failed' }
        Start-Sleep -Milliseconds 600
        $client = [WinRect]::new()
        if (-not [BrowserTest]::GetClientRect($hwnd, [ref]$client) -or
            $client.Right -lt 270 -or $client.Bottom -lt 86) {
            throw "Invalid chrome layout at client size $($client.Right)x$($client.Bottom)"
        }
        Write-Output "Resize check: client=$($client.Right)x$($client.Bottom)"
    }
    [BrowserTest]::ShowWindow($hwnd, 6) | Out-Null # Minimize
    Start-Sleep -Seconds 1
    [BrowserTest]::ShowWindow($hwnd, 9) | Out-Null # Restore
    Start-Sleep -Seconds 1
    [BrowserTest]::PostMessage($hwnd, 0x0312, [UIntPtr]202, [IntPtr]::Zero) | Out-Null # Close tab
    Start-Sleep -Seconds 2
    [BrowserTest]::PostMessage($hwnd, 0x0010, [UIntPtr]::Zero, [IntPtr]::Zero) | Out-Null # Close window
    if (-not $browser.WaitForExit(8000)) { throw 'Browser did not close cleanly' }
    $events = @(Get-Content (Join-Path $env:LOCALAPPDATA 'LightBrowser/browser.log') |
        Where-Object { $_ -match "pid=$($browser.Id) " })
    foreach ($event in @('startup', 'chrome-host-ready', 'chrome-ready', 'tab-create id=1',
        'webview-ready id=1', 'tab-create id=2', 'window-minimized',
        'window-restored', 'tab-close id=', 'window-close', 'shutdown')) {
        if (-not ($events | Where-Object { $_ -like "*$event*" })) {
            $events | ForEach-Object { Write-Output $_ }
            throw "Missing log event: $event"
        }
    }
    $events | ForEach-Object { Write-Output $_ }
    Write-Output 'Smoke test passed'
} finally {
    $browser.Refresh()
    if (-not $browser.HasExited) { $browser.Kill() }
}
