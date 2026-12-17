<#
.SYNOPSIS
  CI only: the mining signature reader (Phase 2c), end to end, in the
  `ui-demo` build (cargo feature, never shipped: the rock list is a small
  synthetic one compiled in, so nothing goes to ASOP; the screen copy, the
  OCR and the thread are the real ones).

.DESCRIPTION
  A fake Star Citizen install (Windows' ping.exe copied as
  LIVE\Bin64\StarCitizen.exe, as in measure_footprint.ps1) is named in the
  app's settings.json, with the overlay on, the mining switch on and the
  mining area set to a known screen box. A stand-in "HUD" (a borderless,
  topmost WinForms window in its own PowerShell process, not in the app's
  tree) draws large white-on-dark digits inside that box; it reads its text
  from a file, so the script can change the number.

  Under `feature = "ui-demo"` only, the app writes "demo-mining: ..." lines
  on stderr: "read=<n> match=<summary>", "started", "stopped",
  "toggled on|off", "failed: <why>".

  Checks:
    1. game closed: no 'asop-mining' thread (switch on, area set);
    2. game running: one 'asop-mining' thread;
    3. the reader reads 3170 and matches it (2 x Quantanium);
    4. CPU of the whole tree over 60 s with the reader on < MaxCpu (2 % of
       one core, a script constant: NOT in budget.json, which needs the
       maintainer); private working set and private bytes <= 150 MB
       (budget.json overlay_in_game);
    5. the stand-in changes to 16,300: read and matched (4 x Laranite);
    6. Ctrl+Shift+M (the mining key, by SendInput): switch off, the thread
       is gone while the game still runs; again: back on, thread back;
    7. the game exits: the thread is gone.

.PARAMETER Exe     Path to the ui-demo exe.
.PARAMETER Budget  budget.json (overlay_in_game memory).
#>
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [string]$Budget = 'budget.json'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# CPU with the reader on, % of one core, whole tree. A script constant for
# now: putting it in budget.json is the maintainer's call.
$MaxCpu = 2.0
$Seconds = 60
$MaxMb = [double](Get-Content -Raw $Budget | ConvertFrom-Json).overlay_in_game.private_working_set_mb_max
$MB = 1048576.0

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class Mc {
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
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct PROCESSENTRY32W {
    public uint dwSize; public uint cntUsage; public uint th32ProcessID; public IntPtr th32DefaultHeapID;
    public uint th32ModuleID; public uint cntThreads; public uint th32ParentProcessID; public int pcPriClassBase;
    public uint dwFlags; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string szExeFile;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct PMC_EX2 {
    public uint cb; public uint PageFaultCount; public UIntPtr PeakWorkingSetSize; public UIntPtr WorkingSetSize;
    public UIntPtr QuotaPeakPagedPoolUsage; public UIntPtr QuotaPagedPoolUsage; public UIntPtr QuotaPeakNonPagedPoolUsage;
    public UIntPtr QuotaNonPagedPoolUsage; public UIntPtr PagefileUsage; public UIntPtr PeakPagefileUsage;
    public UIntPtr PrivateUsage; public UIntPtr PrivateWorkingSetSize; public ulong SharedCommitUsage;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct THREADENTRY32 { public uint dwSize; public uint cntUsage; public uint th32ThreadID; public uint th32OwnerProcessID; public int tpBasePri; public int tpDeltaPri; public uint dwFlags; }
  [DllImport("kernel32.dll")] static extern IntPtr CreateToolhelp32Snapshot(uint f, uint p);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr s, ref PROCESSENTRY32W e);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr s, ref PROCESSENTRY32W e);
  [DllImport("kernel32.dll")] static extern bool Thread32First(IntPtr s, ref THREADENTRY32 e);
  [DllImport("kernel32.dll")] static extern bool Thread32Next(IntPtr s, ref THREADENTRY32 e);
  [DllImport("kernel32.dll")] static extern IntPtr OpenThread(uint a, bool i, uint tid);
  [DllImport("kernel32.dll")] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint a, bool i, uint pid);
  [DllImport("kernel32.dll")] static extern bool GetProcessTimes(IntPtr h, out long c, out long e, out long k, out long u);
  [DllImport("psapi.dll")] static extern bool GetProcessMemoryInfo(IntPtr h, ref PMC_EX2 m, uint cb);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowW(string cls, string title);
  [DllImport("user32.dll")] static extern bool GetWindowDisplayAffinity(IntPtr h, out uint a);
  // The overlay's display affinity (0x11 = left out of screen copies), or -1 if no overlay window.
  public static long OverlayAffinity() {
    IntPtr h = FindWindowW(null, "ASOP Overlay");
    if (h == IntPtr.Zero) return -1;
    uint a; return GetWindowDisplayAffinity(h, out a) ? a : -2;
  }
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
  // The root and every descendant: [pid, parent].
  public static List<uint> Tree(uint root) {
    var all = new List<uint[]>();
    IntPtr s = CreateToolhelp32Snapshot(2, 0);
    var e = new PROCESSENTRY32W(); e.dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32W));
    if (Process32FirstW(s, ref e)) { do { all.Add(new uint[] { e.th32ProcessID, e.th32ParentProcessID }); } while (Process32NextW(s, ref e)); }
    CloseHandle(s);
    var outp = new List<uint>(); var seen = new HashSet<uint>(); var q = new Queue<uint>();
    foreach (var p in all) if (p[0] == root) { outp.Add(root); seen.Add(root); q.Enqueue(root); }
    while (q.Count > 0) { uint cur = q.Dequeue(); foreach (var p in all) if (p[1] == cur && p[0] != cur && seen.Add(p[0])) { outp.Add(p[0]); q.Enqueue(p[0]); } }
    return outp;
  }
  // [private working set, cpu 100 ns, private bytes]; -1s if gone.
  public static long[] Sample(uint pid) {
    IntPtr h = OpenProcess(0x1000, false, pid);
    if (h == IntPtr.Zero) return new long[] { -1, -1, -1 };
    try {
      var m = new PMC_EX2(); m.cb = (uint)Marshal.SizeOf(typeof(PMC_EX2));
      long c, x, k, u;
      if (!GetProcessMemoryInfo(h, ref m, m.cb) || !GetProcessTimes(h, out c, out x, out k, out u)) return new long[] { -1, -1, -1 };
      return new long[] { (long)m.PrivateWorkingSetSize.ToUInt64(), k + u, (long)m.PrivateUsage.ToUInt64() };
    } finally { CloseHandle(h); }
  }
}
'@

$failed = [System.Collections.Generic.List[string]]::new()
function Check([string]$name, [bool]$ok, [string]$detail) {
  Write-Host "[$(if ($ok) { 'PASS' } else { 'FAIL' })] $name - $detail"
  if (-not $ok) { $failed.Add($name) }
}

$exePath = (Resolve-Path $Exe).Path
$work = Join-Path ([IO.Path]::GetTempPath()) 'asop-mining-check'
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
$fakeRoot = Join-Path $work 'StarCitizen'
$fakeBin = Join-Path $fakeRoot 'LIVE\Bin64'
New-Item -ItemType Directory -Force $fakeBin | Out-Null
$fakeExe = Join-Path $fakeBin 'StarCitizen.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\PING.EXE') $fakeExe
$fakeLog = Join-Path $fakeRoot 'LIVE\Game.log'
$textFile = Join-Path $work 'hud.txt'
Set-Content -NoNewline -Encoding ascii -Path $textFile -Value '3,170'

# The stand-in HUD: a fixed box on the primary monitor (physical pixels; the
# runner's display is at 100 %), below the overlay's banner (top centre).
$hud = @{ x = 60; y = 420; w = 460; h = 150 }
$region = @{ monitor = 0; x = $hud.x + 10; y = $hud.y + 10; w = $hud.w - 20; h = $hud.h - 20 }

$cfgDir = Join-Path $env:APPDATA 'com.asop.player'
New-Item -ItemType Directory -Force $cfgDir | Out-Null
$settings = Join-Path $cfgDir 'settings.json'
$backup = $null
if (Test-Path $settings) { $backup = Get-Content -Raw $settings }
[ordered]@{ schema_version = 1; theme = 'toad'; game_path = $fakeRoot; show_as_offline = $false; overlay = [ordered]@{ enabled = $true }; mining = [ordered]@{ enabled = $true; region = $region } } |
  ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 $settings
Write-Host "settings.json: $(Get-Content -Raw $settings)"
$errFile = Join-Path $work 'stderr.txt'

function Lines([string]$what) {
  $t = Get-Content -Raw -ErrorAction SilentlyContinue $errFile
  if (-not $t) { return @() }
  @([regex]::Matches($t, 'demo-mining: ' + $what + '[^\r\n]*') | ForEach-Object { $_.Value })
}
function WaitLine([string]$what, [int]$secs) {
  $deadline = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $deadline) { $l = @(Lines $what); if ($l.Count) { return $l[-1] }; Start-Sleep -Milliseconds 200 }
  $l = @(Lines $what); if ($l.Count) { $l[-1] } else { $null }
}
function MiningThreads([uint32]$procId) { @([Mc]::ThreadNames($procId) | Where-Object { $_ -eq 'asop-mining' }).Count }
function WaitThreads([uint32]$procId, [int]$want, [int]$secs) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalSeconds -lt $secs) { if ((MiningThreads $procId) -eq $want) { return [Math]::Round($sw.Elapsed.TotalSeconds, 1) }; Start-Sleep -Milliseconds 200 }
  if ((MiningThreads $procId) -eq $want) { return [Math]::Round($sw.Elapsed.TotalSeconds, 1) }
  -1
}
function MeasureTree([uint32]$root, [int]$secs) {
  $base = @{}; $last = @{}; $first = $true; $peakWs = 0.0; $peakPb = 0.0
  $sw = [Diagnostics.Stopwatch]::StartNew()
  for ($i = 0; $i -le $secs; $i++) {
    while ($sw.ElapsedMilliseconds -lt $i * 1000) { Start-Sleep -Milliseconds 20 }
    $ws = 0L; $pb = 0L
    foreach ($p in [Mc]::Tree($root)) {
      $s = [Mc]::Sample($p); if ($s[0] -lt 0) { continue }
      $ws += $s[0]; $pb += $s[2]
      if (-not $base.ContainsKey($p)) { $base[$p] = $(if ($first) { $s[1] } else { 0L }) }
      $last[$p] = $s[1]
    }
    $first = $false
    $peakWs = [Math]::Max($peakWs, $ws / $MB); $peakPb = [Math]::Max($peakPb, $pb / $MB)
  }
  $cpu = 0L; foreach ($k in $last.Keys) { $cpu += $last[$k] - $base[$k] }
  [ordered]@{ cpu = [Math]::Round(($cpu / 1e7) / $sw.Elapsed.TotalSeconds * 100, 3); ws = [Math]::Round($peakWs, 1); pb = [Math]::Round($peakPb, 1); seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1) }
}

$VK_CTRL = [uint16]0x11; $VK_SHIFT = [uint16]0x10; $VK_M = [uint16]0x4D
$app = $null; $game = $null; $standIn = $null
try {
  Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue | ForEach-Object { & taskkill.exe /PID $_.Id /T /F | Out-Null }
  Start-Sleep -Seconds 1

  $form = @"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
`$f = New-Object Windows.Forms.Form
`$f.Text = 'ASOP CI stand-in HUD'; `$f.FormBorderStyle = 'None'; `$f.TopMost = `$true; `$f.ShowInTaskbar = `$false
`$f.StartPosition = 'Manual'; `$f.Location = New-Object Drawing.Point($($hud.x), $($hud.y)); `$f.Size = New-Object Drawing.Size($($hud.w), $($hud.h))
`$f.BackColor = [Drawing.Color]::FromArgb(18, 20, 24)
`$l = New-Object Windows.Forms.Label
`$l.Dock = 'Fill'; `$l.TextAlign = 'MiddleCenter'; `$l.ForeColor = [Drawing.Color]::White
`$l.Font = New-Object Drawing.Font('Segoe UI', 54, [Drawing.FontStyle]::Bold, [Drawing.GraphicsUnit]::Pixel)
`$l.Text = [IO.File]::ReadAllText('$textFile')
`$f.Controls.Add(`$l)
`$t = New-Object Windows.Forms.Timer; `$t.Interval = 250
`$t.Add_Tick({ `$x = [IO.File]::ReadAllText('$textFile'); if (`$x -ne `$l.Text) { `$l.Text = `$x } })
`$t.Start()
[Windows.Forms.Application]::Run(`$f)
"@
  $standIn = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile', '-Command', $form -PassThru -WindowStyle Normal
  Start-Sleep -Seconds 3

  $app = Start-Process -FilePath $exePath -PassThru -RedirectStandardError $errFile
  $root = [uint32]$app.Id
  Start-Sleep -Seconds 12
  if ($app.HasExited) { throw "app exited early with code $($app.ExitCode)" }
  Check 'mining, game closed: no asop-mining thread (switch on, area set)' ((MiningThreads $root) -eq 0) "named threads: $(@([Mc]::ThreadNames($root) | Where-Object { $_ -like 'asop-*' }) -join ', ')"

  $game = Start-Process -FilePath $fakeExe -ArgumentList '-n', '900', '127.0.0.1' -PassThru -WindowStyle Hidden
  Set-Content -Encoding utf8 -Path $fakeLog -Value '<2026-12-15T20:00:00.000Z> Log started on fake game'
  $t = WaitThreads $root 1 45
  Check 'mining, game running: one asop-mining thread' ($t -ge 0) "after $t s; named threads: $(@([Mc]::ThreadNames($root) | Where-Object { $_ -like 'asop-*' }) -join ', ')"

  $r = WaitLine 'read=3170 ' 30
  Check 'mining: reads 3,170 from the screen and matches it' ($null -ne $r -and $r -match 'match=2 \S+ Quantanium') "$r"

  $aff = [Mc]::OverlayAffinity()
  Check 'mining reader on: overlay left out of screen copies (WDA_EXCLUDEFROMCAPTURE)' ($aff -eq 0x11) "affinity $aff"

  $m = MeasureTree $root $Seconds
  Write-Host "Reader on, $($m.seconds) s: CPU $($m.cpu) % of one core; peak private WS $($m.ws) MB, private bytes $($m.pb) MB (whole tree, overlay up)"
  Check "mining reader on: CPU of the tree under $MaxCpu % of one core over $Seconds s" ($m.cpu -lt $MaxCpu) "$($m.cpu) % < $MaxCpu"
  Check 'mining reader on: peak private WS' ($m.ws -le $MaxMb) "$($m.ws) MB <= $MaxMb (overlay_in_game)"
  Check 'mining reader on: peak private bytes' ($m.pb -le $MaxMb) "$($m.pb) MB <= $MaxMb (overlay_in_game)"
  Check 'mining reader on: thread still the only one' ((MiningThreads $root) -eq 1) "$(MiningThreads $root) asop-mining"

  Set-Content -NoNewline -Encoding ascii -Path $textFile -Value '16,300'
  $r = WaitLine 'read=16300 ' 30
  Check 'mining: the number changes to 16,300: read and matched' ($null -ne $r -and $r -match 'match=4 \S+ Laranite') "$r"

  [void][Mc]::Keys([uint16[]]@($VK_CTRL, $VK_SHIFT, $VK_M))
  $off = WaitLine 'toggled off' 10
  $t = WaitThreads $root 0 15
  Check 'mining key off (Ctrl+Shift+M): no asop-mining thread while the game runs' ($null -ne $off -and $t -ge 0 -and -not $game.HasExited) "after $t s; game alive=$(-not $game.HasExited)"
  $aff = [Mc]::OverlayAffinity()
  Check 'mining reader off: overlay back in screen copies (WDA_NONE)' ($aff -eq 0) "affinity $aff"
  [void][Mc]::Keys([uint16[]]@($VK_CTRL, $VK_SHIFT, $VK_M))
  $on = WaitLine 'toggled on' 10
  $t = WaitThreads $root 1 15
  Check 'mining key on again: the thread is back' ($null -ne $on -and $t -ge 0) "after $t s"

  Stop-Process -Id $game.Id -Force
  $game.WaitForExit()
  $t = WaitThreads $root 0 30
  Check 'mining, game exit: asop-mining thread gone' ($t -ge 0 -and -not $app.HasExited) "after $t s; named threads: $(@([Mc]::ThreadNames($root) | Where-Object { $_ -like 'asop-*' }) -join ', ')"
}
catch {
  Check 'mining check ran' $false $_.Exception.Message
}
finally {
  if ($game -and -not $game.HasExited) { Stop-Process -Id $game.Id -Force -ErrorAction SilentlyContinue }
  if ($standIn -and -not $standIn.HasExited) { Stop-Process -Id $standIn.Id -Force -ErrorAction SilentlyContinue }
  Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue | ForEach-Object { & taskkill.exe /PID $_.Id /T /F | Out-Null }
  Start-Sleep -Seconds 1
  Write-Host "App stderr: $(Get-Content -Raw -ErrorAction SilentlyContinue $errFile)"
  Write-Host "Windows user languages (OCR uses these, else en-US): $(try { (Get-WinUserLanguageList | ForEach-Object { $_.LanguageTag }) -join ', ' } catch { 'unknown' })"
  if ($null -ne $backup) { Set-Content -Encoding utf8 -NoNewline -Path $settings -Value $backup } else { Remove-Item -ErrorAction SilentlyContinue $settings }
}
if ($failed.Count) { throw "mining check failed: $($failed -join ', ')" }
Write-Host 'Mining check passed'
