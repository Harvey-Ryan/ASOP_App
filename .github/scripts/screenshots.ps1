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

  Each picture is checked, so a green run proves it shows the drawn UI in its
  theme (not a blank or black window): the most common colour must be the
  theme's --bg or --surface (cards cover most of some views) and the theme's
  --accent must appear, all read from ui/src/theme/themes.css; and it must
  hold more than 40 distinct colours.

  The in-game overlay too (`<theme>-overlay.png`): the exe is started with
  --demo-overlay (ui-demo only: the overlay is built as if the game ran, and
  the demo SOS calls go through the notification hub, so the banner shows
  what toasts show). The 'ASOP Overlay' window's rectangle is copied 3 s
  after it appears, then again after the app has ended (what lies behind
  it). Checked when the overlay page is part of the build
  (ui/dist/overlay.html), with the overlay at 100 % opacity so the theme's
  colours are drawn unblended: the theme's --surface appears (the banner
  items are drawn, in the theme) and the bottom eighth of the window, where
  no item is, matches what lies behind it (see-through, not a black box).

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

# Theme colours from themes.css (the only place colours live).
$css = Get-Content -Raw (Join-Path $PSScriptRoot '../../ui/src/theme/themes.css')
function ThemeVar([string]$theme, [string]$name) {
  $block = [regex]::Match($css, '\[data-theme="' + $theme + '"\]\s*\{([^}]*)\}').Groups[1].Value
  $m = [regex]::Match($block, '--' + $name + ':\s*#([0-9a-fA-F]{6})')
  if (-not $m.Success) { throw "no --$name in theme $theme" }
  $m.Groups[1].Value.ToLower()
}

# Most common colour, distinct colours and accent pixels, sampled every 2 px.
function Stats([System.Drawing.Bitmap]$bmp, [string]$accent) {
  $rect = New-Object System.Drawing.Rectangle 0, 0, $bmp.Width, $bmp.Height
  $data = $bmp.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $bytes = New-Object byte[] ($data.Stride * $bmp.Height)
  [System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $bytes, 0, $bytes.Length)
  $bmp.UnlockBits($data)
  $counts = @{}
  $acc = 0
  for ($y = 0; $y -lt $bmp.Height; $y += 2) {
    $row = $y * $data.Stride
    for ($x = 0; $x -lt $bmp.Width; $x += 2) {
      $i = $row + 4 * $x
      $hex = '{0:x2}{1:x2}{2:x2}' -f $bytes[$i + 2], $bytes[$i + 1], $bytes[$i]
      $counts[$hex] = 1 + [int]$counts[$hex]
      if ($hex -eq $accent) { $acc++ }
    }
  }
  $top = ($counts.GetEnumerator() | Sort-Object Value -Descending | Select-Object -First 1).Key
  [pscustomobject]@{ Top = $top; Distinct = $counts.Count; Accent = $acc }
}

function Shot-Rect($r) {
  $w = $r.Right - $r.Left; $hgt = $r.Bottom - $r.Top
  $bmp = New-Object System.Drawing.Bitmap $w, $hgt
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size)
  $g.Dispose()
  $bmp
}

# Share of pixels (every 2nd) in the bottom eighth that are the same in both pictures.
function Same-Bottom([System.Drawing.Bitmap]$a, [System.Drawing.Bitmap]$b) {
  $same = 0; $all = 0
  for ($y = [int]($a.Height * 7 / 8); $y -lt $a.Height; $y += 2) {
    for ($x = 0; $x -lt $a.Width; $x += 2) {
      $all++
      if ($a.GetPixel($x, $y).ToArgb() -eq $b.GetPixel($x, $y).ToArgb()) { $same++ }
    }
  }
  if ($all -eq 0) { return 0 }
  $same / $all
}

$overlayBuilt = Test-Path (Join-Path $PSScriptRoot '../../ui/dist/overlay.html')
$views = 'home', 'events', 'jobs', 'market', 'loot', 'notices', 'settings', 'sos', 'party'
$failed = @()
try {
  Stop-App
  foreach ($theme in 'toad', 'asop') {
    Set-Content -Encoding utf8 -Path $settings -Value ('{"schema_version":1,"theme":"' + $theme + '"}')
    foreach ($view in $views) {
      # Up to 3 tries: a start right after the previous instance ended can
      # still find its single-instance lock, forward to it and exit.
      $h = [IntPtr]::Zero
      for ($try = 1; $try -le 3 -and $h -eq [IntPtr]::Zero; $try++) {
        Start-Sleep -Seconds 1
        $null = Start-Process -FilePath $exePath -ArgumentList '--open-window', "--demo-view=$view" -PassThru
        $deadline = (Get-Date).AddSeconds(45)
        while ($h -eq [IntPtr]::Zero -and (Get-Date) -lt $deadline) {
          Start-Sleep -Milliseconds 250
          $h = [Shot]::Find('ASOP Player')
        }
        if ($h -eq [IntPtr]::Zero) {
          Write-Host "no window for $theme/$view (try $try)"
          Stop-App
        }
      }
      if ($h -eq [IntPtr]::Zero) {
        $failed += "$theme/$view"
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
      $bg = ThemeVar $theme 'bg'
      $surface = ThemeVar $theme 'surface'
      $accent = ThemeVar $theme 'accent'
      $st = Stats $bmp $accent
      $g.Dispose(); $bmp.Dispose()
      $ok = ($st.Top -eq $bg -or $st.Top -eq $surface) -and ($st.Accent -gt 0) -and ($st.Distinct -gt 40)
      Write-Host ("saved {0} ({1}x{2}); most common #{3} (theme bg #{4} / surface #{9}), accent #{5} pixels sampled: {6}, distinct colours: {7} -> {8}" -f $file, $w, $hgt, $st.Top, $bg, $accent, $st.Accent, $st.Distinct, $(if ($ok) { 'ok' } else { 'FAIL' }), $surface)
      if (-not $ok) { $failed += "$theme/$view (picture check)" }
      Stop-App
    }
    # The in-game overlay, with the demo SOS calls as banner items.
    Set-Content -Encoding utf8 -Path $settings -Value ('{"schema_version":1,"theme":"' + $theme + '","overlay":{"enabled":true,"opacity":100}}')
    $h = [IntPtr]::Zero
    for ($try = 1; $try -le 3 -and $h -eq [IntPtr]::Zero; $try++) {
      Start-Sleep -Seconds 1
      $null = Start-Process -FilePath $exePath -ArgumentList '--demo-overlay' -PassThru
      $deadline = (Get-Date).AddSeconds(45)
      while ($h -eq [IntPtr]::Zero -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 250
        $h = [Shot]::Find('ASOP Overlay')
      }
      if ($h -eq [IntPtr]::Zero) { Write-Host "no overlay window for $theme (try $try)"; Stop-App }
    }
    if ($h -eq [IntPtr]::Zero) { $failed += "$theme/overlay"; continue }
    Start-Sleep -Seconds 3
    $r = New-Object Shot+RECT
    [void][Shot]::GetWindowRect($h, [ref]$r)
    $bmp = Shot-Rect $r
    $file = Join-Path $Out "$theme-overlay.png"
    $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
    Stop-App
    Start-Sleep -Seconds 1
    $behind = Shot-Rect $r
    $surface = ThemeVar $theme 'surface'
    $st = Stats $bmp $surface
    $same = Same-Bottom $bmp $behind
    $behind.Dispose()
    $line = "saved {0} ({1}x{2}); surface #{3} pixels sampled: {4}; bottom eighth same as behind: {5:P0}" -f $file, $bmp.Width, $bmp.Height, $surface, $st.Accent, $same
    $bmp.Dispose()
    if ($overlayBuilt) {
      $ok = ($st.Accent -gt 0) -and ($same -ge 0.9)
      Write-Host "$line -> $(if ($ok) { 'ok' } else { 'FAIL' })"
      if (-not $ok) { $failed += "$theme/overlay (picture check)" }
    } else {
      Write-Host "$line (ui/dist/overlay.html is not in this build: picture kept, not checked)"
    }
  }
} finally {
  Stop-App
  if ($null -ne $backup) { Set-Content -Encoding utf8 -NoNewline -Path $settings -Value $backup } else { Remove-Item -ErrorAction SilentlyContinue $settings }
}
if ($failed.Count) { throw "screenshots missing or wrong: $($failed -join ', ')" }
