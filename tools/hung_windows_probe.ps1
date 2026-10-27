# 找出「对消息不回应的窗口线程」（本机剪贴板被别的线程抱着时用它认嫌疑人）
#
# 为什么需要它：剪贴板被锁时 `GetOpenClipboardWindow` / `GetClipboardOwner` 都回 0
# ——人家是 OpenClipboard(NULL) 开的，系统不记名字，用户32 API 问不出是谁抱着。
# 但抱着剪贴板不放的线程多半不是「忘了关」，而是**卡在自己的回调里**，
# 那它名下的窗口全对消息不回应。给每个顶层窗口发一条 WM_NULL 等 500ms，
# 回不了的就把 pid/tid/类名/标题报出来。只发 WM_NULL（空消息），不点 UI、不碰业务逻辑，零副作用。
# 用法：powershell -NoProfile -ExecutionPolicy Bypass -File tools\hung_windows_probe.ps1
$ErrorActionPreference = 'Stop'
if (-not ('HungWin' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class HungWin {
  delegate bool EnumWindowsProc(IntPtr h, IntPtr lp);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lp);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", SetLastError=true)]
  static extern IntPtr SendMessageTimeout(IntPtr h, uint msg, IntPtr w, IntPtr l, uint flags, uint ms, out IntPtr res);
  [DllImport("user32.dll")] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int max);
  [DllImport("user32.dll")] static extern int GetClassNameW(IntPtr h, StringBuilder s, int max);
  public static List<string> Scan(uint timeoutMs, uint skipPid) {
    var bad = new List<string>();
    EnumWindows((h, lp) => {
      uint pid; uint tid = GetWindowThreadProcessId(h, out pid);
      if (pid == skipPid || pid == 0) return true;
      IntPtr res;
      // WM_NULL(0) + SMTO_ABORTIFHUNG(0x2)：线程卡住时返回 IntPtr.Zero。
      if (SendMessageTimeout(h, 0, IntPtr.Zero, IntPtr.Zero, 0x2, timeoutMs, out res) == IntPtr.Zero) {
        var title = new StringBuilder(256);
        GetWindowTextW(h, title, 256);
        var cls = new StringBuilder(128);
        GetClassNameW(h, cls, 128);
        bad.Add("pid=" + pid + " tid=" + tid + " class=" + cls
          + " title=[" + title + "]");
      }
      return true;
    }, IntPtr.Zero);
    return bad;
  }
}
'@
}
$self = $PID
$lines = @([HungWin]::Scan(500, [uint32]$self))
foreach ($l in $lines) { [Console]::WriteLine('HUNG ' + $l) }
[Console]::WriteLine('HUNG-COUNT ' + $lines.Count)
$names = @{}
foreach ($l in $lines) {
    if ($l -match 'pid=(\d+)') {
        $procId = [int]$Matches[1]
        if (-not $names.ContainsKey($procId)) {
            try { $names[$procId] = (Get-Process -Id $procId -ErrorAction Stop).ProcessName }
            catch { $names[$procId] = '?' }
        }
    }
}
foreach ($k in ($names.Keys | Sort-Object)) { [Console]::WriteLine('SUSPECT pid=' + $k + ' name=' + $names[$k]) }
