# snip「图片进剪贴板」的跨进程取证门
#
# 为什么要跨进程：写入方（arboard 旧路径 / win32::set_clipboard_image 新路径）在同一进程里
# 永远读不出差别；只有另一个程序打开剪贴板时看到什么，才是用户 Ctrl+V 时得到什么。
# 本脚本先跑 cargo 探针（子进程写图），再由 PowerShell（独立进程、真正的消费方）读回：
#   1) 列出剪贴板上真实存在的格式（顺带看系统自动转换出来的 Bitmap/DIB）；
#   2) 把 .NET 解出来的位图按像素读回，判「上下翻没翻」「左右对不对」；
#   3) 按蓝通道认臂（snip=128 / arboard=64），证明读回来的确实是这一臂写的；
#   4) snip 臂要 DIB、DIBV5、PNG 三份齐全且像素正立，缺一项就 GATE=FAIL；
#      上一轮那版只写 CF_DIBV5，就是被这条抓住的（PNG=False）；
#   5) -Arms 带 snip-real 时走真图链路（assets/app-icon.png → Store → 剪贴板）：
#      不透明像素逐个对色，PNG 那份还要跟源文件逐点全等（含 alpha）。
# 用法：powershell -NoProfile -ExecutionPolicy Bypass -File tools\clip_image_probe.ps1 [-ArmsCsv ...]
#       默认跑全部十一臂（写四臂 + 占用两臂 + 读四臂 + 一整条竖切）；只跑一部分就自己传，例如
#       -ArmsCsv arboard,snip            写方向：谁往剪贴板放了哪些格式（6x4 图样）
#       -ArmsCsv snip-real,arboard-real  同一张真图分别交给原生写法和 arboard 写法，外部逐点+全图指纹比
#       -ArmsCsv busy-arboard,busy-native  剪贴板被占住 150ms 时复制图片：前者是 control（必须写不上），后者必须写上
#       -ArmsCsv capture-bitmap,capture-png,capture-png-raw,capture-snip   读方向：别的程序复制，snip 读不读得到
#       -ArmsCsv e2e                     竖切：外部复制 → snip 入库 → snip 贴出去 → 外部逐点验
#       -ArmsCsv capture-png-net         非门臂：把 .NET 封套的实测字节打在屏幕上（算 INFO，不判绿）
#       -ArmsCsv lock                    只读本机剪贴板的开锁状态（环境读数，不写不读图）
# 开局有一道 preflight：剪贴板被别的线程抱着（lasterr=5）时直接 GATE=BLOCKED 退出，不出一堆假红。
# 注意：会覆写本机系统剪贴板，跑完在 finally 里恢复原来的文本；
#       本机 store_images=false 时探针不会污染历史（记了就得自己删那条）。
# 臂用逗号串传：`-File` 传数组只会收到一个整串（bash 里 `-Arms a,b,c` 变成一臂），所以收串再自己拆。
param([string]$ArmsCsv = 'arboard,snip,snip-real,arboard-real,busy-arboard,busy-native,capture-bitmap,capture-png,capture-png-raw,capture-snip,e2e')
$Arms = $ArmsCsv.Split(',') | ForEach-Object { $_.Trim() } | Where-Object { $_ }
# 这臂只负责把「.NET 私有封套」那组数字打在屏幕上：红在夹具不在 snip，所以它算 INFO 不算 BAD，
# 传不传都不影响 GATE（不然哪天手滑带上它，门会红在一件不是缺陷的事上）。
$InfoArms = @('capture-png-net')
$ErrorActionPreference = 'Stop'
# 结论行里全是中文：PS 5.1 的 Console 编码默认跟系统代码页（本机 GBK），
# 换个终端读就糊成乱码——读不清的门等于没有门。
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

# 一个和 snip 完全不共享代码的「别的程序」：直接把裸 PNG 字节挂到注册格式 "PNG" 上，
# 只发这一种格式（浏览器/截图工具复制图片就是这个形状）。
if (-not ('RawClip' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class RawClip {
  [DllImport("user32.dll", SetLastError=true)] static extern bool OpenClipboard(IntPtr h);
  [DllImport("user32.dll", SetLastError=true)] static extern bool EmptyClipboard();
  [DllImport("user32.dll", SetLastError=true)] static extern IntPtr SetClipboardData(uint fmt, IntPtr data);
  [DllImport("user32.dll", SetLastError=true)] static extern bool CloseClipboard();
  [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern ushort RegisterClipboardFormatW(string name);
  [DllImport("user32.dll", SetLastError=true)] static extern bool IsClipboardFormatAvailable(uint fmt);
  [DllImport("user32.dll")] static extern uint GetClipboardSequenceNumber();
  [DllImport("user32.dll")] static extern IntPtr GetClipboardOwner();
  [DllImport("user32.dll")] static extern IntPtr GetOpenClipboardWindow();
  [DllImport("kernel32.dll")] static extern IntPtr GlobalAlloc(uint flags, UIntPtr bytes);
  [DllImport("kernel32.dll")] static extern IntPtr GlobalLock(IntPtr h);
  [DllImport("kernel32.dll")] static extern bool GlobalUnlock(IntPtr h);
  // 本机剪贴板到底开不开得动：开不动就说明别的线程正抱着它（lasterr=5 ACCESS_DENIED），
  // 这时候任何一臂的读数都不是 snip 的表现，门必须拒绝出结论而不是判一堆假红。
  // 两个 owner 句柄一般是 0：OpenClipboard(NULL) 不留名字，系统也就不告诉你抱着的是谁。
  public static string TryOpen(int attempts) {
    uint pngFmt = RegisterClipboardFormatW("PNG");
    for (int i = 0; i < attempts; i++) {
      if (OpenClipboard(IntPtr.Zero)) {
        CloseClipboard();
        return string.Format("opened at attempt {0}", i);
      }
      System.Threading.Thread.Sleep(20 * (i + 1));
    }
    return string.Format(
      "blocked lasterr={0} seq={1} fmtText={2} fmtDib={3} fmtPng={4} pngFmtId={5} owner={6} openWin={7}",
      Marshal.GetLastWin32Error(), GetClipboardSequenceNumber(),
      IsClipboardFormatAvailable(13), IsClipboardFormatAvailable(8),
      pngFmt != 0 && IsClipboardFormatAvailable(pngFmt), pngFmt,
      GetClipboardOwner().ToInt64(), GetOpenClipboardWindow().ToInt64());
  }
  public static string PutPng(byte[] png) {
    uint fmt = RegisterClipboardFormatW("PNG");
    if (fmt == 0) return "register-failed";
    if (!OpenClipboard(IntPtr.Zero)) return "open-failed:" + Marshal.GetLastWin32Error();
    try {
      if (!EmptyClipboard()) return "empty-failed:" + Marshal.GetLastWin32Error();
      IntPtr h = GlobalAlloc(0x0002, (UIntPtr)((uint)png.Length));
      if (h == IntPtr.Zero) return "alloc-failed";
      IntPtr p = GlobalLock(h);
      if (p == IntPtr.Zero) return "lock-failed";
      Marshal.Copy(png, 0, p, png.Length);
      GlobalUnlock(h);
      // 成功后这块内存归剪贴板，绝不能再 free（这是 snip 侧同一条规矩）。
      if (SetClipboardData(fmt, h) == IntPtr.Zero) return "set-failed:" + Marshal.GetLastWin32Error();
      return string.Format("ok fmt={0} bytes={1}", fmt, png.Length);
    } finally { CloseClipboard(); }
  }
}
'@
}

$repo = Split-Path -Parent $PSScriptRoot
$patternTest = 'win32::tests::probe_write_image_to_clipboard'
$realTest = 'tests::probe_paste_real_image_from_store'
$pngOnlyTest = 'win32::tests::probe_write_png_only_to_clipboard'
$busyTest = 'win32::tests::probe_write_image_under_contention'
$captureTest = 'tests::probe_read_image_from_clipboard'
$e2eTest = 'tests::probe_image_roundtrip_through_store'
$realPng = Join-Path $repo 'assets\app-icon.png'
$outDir = Join-Path $env:TEMP 'snip-clip-image-probe'
if (Test-Path $outDir) { Remove-Item -Recurse -Force $outDir }
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

# 探针图样（和 win32.rs 的 probe_pattern 同一套算法）：6x4，
# 红=10+30x 随列递增、绿=200-40y 随行递减、蓝=臂标记、alpha=255。
function Expect-Pixel([int]$x, [int]$y, [int]$blue) {
    '{0},{1},{2}' -f (10 + 30 * $x), (200 - 40 * $y), $blue
}

# .NET / Get-Clipboard 一碰到「别的进程正开着剪贴板」就抛 ExternalException，
# 而占用正是这道门研究的对象：不加退避，门会红在运气上而不是红在缺陷上。
# 退避到 300ms 以上（20+40+…+160），跟 snip 自己 publish_formats 的预算同一量级。
function Get-ClipObj {
    for ($i = 0; $i -lt 8; $i++) {
        try { return [System.Windows.Forms.Clipboard]::GetDataObject() }
        catch { Start-Sleep -Milliseconds (20 * ($i + 1)) }
    }
    throw '剪贴板读不回：退避 8 次后仍打不开'
}

function Get-ClipText {
    for ($i = 0; $i -lt 8; $i++) {
        try { return (Get-Clipboard -Raw) }
        catch { Start-Sleep -Milliseconds (20 * ($i + 1)) }
    }
    Say 'NOTE 开局没读到剪贴板原文，跑完不会尝试恢复它'
    $null
}

# 整张图的像素指纹：LockBits 一次拷出 32bppArgb 缓冲再 MD5。
# 六个采样点证明不了「剩下六万多个像素没被搞坏」，全图指纹可以，而且只走一遍。
function Get-RgbaHash([System.Drawing.Bitmap]$bmp) {
    $rect = New-Object System.Drawing.Rectangle(0, 0, $bmp.Width, $bmp.Height)
    $data = $bmp.LockBits(
        $rect,
        [System.Drawing.Imaging.ImageLockMode]::ReadOnly,
        [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
        $bytes = New-Object byte[] ($data.Stride * $data.Height)
        [System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $bytes, 0, $bytes.Length)
        (([System.Security.Cryptography.MD5]::Create().ComputeHash($bytes) |
            ForEach-Object { $_.ToString('x2') }) -join '')
    } finally { $bmp.UnlockBits($data) }
}

# CF_DIB 前面补 14 字节 BITMAPFILEHEADER，System.Drawing 才肯直接吃。
function Get-DibBitmap([byte[]]$dib) {
    $headerSize = [System.BitConverter]::ToInt32($dib, 0)
    $offset = 14 + $headerSize
    $total = $dib.Length + 14
    $bytes = New-Object byte[] $total
    $bytes[0] = 0x42; $bytes[1] = 0x4D
    [System.BitConverter]::GetBytes([int]$total).CopyTo($bytes, 2)
    [System.BitConverter]::GetBytes([int]$offset).CopyTo($bytes, 10)
    [Array]::Copy($dib, 0, $bytes, 14, $dib.Length)
    $ms = New-Object System.IO.MemoryStream(,$bytes)
    New-Object System.Drawing.Bitmap($ms)
}

function Pixel([System.Drawing.Bitmap]$bmp, [int]$x, [int]$y) {
    $c = $bmp.GetPixel($x, $y)
    '{0},{1},{2}' -f $c.R, $c.G, $c.B
}

function PixelA([System.Drawing.Bitmap]$bmp, [int]$x, [int]$y) {
    $c = $bmp.GetPixel($x, $y)
    '{0},{1},{2},{3}' -f $c.R, $c.G, $c.B, $c.A
}

# 取证行必须直接打到 stdout：函数里用 Write-Output 会被当成返回值一起收进变量，
# 上一轮 GATE 全绿但 FORMATS/PRESENT 一行没落屏就是这么来的（读数被吞 = 假绿）。
function Say([string]$s) { [Console]::WriteLine($s) }

# .NET 对没注册编解码器的格式返回 MemoryStream，对 DIB 之类返回 byte[]：两种都得吃。
function Get-Bytes($data) {
    if ($null -eq $data) { return $null }
    if ($data -is [byte[]]) { return $data }
    if ($data -is [System.IO.MemoryStream]) { return $data.ToArray() }
    return $null
}

function Read-Back([string]$arm, [int]$blue) {
    $m = @{}
    $obj = Get-ClipObj
    if ($null -eq $obj) { Say "READBACK arm=$arm obj=NULL"; return $m }
    $fmts = @($obj.GetFormats())
    # 格式名要从 DataFormats 取，别硬写字符串：CF_DIB 的注册名是
    # "DeviceIndependentBitmap"，硬写 "DIB" 只会得到一条假读数（上一轮的假红就出在这）。
    $nDib = [System.Windows.Forms.DataFormats]::Dib
    $nBitmap = [System.Windows.Forms.DataFormats]::Bitmap
    $m.formats = $fmts
    $m.hasDib = ($fmts -contains $nDib)
    $m.hasDibV5 = ($fmts -contains 'Format17') -or ($fmts -contains ([System.Windows.Forms.DataFormats]::DibV5))
    $m.hasPng = ($fmts -contains 'PNG')
    $m.containsImage = [System.Windows.Forms.Clipboard]::ContainsImage()
    Say ("FORMATS arm={0} :: {1}" -f $arm, ($fmts -join ', '))
    Say ("PRESENT arm={0} Dib={1} Format17={2} PNG={3} ContainsImage={4}" -f `
        $arm, $m.hasDib, $m.hasDibV5, $m.hasPng, $m.containsImage)

    # 第一路：按原始 DIB 字节自己解头 + 像素，量的是「头部到底写了什么」。
    foreach ($name in @($nDib, 'Format17')) {
        $raw = Get-Bytes ($obj.GetData($name))
        if ($null -ne $raw) {
            try {
                $bmp = Get-DibBitmap $raw
                $p = Join-Path $outDir ("{0}_dib_{1}.png" -f $arm, ($name -replace '[^A-Za-z0-9]', ''))
                $bmp.Save($p, [System.Drawing.Imaging.ImageFormat]::Png)
                Say ("DIBBYTES arm={0} from={1} size={2}x{3} TL=({4}) TR=({5}) BL=({6}) png={7}" -f `
                    $arm, $name, $bmp.Width, $bmp.Height, (Pixel $bmp 0 0), (Pixel $bmp 5 0), (Pixel $bmp 0 3), $p)
                $bmp.Dispose()
            } catch {
                Say ("DIBBYTES arm={0} from={1} parse-failed: {2}" -f $arm, $name, $_.Exception.Message)
            }
        }
    }

    # 第二路：读 .NET 转换出来的 HBITMAP —— 真实程序 Ctrl+V 拿到的就是它。
    $net = $obj.GetData($nBitmap)
    if ($net -is [System.Drawing.Bitmap]) {
        $p2 = Join-Path $outDir ("{0}_netbitmap.png" -f $arm)
        $net.Save($p2, [System.Drawing.Imaging.ImageFormat]::Png)
        $m.tl = Pixel $net 0 0
        $m.tr = Pixel $net 5 0
        $m.bl = Pixel $net 0 3
        $m.size = '{0}x{1}' -f $net.Width, $net.Height
        Say ("NETBITMAP arm={0} size={1} TL=({2}) TR=({3}) BL=({4}) png={5}" -f `
            $arm, $m.size, $m.tl, $m.tr, $m.bl, $p2)
        $net.Dispose()
    } else {
        Say ("NETBITMAP arm={0} type={1}" -f $arm, $(if ($null -eq $net) { 'NULL' } else { $net.GetType().Name }))
    }

    # 第三路：PNG 那份单独解一遍，透明图走的正是这条通道。
    if ($m.hasPng) {
        try {
            $raw = Get-Bytes ($obj.GetData('PNG'))
            $p3 = Join-Path $outDir ("{0}_png.png" -f $arm)
            [System.IO.File]::WriteAllBytes($p3, $raw)
            $b3 = New-Object System.Drawing.Bitmap($p3)
            Say ("PNG arm={0} bytes={1} size={2}x{3} TL=({4}) BL=({5}) file={6}" -f `
                $arm, $raw.Length, $b3.Width, $b3.Height, (PixelA $b3 0 0), (PixelA $b3 0 3), $p3)
            $b3.Dispose()
        } catch {
            Say ("PNG arm=$arm read-failed: " + $_.Exception.Message)
        }
    } else {
        Say "PNG arm=$arm no-PNG-format"
    }
    $m
}

# 真图那一臂：跟 assets/app-icon.png 逐点比。
# 位图那份只在 alpha=255 的点上比 RGB（GDI 转换会把半透明像素预乘，比了只会假红）；
# PNG 那份无损，所有采样点连 alpha 一起比。
function Read-Back-Real([string]$arm) {
    $bad = @()
    $src = New-Object System.Drawing.Bitmap($realPng)
    $w = $src.Width; $h = $src.Height
    Say ("SRC arm={0} file={1} size={2}x{3}" -f $arm, $realPng, $w, $h)
    # 每个表达式都要再套一层括号：`@($w - 1, 0)` 会被解析成 `$w - (1,0)`，
    # 直接抛「Object[] 没有 op_Subtraction」（PS 的逗号优先级高于减号）。
    $pts = @(
        @(0, 0), @(($w - 1), 0), @(0, ($h - 1)), @(($w - 1), ($h - 1)),
        @([int]($w / 2), [int]($h / 2)), @([int]($w / 4), [int]($h / 3))
    )
    $obj = Get-ClipObj
    if ($null -eq $obj) {
        Say "READBACK arm=$arm obj=NULL"
        $src.Dispose()
        return @('no-clipboard-object')
    }
    Say ("FORMATS arm={0} :: {1}" -f $arm, (@($obj.GetFormats()) -join ', '))

    $net = $obj.GetData([System.Windows.Forms.DataFormats]::Bitmap)
    if ($net -is [System.Drawing.Bitmap]) {
        if (('{0}x{1}' -f $net.Width, $net.Height) -ne ('{0}x{1}' -f $w, $h)) {
            $bad += ('bitmap-size-{0}x{1}' -f $net.Width, $net.Height)
        }
        $p = Join-Path $outDir ("{0}_netbitmap.png" -f $arm)
        $net.Save($p, [System.Drawing.Imaging.ImageFormat]::Png)
        $opaque = 0
        $report = @()
        foreach ($pt in $pts) {
            $a = $src.GetPixel($pt[0], $pt[1]).A
            $cs = Pixel $src $pt[0] $pt[1]
            $cc = Pixel $net $pt[0] $pt[1]
            $report += ('({0},{1})a={2} src={3} clip={4}' -f $pt[0], $pt[1], $a, $cs, $cc)
            if ($a -eq 255 -and $cs -ne $cc) { $bad += ('bitmap-pixel-{0},{1}' -f $pt[0], $pt[1]) }
            if ($a -eq 255) { $opaque++ }
        }
        Say ("BITMAP arm={0} sampled={1} opaque={2} png={3}" -f $arm, $pts.Count, $opaque, $p)
        Say ("SAMPLES arm={0} {1}" -f $arm, ($report -join ' '))
        $net.Dispose()
    } else {
        $bad += 'no-bitmap-on-clipboard'
        Say ("BITMAP arm=$arm type=" + $(if ($null -eq $net) { 'NULL' } else { $net.GetType().Name }))
    }

    $fmts = @($obj.GetFormats())
    if ($fmts -contains 'PNG') {
        $raw = Get-Bytes ($obj.GetData('PNG'))
        $p2 = Join-Path $outDir ("{0}_png.png" -f $arm)
        [System.IO.File]::WriteAllBytes($p2, $raw)
        $b2 = New-Object System.Drawing.Bitmap($p2)
        if (('{0}x{1}' -f $b2.Width, $b2.Height) -ne ('{0}x{1}' -f $w, $h)) {
            $bad += ('png-size-{0}x{1}' -f $b2.Width, $b2.Height)
        }
        $preport = @()
        foreach ($pt in $pts) {
            $cs = PixelA $src $pt[0] $pt[1]
            $cp = PixelA $b2 $pt[0] $pt[1]
            $preport += ('({0},{1}) src={2} png={3}' -f $pt[0], $pt[1], $cs, $cp)
            if ($cs -ne $cp) { $bad += ('png-pixel-{0},{1}' -f $pt[0], $pt[1]) }
        }
        Say ("PNG arm={0} bytes={1} size={2}x{3} file={4}" -f $arm, $raw.Length, $b2.Width, $b2.Height, $p2)
        Say ("PNGSAMPLES arm={0} {1}" -f $arm, ($preport -join ' '))
        # 采样点只认「这几处对得上」，真图那几处大半还是全透明的；全图指纹才认得下整张。
        $hSrc = Get-RgbaHash $src
        $hClip = Get-RgbaHash $b2
        Say ("PNGHASH arm={0} src={1} clip={2} same={3}" -f $arm, $hSrc, $hClip, ($hSrc -eq $hClip))
        if ($hSrc -ne $hClip) { $bad += 'png-whole-image-differs' }
        $b2.Dispose()
    } else {
        $bad += 'no-PNG-format'
        Say "PNG arm=$arm no-PNG-format"
    }
    $src.Dispose()
    $bad
}

# 反方向：先把图片放上剪贴板（扮演别的程序复制），再跑 cargo 探针走 snip 的捕获通道读一次。
# capture-bitmap    = 资源管理器/Paint 那种给位图的复制（.NET SetImage）
# capture-png       = 只给裸 PNG 的复制，夹具是 snip 自己的 PNG 生产链（6x4 图样，能逐像素对）
# capture-png-raw   = 同样只给裸 PNG，但**生产者换成 PS 里的原生 SetClipboardData**：
#                     和 snip 一点代码都不共享，才是「别的程序复制了一张图」的形状。
#                     这条以前做不了（老会话的沙箱把 Add-Type 整个禁掉，只能拿 .NET 凑），
#                     现在沙箱换了写法能编译，就把它补成主证据。
# capture-snip      = snip 自己粘出去的图能不能被 snip 再记下来
#
# 这里刻意不放「.NET 的 DataObject('PNG', byte[])」那一臂，实测过：
#   同进程里 GetData('PNG') 回的是原样的 21193 字节裸 PNG，
#   换个进程（snip 探针）去拿同一块剪贴板，拿到 21237 字节、头 44 字节是 .NET 自己的
#   序列化封套（第一字节 0x96，不是 89 50 4E 47）。那份封套是 .NET 的私货，
#   画图/Word 同样读不出来，所以它不是「剪贴板上有 PNG」的现实形状，
#   拿它当夹具只会把门红在夹具自己身上（想再看这组数字：-ArmsCsv capture-png-net）。
#   顺带记下这个坑：.NET 同进程读回**不能**证明剪贴板上是什么，必须跨进程。
function Run-Cargo([string]$test, [string]$armValue) {
    $env:SNIP_PROBE_ARM = $armValue
    # cargo 的进度全走 stderr：EAP=Stop 会把它当异常甩掉整个门（PS 5.1 老坑）。
    $ErrorActionPreference = 'Continue'
    $log = & cargo test --bin snip $test -- --exact --ignored --nocapture 2>&1 | Out-String
    $ErrorActionPreference = 'Stop'
    Remove-Item Env:SNIP_PROBE_ARM -ErrorAction SilentlyContinue
    $log
}

function Run-Capture([string]$arm) {
    $bad = @()
    $want = '256x256'
    $src = $null
    switch ($arm) {
        'capture-bitmap' {
            $src = New-Object System.Drawing.Bitmap($realPng)
            [System.Windows.Forms.Clipboard]::SetImage($src)
        }
        'capture-png' {
            # 夹具用 snip 自己的 `probe_write_png_only_to_clipboard`：它只 publish 注册格式
            # "PNG"，字节就是 `png_bytes` 编出来的裸 PNG，跟 snip 粘出去那份同形状。
            # 不用 .NET 包 DataObject（那个可能会序列化，见 capture-png-net）。
            $log = Run-Cargo $pngOnlyTest 'png-only'
            if ($log -notmatch 'PROBE arm=png-only') {
                Say 'PRODUCER arm=capture-png :: 探针没跑起来'
                return @('png-only-producer-did-not-run')
            }
            Say ('PRODUCER arm=capture-png :: ' + (($log -split "`r?`n" | Where-Object { $_ -match 'PROBE arm=' }) -join ''))
            $want = '6x4'
        }
        'capture-png-raw' {
            # 外部生产者：PS 原生 SetClipboardData，只发裸 PNG 这一种格式。
            $r = [RawClip]::PutPng([System.IO.File]::ReadAllBytes($realPng))
            Say ("PRODUCER arm=capture-png-raw :: {0}" -f $r)
            if ($r -notlike 'ok*') { return @('raw-producer-failed') }
        }
        'capture-png-net' {
            # 已知读不出，且红在夹具不在 snip：.NET 把 byte[] 序列化成私有封套（21237 字节，
            # 头 44 字节不是 89 50 4E 47），原生程序同样读不出——现实里「剪贴板上有 PNG」
            # 不长这样（那个形状由 capture-png-raw 负责）。这臂归 $InfoArms，只打数字不判绿。
            $png = [System.IO.File]::ReadAllBytes($realPng)
            $do = New-Object System.Windows.Forms.DataObject('PNG', $png)
            [System.Windows.Forms.Clipboard]::SetDataObject($do, $true)
        }
        'capture-snip' {
            $log = Run-Cargo $realTest 'snip-real'
            if ($log -notmatch 'PROBE arm=snip-real') {
                Say 'PRODUCER arm=capture-snip :: 探针没跑起来'
                return @('snip-producer-did-not-run')
            }
        }
        default { throw "未知捕获臂：$arm" }
    }
    $obj = Get-ClipObj
    Say ("FORMATS arm={0} :: {1}" -f $arm, (@($obj.GetFormats()) -join ', '))
    $log = Run-Cargo $captureTest $arm
    $line = ($log -split "`r?`n" | Where-Object { $_ -match 'CAPTURE arm=' }) -join ''
    Say ("READ arm={0} :: {1}" -f $arm, $line)
    if ($line -notmatch ('CAPTURE arm=' + [regex]::Escape($arm))) {
        $bad += 'probe-no-output'
    } elseif ($line -notmatch 'ok=1') {
        $bad += 'snip-could-not-read'
    } elseif ($line -notmatch ('size=' + [regex]::Escape($want))) {
        $bad += "wrong-size(want=$want)"
    }
    if ($null -ne $src) { $src.Dispose() }
    $bad
}

# 一整条竖切：外部程序（PS 原生 SetClipboardData，只给裸 PNG）复制一张图 →
# snip 生产的 grab_image 记进一个临时库 → 生产的 write_clipboard 再把它贴回剪贴板 →
# 这里按真图那套逐点 + 全图指纹验一遍。用户说的「图片没正确进粘贴板」走的就是这一条，
# 入库、读库、粘贴分支任何一环接不上，都会红在该环自己那句话上。
function Run-E2E {
    $r = [RawClip]::PutPng([System.IO.File]::ReadAllBytes($realPng))
    Say ("PRODUCER arm=e2e :: {0}" -f $r)
    if ($r -notlike 'ok*') { return @('external-producer-failed') }
    $log = Run-Cargo $e2eTest 'e2e'
    $line = ($log -split "`r?`n" | Where-Object { $_ -match 'E2E arm=' }) -join ''
    Say ("ROUNDTRIP arm=e2e :: {0}" -f $line)
    if ($line -notmatch 'E2E arm=e2e') {
        Say ("E2E-LOG arm=e2e :: " + (($log -split "`r?`n" | Where-Object { $_ -match 'panicked|test result' }) -join ' | '))
        return @('roundtrip-probe-did-not-report')
    }
    if ($log -notmatch 'test result: ok') { return @('roundtrip-probe-panicked') }
    $bad = @()
    if ($line -notmatch 'stored=1') { $bad += 'image-did-not-enter-store' }
    if ($line -notmatch 'size=256x256') { $bad += 'stored-wrong-size' }
    if ($line -notmatch 'thumb=true') { $bad += 'thumbnail-missing' }
    if ($bad.Count -gt 0) { return $bad }
    Read-Back-Real 'e2e'
}

# 占用期写入：探针自己拉起一个占位进程（同一个测试二进制跑 probe_hold_clipboard），
# 让它把剪贴板 OpenClipboard 抱着不放 150ms，写的那一刻正好撞进这个窗口。
# 占位必须是**另一个进程**：先试过在同一进程另开线程抱着不放，主线程照样开得动
# （实测 blocked=false），线程之间不互斥，那种夹具量出来的是空气。
# 输入法、浏览器、常驻的 snip 捕获进程都会这么占，而 arboard 只重试 5 次 × 5ms
# （≈25ms）就放弃——这就是「点了复制但什么都没发生」的那个现场。
#   busy-arboard = control。它**必须**写不上（wrote=false）；它要是什么都写得进去，
#                  说明这 150ms 压根没锁住，busy-native 的绿就是夹具自己放水。
#   busy-native  = snip 自己的退避到 300ms，占用一松手就要写上，
#                  而且外部读回必须是正立的 6x4（蓝=96）、DIB/DIBV5/PNG 三份齐全。
function Run-Busy([string]$arm) {
    $blue = if ($arm -eq 'busy-arboard') { 32 } else { 96 }
    $log = Run-Cargo $busyTest $arm
    $line = ($log -split "`r?`n" | Where-Object { $_ -match 'PROBE arm=' }) -join ''
    Say ("WRITE arm={0} :: {1}" -f $arm, $line)
    if ($line -notmatch ('PROBE arm=' + [regex]::Escape($arm))) {
        Say ("BUSY-LOG arm={0} :: {1}" -f $arm, (($log -split "`r?`n" | Where-Object { $_ -match 'panicked|test result|error' }) -join ' | '))
        return @('busy-probe-did-not-run')
    }
    $bad = @()
    if ($line -notmatch 'blocked=true') { $bad += '夹具不成立(占用进程没锁住剪贴板)' }
    if ($arm -eq 'busy-arboard') {
        if ($line -match 'wrote=true') { $bad += 'control-占用期arboard照样写上了' }
        return $bad
    }
    if ($line -notmatch 'wrote=true') { $bad += 'native-write-failed-under-contention' }
    $m = Read-Back $arm $blue
    if ($m.size -ne '6x4') { $bad += 'size' }
    if ($m.tl -ne (Expect-Pixel 0 0 $blue)) { $bad += 'top-left' }
    if ($m.bl -ne (Expect-Pixel 0 3 $blue)) { $bad += 'bottom-left(flipped)' }
    if ($m.tr -ne (Expect-Pixel 5 0 $blue)) { $bad += 'top-right' }
    if (-not $m.hasDib) { $bad += 'no-DIB' }
    if (-not $m.hasDibV5) { $bad += 'no-DIBV5' }
    if (-not $m.hasPng) { $bad += 'no-PNG' }
    $bad
}

# 开局先问一句本机剪贴板开不开得动：被别的线程抱着时（lasterr=5）所有臂都会红，
# 但那红不是 snip 的缺陷，是环境。这时直接 GATE=BLOCKED 退出，不留假红。
$lockLine = [RawClip]::TryOpen(10)
Say ("CLIPLOCK " + $lockLine)
if ($lockLine -notlike 'opened*') {
    Say 'GATE=BLOCKED 剪贴板被别的进程/线程锁住，本轮读数不作数：先找出抱着它的程序再跑门'
    Write-Output 'ARMS none'
    exit 2
}

$cbSave = Get-ClipText
$verdicts = @()
try {
    Push-Location $repo
    try {
        foreach ($arm in $Arms) {
            # `-ArmsCsv lock` 单独跑：只把本机剪贴板的开锁状态打在屏幕上，当环境读数用。
            if ($arm -eq 'lock') {
                Say ("CLIPLOCK " + [RawClip]::TryOpen(10))
                $verdicts += 'lock=OK'
                continue
            }
            $real = ($arm -eq 'snip-real') -or ($arm -eq 'arboard-real')
            if ($arm -eq 'e2e') {
                $bad = Run-E2E
                if ($bad.Count -eq 0) {
                    Say "VERDICT arm=e2e OK 外部复制→入库→贴出去 全链接上了"
                    $verdicts += 'e2e=OK'
                } else {
                    Say ("VERDICT arm=e2e BAD: {0}" -f ($bad -join ', '))
                    $verdicts += 'e2e=BAD'
                }
                continue
            }
            if ($arm -like 'busy-*') {
                $bad = Run-Busy $arm
                if ($bad.Count -eq 0) {
                    $note = if ($arm -eq 'busy-arboard') { 'control成立:占用期arboard写不上' } else { '占用松开后原生写法把图画上了' }
                    Say ("VERDICT arm={0} OK {1}" -f $arm, $note)
                    $verdicts += '{0}=OK' -f $arm
                } else {
                    Say ("VERDICT arm={0} BAD: {1}" -f $arm, ($bad -join ', '))
                    $verdicts += '{0}=BAD' -f $arm
                }
                continue
            }
            if ($arm -like 'capture-*') {
                $bad = Run-Capture $arm
                $info = $InfoArms -contains $arm
                if ($bad.Count -eq 0) {
                    Say ("VERDICT arm={0} OK snip-read-the-image" -f $arm)
                    $verdicts += '{0}=OK' -f $arm
                } elseif ($info) {
                    Say ("VERDICT arm={0} INFO(夹具是 .NET 私货，不是 snip 的缺陷): {1}" -f $arm, ($bad -join ', '))
                    $verdicts += '{0}=INFO' -f $arm
                } else {
                    Say ("VERDICT arm={0} BAD: {1}" -f $arm, ($bad -join ', '))
                    $verdicts += '{0}=BAD' -f $arm
                }
                continue
            }
            $blue = if ($arm -eq 'arboard') { 64 } else { 128 }
            # snip-real 走 win32 那条；arboard-real 把同一张真图交给 arboard 自己写，
            # 两臂的外部读数（尤其 PNGHASH 那颗全图指纹）就是「换原生写入到底换来了什么」。
            $env:SNIP_PROBE_ARM = $arm
            $which = if ($real) { $realTest } else { $patternTest }
            # cargo 的进度全走 stderr：EAP=Stop 会把它当异常甩掉整个门（PS 5.1 老坑）。
            $ErrorActionPreference = 'Continue'
            $log = & cargo test --bin snip $which -- --exact --ignored --nocapture 2>&1 | Out-String
            $ErrorActionPreference = 'Stop'
            Say ("WRITE arm={0} :: {1}" -f $arm, (($log -split "`r?`n" |
                Where-Object { $_ -match 'PROBE arm=|test result|panicked' }) -join ' | '))
            if ($log -notmatch ('PROBE arm=' + $arm)) {
                Say ("WRITE arm={0} FAILED probe-did-not-run readback-void" -f $arm)
                $verdicts += '{0}=NO-WRITE' -f $arm
                continue
            }
            if ($real) {
                $bad = Read-Back-Real $arm
                if ($bad.Count -eq 0) {
                    Say ("VERDICT arm={0} OK real-png-roundtrip" -f $arm)
                    $verdicts += '{0}=OK' -f $arm
                } else {
                    Say ("VERDICT arm={0} BAD: {1}" -f $arm, ($bad -join ', '))
                    $verdicts += '{0}=BAD' -f $arm
                }
                continue
            }
            $m = Read-Back $arm $blue
            $bad = @()
            if ($m.size -ne '6x4') { $bad += 'size' }
            if ($m.tl -ne (Expect-Pixel 0 0 $blue)) { $bad += 'top-left' }
            if ($m.bl -ne (Expect-Pixel 0 3 $blue)) { $bad += 'bottom-left(flipped)' }
            if ($m.tr -ne (Expect-Pixel 5 0 $blue)) { $bad += 'top-right' }
            if ($arm -ne 'arboard') {
                # snip 这条线三份说法必须齐全：DIB 给 GDI/老程序，PNG 给浏览器和聊天软件。
                if (-not $m.hasDib) { $bad += 'no-DIB' }
                if (-not $m.hasDibV5) { $bad += 'no-DIBV5' }
                if (-not $m.hasPng) { $bad += 'no-PNG' }
            }
            if ($bad.Count -eq 0) {
                Say ("VERDICT arm={0} OK marker-blue={1} pixels-upright" -f $arm, $blue)
                $verdicts += '{0}=OK' -f $arm
            } else {
                Say ("VERDICT arm={0} BAD: {1}" -f $arm, ($bad -join ', '))
                $verdicts += '{0}=BAD' -f $arm
            }
        }
    } finally { Pop-Location }
} finally {
    Remove-Item Env:SNIP_PROBE_ARM -ErrorAction SilentlyContinue
    if ($null -ne $cbSave) {
        # 恢复原文本也走在可能被占用的剪贴板上：这里再抛一次会把整扇门的结论吞掉。
        try { Set-Clipboard -Value $cbSave } catch { Say 'NOTE 恢复剪贴板原文失败，请手动复制点别的' }
    }
    Say ("EVIDENCE_DIR=" + $outDir)
}
$failed = @($verdicts | Where-Object { $_ -notmatch '=OK$' })
Write-Output ("ARMS " + ($verdicts -join ' '))
Write-Output ("GATE=" + $(if ($failed.Count -eq 0 -and $verdicts.Count -gt 0) { 'PASS' } else { 'FAIL' }))
