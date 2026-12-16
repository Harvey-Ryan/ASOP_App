<#
.SYNOPSIS
  CI only: screenshots of every main-window view in the Toad Uplink and ASOP
  themes, taken from the `ui-demo` build (cargo feature, never shipped: the
  views read the pinned contract examples and the app shows as signed in).

.DESCRIPTION
  For each theme, settings.json in %APPDATA%\com.asop.player gets that theme
  (the app's own settings file; backed up first and put back at the end).
  For each view, the exe is started with --open-window --demo-view=<view>,
  the visible 'ASOP Player' window is waited for, given 4 s to draw, and its
  rectangle is copied from the screen (System.Drawing). Then the process tree
  is ended and the next view starts a fresh instance.

.PARAMETER Exe  Path to the ui-demo exe.
.PARAMETER Out  Folder for the PNG files.
#>
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [string]$Out = 'screenshots'
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Shot {
  public struct RECT { public int Left, Top, Right, Bottom; }
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public static IntPtr Find(string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      if (!IsWindowVisible(h)) return true;
      var sb = new StringBuilder(256);
      GetWindowText(h, sb, 256);
      if (sb.ToString() == title) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@
[void][Shot]::SetProcessDPIAware()

$exePath = (Resolve-Path $Exe).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$cfgDir = Join-Path $env:APPDATA 'com.asop.player'
New-Item -ItemType Directory -Force $cfgDir | Out-Null
$settings = Join-Path $cfgDir 'settings.json'
$backup = $null
if (Test-Path $settings) { $backup = Get-Content -Raw $settings }

function Stop-App {
  Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue | ForEach-Object { & taskkill.exe /PID $_.Id /T /F | Out-Null }
  $deadline = (Get-Date).AddSeconds(20)
  while ((Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 250 }
}

$views = 'home', 'events', 'jobs', 'market', 'loot', 'notices', 'settings'
$failed = @()
try {
  Stop-App
  foreach ($theme in 'toad', 'asop') {
    Set-Content -Encoding utf8 -Path $settings -Value ('{"schema_version":1,"theme":"' + $theme + '"}')
    foreach ($view in $views) {
      $p = Start-Process -FilePath $exePath -ArgumentList '--open-window', "--demo-view=$view" -PassThru
      $h = [IntPtr]::Zero
      $deadline = (Get-Date).AddSeconds(90)
      while ($h -eq [IntPtr]::Zero -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 250
        $h = [Shot]::Find('ASOP Player')
      }
      if ($h -eq [IntPtr]::Zero) {
        Write-Host "no window for $theme/$view"
        $failed += "$theme/$view"
        Stop-App
        continue
      }
      Start-Sleep -Seconds 4
      [void][Shot]::SetForegroundWindow($h)
      Start-Sleep -Milliseconds 500
      $r = New-Object Shot+RECT
      [void][Shot]::GetWindowRect($h, [ref]$r)
      $w = $r.Right - $r.Left; $hgt = $r.Bottom - $r.Top
      $bmp = New-Object System.Drawing.Bitmap $w, $hgt
      $g = [System.Drawing.Graphics]::FromImage($bmp)
      $g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size)
      $file = Join-Path $Out "$theme-$view.png"
      $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
      $g.Dispose(); $bmp.Dispose()
      Write-Host "saved $file (${w}x${hgt})"
      Stop-App
    }
  }
} finally {
  Stop-App
  if ($null -ne $backup) { Set-Content -Encoding utf8 -NoNewline -Path $settings -Value $backup } else { Remove-Item -ErrorAction SilentlyContinue $settings }
}
if ($failed.Count) { throw "screenshots missing: $($failed -join ', ')" }
