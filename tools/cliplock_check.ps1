param([string]$OutFile = '')
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
Add-Type -Namespace ClipLock -Name Opn -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool OpenClipboard(System.IntPtr h);
[DllImport("user32.dll")] public static extern bool CloseClipboard();
[DllImport("user32.dll")] public static extern uint GetClipboardSequenceNumber();
[DllImport("user32.dll")] public static extern System.IntPtr GetClipboardOwner();
[DllImport("user32.dll")] public static extern System.IntPtr GetOpenClipboardWindow();
[DllImport("kernel32.dll")] public static extern uint GetLastError();
'@
$opened = [ClipLock.Opn]::OpenClipboard([System.IntPtr]::Zero)
$err = [ClipLock.Opn]::GetLastError()
$seq = [ClipLock.Opn]::GetClipboardSequenceNumber()
$owner = [ClipLock.Opn]::GetClipboardOwner()
$win = [ClipLock.Opn]::GetOpenClipboardWindow()
if ($opened) { $null = [ClipLock.Opn]::CloseClipboard() }
try { $text = Get-Clipboard -Raw } catch { $text = $null }
$line = @(
  "pid=$PID",
  "opened=$opened",
  "lasterr=$err",
  "seq=$seq",
  "owner=$owner",
  "openWin=$win",
  "textLen=$(if ($text) { $text.Length } else { -1 })",
  "session=$([System.Diagnostics.Process]::GetCurrentProcess().SessionId)"
) -join ' '
Write-Output "CLIPLOCK-TRY $line"
if ($OutFile) { Set-Content -Path $OutFile -Value "CLIPLOCK-TRY $line" -Encoding UTF8 }
