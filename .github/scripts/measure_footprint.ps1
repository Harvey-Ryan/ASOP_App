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
                  every top-level window is listed in the log either way). Sample every 1 s
                  for budget.measure_seconds (60 s): private working set
                  (sum over tree) and CPU time (sum over tree).
    2. open       Start the exe again with --open-window. Single instance:
                  that second process must exit and the running instance opens
                  its main window. Wait 10 s. Assert the window is visible and
                  WebView2 children exist (positive control for the detectors).
    3. close      Post WM_CLOSE to the main window (same as clicking X).
                  Wait 15 s. Assert the window is gone and NO WebView2
                  process is left in the tree. Sample again for 60 s and hold
                  that window to the same budget.

  Metrics:
    private working set  PROCESS_MEMORY_COUNTERS_EX2.PrivateWorkingSetSize
                         (same figure as Task Manager "Memory (private working
                         set)"), MB = bytes / 1048576. One cross-check against
                         the WMI perf counter WorkingSetPrivate is reported.
    CPU % of one core    (kernel + user CPU time used by the tree during the
                         window) / wall time * 100. Time of a process that
                         exits mid-window after its last sample is not counted.

  The --open-window flag is part of the app (src-tauri/src/main.rs); it does
  nothing the tray "Open" menu item cannot do.

.PARAMETER Exe     Path to the release exe.
.PARAMETER Budget  Path to budget.json.
.PARAMETER Report  Path of the JSON report to write.
#>
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [string]$Budget = 'budget.json',
  [string]$Report = 'footprint-report.json'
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

  public class Proc { public uint Pid; public uint Parent; public string Name; public uint Threads; }
  public class Win { public long Hwnd; public uint Pid; public string Class; public string Title; public bool Visible; public bool Cloaked; public int Width; public int Height; public string ExStyle; public bool Layered; public bool LayeredDrawn; public bool UserVisible; }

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

  // [private working set bytes, cpu 100ns units]; -1 if the process is gone.
  public static long[] Sample(uint pid) {
    IntPtr h = OpenProcess(0x1000, false, pid); // PROCESS_QUERY_LIMITED_INFORMATION
    if (h == IntPtr.Zero) return new long[] { -1, -1 };
    try {
      var m = new PMC_EX2(); m.cb = (uint)Marshal.SizeOf(typeof(PMC_EX2));
      long c, x, k, u;
      if (!GetProcessMemoryInfo(h, ref m, m.cb) || !GetProcessTimes(h, out c, out x, out k, out u)) return new long[] { -1, -1 };
      return new long[] { (long)m.PrivateWorkingSetSize.ToUInt64(), k + u };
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
      w.Layered = (ex & 0x00080000) != 0; // WS_EX_LAYERED
      // A layered window is only drawn once it has layered attributes (or an
      // UpdateLayeredWindow bitmap, which this check cannot see). Message-only
      // helper windows (tao event loop, tray, single-instance) are layered,
      // never given attributes, and so never drawn.
      uint key = 0, flags = 0; byte alpha = 0;
      bool attrs = w.Layered && GetLayeredWindowAttributes(h, out key, out alpha, out flags);
      w.LayeredDrawn = !w.Layered || (attrs && !(((flags & 2) != 0) && alpha == 0));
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
  $maxProcs = 0
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  for ($i = 0; $i -le $secs; $i++) {
    $target = $i * 1000
    while ($sw.ElapsedMilliseconds -lt $target) { Start-Sleep -Milliseconds 20 }
    $tree = [Fp]::Tree($root)
    if ($tree.Count -eq 0) { throw "process tree of $root is gone during '$label'" }
    $maxProcs = [Math]::Max($maxProcs, $tree.Count)
    $sum = 0L
    foreach ($p in $tree) {
      $s = [Fp]::Sample($p.Pid)
      if ($s[0] -lt 0) { continue }
      $sum += $s[0]
      if (-not $base.ContainsKey($p.Pid)) { $base[$p.Pid] = $(if ($first) { $s[1] } else { 0L }) }
      $last[$p.Pid] = $s[1]
    }
    $first = $false
    $mem.Add($sum / $MB)
  }
  $wall = $sw.Elapsed.TotalSeconds
  $cpu100ns = 0L
  foreach ($k in $last.Keys) { $cpu100ns += ($last[$k] - $base[$k]) }
  $cpuPct = ($cpu100ns / 1e7) / $wall * 100.0
  $stats = $mem | Measure-Object -Average -Maximum -Minimum
  [ordered]@{
    label = $label
    seconds = [Math]::Round($wall, 1)
    samples = $mem.Count
    peak_private_ws_mb = [Math]::Round($stats.Maximum, 2)
    avg_private_ws_mb = [Math]::Round($stats.Average, 2)
    min_private_ws_mb = [Math]::Round($stats.Minimum, 2)
    cpu_seconds = [Math]::Round($cpu100ns / 1e7, 4)
    cpu_percent_one_core = [Math]::Round($cpuPct, 4)
    max_processes = $maxProcs
  }
}

$exePath = (Resolve-Path $Exe).Path
Write-Host "Exe: $exePath ($([Math]::Round((Get-Item $exePath).Length / $MB, 2)) MB on disk)"
Write-Host "Budget: private WS <= $maxMb MB, CPU <= $maxCpu % of one core, over $seconds s"

$result = [ordered]@{
  budget = [ordered]@{ private_working_set_mb_max = $maxMb; cpu_percent_one_core_max = $maxCpu; measure_seconds = $seconds }
  exe_size_mb = [Math]::Round((Get-Item $exePath).Length / $MB, 2)
  runner = [ordered]@{ os = [System.Environment]::OSVersion.VersionString; cpus = [System.Environment]::ProcessorCount }
}

$app = Start-Process -FilePath $exePath -PassThru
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
  # Cross-check our private working set against the WMI perf counter for the root.
  $wmi = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$root"
  $ours = [Fp]::Sample($root)[0]
  $idle.crosscheck_root_mb = [ordered]@{ psapi = [Math]::Round($ours / $MB, 2); wmi_counter = [Math]::Round([double]$wmi.WorkingSetPrivate / $MB, 2) }
  $result.idle = $idle
  Check 'idle: peak private WS' ($idle.peak_private_ws_mb -le $maxMb) "$($idle.peak_private_ws_mb) MB (avg $($idle.avg_private_ws_mb)) <= $maxMb"
  Check 'idle: CPU' ($idle.cpu_percent_one_core -le $maxCpu) "$($idle.cpu_percent_one_core) % <= $maxCpu"

  # ---- Phase 2: open the main window via a second instance ---------------
  $second = Start-Process -FilePath $exePath -ArgumentList '--open-window' -PassThru
  $exitedInTime = $second.WaitForExit(15000)
  Check 'single instance: second process exits' $exitedInTime "second instance pid $($second.Id) exited=$exitedInTime"
  $instances = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($exePath)) -ErrorAction SilentlyContinue)
  Check 'single instance: one app process' ($instances.Count -eq 1) "$($instances.Count) running"
  Start-Sleep -Seconds 10
  $wins = @(UserWindows $root 'open')
  $main = @($wins | Where-Object { $_.UserVisible -and $_.Title -eq 'ASOP Player' })
  $openTree = TreeInfo $root
  $openSample = Measure-Tree $root 3 'open'
  $openSample.tree = $openTree
  $openSample.visible_windows = @($wins | Where-Object { $_.UserVisible } | Select-Object Class, Title, Width, Height)
  $result.open = $openSample
  Check 'open: main window visible' ($main.Count -eq 1) "$($main.Count) visible 'ASOP Player' window(s)"
  Check 'open: WebView2 running' ($openTree.webview2 -gt 0) "$($openTree.webview2) msedgewebview2.exe in tree"

  # ---- Phase 3: close it (WM_CLOSE, like the X button) -------------------
  foreach ($w in $main) { [void][Fp]::PostMessageW([IntPtr]$w.Hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) }
  Start-Sleep -Seconds 15
  if ($app.HasExited) { throw "app exited when its window closed (code $($app.ExitCode)); it must stay in the tray" }
  Check 'close: app still running in tray' (-not $app.HasExited) "pid $root alive"
  $wins = @(UserWindows $root 'after close')
  $visible = @($wins | Where-Object { $_.UserVisible })
  Check 'close: no visible window' ($visible.Count -eq 0) "$($visible.Count) user-visible"
  $closeTree = TreeInfo $root
  Check 'close: WebView2 processes gone' ($closeTree.webview2 -eq 0) "$($closeTree.webview2) msedgewebview2.exe left in tree"
  $after = Measure-Tree $root $seconds 'after_close'
  $after.tree = $closeTree
  $result.after_close = $after
  Check 'close: peak private WS' ($after.peak_private_ws_mb -le $maxMb) "$($after.peak_private_ws_mb) MB (avg $($after.avg_private_ws_mb)) <= $maxMb"
  Check 'close: CPU' ($after.cpu_percent_one_core -le $maxCpu) "$($after.cpu_percent_one_core) % <= $maxCpu"
}
catch {
  Check 'measurement ran' $false $_.Exception.Message
}
finally {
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
  $md.Add("Budget ``tray_idle_game_closed``: private working set <= $maxMb MB, CPU <= $maxCpu % of one core, $seconds s.")
  $md.Add('')
  $md.Add('| Phase | Peak MB | Avg MB | CPU % one core | Processes | WebView2 procs |')
  $md.Add('|---|---:|---:|---:|---:|---:|')
  foreach ($k in 'idle', 'open', 'after_close') {
    if ($r.Contains($k)) {
      $p = $r[$k]
      $md.Add("| $k | $($p.peak_private_ws_mb) | $($p.avg_private_ws_mb) | $($p.cpu_percent_one_core) | $($p.max_processes) | $($p.tree.webview2) |")
    }
  }
  $md.Add('')
  $md.Add('| Check | Result | Detail |')
  $md.Add('|---|---|---|')
  foreach ($c in $checks) { $md.Add("| $($c.name) | $(if ($c.ok) { 'PASS' } else { '**FAIL**' }) | $($c.detail) |") }
  $md.Add('')
  $md.Add("Overall: **$(if ($r.pass) { 'PASS' } else { 'FAIL' })**. Exe size $($r.exe_size_mb) MB. The 'open' row is a 3 s sample with the window up and is not held to the tray budget.")
  $md -join "`n" | Add-Content -Encoding utf8 $env:GITHUB_STEP_SUMMARY
}

if (-not $result.pass) { Write-Host 'Footprint check FAILED'; exit 1 }
Write-Host 'Footprint check passed'
