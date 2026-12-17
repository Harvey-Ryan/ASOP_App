<#
.SYNOPSIS
  CI only: the SOS hotkey, end to end, in the `ui-demo` build (cargo
  feature, never shipped: no network, SOS calls are answered by the demo
  source without sending anything).

.DESCRIPTION
  The exe is started with --demo-overlay (ui-demo only: the overlay and the
  hotkeys start as if the game ran) and its stderr goes to a file. Under
  `feature = "ui-demo"` only, the app writes one line per hotkey step:
  "demo-hotkey: sos armed", "demo-hotkey: sos sent" / "sos failed",
  "demo-hotkey: drawer open" / "drawer closed".

  Checks (keys sent with SendInput, as a keyboard does):
    1. the thread 'asop-hotkeys' exists once the overlay is up;
    2. one Ctrl+Shift+S arms the SOS and sends nothing;
    3. a second Ctrl+Shift+S within 3 s sends it (the demo "sent" path:
       the same prepare + send the window's button uses);
    4. a press, then nothing for 4 s, then a press: the first lapses
       silently, the second only arms again (nothing more is sent);
    5. Ctrl+Shift+O opens the drawer and Escape closes it;
    6. after the app is ended, no instance is left.

.PARAMETER Exe  Path to the ui-demo exe.
#>
param([Parameter(Mandatory = $true)][string]$Exe)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Hk {
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Explicit)] struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
  [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }
  [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
  public static uint Keys(params ushort[] vks) {
    var list = new List<INPUT>();
    foreach (var vk in vks) { var i = new INPUT(); i.type = 1; i.u.ki.wVk = vk; list.Add(i); }
    for (int k = vks.Length - 1; k >= 0; k--) { var i = new INPUT(); i.type = 1; i.u.ki.wVk = vks[k]; i.u.ki.dwFlags = 2; list.Add(i); }
    return SendInput((uint)list.Count, list.ToArray(), Marshal.SizeOf(typeof(INPUT)));
  }
  [StructLayout(LayoutKind.Sequential)]
  struct THREADENTRY32 { public uint dwSize; public uint cntUsage; public uint th32ThreadID; public uint th32OwnerProcessID; public int tpBasePri; public int tpDeltaPri; public uint dwFlags; }
  [DllImport("kernel32.dll")] static extern IntPtr CreateToolhelp32Snapshot(uint f, uint p);
  [DllImport("kernel32.dll")] static extern bool Thread32First(IntPtr s, ref THREADENTRY32 e);
  [DllImport("kernel32.dll")] static extern bool Thread32Next(IntPtr s, ref THREADENTRY32 e);
  [DllImport("kernel32.dll")] static extern IntPtr OpenThread(uint a, bool i, uint tid);
  [DllImport("kernel32.dll")] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  public static List<string> ThreadNames(uint pid) {
    var names = new List<string>();
    IntPtr s = CreateToolhelp32Snapshot(4, 0);
    var e = new THREADENTRY32(); e.dwSize = (uint)Marshal.SizeOf(typeof(THREADENTRY32));
    if (Thread32First(s, ref e)) {
      do {
        if (e.th32OwnerProcessID != pid) continue;
        string name = "";
        IntPtr h = OpenThread(0x0800, false, e.th32ThreadID);
        if (h != IntPtr.Zero) {
          IntPtr d;
          if (GetThreadDescription(h, out d) >= 0 && d != IntPtr.Zero) { name = Marshal.PtrToStringUni(d); LocalFree(d); }
          CloseHandle(h);
        }
        names.Add(name);
      } while (Thread32Next(s, ref e));
    }
    CloseHandle(s);
    return names;
  }
}
'@

$failed = [System.Collections.Generic.List[string]]::new()
function Check([string]$name, [bool]$ok, [string]$detail) {
  Write-Host "[$(if ($ok) { 'PASS' } else { 'FAIL' })] $name - $detail"
  if (-not $ok) { $failed.Add($name) }
}

$exePath = (Resolve-Path $Exe).Path
$cfgDir = Join-Path $env:APPDATA 'com.asop.player'
New-Item -ItemType Directory -Force $cfgDir | Out-Null
$settings = Join-Path $cfgDir 'settings.json'
$backup = $null
if (Test-Path $settings) { $backup = Get-Content -Raw $settings }
Set-Content -Encoding utf8 -Path $settings -Value '{"schema_version":1,"theme":"toad","overlay":{"enabled":true}}'
$errFile = Join-Path ([IO.Path]::GetTempPath()) 'asop-hotkey-check-stderr.txt'
Remove-Item -ErrorAction SilentlyContinue $errFile

$VK_CTRL = [uint16]0x11; $VK_SHIFT = [uint16]0x10; $VK_S = [uint16]0x53; $VK_O = [uint16]0x4F; $VK_ESC = [uint16]0x1B
function Lines([string]$what) {
  $t = Get-Content -Raw -ErrorAction SilentlyContinue $errFile
  if (-not $t) { return 0 }
  ([regex]::Matches($t, [regex]::Escape("demo-hotkey: $what"))).Count
}
function WaitLines([string]$what, [int]$n, [int]$secs) {
  $deadline = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $deadline) { if ((Lines $what) -ge $n) { return $true }; Start-Sleep -Milliseconds 100 }
  (Lines $what) -ge $n
}
function Sos { [void][Hk]::Keys([uint16[]]@($VK_CTRL, $VK_SHIFT, $VK_S)) }

$app = $null
try {
  Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue | ForEach-Object { & taskkill.exe /PID $_.Id /T /F | Out-Null }
  Start-Sleep -Seconds 1
  $app = Start-Process -FilePath $exePath -ArgumentList '--demo-overlay' -PassThru -RedirectStandardError $errFile
  $deadline = (Get-Date).AddSeconds(45)
  $up = $false
  while ((Get-Date) -lt $deadline) {
    if (@([Hk]::ThreadNames([uint32]$app.Id) | Where-Object { $_ -eq 'asop-hotkeys' }).Count -eq 1) { $up = $true; break }
    Start-Sleep -Milliseconds 250
  }
  Check 'hotkeys: asop-hotkeys thread up with the overlay' $up "pid $($app.Id)"
  Start-Sleep -Seconds 3 # the overlay page subscribes

  Sos
  $armed = WaitLines 'sos armed' 1 10
  Start-Sleep -Milliseconds 300
  Check 'sos hotkey: first press arms and sends nothing' ($armed -and (Lines 'sos sent') -eq 0 -and (Lines 'sos failed') -eq 0) "armed=$(Lines 'sos armed') sent=$(Lines 'sos sent') failed=$(Lines 'sos failed')"
  Sos
  $sent = WaitLines 'sos sent' 1 10
  Check 'sos hotkey: second press within 3 s sends (demo sent path)' $sent "armed=$(Lines 'sos armed') sent=$(Lines 'sos sent') failed=$(Lines 'sos failed')"

  Start-Sleep -Seconds 1
  Sos
  [void](WaitLines 'sos armed' 2 10)
  Start-Sleep -Seconds 4
  Sos
  [void](WaitLines 'sos armed' 3 10)
  Start-Sleep -Seconds 1
  Check 'sos hotkey: no second press within 3 s lapses silently (the late press only arms again)' ((Lines 'sos armed') -eq 3 -and (Lines 'sos sent') -eq 1 -and (Lines 'sos failed') -eq 0) "armed=$(Lines 'sos armed') sent=$(Lines 'sos sent') failed=$(Lines 'sos failed')"

  [void][Hk]::Keys([uint16[]]@($VK_CTRL, $VK_SHIFT, $VK_O))
  $open = WaitLines 'drawer open' 1 10
  [void][Hk]::Keys([uint16[]]@($VK_ESC))
  $closed = WaitLines 'drawer closed' 1 10
  Check 'drawer hotkey: Ctrl+Shift+O opens, Escape closes' ($open -and $closed) "open=$(Lines 'drawer open') closed=$(Lines 'drawer closed')"
}
catch {
  Check 'hotkey check ran' $false $_.Exception.Message
}
finally {
  Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue | ForEach-Object { & taskkill.exe /PID $_.Id /T /F | Out-Null }
  Start-Sleep -Seconds 1
  Check 'no instance left' (@(Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue).Count -eq 0) ''
  Write-Host "App stderr: $(Get-Content -Raw -ErrorAction SilentlyContinue $errFile)"
  if ($null -ne $backup) { Set-Content -Encoding utf8 -NoNewline -Path $settings -Value $backup } else { Remove-Item -ErrorAction SilentlyContinue $settings }
}
if ($failed.Count) { throw "hotkey check failed: $($failed -join ', ')" }
Write-Host 'Hotkey check passed'
