# TEMP probe (branch audit/hotkeys-in-game, never merged): does the drawer
# key work while a window that blocks hotkeys like Star Citizen
# (raw input, RIDEV_NOHOTKEYS, title "Star Citizen") has focus?
param([Parameter(Mandatory = $true)][string]$Exe)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class P {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static string Rect(IntPtr h) { if (h == IntPtr.Zero) return "none"; RECT r; GetWindowRect(h, out r); return String.Format("{0}x{1}", r.R - r.L, r.B - r.T); }
  public static void Combo(byte key) {
    keybd_event(0x11, 0, 0, UIntPtr.Zero); keybd_event(0x10, 0, 0, UIntPtr.Zero); keybd_event(key, 0, 0, UIntPtr.Zero);
    System.Threading.Thread.Sleep(150);
    keybd_event(key, 0, 2, UIntPtr.Zero); keybd_event(0x10, 0, 2, UIntPtr.Zero); keybd_event(0x11, 0, 2, UIntPtr.Zero);
  }
}
'@
function Log($m) { Write-Host ("[{0:HH:mm:ss.fff}] {1}" -f (Get-Date), $m) }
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

# The stand-in: a borderless maximised form titled "Star Citizen" that takes
# the keyboard through raw input with RIDEV_NOHOTKEYS (as the game does).
$standSrc = @'
using System; using System.Runtime.InteropServices; using System.Windows.Forms;
public class Stand : Form {
  [StructLayout(LayoutKind.Sequential)] struct RID { public ushort Page, Usage; public uint Flags; public IntPtr Target; }
  [DllImport("user32.dll")] static extern bool RegisterRawInputDevices(RID[] d, uint n, uint size);
  public Stand() { Text = "Star Citizen"; FormBorderStyle = FormBorderStyle.None; WindowState = FormWindowState.Maximized; }
  protected override void OnHandleCreated(EventArgs e) {
    base.OnHandleCreated(e);
    var d = new RID[] { new RID { Page = 1, Usage = 6, Flags = 0x200, Target = Handle } }; // RIDEV_NOHOTKEYS
    Console.WriteLine("raw input NOHOTKEYS: " + RegisterRawInputDevices(d, 1, (uint)Marshal.SizeOf(typeof(RID))));
  }
  protected override void OnShown(EventArgs e) { base.OnShown(e); Activate(); }
}
'@
$standCs = Join-Path ([IO.Path]::GetTempPath()) 'stand.cs'
$standExe = Join-Path ([IO.Path]::GetTempPath()) 'stand.exe'
Set-Content -Path $standCs -Value ($standSrc + "`npublic static class M { [STAThread] public static void Main() { Application.Run(new Stand()); } }")
$csc = Join-Path ([Runtime.InteropServices.RuntimeEnvironment]::GetRuntimeDirectory()) 'csc.exe'
if (-not (Test-Path $csc)) { $csc = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe' }
& $csc /nologo /target:winexe /out:$standExe /r:System.Windows.Forms.dll $standCs | Out-Host

$app = Start-Process -FilePath $exePath -PassThru -RedirectStandardError $err
Start-Sleep 8
$stand = Start-Process -FilePath $standExe -PassThru
Start-Sleep 3
$game = Start-Process -FilePath $fakeExe -ArgumentList '-n', '900', '127.0.0.1' -PassThru -WindowStyle Hidden
Set-Content -Encoding utf8 -Path (Join-Path $fakeRoot 'LIVE\Game.log') -Value '<2026-12-22T00:00:00.000Z> Log started'
Start-Sleep 12
$sh = [P]::FindWindowW([NullString]::Value, 'Star Citizen')
[void][P]::SetForegroundWindow($sh); Start-Sleep 1
$ov = [P]::FindWindowW([NullString]::Value, 'ASOP Overlay')
Log "stand-in hwnd $sh, foreground $([P]::GetForegroundWindow()); overlay $ov size $([P]::Rect($ov))"
$before = [P]::Rect($ov)
[P]::Combo(0x4F)
Start-Sleep 3
$after = [P]::Rect($ov)
Log "after Ctrl+Shift+O over the stand-in: overlay size $after (before $before); foreground $([P]::GetForegroundWindow())"
$opened = $before -ne $after
[void][P]::SetForegroundWindow($sh); Start-Sleep 1
[P]::Combo(0x4F)
Start-Sleep 3
$closed = [P]::Rect($ov) -eq $before
Log "after a second Ctrl+Shift+O: overlay size $([P]::Rect($ov))"
Log "RESULT drawer opened over the stand-in: $opened; closed again: $closed"
Log '--- app stderr ---'
Get-Content $err -ErrorAction SilentlyContinue | ForEach-Object { Log "  $_" }
$game, $stand, $app | Stop-Process -Force -ErrorAction SilentlyContinue
if (-not ($opened -and $closed)) { exit 1 }
