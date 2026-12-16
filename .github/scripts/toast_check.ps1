<#
.SYNOPSIS
  CI only: prove a Windows toast is shown. Runs the `ui-demo` exe with
  --demo-toast=<file>: the app sends the demo SOS calls through its own
  notification hub to its Windows toast sink, then writes what Windows
  reports (the app's notification setting, and how many of its toasts are in
  the Action Center before and after) to <file>. A full-screen picture is
  taken while the toasts are up (SOS toasts use the reminder scenario, so
  they stay until dismissed).

.PARAMETER Exe  Path to the ui-demo exe.
.PARAMETER Out  Folder for the result file and the picture.
#>
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [string]$Out = 'screenshots'
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System.Runtime.InteropServices;
public static class Dpi { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }
'@
[void][Dpi]::SetProcessDPIAware()

$exePath = (Resolve-Path $Exe).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$result = Join-Path (Resolve-Path $Out).Path 'toast-result.txt'
Remove-Item -ErrorAction SilentlyContinue $result

function Stop-App {
  Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue | ForEach-Object { & taskkill.exe /PID $_.Id /T /F | Out-Null }
  Start-Sleep -Seconds 1
}

try {
  Stop-App
  $null = Start-Process -FilePath $exePath -ArgumentList "--demo-toast=$result" -PassThru
  $deadline = (Get-Date).AddSeconds(60)
  while (-not (Test-Path $result) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 250 }
  Start-Sleep -Milliseconds 500
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)
  $bmp.Save((Join-Path $Out 'toast-screen.png'), [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
  $reg = Get-ItemProperty -ErrorAction SilentlyContinue 'HKCU:\Software\Classes\AppUserModelId\ASOP.Player'
  "app name registered for toasts: $($reg.DisplayName)"
} finally {
  Stop-App
}
if (-not (Test-Path $result)) { throw "the app wrote no toast result" }
$line = (Get-Content -Raw $result).Trim()
"toast result: $line"
if ($line -notmatch '^setting=(\S+) before=(\S+) after=(\S+)$') { throw "unexpected toast result" }
$setting = $Matches[1]; $before = $Matches[2]; $after = $Matches[3]
if ($setting -ne 'enabled') { throw "Windows reports toasts for the app as '$setting'" }
if ($after -notmatch '^Some\((\d+)\)$' -or [int]$Matches[1] -lt 1) { throw "no toast of the app in the Action Center ($after)" }
"toast proof: Windows says notifications are enabled for ASOP.Player and holds $($Matches[1]) of its toasts in the Action Center (before: $before)"
