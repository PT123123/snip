# 剪贴板锁死本机 WinSta0 时的备用跑法：给门开一个私有 window station。
# 依据：剪贴板挂在 window station 上（不挂桌面），所以新 station 自带一块干净剪贴板，
# 别的进程抱着 WinSta0 的剪贴板拦不到这里。
# 代价写在 docs 里：这里量的是「两个进程在同一块剪贴板上的读写形状」，
# 不是用户交互桌面那一块，所以它顶替不了锁解开后的那次真机复测。
param([string]$ArmsCsv = 'arboard,snip,busy-arboard,busy-native')
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}

Add-Type -Namespace WinSta -Name Api -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
public static extern System.IntPtr CreateWindowStationW(string name, uint reserved, uint flags, uint access);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool SetProcessWindowStation(System.IntPtr h);
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
public static extern System.IntPtr CreateDesktopW(string name, System.IntPtr reserved, System.IntPtr device, uint flags, uint access, System.IntPtr sd);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool SetThreadDesktop(System.IntPtr h);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern System.IntPtr GetProcessWindowStation();
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern System.IntPtr GetThreadDesktop(int tid);
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
public static extern bool GetUserObjectInformationW(System.IntPtr h, int idx, System.Text.StringBuilder pv, int n, out int needed);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool OpenClipboard(System.IntPtr h);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool CloseClipboard();
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern uint GetLastError();
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern int GetCurrentThreadId();
'@

function Get-UoiName([System.IntPtr]$h) {
  $sb = New-Object System.Text.StringBuilder 260
  $needed = 0
  $ok = [Winsta.Api]::GetUserObjectInformationW($h, 0, $sb, $sb.Capacity, [ref]$needed)
  if (-not $ok) { return "<err:$([Winsta.Api]::GetLastError())>" }
  $sb.ToString()
}

$beforeWinsta = Get-UoiName ([Winsta.Api]::GetProcessWindowStation())
Write-Output "BEFORE winsta=$beforeWinsta"

$name = "snipgate$PID"
$hws = [Winsta.Api]::CreateWindowStationW($name, 0, 0, 0)
if ($hws -eq [System.IntPtr]::Zero) {
  Write-Output "FIXTURE-BAD CreateWindowStationW($name) lasterr=$([Winsta.Api]::GetLastError())"
  exit 3
}
if (-not [Winsta.Api]::SetProcessWindowStation($hws)) {
  Write-Output "FIXTURE-BAD SetProcessWindowStation lasterr=$([Winsta.Api]::GetLastError())"
  exit 3
}
$hdesk = [Winsta.Api]::CreateDesktopW('Default', [System.IntPtr]::Zero, [System.IntPtr]::Zero, 0, 0x02000000, [System.IntPtr]::Zero)
if ($hdesk -eq [System.IntPtr]::Zero) {
  Write-Output "FIXTURE-BAD CreateDesktopW lasterr=$([Winsta.Api]::GetLastError())"
  exit 3
}
# 主线程上挂不了桌面通常是因为它有窗口或钩子；报出来好判断是夹具的问题还是锁的问题。
$deskSet = [Winsta.Api]::SetThreadDesktop($hdesk)
$deskErr = [Winsta.Api]::GetLastError()

$afterWinsta = Get-UoiName ([Winsta.Api]::GetProcessWindowStation())
$afterDesk = Get-UoiName ([Winsta.Api]::GetThreadDesktop([Winsta.Api]::GetCurrentThreadId()))

# 控制臂：私有 station 上 OpenClipboard 必须开成功。开不成功就说明这条路根本没绕开锁，
# 后面所有读数一律不作数（宁可没有读数，也不要一屏假红）。
$tried = [Winsta.Api]::OpenClipboard([System.IntPtr]::Zero)
$openErr = [Winsta.Api]::GetLastError()
if ($tried) { $null = [Winsta.Api]::CloseClipboard() }
Write-Output "SWITCH winsta=$afterWinsta desk=$afterDesk setThreadDesktop=$deskErr deskErr=$deskErr"
Write-Output "CONTROL open-on-private-winsta=$tried lasterr=$openErr"
if (-not $tried) {
  Write-Output 'FIXTURE-BAD 私有 window station 上仍开不动剪贴板，这条路没绕开锁'
  exit 3
}

& (Join-Path $PSScriptRoot 'clip_image_probe.ps1') -ArmsCsv $ArmsCsv
