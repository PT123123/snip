# snip 真跑门（不点 UI、不看像素）
# 临时 APPDATA 起一个新实例，走信箱 CLI 的 show/hide，逐步打印「该进程每个顶层窗口的可见性」。
# 钉住三件事：
#   1. show 之后面板可见，并且 4s、8s 后仍然可见 —— 失焦看门狗不能把刚打开的面板自己收掉；
#   2. hide 之后那块面板的 HWND 从可见集合里消失 —— 收起走的是新的 hide()（先 invoke_close_menus 再 hide）；
#   3. 全程进程活着、WER 没有 snip 崩溃事件。
# 两个坑：
#   - staysOpen=False 常常不是回归：hide_on_blur 默认开着，别的应用在这 8 秒里抢走前台，
#     看门狗就按设计把面板收了。判红前先读每行末尾的 FG=pid 是不是 snip 自己。
#   - 这道门走的是单实例交接：它起来的实例会让本机原常驻实例退场，脚本 finally 又把自己的
#     杀掉，所以跑完这台机器就没有 snip 在跑了。发版链要先跑门、后装机起 exe。
#   - 门第 1 条红不一定是回归：本机有常驻抢前台的应用时，加 -NoBlur 换成 hide_on_blur=false 的夹具，
  #     单钉第 2、3 条（show/hide/reopen 通路 + 不崩），把「谁抢前台」和「功能坏了」分开。
# 用法：powershell -NoProfile -ExecutionPolicy Bypass -File tools\live_smoke.ps1 [-NoBlur]
param([switch]$NoBlur)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot '..\target\release\snip.exe'
if (-not (Test-Path $exe)) { throw "没有 $exe，先 cargo build --release" }

$smoke = Join-Path $env:TEMP 'snip-live-smoke'
if (Test-Path $smoke) { Remove-Item -Recurse -Force $smoke }
New-Item -ItemType Directory -Force -Path (Join-Path $smoke 'snip') | Out-Null
$fixture = '{"enabled":true,"conf":{"cli_control":true}}'
if ($NoBlur) { $fixture = '{"enabled":true,"conf":{"cli_control":true,"hide_on_blur":false}}' }
[System.IO.File]::WriteAllText((Join-Path $smoke 'snip\settings.json'), $fixture)
$env:APPDATA = $smoke

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class Win3 {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumThreadWindows(int tid, EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern int GetWindowThreadProcessId(IntPtr h, out int pid);
  // 枚举放在 C# 侧：PowerShell 脚本块当回调委托跨不过 P/Invoke 的封送，title/class 读回来是空的。
  public static List<string> Snap(int procId) {
    var res = new List<string>();
    foreach (System.Diagnostics.ProcessThread t in System.Diagnostics.Process.GetProcessById(procId).Threads) {
      EnumThreadWindows(t.Id, (h, l) => { res.Add(h + ":" + IsWindowVisible(h)); return true; }, IntPtr.Zero);
    }
    var fg = GetForegroundWindow(); int fp = 0; GetWindowThreadProcessId(fg, out fp);
    res.Add("FG=pid" + fp);
    return res;
  }
}
'@ | Out-Null

$cbSave = Get-Clipboard -Raw
$p = $null

function Get-VisibleHandles([int]$procId) {
  $s = [Win3]::Snap($procId)
  [Console]::WriteLine(("{0} :: {1}" -f $script:tag, ($s -join ' ')))
  [string[]]@($s | Where-Object { $_ -match '^\d+:True$' } | ForEach-Object { ($_ -split ':')[0] })
}

try {
  $p = Start-Process -FilePath $exe -PassThru
  Start-Sleep -Seconds 4

  $script:tag = 'idle'
  $idle = @(Get-VisibleHandles $p.Id)
  & $exe show | Out-Null
  Start-Sleep -Seconds 2
  $script:tag = 'show+2s'
  $shown = @(Get-VisibleHandles $p.Id)
  $panel = @($shown | Where-Object { $idle -notcontains $_ })
  Start-Sleep -Seconds 2
  $script:tag = 'show+4s'
  $held4 = @(Get-VisibleHandles $p.Id)
  Start-Sleep -Seconds 4
  $script:tag = 'show+8s'
  $held8 = @(Get-VisibleHandles $p.Id)
  & $exe hide | Out-Null
  Start-Sleep -Seconds 3
  $script:tag = 'hide+3s'
  $afterHide = @(Get-VisibleHandles $p.Id)
  & $exe show | Out-Null
  Start-Sleep -Seconds 2
  $script:tag = 'reshow+2s'
  $reshown = @(Get-VisibleHandles $p.Id)

  $staysOpen = ($panel.Count -ge 1) -and ($held4 -contains $panel[0]) -and ($held8 -contains $panel[0])
  $closedByHide = ($panel.Count -ge 1) -and (-not ($afterHide -contains $panel[0]))
  $reopens = ($panel.Count -ge 1) -and ($reshown -contains $panel[0])

  $hist = Join-Path $smoke 'snip\history.json'
  $wer = @(Get-WinEvent -FilterHashtable @{LogName='Application'; ProviderName='Windows Error Reporting'; StartTime=(Get-Date).AddMinutes(-3)} -ErrorAction SilentlyContinue |
      Where-Object { $_.Message -match 'snip' }).Count
  $alive = [bool](Get-Process -Id $p.Id -ErrorAction SilentlyContinue)
  $ok = $alive -and $staysOpen -and $closedByHide -and $reopens -and ($wer -eq 0)
  Write-Output ("RESULT pid={0} panel={1} alive={2} staysOpen={3} closedByHide={4} reopens={5} history={6} wer={7}" -f `
      $p.Id, ($panel -join '/'), $alive, $staysOpen, $closedByHide, $reopens, (Test-Path $hist), $wer)
  Write-Output ("GATE={0}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })))
} finally {
  # 泄漏一个后台实例就会偷走信箱，下一轮的门全部变假红——必须在这里收干净。
  if ($null -ne $p) {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    Write-Output ("CLEANED pid={0}" -f $p.Id)
  }
  if ($null -ne $cbSave) { Set-Clipboard -Value $cbSave }
}
