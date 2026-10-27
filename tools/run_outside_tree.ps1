# 在同用户、但不属于本会话进程树的交互登录里跑一个探针脚本（剪贴板取证用）。
# 用途：分清 lasterr=5 是真有进程占着资源，还是只是我这层 shell 被拦。
param([string]$Script = '', [string]$OutFile = (Join-Path $env:TEMP 'cliplock_task.txt'), [string]$TaskName = 'qoder-cliplock-probe')
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
if (-not $Script) { $Script = Join-Path $PSScriptRoot 'cliplock_check.ps1' }
if (Test-Path $OutFile) { Remove-Item $OutFile -Force }
$action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$Script`" -OutFile `"$OutFile`""
$principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive
Register-ScheduledTask -TaskName $TaskName -Action $action -Principal $principal -Force | Out-Null
Write-Output "TASK-REGISTERED task=$TaskName"
Start-ScheduledTask -TaskName $TaskName
$deadline = (Get-Date).AddSeconds(25)
while (-not (Test-Path $OutFile) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 250 }
if (Test-Path $OutFile) {
  Write-Output ('TASKRESULT ' + (Get-Content $OutFile -Raw).Trim())
} else {
  Write-Output 'TASKRESULT no-output-file 任务没能跑起来或被拦'
}
Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
Write-Output 'TASK-CLEANED'
