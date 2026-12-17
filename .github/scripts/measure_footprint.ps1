<#
.SYNOPSIS
  Measures the tray app's footprint on a Windows runner and checks it against
  budget.json "tray_idle_game_closed". Exit code 1 if any check fails.

.DESCRIPTION
  Everything is measured over the WHOLE process tree: the exe and all its
  descendants (msedgewebview2.exe browser, renderer, GPU, utility processes).

  Phases:
    1. idle       Start the exe with no arguments. Wait 15 s. Assert no
                  user-visible top-level window in the tree (visible, not
                  DWM-cloaked, non-zero size, and if layered, actually drawn;
                  every top-level window is listed in the log either way).
                  Sample every 1 s for budget.measure_seconds (60 s).
    2. cycles     -Cycles times (default 5), each:
       open       Start the exe again with --open-window. Single instance:
                  that second process must exit and the running instance opens
                  its main window. WAIT (timeout 120 s) until exactly one
                  user-visible 'ASOP Player' window exists AND the number of
                  msedgewebview2.exe in the tree is > 0 and unchanged for 5
                  consecutive 1 s checks (WebView2 finished starting). Assert
                  both (positive control for the detectors). Sample 3 s.
       close      Post WM_CLOSE to that window (same as clicking X). WAIT
                  (timeout 30 s) until no user-visible window and NO
                  WebView2 process is left in the tree; assert both and that
                  the app is still running. Sampling starts no earlier than
                  15 s after WM_CLOSE (as before), then runs for 60 s and is
                  held to the same budget as idle.
    3. game       A fake Star Citizen install is set up BEFORE the app starts
                  (<temp>\asop-fake-sc\StarCitizen\LIVE, named in the app's
                  settings.json as the manual game folder), so phases 1-2
                  run with the game watcher armed (one thread, one
                  directory watch). Then:
       start      Windows' ping.exe, copied as LIVE\Bin64\StarCitizen.exe,
                  is started, and LIVE\Game.log created (what the real game
                  does). WAIT (timeout 20 s) until the app has threads named
                  asop-gamelog and asop-presence (thread names via
                  GetThreadDescription; Rust sets them).
       in game    A separate PowerShell job appends synthetic Game.log lines
                  (no real log data) for the whole window, 10 lines every
                  200 ms (50 lines/s) through one open handle, like the game.
                  Sample 60 s: CPU <= -GameCpuMax % of one core, private WS
                  and private bytes <= -GameMbMax MB.
       exit       The fake game is killed. WAIT (timeout 20 s) until no
                  asop-gamelog / asop-presence thread is left and
                  asop-game-watch is still there. Then sample 60 s, held to
                  the idle budget.
                  Phases 1-3 run with the in-game overlay switched OFF in
                  settings.json ("overlay": {"enabled": false}), so 'in game'
                  measures the game services alone; it also checks that no
                  'ASOP Overlay' window and no WebView2 process appear.
    4. overlay    The app is restarted with the overlay switched ON (the
                  default). A stand-in game window (a WinForms form in a
                  separate PowerShell process) is opened and, if Windows
                  lets the script, brought to the foreground. Then:
       closed     15 s idle: no 'ASOP Overlay' window, no WebView2 process.
       start      The fake game starts. WAIT (timeout 45 s) until the app's
                  'ASOP Overlay' window is shown (visible, not cloaked, with
                  an area). Assert it is topmost (WS_EX_TOPMOST),
                  click-through (WS_EX_TRANSPARENT + WS_EX_LAYERED, with
                  layered attributes set and alpha > 0, i.e. drawn),
                  never activated (WS_EX_NOACTIVATE), and that the
                  foreground window never belongs to the app's tree (checked
                  each second for 10 s; if the stand-in was in the
                  foreground, it still is).
       up         Sample 60 s: private WS and private bytes <=
                  budget.overlay_in_game.private_working_set_mb_max (150 MB).
       hotkeys    (Phase 2b) The app's thread 'asop-hotkeys' must exist
                  while the game runs with the overlay on (WAIT up to 20 s),
                  and never in phase 3 (overlay off).
       drawer     Ctrl+Shift+O is sent with SendInput (what a keyboard does).
                  WAIT (timeout 10 s) until the overlay window loses
                  WS_EX_TRANSPARENT (it takes the mouse) and WS_EX_NOACTIVATE.
                  Sample 60 s with the drawer open: private WS and private
                  bytes <= overlay_in_game. Ctrl+Shift+O again: WAIT until it
                  is click-through, never-activated and drawn again; if the
                  stand-in had the foreground before the drawer opened, it has
                  it again. Then the drawer is opened once more and Escape
                  must close it.
       exit       The fake game is killed. WAIT (timeout 30 s) until the
                  overlay window, every WebView2 process and the
                  'asop-hotkeys' thread are gone; from 15 s after the kill,
                  sample 60 s held to the idle budget.

  Metrics (each summed over the tree, sampled every 1 s):
    private working set  PROCESS_MEMORY_COUNTERS_EX2.PrivateWorkingSetSize
                         (Task Manager "Memory (private working set)").
    private bytes        PROCESS_MEMORY_COUNTERS_EX2.PrivateUsage: committed
                         private memory (Task Manager "Commit size", perf
                         counter "Private Bytes"), resident or paged out.
    Both in MB = bytes / 1048576, both held to budget
    private_working_set_mb_max for idle and every after-close window. One
    cross-check of each against the WMI perf counters for the root process.
    CPU % of one core    (kernel + user CPU time used by the tree during the
                         window) / wall time * 100. Time of a process that
                         exits mid-window after its last sample is not counted.

  The --open-window flag is part of the app (src-tauri/src/main.rs); it does
  nothing the tray "Open" menu item cannot do.

.PARAMETER Exe     Path to the release exe.
.PARAMETER Budget  Path to budget.json.
.PARAMETER Report  Path of the JSON report to write.
.PARAMETER Cycles  Number of open/close cycles (default 5).
.PARAMETER GameCpuMax  CPU % of one core allowed in the fake game (default 1).
.PARAMETER GameMbMax   Private WS / private bytes allowed in the fake game (default 30 MB).
#>
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [string]$Budget = 'budget.json',
  [string]$Report = 'footprint-report.json',
  [int]$Cycles = 5,
  [double]$GameCpuMax = 1.0,
  [double]$GameMbMax = 30
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class Fp {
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
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  delegate bool EnumProc(IntPtr h, IntPtr l);

  [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateToolhelp32Snapshot(uint f, uint p);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr s, ref PROCESSENTRY32W e);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr s, ref PROCESSENTRY32W e);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint a, bool i, uint pid);
  [DllImport("kernel32.dll")] static extern bool GetProcessTimes(IntPtr h, out long c, out long e, out long k, out long u);
  [DllImport("psapi.dll")] static extern bool GetProcessMemoryInfo(IntPtr h, ref PMC_EX2 m, uint cb);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern int GetWindowLongW(IntPtr h, int i);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int cb);
  [DllImport("user32.dll")] static extern bool GetLayeredWindowAttributes(IntPtr h, out uint key, out byte alpha, out uint flags);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Explicit)] struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
  [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }
  [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
  // Press the keys in order, release them in reverse (like a person). Returns events injected.
  public static uint Keys(params ushort[] vks) {
    var list = new List<INPUT>();
    foreach (var vk in vks) { var i = new INPUT(); i.type = 1; i.u.ki.wVk = vk; list.Add(i); }
    for (int k = vks.Length - 1; k >= 0; k--) { var i = new INPUT(); i.type = 1; i.u.ki.wVk = vks[k]; i.u.ki.dwFlags = 2; list.Add(i); }
    return SendInput((uint)list.Count, list.ToArray(), Marshal.SizeOf(typeof(INPUT)));
  }
  [StructLayout(LayoutKind.Sequential)]
  struct THREADENTRY32 { public uint dwSize; public uint cntUsage; public uint th32ThreadID; public uint th32OwnerProcessID; public int tpBasePri; public int tpDeltaPri; public uint dwFlags; }
  [DllImport("kernel32.dll")] static extern bool Thread32First(IntPtr s, ref THREADENTRY32 e);
  [DllImport("kernel32.dll")] static extern bool Thread32Next(IntPtr s, ref THREADENTRY32 e);
  [DllImport("kernel32.dll")] static extern IntPtr OpenThread(uint a, bool i, uint tid);
  [DllImport("kernel32.dll")] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);

  // Names (descriptions) of the threads of one process; "" for unnamed.
  public static List<string> ThreadNames(uint pid) {
    var names = new List<string>();
    IntPtr s = CreateToolhelp32Snapshot(4, 0); // TH32CS_SNAPTHREAD
    var e = new THREADENTRY32(); e.dwSize = (uint)Marshal.SizeOf(typeof(THREADENTRY32));
    if (Thread32First(s, ref e)) {
      do {
        if (e.th32OwnerProcessID != pid) continue;
        string name = "";
        IntPtr h = OpenThread(0x0800, false, e.th32ThreadID); // THREAD_QUERY_LIMITED_INFORMATION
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

  public class Proc { public uint Pid; public uint Parent; public string Name; public uint Threads; }
  public class Win { public long Hwnd; public uint Pid; public string Class; public string Title; public bool Visible; public bool Cloaked; public int Width; public int Height; public string ExStyle; public int Ex; public int Alpha; public bool Layered; public bool LayeredDrawn; public bool UserVisible; }

  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  // The foreground window and its process id (0, 0 if none).
  public static long[] Foreground() {
    IntPtr h = GetForegroundWindow();
    uint pid = 0;
    if (h != IntPtr.Zero) GetWindowThreadProcessId(h, out pid);
    return new long[] { h.ToInt64(), pid };
  }
  // A visible top-level window of any process with this exact title (0 if none).
  public static long FindTitle(string title) {
    long found = 0;
    EnumWindows((h, l) => {
      if (!IsWindowVisible(h)) return true;
      var t = new StringBuilder(256); GetWindowTextW(h, t, 256);
      if (t.ToString() == title) { found = h.ToInt64(); return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  public static List<Proc> All() {
    var list = new List<Proc>();
    IntPtr s = CreateToolhelp32Snapshot(2, 0);
    var e = new PROCESSENTRY32W(); e.dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32W));
    if (Process32FirstW(s, ref e)) {
      do { list.Add(new Proc { Pid = e.th32ProcessID, Parent = e.th32ParentProcessID, Name = e.szExeFile, Threads = e.cntThreads }); }
      while (Process32NextW(s, ref e));
    }
    CloseHandle(s);
    return list;
  }

  // The root and every descendant (breadth first). Guards against pid reuse
  // loops by visiting each pid once.
  public static List<Proc> Tree(uint root) {
    var all = All();
    var outp = new List<Proc>();
    var seen = new HashSet<uint>();
    var queue = new Queue<uint>();
    foreach (var p in all) if (p.Pid == root) { outp.Add(p); seen.Add(root); queue.Enqueue(root); }
    while (queue.Count > 0) {
      uint cur = queue.Dequeue();
      foreach (var p in all) if (p.Parent == cur && p.Pid != cur && seen.Add(p.Pid)) { outp.Add(p); queue.Enqueue(p.Pid); }
    }
    return outp;
  }

  // [private working set bytes, cpu 100ns units, private bytes (commit)];
  // all -1 if the process is gone.
  public static long[] Sample(uint pid) {
    IntPtr h = OpenProcess(0x1000, false, pid); // PROCESS_QUERY_LIMITED_INFORMATION
    if (h == IntPtr.Zero) return new long[] { -1, -1, -1 };
    try {
      var m = new PMC_EX2(); m.cb = (uint)Marshal.SizeOf(typeof(PMC_EX2));
      long c, x, k, u;
      if (!GetProcessMemoryInfo(h, ref m, m.cb) || !GetProcessTimes(h, out c, out x, out k, out u)) return new long[] { -1, -1, -1 };
      return new long[] { (long)m.PrivateWorkingSetSize.ToUInt64(), k + u, (long)m.PrivateUsage.ToUInt64() };
    } finally { CloseHandle(h); }
  }

  public static List<Win> Windows(HashSet<uint> pids) {
    var res = new List<Win>();
    EnumWindows((h, l) => {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (!pids.Contains(pid)) return true;
      RECT r; GetWindowRect(h, out r);
      int cloaked; if (DwmGetWindowAttribute(h, 14, out cloaked, 4) != 0) cloaked = 0; // DWMWA_CLOAKED
      var t = new StringBuilder(256); GetWindowTextW(h, t, 256);
      var c = new StringBuilder(256); GetClassNameW(h, c, 256);
      var w = new Win { Hwnd = h.ToInt64(), Pid = pid, Class = c.ToString(), Title = t.ToString(), Visible = IsWindowVisible(h),
                        Cloaked = cloaked != 0, Width = r.R - r.L, Height = r.B - r.T };
      int ex = GetWindowLongW(h, -20); // GWL_EXSTYLE
      w.ExStyle = "0x" + ex.ToString("X8");
      w.Ex = ex;
      w.Layered = (ex & 0x00080000) != 0; // WS_EX_LAYERED
      // A layered window is only drawn once it has layered attributes (or an
      // UpdateLayeredWindow bitmap, which this check cannot see). Message-only
      // helper windows (tao event loop, tray, single-instance) are layered,
      // never given attributes, and so never drawn.
      uint key = 0, flags = 0; byte alpha = 0;
      bool attrs = w.Layered && GetLayeredWindowAttributes(h, out key, out alpha, out flags);
      w.LayeredDrawn = !w.Layered || (attrs && !(((flags & 2) != 0) && alpha == 0));
      w.Alpha = attrs && (flags & 2) != 0 ? alpha : -1;
      // What a user could see: shown, drawn, not cloaked by DWM, and with an area.
      w.UserVisible = w.Visible && w.LayeredDrawn && !w.Cloaked && w.Width > 0 && w.Height > 0;
      res.Add(w);
      return true;
    }, IntPtr.Zero);
    return res;
  }
}
'@

$budgetDoc = Get-Content -Raw $Budget | ConvertFrom-Json
$b = $budgetDoc.tray_idle_game_closed
$maxMb = [double]$b.private_working_set_mb_max
$maxCpu = [double]$b.cpu_percent_one_core_max
$seconds = [int]$b.measure_seconds
$MB = 1048576.0

$checks = [System.Collections.Generic.List[object]]::new()
function Check([string]$name, [bool]$ok, [string]$detail) {
  $checks.Add([ordered]@{ name = $name; ok = $ok; detail = $detail })
  $mark = if ($ok) { 'PASS' } else { 'FAIL' }
  Write-Host "[$mark] $name - $detail"
}

function TreeInfo([uint32]$root) {
  $t = [Fp]::Tree($root)
  [ordered]@{
    processes = @($t | ForEach-Object { [ordered]@{ pid = $_.Pid; name = $_.Name; threads = $_.Threads } })
    webview2 = @($t | Where-Object { $_.Name -ieq 'msedgewebview2.exe' }).Count
  }
}

function UserWindows([uint32]$root, [string]$label) {
  $pids = [System.Collections.Generic.HashSet[uint32]]::new()
  foreach ($p in [Fp]::Tree($root)) { [void]$pids.Add($p.Pid) }
  $w = [Fp]::Windows($pids)
  Write-Host "Top-level windows of the tree ($label):"
  $w | Format-Table Pid, Class, Title, Visible, Cloaked, Width, Height, ExStyle, Layered, LayeredDrawn, UserVisible -AutoSize | Out-String -Width 220 | Write-Host
  $w
}

function Measure-Tree([uint32]$root, [int]$secs, [string]$label) {
  Write-Host "Sampling '$label' for $secs s ..."
  $base = @{}   # pid -> cpu at first sight within this window
  $last = @{}   # pid -> latest cpu
  $first = $true
  $mem = [System.Collections.Generic.List[double]]::new()
  $commit = [System.Collections.Generic.List[double]]::new()
  $maxProcs = 0
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  for ($i = 0; $i -le $secs; $i++) {
    $target = $i * 1000
    while ($sw.ElapsedMilliseconds -lt $target) { Start-Sleep -Milliseconds 20 }
    $tree = [Fp]::Tree($root)
    if ($tree.Count -eq 0) { throw "process tree of $root is gone during '$label'" }
    $maxProcs = [Math]::Max($maxProcs, $tree.Count)
    $sum = 0L
    $sumCommit = 0L
    foreach ($p in $tree) {
      $s = [Fp]::Sample($p.Pid)
      if ($s[0] -lt 0) { continue }
      $sum += $s[0]
      $sumCommit += $s[2]
      if (-not $base.ContainsKey($p.Pid)) { $base[$p.Pid] = $(if ($first) { $s[1] } else { 0L }) }
      $last[$p.Pid] = $s[1]
    }
    $first = $false
    $mem.Add($sum / $MB)
    $commit.Add($sumCommit / $MB)
  }
  $wall = $sw.Elapsed.TotalSeconds
  $cpu100ns = 0L
  foreach ($k in $last.Keys) { $cpu100ns += ($last[$k] - $base[$k]) }
  $cpuPct = ($cpu100ns / 1e7) / $wall * 100.0
  $stats = $mem | Measure-Object -Average -Maximum -Minimum
  $cstats = $commit | Measure-Object -Average -Maximum -Minimum
  [ordered]@{
    label = $label
    seconds = [Math]::Round($wall, 1)
    samples = $mem.Count
    peak_private_ws_mb = [Math]::Round($stats.Maximum, 2)
    avg_private_ws_mb = [Math]::Round($stats.Average, 2)
    min_private_ws_mb = [Math]::Round($stats.Minimum, 2)
    peak_private_bytes_mb = [Math]::Round($cstats.Maximum, 2)
    avg_private_bytes_mb = [Math]::Round($cstats.Average, 2)
    min_private_bytes_mb = [Math]::Round($cstats.Minimum, 2)
    cpu_seconds = [Math]::Round($cpu100ns / 1e7, 4)
    cpu_percent_one_core = [Math]::Round($cpuPct, 4)
    max_processes = $maxProcs
  }
}

$exePath = (Resolve-Path $Exe).Path
Write-Host "Exe: $exePath ($([Math]::Round((Get-Item $exePath).Length / $MB, 2)) MB on disk)"
Write-Host "Budget: private WS and private bytes <= $maxMb MB, CPU <= $maxCpu % of one core, over $seconds s"

$result = [ordered]@{
  budget = [ordered]@{ private_working_set_mb_max = $maxMb; cpu_percent_one_core_max = $maxCpu; measure_seconds = $seconds; private_bytes_held_to = 'private_working_set_mb_max' }
  cycles_planned = $Cycles
  exe_size_mb = [Math]::Round((Get-Item $exePath).Length / $MB, 2)
  runner = [ordered]@{ os = [System.Environment]::OSVersion.VersionString; cpus = [System.Environment]::ProcessorCount }
}

# ---- Fake game install, named in the app's settings before it starts ------
$fakeRoot = Join-Path ([IO.Path]::GetTempPath()) 'asop-fake-sc\StarCitizen'
Remove-Item -Recurse -Force (Split-Path $fakeRoot) -ErrorAction SilentlyContinue
$fakeLive = Join-Path $fakeRoot 'LIVE'
$fakeBin = Join-Path $fakeLive 'Bin64'
New-Item -ItemType Directory -Force $fakeBin | Out-Null
$fakeExe = Join-Path $fakeBin 'StarCitizen.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\PING.EXE') $fakeExe
$fakeLog = Join-Path $fakeLive 'Game.log'
$settingsDir = Join-Path $env:APPDATA 'com.asop.player'
New-Item -ItemType Directory -Force $settingsDir | Out-Null
# Phases 1-3: the in-game overlay switched off (phase 4 switches it on).
[ordered]@{ schema_version = 1; theme = 'toad'; game_path = $fakeRoot; show_as_offline = $false; overlay = [ordered]@{ enabled = $false } } | ConvertTo-Json |
  Set-Content -Encoding utf8 (Join-Path $settingsDir 'settings.json')
Write-Host "Fake game folder: $fakeRoot (manual game path in settings.json)"
$game = $null
$writer = $null
$gameThreadNames = @('asop-gamelog', 'asop-presence')

function Names([uint32]$procId) { @([Fp]::ThreadNames($procId)) }

$overlayTitle = 'ASOP Overlay'
$ob = $budgetDoc.overlay_in_game
$overlayMb = [double]$ob.private_working_set_mb_max
$standIn = $null
# Every top-level window of the tree titled 'ASOP Overlay' (shown or not).
function OverlayWindows([uint32]$procId) {
  $pids = [System.Collections.Generic.HashSet[uint32]]::new()
  foreach ($p in [Fp]::Tree($procId)) { [void]$pids.Add($p.Pid) }
  @([Fp]::Windows($pids) | Where-Object { $_.Title -eq $overlayTitle })
}

$appStderr = Join-Path ([IO.Path]::GetTempPath()) 'asop-player-stderr.txt'
$app = Start-Process -FilePath $exePath -PassThru -RedirectStandardError $appStderr
$root = [uint32]$app.Id
try {
  # ---- Phase 1: idle in tray --------------------------------------------
  Start-Sleep -Seconds 15
  if ($app.HasExited) { throw "app exited early with code $($app.ExitCode)" }
  $wins = @(UserWindows $root 'idle')
  $visible = @($wins | Where-Object { $_.UserVisible })
  Check 'idle: no visible window' ($visible.Count -eq 0) "$($visible.Count) user-visible of $($wins.Count) top-level windows"
  $idleTree = TreeInfo $root
  Check 'idle: no WebView2 process' ($idleTree.webview2 -eq 0) "$($idleTree.webview2) msedgewebview2.exe in tree"
  $idle = Measure-Tree $root $seconds 'idle'
  $idle.tree = $idleTree
  $idle.windows = @($wins | Select-Object Class, Title, Visible, Cloaked, Width, Height, ExStyle, Layered, LayeredDrawn, UserVisible)
  # Cross-check our figures against the WMI perf counters for the root.
  $wmi = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$root"
  $ours = [Fp]::Sample($root)
  $idle.crosscheck_root_mb = [ordered]@{
    private_ws_psapi = [Math]::Round($ours[0] / $MB, 2); private_ws_wmi = [Math]::Round([double]$wmi.WorkingSetPrivate / $MB, 2)
    private_bytes_psapi = [Math]::Round($ours[2] / $MB, 2); private_bytes_wmi = [Math]::Round([double]$wmi.PrivateBytes / $MB, 2)
  }
  $result.idle = $idle
  Check 'idle: peak private WS' ($idle.peak_private_ws_mb -le $maxMb) "$($idle.peak_private_ws_mb) MB (avg $($idle.avg_private_ws_mb)) <= $maxMb"
  Check 'idle: peak private bytes' ($idle.peak_private_bytes_mb -le $maxMb) "$($idle.peak_private_bytes_mb) MB (avg $($idle.avg_private_bytes_mb)) <= $maxMb"
  Check 'idle: CPU' ($idle.cpu_percent_one_core -le $maxCpu) "$($idle.cpu_percent_one_core) % <= $maxCpu"

  $result.cycles = [System.Collections.Generic.List[object]]::new()
  $exeName = [IO.Path]::GetFileNameWithoutExtension($exePath)
  for ($c = 1; $c -le $Cycles; $c++) {
    Write-Host "==== Cycle $c of $Cycles ===="
    $cyc = [ordered]@{ cycle = $c }
    $result.cycles.Add($cyc)

    # ---- open the main window via a second instance ----------------------
    $second = Start-Process -FilePath $exePath -ArgumentList '--open-window' -PassThru
    $exitedInTime = $second.WaitForExit(15000)
    Check "cycle ${c}: second process exits" $exitedInTime "second instance pid $($second.Id) exited=$exitedInTime"
    $instances = @(Get-Process -Name $exeName -ErrorAction SilentlyContinue)
    Check "cycle ${c}: one app process" ($instances.Count -eq 1) "$($instances.Count) running"

    # Wait for: one user-visible main window AND a WebView2 process count that
    # is > 0 and the same for 5 checks in a row (1 s apart).
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $prev = -1; $stable = 0; $ready = $false
    while ($sw.Elapsed.TotalSeconds -lt 120) {
      $pids = [System.Collections.Generic.HashSet[uint32]]::new()
      $t = [Fp]::Tree($root)
      foreach ($p in $t) { [void]$pids.Add($p.Pid) }
      $nMain = @([Fp]::Windows($pids) | Where-Object { $_.UserVisible -and $_.Title -eq 'ASOP Player' }).Count
      $nWv = @($t | Where-Object { $_.Name -ieq 'msedgewebview2.exe' }).Count
      if ($nMain -eq 1 -and $nWv -gt 0 -and $nWv -eq $prev) { $stable++ } else { $stable = 0 }
      $prev = $nWv
      if ($stable -ge 4) { $ready = $true; break }
      Start-Sleep -Seconds 1
    }
    $cyc.open_ready_seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
    Check "cycle ${c}: open ready" $ready "window visible and WebView2 count stable after $($cyc.open_ready_seconds) s (timeout 120 s)"
    $wins = @(UserWindows $root "cycle $c open")
    $main = @($wins | Where-Object { $_.UserVisible -and $_.Title -eq 'ASOP Player' })
    $openTree = TreeInfo $root
    $openSample = Measure-Tree $root 3 "open_$c"
    $openSample.tree = $openTree
    $openSample.visible_windows = @($wins | Where-Object { $_.UserVisible } | Select-Object Class, Title, Width, Height)
    $cyc.open = $openSample
    Check "cycle ${c}: main window visible" ($main.Count -eq 1) "$($main.Count) visible 'ASOP Player' window(s)"
    Check "cycle ${c}: WebView2 running" ($openTree.webview2 -gt 0) "$($openTree.webview2) msedgewebview2.exe in tree"

    # ---- close it (WM_CLOSE, like the X button) ---------------------------
    $closeClock = [System.Diagnostics.Stopwatch]::StartNew()
    foreach ($w in $main) { [void][Fp]::PostMessageW([IntPtr]$w.Hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) }
    $gone = $false
    while ($closeClock.Elapsed.TotalSeconds -lt 30) {
      if ($app.HasExited) { break }
      $pids = [System.Collections.Generic.HashSet[uint32]]::new()
      $t = [Fp]::Tree($root)
      foreach ($p in $t) { [void]$pids.Add($p.Pid) }
      $nVis = @([Fp]::Windows($pids) | Where-Object { $_.UserVisible }).Count
      $nWv = @($t | Where-Object { $_.Name -ieq 'msedgewebview2.exe' }).Count
      if ($nVis -eq 0 -and $nWv -eq 0) { $gone = $true; break }
      Start-Sleep -Milliseconds 500
    }
    $cyc.close_gone_seconds = [Math]::Round($closeClock.Elapsed.TotalSeconds, 1)
    if ($app.HasExited) { throw "app exited when its window closed (code $($app.ExitCode)); it must stay in the tray" }
    Check "cycle ${c}: app still running in tray" (-not $app.HasExited) "pid $root alive"
    Check "cycle ${c}: window and WebView2 gone" $gone "after $($cyc.close_gone_seconds) s (timeout 30 s)"
    $wins = @(UserWindows $root "cycle $c after close")
    $visible = @($wins | Where-Object { $_.UserVisible })
    Check "cycle ${c}: no visible window" ($visible.Count -eq 0) "$($visible.Count) user-visible"
    $closeTree = TreeInfo $root
    Check "cycle ${c}: WebView2 processes gone" ($closeTree.webview2 -eq 0) "$($closeTree.webview2) msedgewebview2.exe left in tree"
    while ($closeClock.Elapsed.TotalSeconds -lt 15) { Start-Sleep -Milliseconds 100 }
    $after = Measure-Tree $root $seconds "after_close_$c"
    $after.tree = $closeTree
    $cyc.after_close = $after
    Check "cycle ${c}: after close peak private WS" ($after.peak_private_ws_mb -le $maxMb) "$($after.peak_private_ws_mb) MB (avg $($after.avg_private_ws_mb)) <= $maxMb"
    Check "cycle ${c}: after close peak private bytes" ($after.peak_private_bytes_mb -le $maxMb) "$($after.peak_private_bytes_mb) MB (avg $($after.avg_private_bytes_mb)) <= $maxMb"
    Check "cycle ${c}: after close CPU" ($after.cpu_percent_one_core -le $maxCpu) "$($after.cpu_percent_one_core) % <= $maxCpu"
  }

  # ---- Phase 3: fake game ------------------------------------------------
  Write-Host "==== Fake game ===="
  $g = [ordered]@{}
  $result.game = $g
  Write-Host "App stderr: $(Get-Content -Raw $appStderr -ErrorAction SilentlyContinue)"
  Write-Host "Settings folder: $((Get-ChildItem $settingsDir | ForEach-Object { "$($_.Name) ($($_.Length) B)" }) -join ', ')"
  Write-Host "settings.json: $(Get-Content -Raw (Join-Path $settingsDir 'settings.json'))"
  $names = Names $root
  Write-Host "Thread names before the game: [$($names -join '|')]"
  $g.threads_before = $names.Count
  $g.named_before = @($names | Where-Object { $_ -like 'asop-*' })
  Check 'game closed: watcher armed' (@($names | Where-Object { $_ -eq 'asop-game-watch' }).Count -eq 1) "named threads: $($g.named_before -join ', ')"
  Check 'game closed: no game-only threads' (@($names | Where-Object { $gameThreadNames -contains $_ }).Count -eq 0) "$($names.Count) threads"

  $game = Start-Process -FilePath $fakeExe -ArgumentList '-n', '900', '127.0.0.1' -PassThru -WindowStyle Hidden
  Set-Content -Encoding utf8 -Path $fakeLog -Value '<2026-12-15T20:00:00.000Z> Log started on fake game'
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $seen = $false
  while ($sw.Elapsed.TotalSeconds -lt 20) {
    $names = Names $root
    if (@($names | Where-Object { $gameThreadNames -contains $_ }).Count -eq 2) { $seen = $true; break }
    Start-Sleep -Milliseconds 250
  }
  $g.start_detected_seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
  $g.named_in_game = @($names | Where-Object { $_ -like 'asop-*' })
  Write-Host "Thread names in game: [$($names -join '|')]; fake game pid $($game.Id) alive=$(-not $game.HasExited)"
  Check 'game start: reader and presence threads up' $seen "after $($g.start_detected_seconds) s: $($g.named_in_game -join ', ')"

  # Writer in its own process (not in the app's tree): synthetic lines only.
  $writer = Start-Job -ArgumentList $fakeLog, ($seconds + 5) -ScriptBlock {
    param($path, $secs)
    $fs = [IO.File]::Open($path, 'Append', 'Write', 'ReadWrite, Delete')
    $w = [IO.StreamWriter]::new($fs)
    $lines = @(
      '<2026-12-15T20:00:01.000Z> [Notice] <Join PU> address[x] port[y] shard[pub_test_1] locationId[1]',
      '<2026-12-15T20:00:01.000Z> <RequestLocationInventory> Player[x] requested Location[RR_HUR_LEO]',
      '<2026-12-15T20:00:01.000Z> <InvalidateAllTerrainCells> Planet OOC_Stanton_2b_Daymar',
      '<2026-12-15T20:00:01.000Z> [Notice] <Vehicle Control Flow> some ordinary line with numbers 12345 and text',
      '<2026-12-15T20:00:01.000Z> [Trace] <Streaming> another ordinary line, a bit longer than the others to look like real noise ....'
    )
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $n = 0
    while ($sw.Elapsed.TotalSeconds -lt $secs) {
      for ($i = 0; $i -lt 10; $i++) { $w.WriteLine($lines[$n % $lines.Count]); $n++ }
      $w.Flush()
      Start-Sleep -Milliseconds 200
    }
    $w.Dispose()
    $n
  }
  Start-Sleep -Seconds 2
  $inGame = Measure-Tree $root $seconds 'in_game'
  $inGame.tree = TreeInfo $root
  $g.in_game = $inGame
  Check 'in game: peak private WS' ($inGame.peak_private_ws_mb -le $GameMbMax) "$($inGame.peak_private_ws_mb) MB (avg $($inGame.avg_private_ws_mb)) <= $GameMbMax"
  Check 'in game: peak private bytes' ($inGame.peak_private_bytes_mb -le $GameMbMax) "$($inGame.peak_private_bytes_mb) MB (avg $($inGame.avg_private_bytes_mb)) <= $GameMbMax"
  Check 'in game: CPU' ($inGame.cpu_percent_one_core -le $GameCpuMax) "$($inGame.cpu_percent_one_core) % <= $GameCpuMax"
  $offWins = @(OverlayWindows $root)
  Check 'overlay off: no overlay window in game' ($offWins.Count -eq 0) "$($offWins.Count) '$overlayTitle' window(s) after $seconds s in game"
  Check 'overlay off: no WebView2 in game' ($inGame.tree.webview2 -eq 0) "$($inGame.tree.webview2) msedgewebview2.exe in tree"
  $offNames = Names $root
  Check 'overlay off: no hotkey thread in game' (@($offNames | Where-Object { $_ -eq 'asop-hotkeys' }).Count -eq 0) "named threads: $(@($offNames | Where-Object { $_ -like 'asop-*' }) -join ', ')"
  # Phase 2c: the mining reader is off by default (no switch, no area).
  Check 'mining switch off: no asop-mining thread in game' (@($offNames | Where-Object { $_ -eq 'asop-mining' }).Count -eq 0) "named threads: $(@($offNames | Where-Object { $_ -like 'asop-*' }) -join ', ')"
  $g.lines_written = (Receive-Job -Wait $writer | Select-Object -Last 1)
  Remove-Job $writer -Force
  $writer = $null
  $g.log_bytes = (Get-Item $fakeLog).Length
  Write-Host "Fake Game.log: $($g.lines_written) lines written, $($g.log_bytes) bytes"

  Stop-Process -Id $game.Id -Force
  $game.WaitForExit()
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $ended = $false
  while ($sw.Elapsed.TotalSeconds -lt 20) {
    $names = Names $root
    if (@($names | Where-Object { $gameThreadNames -contains $_ }).Count -eq 0) { $ended = $true; break }
    Start-Sleep -Milliseconds 250
  }
  $g.exit_detected_seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
  $g.threads_after_exit = $names.Count
  $g.named_after_exit = @($names | Where-Object { $_ -like 'asop-*' })
  Check 'game exit: game threads ended' $ended "after $($g.exit_detected_seconds) s; named threads left: $($g.named_after_exit -join ', ')"
  Check 'game exit: watcher still armed' (@($names | Where-Object { $_ -eq 'asop-game-watch' }).Count -eq 1) "threads: $($g.threads_before) before game, $($g.threads_after_exit) after exit"
  $afterGame = Measure-Tree $root $seconds 'after_game_exit'
  $afterGame.tree = TreeInfo $root
  $g.after_exit = $afterGame
  Check 'after game exit: peak private WS' ($afterGame.peak_private_ws_mb -le $maxMb) "$($afterGame.peak_private_ws_mb) MB (avg $($afterGame.avg_private_ws_mb)) <= $maxMb"
  Check 'after game exit: peak private bytes' ($afterGame.peak_private_bytes_mb -le $maxMb) "$($afterGame.peak_private_bytes_mb) MB (avg $($afterGame.avg_private_bytes_mb)) <= $maxMb"
  Check 'after game exit: CPU' ($afterGame.cpu_percent_one_core -le $maxCpu) "$($afterGame.cpu_percent_one_core) % <= $maxCpu"

  # ---- Phase 4: in-game overlay switched on -------------------------------
  Write-Host "==== Overlay (switch on) ===="
  $o = [ordered]@{ budget_private_working_set_mb_max = $overlayMb }
  $result.overlay = $o
  foreach ($p in [Fp]::Tree($root)) { Stop-Process -Id $p.Pid -Force -ErrorAction SilentlyContinue }
  $app.WaitForExit(20000) | Out-Null
  Start-Sleep -Seconds 2
  [ordered]@{ schema_version = 1; theme = 'toad'; game_path = $fakeRoot; show_as_offline = $false; overlay = [ordered]@{ enabled = $true } } | ConvertTo-Json |
    Set-Content -Encoding utf8 (Join-Path $settingsDir 'settings.json')
  $app = Start-Process -FilePath $exePath -PassThru -RedirectStandardError $appStderr
  $root = [uint32]$app.Id
  Start-Sleep -Seconds 15
  if ($app.HasExited) { throw "app exited early with code $($app.ExitCode)" }
  $closedWins = @(OverlayWindows $root)
  $closedTree = TreeInfo $root
  Check 'overlay on, game closed: no overlay window' ($closedWins.Count -eq 0) "$($closedWins.Count) '$overlayTitle' window(s)"
  Check 'overlay on, game closed: no WebView2' ($closedTree.webview2 -eq 0) "$($closedTree.webview2) msedgewebview2.exe in tree"

  # A stand-in for the game's window, in its own process (not in the app's tree).
  $standInTitle = 'ASOP CI stand-in game window'
  $formScript = "Add-Type -AssemblyName System.Windows.Forms; `$f = New-Object Windows.Forms.Form; `$f.Text = '$standInTitle'; `$f.Width = 900; `$f.Height = 600; `$f.StartPosition = 'CenterScreen'; `$f.Add_Shown({ `$f.Activate() }); [Windows.Forms.Application]::Run(`$f)"
  $standIn = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile', '-Command', $formScript -PassThru
  $standInHwnd = 0
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  while ($standInHwnd -eq 0 -and $sw.Elapsed.TotalSeconds -lt 30) { Start-Sleep -Milliseconds 250; $standInHwnd = [Fp]::FindTitle($standInTitle) }
  if ($standInHwnd -ne 0) { [void][Fp]::SetForegroundWindow([IntPtr]$standInHwnd); Start-Sleep -Milliseconds 500 }
  $fgBefore = [Fp]::Foreground()
  $o.stand_in_foreground = ($standInHwnd -ne 0 -and $fgBefore[0] -eq $standInHwnd)
  Write-Host "Stand-in game window: hwnd $standInHwnd; in the foreground before the game starts: $($o.stand_in_foreground)"

  $game = Start-Process -FilePath $fakeExe -ArgumentList '-n', '900', '127.0.0.1' -PassThru -WindowStyle Hidden
  Set-Content -Encoding utf8 -Path $fakeLog -Value '<2026-12-15T20:00:00.000Z> Log started on fake game'
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $ow = $null
  $appFg = 0
  while ($sw.Elapsed.TotalSeconds -lt 45) {
    $fg = [Fp]::Foreground()
    if ($fg[1] -ne 0 -and @([Fp]::Tree($root) | Where-Object { $_.Pid -eq $fg[1] }).Count -gt 0) { $appFg++ }
    $ow = @(OverlayWindows $root | Where-Object { $_.Visible -and -not $_.Cloaked -and $_.Width -gt 0 -and $_.Height -gt 0 }) | Select-Object -First 1
    if ($ow) { break }
    Start-Sleep -Milliseconds 250
  }
  $o.appear_seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
  [void](UserWindows $root 'overlay up')
  Check 'overlay: appears when the game starts' ($null -ne $ow) "after $($o.appear_seconds) s (timeout 45 s)"
  if (-not $ow) { throw "no '$overlayTitle' window; stderr: $(Get-Content -Raw $appStderr -ErrorAction SilentlyContinue)" }
  $o.window = $ow | Select-Object Class, Title, Width, Height, ExStyle, Alpha, Layered, LayeredDrawn, UserVisible
  Check 'overlay: topmost (WS_EX_TOPMOST)' (($ow.Ex -band 0x00000008) -ne 0) "exstyle $($ow.ExStyle)"
  Check 'overlay: click-through (WS_EX_TRANSPARENT + WS_EX_LAYERED)' ((($ow.Ex -band 0x00000020) -ne 0) -and (($ow.Ex -band 0x00080000) -ne 0)) "exstyle $($ow.ExStyle)"
  Check 'overlay: never activated (WS_EX_NOACTIVATE)' (($ow.Ex -band 0x08000000) -ne 0) "exstyle $($ow.ExStyle)"
  Check 'overlay: drawn (layered attributes set, alpha > 0)' ($ow.LayeredDrawn -and $ow.UserVisible) "alpha $($ow.Alpha), $($ow.Width)x$($ow.Height)"
  for ($i = 0; $i -lt 10; $i++) {
    $fg = [Fp]::Foreground()
    if ($fg[1] -ne 0 -and @([Fp]::Tree($root) | Where-Object { $_.Pid -eq $fg[1] }).Count -gt 0) { $appFg++ }
    Start-Sleep -Seconds 1
  }
  $fgAfter = [Fp]::Foreground()
  $o.foreground_owned_by_app_samples = $appFg
  Check 'overlay: never takes the foreground' ($appFg -eq 0) "$appFg sample(s) with an app window in the foreground"
  if ($o.stand_in_foreground) {
    Check 'overlay: the game window keeps the foreground' ($fgAfter[0] -eq $standInHwnd) "foreground hwnd $($fgAfter[0]) (stand-in $standInHwnd)"
  } else {
    Write-Host "Stand-in could not be brought to the foreground by the script; foreground before $($fgBefore[0]) (pid $($fgBefore[1])), after $($fgAfter[0]) (pid $($fgAfter[1]))"
  }

  $up = Measure-Tree $root $seconds 'overlay_in_game'
  $up.tree = TreeInfo $root
  $o.up = $up
  Check 'overlay up: peak private WS' ($up.peak_private_ws_mb -le $overlayMb) "$($up.peak_private_ws_mb) MB (avg $($up.avg_private_ws_mb)) <= $overlayMb (overlay_in_game)"
  Check 'overlay up: peak private bytes' ($up.peak_private_bytes_mb -le $overlayMb) "$($up.peak_private_bytes_mb) MB (avg $($up.avg_private_bytes_mb)) <= $overlayMb (overlay_in_game)"
  Check 'overlay up: WebView2 running' ($up.tree.webview2 -gt 0) "$($up.tree.webview2) msedgewebview2.exe in tree"

  # ---- Hotkeys and the drawer (Phase 2b) ----------------------------------
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $hk = $false
  while ($sw.Elapsed.TotalSeconds -lt 20) {
    if (@(Names $root | Where-Object { $_ -eq 'asop-hotkeys' }).Count -eq 1) { $hk = $true; break }
    Start-Sleep -Milliseconds 250
  }
  $o.hotkey_thread_seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
  Check 'hotkeys: one asop-hotkeys thread while the game runs' $hk "after $($o.hotkey_thread_seconds) s; named threads: $(@(Names $root | Where-Object { $_ -like 'asop-*' }) -join ', ')"
  # The overlay window now (shown or not), or $null.
  function OverlayNow([uint32]$procId) {
    $set = [System.Collections.Generic.HashSet[uint32]]::new()
    foreach ($p in [Fp]::Tree($procId)) { [void]$set.Add($p.Pid) }
    foreach ($x in [Fp]::Windows($set)) { if ($x.Title -eq $overlayTitle) { return $x } }
    return $null
  }
  # Wait until the overlay passes $test (timeout $secs): ok, the last window seen, seconds.
  function WaitOverlay([scriptblock]$test, [int]$secs) {
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $last = $null
    $ok = $false
    while ($clock.Elapsed.TotalSeconds -lt $secs) {
      $last = OverlayNow $root
      if ($null -ne $last -and [bool](& $test $last)) { $ok = $true; break }
      Start-Sleep -Milliseconds 200
    }
    if (-not $ok) { [void](UserWindows $root 'drawer wait timed out') }
    return ,@($ok, $last, [Math]::Round($clock.Elapsed.TotalSeconds, 1))
  }
  $isOpen = { param($win) (($win.Ex -band 0x00000020) -eq 0) -and (($win.Ex -band 0x08000000) -eq 0) }
  $isClosed = { param($win) (($win.Ex -band 0x00000020) -ne 0) -and (($win.Ex -band 0x00080000) -ne 0) -and (($win.Ex -band 0x08000000) -ne 0) -and $win.LayeredDrawn -and $win.UserVisible }
  $VK_CTRL = [uint16]0x11; $VK_SHIFT = [uint16]0x10; $VK_O = [uint16]0x4F; $VK_ESC = [uint16]0x1B
  if ($standInHwnd -ne 0) { [void][Fp]::SetForegroundWindow([IntPtr]$standInHwnd); Start-Sleep -Milliseconds 500 }
  $fgBeforeDrawer = [Fp]::Foreground()
  $standInHad = ($standInHwnd -ne 0 -and $fgBeforeDrawer[0] -eq $standInHwnd)
  $sent = [Fp]::Keys([uint16[]]@($VK_CTRL, $VK_SHIFT, $VK_O))
  $r1 = WaitOverlay $isOpen 10
  $o.drawer_open = [ordered]@{ seconds = $r1[2]; exstyle = $(if ($r1[1]) { $r1[1].ExStyle } else { '' }); size = $(if ($r1[1]) { "$($r1[1].Width)x$($r1[1].Height)" } else { '' }); events_sent = $sent }
  Check 'drawer: Ctrl+Shift+O opens it (takes the mouse: no WS_EX_TRANSPARENT, no WS_EX_NOACTIVATE)' $r1[0] "after $($r1[2]) s; exstyle $($o.drawer_open.exstyle), $($o.drawer_open.size); SendInput injected $sent of 6"
  $fgOpen = [Fp]::Foreground()
  $o.drawer_open.foreground_is_app = ($fgOpen[1] -ne 0 -and @([Fp]::Tree($root) | Where-Object { $_.Pid -eq $fgOpen[1] }).Count -gt 0)
  Write-Host "Drawer open: the overlay has the foreground: $($o.drawer_open.foreground_is_app)"
  $drawerUp = Measure-Tree $root $seconds 'drawer_open'
  $drawerUp.tree = TreeInfo $root
  $o.drawer = $drawerUp
  Check 'drawer open: peak private WS' ($drawerUp.peak_private_ws_mb -le $overlayMb) "$($drawerUp.peak_private_ws_mb) MB (avg $($drawerUp.avg_private_ws_mb)) <= $overlayMb (overlay_in_game)"
  Check 'drawer open: peak private bytes' ($drawerUp.peak_private_bytes_mb -le $overlayMb) "$($drawerUp.peak_private_bytes_mb) MB (avg $($drawerUp.avg_private_bytes_mb)) <= $overlayMb (overlay_in_game)"
  $sent = [Fp]::Keys([uint16[]]@($VK_CTRL, $VK_SHIFT, $VK_O))
  $r2 = WaitOverlay $isClosed 10
  $o.drawer_closed_seconds = $r2[2]
  Check 'drawer: Ctrl+Shift+O again closes it (click-through, never activated, drawn)' $r2[0] "after $($r2[2]) s; exstyle $(if ($r2[1]) { $r2[1].ExStyle } else { 'none' }), alpha $(if ($r2[1]) { $r2[1].Alpha } else { '' })"
  Start-Sleep -Milliseconds 500
  $fgClosed = [Fp]::Foreground()
  if ($standInHad) {
    Check 'drawer: closing hands the foreground back to the game window' ($fgClosed[0] -eq $standInHwnd) "foreground hwnd $($fgClosed[0]) (stand-in $standInHwnd)"
  } else {
    Write-Host "Stand-in was not in the foreground before the drawer opened (foreground $($fgBeforeDrawer[0])); hand-back not checked"
  }
  [void][Fp]::Keys([uint16[]]@($VK_CTRL, $VK_SHIFT, $VK_O))
  $r3 = WaitOverlay $isOpen 10
  [void][Fp]::Keys([uint16[]]@($VK_ESC))
  $r4 = WaitOverlay $isClosed 10
  Check 'drawer: Escape closes it' ($r3[0] -and $r4[0]) "opened after $($r3[2]) s, closed by Escape after $($r4[2]) s"

  Stop-Process -Id $game.Id -Force
  $game.WaitForExit()
  $killClock = [System.Diagnostics.Stopwatch]::StartNew()
  $gone = $false
  while ($killClock.Elapsed.TotalSeconds -lt 30) {
    $nWin = @(OverlayWindows $root).Count
    $nWv = @([Fp]::Tree($root) | Where-Object { $_.Name -ieq 'msedgewebview2.exe' }).Count
    if ($nWin -eq 0 -and $nWv -eq 0) { $gone = $true; break }
    Start-Sleep -Milliseconds 250
  }
  $o.gone_seconds = [Math]::Round($killClock.Elapsed.TotalSeconds, 1)
  if ($app.HasExited) { throw "app exited when the overlay closed (code $($app.ExitCode))" }
  Check 'overlay: window and WebView2 gone after the game exits' $gone "after $($o.gone_seconds) s (timeout 30 s)"
  $hkGone = $false
  while ($killClock.Elapsed.TotalSeconds -lt 30) {
    if (@(Names $root | Where-Object { $_ -eq 'asop-hotkeys' }).Count -eq 0) { $hkGone = $true; break }
    Start-Sleep -Milliseconds 250
  }
  Check 'hotkeys: asop-hotkeys thread gone after the game exits' $hkGone "after $([Math]::Round($killClock.Elapsed.TotalSeconds, 1)) s; named threads: $(@(Names $root | Where-Object { $_ -like 'asop-*' }) -join ', ')"
  while ($killClock.Elapsed.TotalSeconds -lt 15) { Start-Sleep -Milliseconds 100 }
  $afterOverlay = Measure-Tree $root $seconds 'after_overlay'
  $afterOverlay.tree = TreeInfo $root
  $o.after = $afterOverlay
  Check 'after overlay: peak private WS' ($afterOverlay.peak_private_ws_mb -le $maxMb) "$($afterOverlay.peak_private_ws_mb) MB (avg $($afterOverlay.avg_private_ws_mb)) <= $maxMb"
  Check 'after overlay: peak private bytes' ($afterOverlay.peak_private_bytes_mb -le $maxMb) "$($afterOverlay.peak_private_bytes_mb) MB (avg $($afterOverlay.avg_private_bytes_mb)) <= $maxMb"
  Check 'after overlay: CPU' ($afterOverlay.cpu_percent_one_core -le $maxCpu) "$($afterOverlay.cpu_percent_one_core) % <= $maxCpu"
  Write-Host "App stderr (overlay run): $(Get-Content -Raw $appStderr -ErrorAction SilentlyContinue)"
}
catch {
  Check 'measurement ran' $false $_.Exception.Message
}
finally {
  if ($writer) { Remove-Job $writer -Force -ErrorAction SilentlyContinue }
  if ($game -and -not $game.HasExited) { Stop-Process -Id $game.Id -Force -ErrorAction SilentlyContinue }
  if ($standIn -and -not $standIn.HasExited) { Stop-Process -Id $standIn.Id -Force -ErrorAction SilentlyContinue }
  foreach ($p in [Fp]::Tree($root)) { Stop-Process -Id $p.Pid -Force -ErrorAction SilentlyContinue }
}

$result.checks = $checks
$result.pass = -not ($checks | Where-Object { -not $_.ok })
$json = $result | ConvertTo-Json -Depth 8
$json | Set-Content -Encoding utf8 $Report
Write-Host "Report written to $Report"
Write-Host $json

if ($env:GITHUB_STEP_SUMMARY) {
  $r = $result
  $md = [System.Collections.Generic.List[string]]::new()
  $md.Add('## Footprint (whole process tree)')
  $md.Add('')
  $md.Add("Budget ``tray_idle_game_closed``: private working set and private bytes <= $maxMb MB, CPU <= $maxCpu % of one core, $seconds s.")
  $md.Add('')
  $md.Add('Private WS = private working set; private bytes = committed private memory (PrivateUsage). MB, summed over the tree.')
  $md.Add('')
  $md.Add('| Phase | Private WS peak | Private WS avg | Private bytes peak | Private bytes avg | CPU % one core | Processes | WebView2 procs |')
  $md.Add('|---|---:|---:|---:|---:|---:|---:|---:|')
  $rows = [System.Collections.Generic.List[object]]::new()
  if ($r.Contains('idle')) { $rows.Add($r.idle) }
  if ($r.Contains('cycles')) { foreach ($cy in $r.cycles) { foreach ($k in 'open', 'after_close') { if ($cy.Contains($k)) { $rows.Add($cy[$k]) } } } }
  if ($r.Contains('game')) { foreach ($k in 'in_game', 'after_exit') { if ($r.game.Contains($k)) { $rows.Add($r.game[$k]) } } }
  if ($r.Contains('overlay')) { foreach ($k in 'up', 'drawer', 'after') { if ($r.overlay.Contains($k)) { $rows.Add($r.overlay[$k]) } } }
  foreach ($p in $rows) {
    $md.Add("| $($p.label) | $($p.peak_private_ws_mb) | $($p.avg_private_ws_mb) | $($p.peak_private_bytes_mb) | $($p.avg_private_bytes_mb) | $($p.cpu_percent_one_core) | $($p.max_processes) | $($p.tree.webview2) |")
  }
  $md.Add('')
  $md.Add('| Check | Result | Detail |')
  $md.Add('|---|---|---|')
  foreach ($c in $checks) { $md.Add("| $($c.name) | $(if ($c.ok) { 'PASS' } else { '**FAIL**' }) | $($c.detail) |") }
  $md.Add('')
  $md.Add("Overall: **$(if ($r.pass) { 'PASS' } else { 'FAIL' })**. Exe size $($r.exe_size_mb) MB. $($r.cycles_planned) open/close cycles. The 'open_N' rows are 3 s samples with the window up and are not held to the tray budget. 'in_game' (fake game, Game.log growing 50 lines/s, overlay switched off) is held to CPU <= $GameCpuMax % and <= $GameMbMax MB; 'after_game_exit' to the tray budget. 'overlay_in_game' (overlay switched on, window up) and 'drawer_open' (drawer opened by Ctrl+Shift+O) are held to <= $overlayMb MB (``overlay_in_game``); 'after_overlay' to the tray budget.")
  $md -join "`n" | Add-Content -Encoding utf8 $env:GITHUB_STEP_SUMMARY
}

if (-not $result.pass) { Write-Host 'Footprint check FAILED'; exit 1 }
Write-Host 'Footprint check passed'
