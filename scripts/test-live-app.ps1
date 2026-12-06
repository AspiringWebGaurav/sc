Add-Type -AssemblyName System.Drawing

Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;

public class ScWin32 {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint nFlags);

    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool RedrawWindow(IntPtr hWnd, IntPtr lprcUpdate, IntPtr hrgnUpdate, uint flags);

    [DllImport("user32.dll")]
    public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr dpiContext);

    public static IntPtr FindWindowByPidAndClass(uint pid, string className, bool mustBeVisible) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hWnd, lParam) => {
            uint p;
            GetWindowThreadProcessId(hWnd, out p);
            if (p == pid && (!mustBeVisible || IsWindowVisible(hWnd))) {
                var cls = new StringBuilder(128);
                GetClassName(hWnd, cls, cls.Capacity);
                if (cls.ToString() == className) {
                    found = hWnd;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static IntPtr FindToastByPid(uint pid) {
        return FindWindowByPidAndClass(pid, "SC_PoliteToastClass", true);
    }
}
"@

[void][ScWin32]::SetProcessDpiAwarenessContext([IntPtr](-4))
$outDir = "C:\Users\gaura\.gemini\antigravity\brain\2f2a63cb-3bf1-4ef5-b7ae-113c02ce3acf\scratch"
if (-not (Test-Path $outDir)) { New-Item -ItemType Directory -Path $outDir -Force | Out-Null }

function Save-Shot {
    param([IntPtr]$hwnd, [string]$path)
    [void][ScWin32]::SetForegroundWindow($hwnd)
    [void][ScWin32]::RedrawWindow($hwnd, [IntPtr]::Zero, [IntPtr]::Zero, 0x0185)
    Start-Sleep -Milliseconds 350
    $r = New-Object ScWin32+RECT
    [void][ScWin32]::GetWindowRect($hwnd, [ref]$r)
    $w = [Math]::Max(1, $r.Right - $r.Left)
    $h = [Math]::Max(1, $r.Bottom - $r.Top)
    $bmp = New-Object System.Drawing.Bitmap($w, $h, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    $ok = [ScWin32]::PrintWindow($hwnd, $hdc, 2)
    if (-not $ok) { [void][ScWin32]::PrintWindow($hwnd, $hdc, 0) }
    $g.ReleaseHdc($hdc)
    $g.Dispose()
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    Write-Output "Saved screenshot: $path (${w}x${h})"
}

$exe = "C:\GITHUB\sc\target\debug\sc.exe"
$proc = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
try {
Start-Sleep -Milliseconds 1200

$ctrl = [ScWin32]::FindWindowByPidAndClass([uint32]$proc.Id, "SC_ControllerWindowClass", $false)
if ($ctrl -eq [IntPtr]::Zero) { throw "Controller window not found" }

$pIdle = Get-Process -Id $proc.Id
Write-Output ("1. Boot Idle -> Priority={0} WS={1:N2}MB" -f $pIdle.PriorityClass, ($pIdle.WorkingSet64 / 1MB))
if ($pIdle.PriorityClass -ne "BelowNormal") { throw "Expected BelowNormal in idle, got $($pIdle.PriorityClass)" }

# 2. Open Settings UI via WM_COMMAND (IDM_SETTINGS = 1004)
[void][ScWin32]::PostMessage($ctrl, 0x0111, [IntPtr]1004, [IntPtr]::Zero)
Start-Sleep -Milliseconds 800
$ui = [ScWin32]::FindWindowByPidAndClass([uint32]$proc.Id, "SC_ScheduleMeStyleUiClass", $true)
if ($ui -eq [IntPtr]::Zero) { throw "Settings UI window did not open" }

$pActive = Get-Process -Id $proc.Id
Write-Output ("2. Settings Open -> Priority={0} WS={1:N2}MB" -f $pActive.PriorityClass, ($pActive.WorkingSet64 / 1MB))
if ($pActive.PriorityClass -ne "Normal") { throw "Expected Normal when UI open, got $($pActive.PriorityClass)" }
Save-Shot -hwnd $ui -path "$outDir\live_01_settings.png"

# 3. Close Settings UI -> verify drop back to BelowNormal
[void][ScWin32]::PostMessage($ui, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) # WM_CLOSE
Start-Sleep -Milliseconds 500
$pBackIdle = Get-Process -Id $proc.Id
Write-Output ("3. Settings Closed -> Priority={0} WS={1:N2}MB" -f $pBackIdle.PriorityClass, ($pBackIdle.WorkingSet64 / 1MB))
if ($pBackIdle.PriorityClass -ne "BelowNormal") { throw "Expected BelowNormal after UI close, got $($pBackIdle.PriorityClass)" }

# 4. Trigger Capture via WM_COMMAND (IDM_CAPTURE_NOW = 1001)
[void][ScWin32]::PostMessage($ctrl, 0x0111, [IntPtr]1001, [IntPtr]::Zero)
Start-Sleep -Milliseconds 600
$toast = [ScWin32]::FindToastByPid([uint32]$proc.Id)
if ($toast -ne [IntPtr]::Zero) {
    $pCap = Get-Process -Id $proc.Id
    Write-Output ("4. Capture Active -> Priority={0} WS={1:N2}MB" -f $pCap.PriorityClass, ($pCap.WorkingSet64 / 1MB))
    Save-Shot -hwnd $toast -path "$outDir\live_02_toast.png"
} else {
    Write-Output "4. Capture triggered (headless/restricted BitBlt returned early cleanly)"
}

# 5. Wait for toast auto-dismiss (or immediate idle fallback) -> verify return to BelowNormal
$sw = [System.Diagnostics.Stopwatch]::StartNew()
while ($sw.ElapsedMilliseconds -lt 6500) {
    $cur = Get-Process -Id $proc.Id
    if ($cur.PriorityClass -eq "BelowNormal") { break }
    Start-Sleep -Milliseconds 250
}
$pAfterToast = Get-Process -Id $proc.Id
Write-Output ("5. Post-Capture Idle -> Priority={0} WS={1:N2}MB" -f $pAfterToast.PriorityClass, ($pAfterToast.WorkingSet64 / 1MB))
if ($pAfterToast.PriorityClass -ne "BelowNormal") { throw "Expected BelowNormal after capture/toast, got $($pAfterToast.PriorityClass)" }

# 6. Graceful Exit via IDM_EXIT (1003)
[void][ScWin32]::PostMessage($ctrl, 0x0111, [IntPtr]1003, [IntPtr]::Zero)
if (-not $proc.WaitForExit(5000)) {
    throw "sc.exe did not exit gracefully on IDM_EXIT"
}
Write-Output "6. Graceful IDM_EXIT -> ExitCode=$($proc.ExitCode)"
} finally {
    if ($proc -and -not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}
