<#
.SYNOPSIS
  AUDIT PROBE (temporary): opens and closes the main window -Cycles times and
  records, after each close, the tray process's memory, handles, threads,
  GDI/USER objects, loaded modules, heaps and committed private memory by
  allocation base, so growth can be told from a plateau and located.
  Writes a CSV and a Markdown table (step summary).
#>
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [int]$Cycles = 50,
  [int]$SettleSeconds = 10,
  [int]$OpenHoldSeconds = 3,
  [string]$Label = 'baseline',
  [string]$Csv = 'window-cycles.csv',
  [string]$Details = 'window-cycles-details.txt'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class Wc {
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
  struct MBI { public IntPtr BaseAddress; public IntPtr AllocationBase; public uint AllocationProtect; public ushort PartitionId; public IntPtr RegionSize; public uint State; public uint Protect; public uint Type; }
  [StructLayout(LayoutKind.Sequential)]
  struct HEAPLIST32 { public UIntPtr dwSize; public uint th32ProcessID; public UIntPtr th32HeapID; public uint dwFlags; }
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  delegate bool EnumProc(IntPtr h, IntPtr l);

  [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateToolhelp32Snapshot(uint f, uint p);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr s, ref PROCESSENTRY32W e);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr s, ref PROCESSENTRY32W e);
  [DllImport("kernel32.dll")] static extern bool Heap32ListFirst(IntPtr s, ref HEAPLIST32 e);
  [DllImport("kernel32.dll")] static extern bool Heap32ListNext(IntPtr s, ref HEAPLIST32 e);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint a, bool i, uint pid);
  [DllImport("kernel32.dll")] static extern bool GetProcessHandleCount(IntPtr h, out uint n);
  [DllImport("kernel32.dll")] static extern UIntPtr VirtualQueryEx(IntPtr h, IntPtr a, out MBI m, UIntPtr len);
  [DllImport("psapi.dll")] static extern bool GetProcessMemoryInfo(IntPtr h, ref PMC_EX2 m, uint cb);
  [DllImport("user32.dll")] static extern uint GetGuiResources(IntPtr h, uint flags);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);

  public class Proc { public uint Pid; public uint Parent; public string Name; public uint Threads; }
  public static List<Proc> All() {
    var list = new List<Proc>();
    IntPtr s = CreateToolhelp32Snapshot(2, 0);
    var e = new PROCESSENTRY32W(); e.dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32W));
    if (Process32FirstW(s, ref e)) { do { list.Add(new Proc { Pid = e.th32ProcessID, Parent = e.th32ParentProcessID, Name = e.szExeFile, Threads = e.cntThreads }); } while (Process32NextW(s, ref e)); }
    CloseHandle(s);
    return list;
  }
  public static List<Proc> Tree(uint root) {
    var all = All(); var outp = new List<Proc>(); var seen = new HashSet<uint>(); var q = new Queue<uint>();
    foreach (var p in all) if (p.Pid == root) { outp.Add(p); seen.Add(root); q.Enqueue(root); }
    while (q.Count > 0) { uint cur = q.Dequeue(); foreach (var p in all) if (p.Parent == cur && p.Pid != cur && seen.Add(p.Pid)) { outp.Add(p); q.Enqueue(p.Pid); } }
    return outp;
  }
  // [privateBytes, privateWS, handles, gdi, user]
  public static long[] Sample(uint pid) {
    IntPtr h = OpenProcess(0x1000 | 0x0400, false, pid);
    if (h == IntPtr.Zero) return new long[] { -1, -1, -1, -1, -1 };
    try {
      var m = new PMC_EX2(); m.cb = (uint)Marshal.SizeOf(typeof(PMC_EX2));
      GetProcessMemoryInfo(h, ref m, m.cb);
      uint n; GetProcessHandleCount(h, out n);
      return new long[] { (long)m.PrivateUsage.ToUInt64(), (long)m.PrivateWorkingSetSize.ToUInt64(), n, GetGuiResources(h, 0), GetGuiResources(h, 1) };
    } finally { CloseHandle(h); }
  }
  public static List<ulong> Heaps(uint pid) {
    var res = new List<ulong>();
    IntPtr s = CreateToolhelp32Snapshot(1, pid); // TH32CS_SNAPHEAPLIST
    if (s == new IntPtr(-1)) return res;
    var e = new HEAPLIST32(); e.dwSize = (UIntPtr)Marshal.SizeOf(typeof(HEAPLIST32));
    if (Heap32ListFirst(s, ref e)) { do { res.Add(e.th32HeapID.ToUInt64()); } while (Heap32ListNext(s, ref e)); }
    CloseHandle(s);
    return res;
  }
  // Committed private bytes per allocation base, and region count.
  public static Dictionary<ulong, long> PrivateCommit(uint pid, out int regions) {
    var map = new Dictionary<ulong, long>(); regions = 0;
    IntPtr h = OpenProcess(0x0400, false, pid);
    if (h == IntPtr.Zero) return map;
    try {
      ulong addr = 0; MBI m; var sz = (UIntPtr)Marshal.SizeOf(typeof(MBI));
      while (addr < 0x7FFFFFFFFFFFUL) {
        if (VirtualQueryEx(h, new IntPtr((long)addr), out m, sz) == UIntPtr.Zero) break;
        ulong rs = (ulong)m.RegionSize.ToInt64();
        if (m.State == 0x1000 && m.Type == 0x20000) {
          ulong b = (ulong)m.AllocationBase.ToInt64(); long v; map.TryGetValue(b, out v); map[b] = v + (long)rs; regions++;
        }
        addr = (ulong)m.BaseAddress.ToInt64() + rs;
        if (rs == 0) break;
      }
    } finally { CloseHandle(h); }
    return map;
  }
  public static List<long> MainWindows(HashSet<uint> pids, string title) {
    var res = new List<long>();
    EnumWindows((h, l) => {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (!pids.Contains(pid) || !IsWindowVisible(h)) return true;
      var t = new StringBuilder(256); GetWindowTextW(h, t, 256);
      if (t.ToString() == title) res.Add(h.ToInt64());
      return true;
    }, IntPtr.Zero);
    return res;
  }
}
'@

$MB = 1048576.0
$exePath = (Resolve-Path $Exe).Path
$exeName = [IO.Path]::GetFileNameWithoutExtension($exePath)
Get-Process -Name $exeName -ErrorAction SilentlyContinue | Stop-Process -Force
$app = Start-Process -FilePath $exePath -PassThru
$root = [uint32]$app.Id
Start-Sleep -Seconds 10

function Snap([int]$cycle) {
  $tree = [Wc]::Tree($root)
  $s = [Wc]::Sample($root)
  $sumPb = 0L; $sumWs = 0L
  foreach ($p in $tree) { $x = [Wc]::Sample($p.Pid); if ($x[0] -ge 0) { $sumPb += $x[0]; $sumWs += $x[1] } }
  $rootProc = $tree | Where-Object { $_.Pid -eq $root }
  $gp = Get-Process -Id $root
  $heaps = [Wc]::Heaps($root)
  $regions = 0
  $commit = [Wc]::PrivateCommit($root, [ref]$regions)
  $heapSet = [System.Collections.Generic.HashSet[uint64]]::new(); foreach ($hh in $heaps) { [void]$heapSet.Add($hh) }
  $heapCommit = 0L; $other = 0L
  foreach ($k in $commit.Keys) { if ($heapSet.Contains($k)) { $heapCommit += $commit[$k] } else { $other += $commit[$k] } }
  [pscustomobject]@{
    cycle = $cycle
    tree_procs = $tree.Count
    tree_private_bytes_mb = [Math]::Round($sumPb / $MB, 3)
    tree_private_ws_mb = [Math]::Round($sumWs / $MB, 3)
    root_private_bytes_mb = [Math]::Round($s[0] / $MB, 3)
    root_private_ws_mb = [Math]::Round($s[1] / $MB, 3)
    root_handles = $s[2]
    root_threads = $rootProc.Threads
    tree_threads = ($tree | Measure-Object -Property Threads -Sum).Sum
    gdi = $s[3]
    user = $s[4]
    modules = @($gp.Modules).Count
    heaps = $heaps.Count
    heap_commit_mb = [Math]::Round($heapCommit / $MB, 3)
    other_private_commit_mb = [Math]::Round($other / $MB, 3)
    private_regions = $regions
    alloc_bases = $commit.Count
    _commit = $commit
    _modules = @($gp.Modules | ForEach-Object { $_.ModuleName })
    _heaps = $heaps
  }
}

$rows = [System.Collections.Generic.List[object]]::new()
$rows.Add((Snap 0))
Write-Host "cycle 0 (idle, before any window): $($rows[0] | Select-Object * -ExcludeProperty _* | ConvertTo-Json -Compress)"
for ($c = 1; $c -le $Cycles; $c++) {
  $second = Start-Process -FilePath $exePath -ArgumentList '--open-window' -PassThru
  [void]$second.WaitForExit(15000)
  $sw = [Diagnostics.Stopwatch]::StartNew(); $prev = -1; $stable = 0; $hwnds = @()
  while ($sw.Elapsed.TotalSeconds -lt 120) {
    $t = [Wc]::Tree($root); $pids = [System.Collections.Generic.HashSet[uint32]]::new(); foreach ($p in $t) { [void]$pids.Add($p.Pid) }
    $hwnds = @([Wc]::MainWindows($pids, 'ASOP Player'))
    $nWv = @($t | Where-Object { $_.Name -ieq 'msedgewebview2.exe' }).Count
    if ($hwnds.Count -eq 1 -and $nWv -gt 0 -and $nWv -eq $prev) { $stable++ } else { $stable = 0 }
    $prev = $nWv
    if ($stable -ge 4) { break }
    Start-Sleep -Seconds 1
  }
  if ($hwnds.Count -ne 1) { throw "cycle ${c}: main window did not open" }
  Start-Sleep -Seconds $OpenHoldSeconds
  $openTree = @([Wc]::Tree($root)).Count
  foreach ($w in $hwnds) { [void][Wc]::PostMessageW([IntPtr]$w, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) }
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalSeconds -lt 30) {
    if ($app.HasExited) { throw "app exited on close" }
    if (@([Wc]::Tree($root)).Count -eq 1) { break }
    Start-Sleep -Milliseconds 250
  }
  Start-Sleep -Seconds $SettleSeconds
  $r = Snap $c
  $r | Add-Member -NotePropertyName open_tree_procs -NotePropertyValue $openTree
  $rows.Add($r)
  Write-Host ("cycle {0,2}: tree PB {1,7} MB, WS {2,6}; root PB {3,7}, handles {4}, threads {5}, gdi {6}, user {7}, modules {8}, heaps {9}, heapCommit {10}, otherCommit {11}, bases {12}" -f $c, $r.tree_private_bytes_mb, $r.tree_private_ws_mb, $r.root_private_bytes_mb, $r.root_handles, $r.root_threads, $r.gdi, $r.user, $r.modules, $r.heaps, $r.heap_commit_mb, $r.other_private_commit_mb, $r.alloc_bases)
}

$cols = 'cycle', 'tree_procs', 'tree_private_bytes_mb', 'tree_private_ws_mb', 'root_private_bytes_mb', 'root_private_ws_mb', 'root_handles', 'root_threads', 'tree_threads', 'gdi', 'user', 'modules', 'heaps', 'heap_commit_mb', 'other_private_commit_mb', 'private_regions', 'alloc_bases'
$rows | Select-Object $cols | Export-Csv -NoTypeInformation -Path $Csv

# Where did committed private memory grow (cycle 1 -> last, and 10 -> last)?
$d = [System.Collections.Generic.List[string]]::new()
function Diff($a, $b, [string]$name) {
  $d.Add("== Committed private memory by allocation base: $name ==")
  $heapSet = [System.Collections.Generic.HashSet[uint64]]::new(); foreach ($hh in $b._heaps) { [void]$heapSet.Add($hh) }
  $keys = [System.Collections.Generic.HashSet[uint64]]::new(); foreach ($k in $a._commit.Keys) { [void]$keys.Add($k) }; foreach ($k in $b._commit.Keys) { [void]$keys.Add($k) }
  $ch = foreach ($k in $keys) {
    $x = if ($a._commit.ContainsKey($k)) { $a._commit[$k] } else { 0 }
    $y = if ($b._commit.ContainsKey($k)) { $b._commit[$k] } else { 0 }
    if ($x -ne $y) { [pscustomobject]@{ base = ('0x{0:X}' -f $k); before_kb = [Math]::Round($x / 1024); after_kb = [Math]::Round($y / 1024); delta_kb = [Math]::Round(($y - $x) / 1024); heap = $heapSet.Contains($k) } }
  }
  $ch = @($ch)
  $new = @($ch | Where-Object { $_.before_kb -eq 0 }); $gone = @($ch | Where-Object { $_.after_kb -eq 0 })
  $d.Add("changed bases: $($ch.Count); new: $($new.Count) (+$(($new | Measure-Object delta_kb -Sum).Sum) KB); gone: $($gone.Count) ($(($gone | Measure-Object delta_kb -Sum).Sum) KB); net $(($ch | Measure-Object delta_kb -Sum).Sum) KB")
  $d.Add(($ch | Sort-Object delta_kb -Descending | Select-Object -First 25 | Format-Table -AutoSize | Out-String -Width 200))
  $ma = [System.Collections.Generic.HashSet[string]]::new([string[]]$a._modules); $mb = [System.Collections.Generic.HashSet[string]]::new([string[]]$b._modules)
  $d.Add("modules added: $((@($b._modules | Where-Object { -not $ma.Contains($_) })) -join ', ')")
  $d.Add("modules removed: $((@($a._modules | Where-Object { -not $mb.Contains($_) })) -join ', ')")
  $d.Add("heaps: $($a._heaps.Count) -> $($b._heaps.Count)")
}
Diff $rows[0] $rows[$rows.Count - 1] "idle(0) -> cycle $Cycles"
Diff $rows[1] $rows[$rows.Count - 1] "cycle 1 -> cycle $Cycles"
if ($rows.Count -gt 21) { Diff $rows[20] $rows[$rows.Count - 1] "cycle 20 -> cycle $Cycles" }
$d.Add("modules at end: $($rows[$rows.Count - 1]._modules -join ', ')")
$d | Set-Content -Encoding utf8 $Details
$d | ForEach-Object { Write-Host $_ }

Stop-Process -Id $root -Force -ErrorAction SilentlyContinue

if ($env:GITHUB_STEP_SUMMARY) {
  $md = [System.Collections.Generic.List[string]]::new()
  $md.Add("## Window open/close cycles: $Label ($Cycles cycles, sampled $SettleSeconds s after the WebView2 processes were gone)")
  $md.Add('')
  $md.Add('| ' + ($cols -join ' | ') + ' |')
  $md.Add('|' + (($cols | ForEach-Object { '---:' }) -join '|') + '|')
  foreach ($r in $rows) { $md.Add('| ' + (($cols | ForEach-Object { $r.$_ }) -join ' | ') + ' |') }
  $md.Add('')
  $md.Add('```')
  foreach ($l in $d) { $md.Add($l) }
  $md.Add('```')
  $md -join "`n" | Add-Content -Encoding utf8 $env:GITHUB_STEP_SUMMARY
}
