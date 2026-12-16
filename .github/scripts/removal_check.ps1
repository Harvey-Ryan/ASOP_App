# Proof for "Remove from this PC" / --remove-data (core `cleanup`).
#
# Plants every trace the app leaves on a PC (settings folder, WebView2
# folder, a stored credential, the two notification registry keys), then:
#   A. no instance running: `asop-player.exe --remove-data` must remove all of
#      it, exit 0, and leave a neighbouring folder alone;
#   B. an instance running with its window open (WebView2 holding its
#      folder): a second `--remove-data` is handed to it, and it must remove
#      all of it and quit on its own.
# The planted credential is not a token, so nothing is sent to ASOP.
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$exePath = (Resolve-Path $Exe).Path
$id = 'com.asop.player'
$config = Join-Path $env:APPDATA $id
$local = Join-Path $env:LOCALAPPDATA $id
$neighbour = Join-Path $env:APPDATA "$id.keep"
$target = 'com.asop.player/asop.f919.org/desktop-token'
$keys = @(
  'HKCU:\Software\Classes\AppUserModelId\ASOP.Player',
  'HKCU:\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\ASOP.Player'
)
$failed = 0

function Check([string]$name, [bool]$ok) {
  if ($ok) { "[PASS] $name" } else { "[FAIL] $name"; $script:failed++ }
}

# cmdkey's header line names the target even when nothing is stored, so look
# for the credential's own "Target:" line.
function Has-Credential {
  $out = @(& cmdkey.exe "/list:$target")
  [bool]($out | Where-Object { $_ -match '^\s*Target:' -and $_ -match [regex]::Escape($target) })
}

function Plant-Files {
  New-Item -ItemType Directory -Force -Path $config, (Join-Path $local 'EBWebView\Default') | Out-Null
  Set-Content -Path (Join-Path $config 'settings.json') -Value '{"schema_version":1,"theme":"drake"}'
  Set-Content -Path (Join-Path $config 'settings.json.corrupt') -Value 'x'
  Set-Content -Path (Join-Path $local 'EBWebView\Default\planted') -Value 'x'
}

function Plant-Rest {
  & cmdkey.exe "/generic:$target" '/user:ci' '/pass:not-a-token' | Out-Null
  foreach ($k in $keys) { New-Item -Force -Path $k | Out-Null }
  Set-ItemProperty -Path $keys[0] -Name DisplayName -Value 'ASOP Player'
}

function Check-Gone([string]$label) {
  Check "${label}: settings folder removed" (-not (Test-Path $config))
  Check "${label}: WebView2 folder removed" (-not (Test-Path $local))
  Check "${label}: stored credential removed" (-not (Has-Credential))
  foreach ($k in $keys) { Check "${label}: registry key removed ($($k.Split('\')[-1]) under $($k.Split('\')[-2]))" (-not (Test-Path $k)) }
  Check "${label}: neighbouring folder untouched" (Test-Path (Join-Path $neighbour 'keep.txt'))
}

Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue | ForEach-Object { & taskkill.exe /PID $_.Id /T /F | Out-Null }
New-Item -ItemType Directory -Force -Path $neighbour | Out-Null
Set-Content -Path (Join-Path $neighbour 'keep.txt') -Value 'keep'

# ── A: no instance running ─────────────────────────────────────────────────
Plant-Files
Plant-Rest
Check 'A: traces planted' ((Test-Path $config) -and (Test-Path $local) -and (Has-Credential) -and (Test-Path $keys[0]) -and (Test-Path $keys[1]))
$errA = Join-Path $env:RUNNER_TEMP 'remove-a.txt'
$p = Start-Process -FilePath $exePath -ArgumentList '--remove-data' -PassThru -RedirectStandardError $errA
$done = $p.WaitForExit(60000)
Check 'A: --remove-data exits within 60 s' $done
if ($done) { Check "A: exit code 0 (was $($p.ExitCode))" ($p.ExitCode -eq 0) }
Check 'A: no instance left running' (-not (Get-Process -Name 'asop-player' -ErrorAction SilentlyContinue))
Check 'A: no tray app started' (-not ((Get-Content $errA -Raw -ErrorAction SilentlyContinue) -match 'game folder'))
"A: app said: $((Get-Content $errA -ErrorAction SilentlyContinue) -join ' | ')"
Check-Gone 'A'

# ── B: running instance, window open ───────────────────────────────────────
Plant-Files
$errB = Join-Path $env:RUNNER_TEMP 'remove-b.txt'
$app = Start-Process -FilePath $exePath -ArgumentList '--open-window' -PassThru -RedirectStandardError $errB
$deadline = (Get-Date).AddSeconds(60)
while ((Get-Date) -lt $deadline -and -not (Get-Process -Name 'msedgewebview2' -ErrorAction SilentlyContinue)) { Start-Sleep -Milliseconds 500 }
Start-Sleep -Seconds 5 # let WebView2 settle into its folder
$held = [bool](Get-Process -Name 'msedgewebview2' -ErrorAction SilentlyContinue)
Check 'B: window open (WebView2 running)' $held
Check 'B: WebView2 is using the app folder' (Test-Path (Join-Path $local 'EBWebView'))
Plant-Rest # after start: the running app reads the planted credential only when removing
$second = Start-Process -FilePath $exePath -ArgumentList '--remove-data' -PassThru
Check 'B: second start hands over and exits within 15 s' ($second.WaitForExit(15000))
$quit = $app.WaitForExit(60000)
Check 'B: running app quits on its own within 60 s' $quit
if (-not $quit) { & taskkill.exe /PID $app.Id /T /F | Out-Null }
"B: app said: $((Get-Content $errB -ErrorAction SilentlyContinue) -join ' | ')"
Check 'B: app reported nothing left' ((Get-Content $errB -Raw -ErrorAction SilentlyContinue) -match 'remove: done, nothing left')
Check-Gone 'B'

Remove-Item -Recurse -Force $neighbour -ErrorAction SilentlyContinue
if ($failed) { throw "$failed removal check(s) failed" }
'Removal checks: all passed'
