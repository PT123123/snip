param([string]$OutFile = '')
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
Add-Type -Namespace WinSta -Name Api -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
public static extern System.IntPtr CreateWindowStationW(string name, uint reserved, uint flags, uint access);
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern uint GetLastError();
[System.Runtime.InteropServices.DllImport("shell32.dll")]
public static extern bool IsUserAnAdmin();
'@
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = [Winsta.Api]::IsUserAnAdmin()
$elev = ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$h = [Winsta.Api]::CreateWindowStationW("snipgate$PID", 0, 0, 0)
$err = [Winsta.Api]::GetLastError()
$line = "WINSTA-PROBE pid=$PID admin=$admin elevated=$elev handle=$h lasterr=$err sid=$($id.User.Value)"
Write-Output $line
if ($OutFile) { Set-Content -Path $OutFile -Value $line -Encoding UTF8 }
