# 起常驻并从进程表读回（live_smoke 跑完会把常驻挤掉，装机/跑门之后要再起一次）
# -Dir 不给就按 Cargo.toml 里的版本号算部署目录，和 justfile 的 DEPLOY_DIR 同一套读法。
param([string]$Dir = '')
$ErrorActionPreference = 'SilentlyContinue'
if (-not $Dir) {
    $ver = (Select-String -Path (Join-Path $PSScriptRoot '..\Cargo.toml') -Pattern '^version' |
        Select-Object -First 1).Line
    $ver = ($ver -split '"')[1]
    $Dir = Join-Path 'C:\workshop' "snip-$ver"
}
$exe = Join-Path $Dir 'snip.exe'
if (-not (Test-Path $exe)) { Write-Output "MISSING $exe"; exit 1 }
$pre = @(Get-Process snip).Count
Write-Output ("PRE count={0}" -f $pre)
Start-Process -FilePath $exe
Start-Sleep -Seconds 6
$items = @(Get-Process snip)
foreach ($p in $items) {
    $vi = (Get-Item $p.Path).VersionInfo
    Write-Output ("AFTER pid={0} path={1} resp={2} wsMB={3:N1} privMB={4:N1} cpu={5:N3} FileVersion={6} ProductVersion={7}" -f `
        $p.Id, $p.Path, $p.Responding, ($p.WorkingSet64 / 1MB), ($p.PrivateMemorySize64 / 1MB), $p.CPU, `
        $vi.FileVersion, $vi.ProductVersion)
}
Write-Output ("AFTER count={0}" -f $items.Count)
$wer = @(Get-WinEvent -FilterHashtable @{LogName = 'Application'; ProviderName = 'Windows Error Reporting'; StartTime = (Get-Date).AddMinutes(-10)} |
    Where-Object { $_.Message -match 'snip' }).Count
Write-Output ("WER={0}" -f $wer)
