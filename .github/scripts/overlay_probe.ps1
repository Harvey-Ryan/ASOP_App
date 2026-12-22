# TEMP probe (branch audit/overlay-freeze, never merged): reproduce the
# maintainer's in-game freeze. Main window open, game starts, overlay should
# appear; then the overlay switch is turned off and on through UI Automation,
# checking after each step that the app's windows still answer.
param([Parameter(Mandatory = $true)][string]$Exe)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Collections.Generic;
public static class P {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll")] public static extern bool IsHungAppWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeoutW(IntPtr h, uint m, IntPtr w, IntPtr l, uint f, uint t, out IntPtr r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetWindowLongW(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static string Answers(IntPtr h) {
    if (h == IntPtr.Zero) return "no window";
    IntPtr r;
    var ok = SendMessageTimeoutW(h, 0, IntPtr.Zero, IntPtr.Zero, 0x0002, 3000, out r) != IntPtr.Zero;
    return (ok ? "answers" : "NO ANSWER in 3 s") + (IsHungAppWindow(h) ? " (hung)" : "");
  }
  public static string Info(IntPtr h) {
    if (h == IntPtr.Zero) return "none";
    RECT r; GetWindowRect(h, out r);
    return String.Format("hwnd {0} visible {1} ex 0x{2:X} rect {3},{4} {5}x{6}", h, IsWindowVisible(h), GetWindowLongW(h, -20), r.L, r.T, r.R - r.L, r.B - r.T);
  }
}
'@
function Log($m) { Write-Host ("[{0:HH:mm:ss.fff}] {1}" -f (Get-Date), $m) }
function State($tag) {
  $main = [P]::FindWindowW([NullString]::Value, 'ASOP Player'); $ov = [P]::FindWindowW([NullString]::Value, 'ASOP Overlay')
  Log "$tag | main: $([P]::Answers($main)) | overlay: $([P]::Info($ov)) | fg: $([P]::GetForegroundWindow())"
}
function Find($root, $name, [switch]$Id) {
  $prop = if ($Id) { [System.Windows.Automation.AutomationElement]::AutomationIdProperty } else { [System.Windows.Automation.AutomationElement]::NameProperty }
  $c = New-Object System.Windows.Automation.PropertyCondition($prop, $name)
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalSeconds -lt 20) {
    $e = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $c)
    if ($e) { return $e }
    Start-Sleep -Milliseconds 500
  }
  return $null
}
function Press($e) {
  $p = $null
  if ($e.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$p)) { $p.Toggle(); return 'toggle' }
  if ($e.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$p)) { $p.Invoke(); return 'invoke' }
  throw "no pattern on $($e.Current.Name)"
}

$exePath = (Resolve-Path $Exe).Path
$fakeRoot = Join-Path ([IO.Path]::GetTempPath()) 'asop-probe-sc\StarCitizen'
$fakeBin = Join-Path $fakeRoot 'LIVE\Bin64'
New-Item -ItemType Directory -Force $fakeBin | Out-Null
$fakeExe = Join-Path $fakeBin 'StarCitizen.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\PING.EXE') $fakeExe -Force
$settingsDir = Join-Path $env:APPDATA 'com.asop.player'
Remove-Item -Recurse -Force $settingsDir -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $settingsDir | Out-Null
[ordered]@{ schema_version = 1; theme = 'toad'; game_path = $fakeRoot; show_as_offline = $false; overlay = [ordered]@{ enabled = $true } } | ConvertTo-Json |
  Set-Content -Encoding utf8 (Join-Path $settingsDir 'settings.json')
$err = Join-Path ([IO.Path]::GetTempPath()) 'probe-stderr.txt'

foreach ($scenario in 'main-open', 'tray') {
  Log "===== scenario: $scenario ====="
  Get-Process asop-player, StarCitizen -ErrorAction SilentlyContinue | Stop-Process -Force
  Start-Sleep 2
  $app = Start-Process -FilePath $exePath -PassThru -RedirectStandardError $err
  Start-Sleep 8
  if ($scenario -eq 'main-open') {
    Start-Process -FilePath $exePath -ArgumentList '--open-window' | Out-Null
    Start-Sleep 10
  }
  State 'before game'
  $form = "Add-Type -AssemblyName System.Windows.Forms; `$f = New-Object Windows.Forms.Form; `$f.Text = 'Probe game'; `$f.FormBorderStyle = 'None'; `$f.WindowState = 'Maximized'; `$f.Add_Shown({ `$f.Activate() }); [Windows.Forms.Application]::Run(`$f)"
  $stand = Start-Process powershell.exe -ArgumentList '-NoProfile', '-Command', $form -PassThru
  Start-Sleep 4
  $game = Start-Process -FilePath $fakeExe -ArgumentList '-n', '900', '127.0.0.1' -PassThru -WindowStyle Hidden
  Set-Content -Encoding utf8 -Path (Join-Path $fakeRoot 'LIVE\Game.log') -Value '<2026-12-22T00:00:00.000Z> Log started'
  for ($i = 0; $i -lt 8; $i++) { Start-Sleep 5; State "game +$(5 * ($i + 1)) s" }
  if ($scenario -eq 'main-open') {
    $main = [P]::FindWindowW([NullString]::Value, 'ASOP Player')
    $root = [System.Windows.Automation.AutomationElement]::FromHandle($main)
    $sw1 = $null
    for ($try = 1; $try -le 3 -and -not $sw1; $try++) {
      $root = [System.Windows.Automation.AutomationElement]::FromHandle([P]::FindWindowW([NullString]::Value, 'ASOP Player'))
      $nav = Find $root 'Settings'
      if ($nav) { Log "Settings link (try $try): $(Press $nav) [$($nav.Current.ControlType.ProgrammaticName)]"; Start-Sleep 3 }
      $sw1 = Find $root 'overlay-on' -Id
    }
    $nav = $true
    if (-not $nav) { Log 'Settings link not found' } else {
      if (-not $sw1) { Log 'overlay switch not found' } else {
        Log "switch type: $($sw1.Current.ControlType.ProgrammaticName)"
        Log "switch OFF: $(Press $sw1)"
        for ($i = 0; $i -lt 4; $i++) { Start-Sleep 3; State "after off +$(3 * ($i + 1)) s" }
        $root = [System.Windows.Automation.AutomationElement]::FromHandle([P]::FindWindowW([NullString]::Value, 'ASOP Player'))
        $sw1 = Find $root 'overlay-on' -Id
        if ($sw1) { Log "switch enabled before ON: $($sw1.Current.IsEnabled)"; Log "switch ON: $(Press $sw1)" }
        for ($i = 0; $i -lt 6; $i++) { Start-Sleep 3; State "after on +$(3 * ($i + 1)) s" }
      }
    }
  }
  Log '--- app stderr ---'
  Get-Content $err -ErrorAction SilentlyContinue | ForEach-Object { Log "  $_" }
  $game | Stop-Process -Force -ErrorAction SilentlyContinue
  $stand | Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep 5
  State 'game stopped'
  Get-Process asop-player -ErrorAction SilentlyContinue | Stop-Process -Force
}
