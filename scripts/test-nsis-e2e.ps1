Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms

Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public class NsisWin32 {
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
    public static extern bool EnumChildWindows(IntPtr hWndParent, EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint nFlags);

    [DllImport("user32.dll")]
    public static extern IntPtr SendMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern int GetDlgCtrlID(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr dpiContext);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool IsWindowEnabled(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern int GetWindowLong(IntPtr hWnd, int nIndex);

    [DllImport("user32.dll")]
    public static extern bool UpdateWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool RedrawWindow(IntPtr hWnd, IntPtr lprcUpdate, IntPtr hrgnUpdate, uint flags);

    public static IntPtr FindDialogByPid(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hWnd, lParam) => {
            uint p;
            GetWindowThreadProcessId(hWnd, out p);
            if (p == pid && IsWindowVisible(hWnd)) {
                var cls = new StringBuilder(64);
                GetClassName(hWnd, cls, cls.Capacity);
                if (cls.ToString() == "#32770") {
                    found = hWnd;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static IntPtr FindDialogByTitle(string titleSubstr) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hWnd, lParam) => {
            if (IsWindowVisible(hWnd)) {
                var cls = new StringBuilder(64);
                GetClassName(hWnd, cls, cls.Capacity);
                if (cls.ToString() == "#32770") {
                    var ttl = new StringBuilder(256);
                    GetWindowText(hWnd, ttl, ttl.Capacity);
                    if (ttl.ToString().IndexOf(titleSubstr, StringComparison.OrdinalIgnoreCase) >= 0) {
                        found = hWnd;
                        return false;
                    }
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static IntPtr FindChildByText(IntPtr parent, string substr, bool requireEnabled) {
        IntPtr found = IntPtr.Zero;
        EnumChildWindows(parent, (hWnd, lParam) => {
            var cls = new StringBuilder(64);
            GetClassName(hWnd, cls, cls.Capacity);
            if (!cls.ToString().Equals("Button", StringComparison.OrdinalIgnoreCase)) {
                return true;
            }
            int style = GetWindowLong(hWnd, -16) & 0xF;
            if (style == 7) { // BS_GROUPBOX
                return true;
            }
            var sb = new StringBuilder(512);
            GetWindowText(hWnd, sb, sb.Capacity);
            string txt = sb.ToString().Replace("&", "").Trim();
            if (txt.IndexOf(substr, StringComparison.OrdinalIgnoreCase) >= 0) {
                if (!requireEnabled || IsWindowEnabled(hWnd)) {
                    found = hWnd;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
"@

$BM_CLICK = 0x00F5
$PW_RENDERFULLCONTENT = 2
[void][NsisWin32]::SetProcessDpiAwarenessContext([IntPtr](-4))
$outDir = "C:\Users\gaura\.gemini\antigravity\brain\2f2a63cb-3bf1-4ef5-b7ae-113c02ce3acf\scratch"
if (-not (Test-Path $outDir)) { New-Item -ItemType Directory -Path $outDir -Force | Out-Null }

function Save-WindowScreenshot {
    param([IntPtr]$hwnd, [string]$filePath)
    Start-Sleep -Milliseconds 700
    [void][NsisWin32]::SetForegroundWindow($hwnd)
    # RDW_INVALIDATE (0x1) | RDW_ERASE (0x4) | RDW_ALLCHILDREN (0x80) | RDW_UPDATENOW (0x100)
    [void][NsisWin32]::RedrawWindow($hwnd, [IntPtr]::Zero, [IntPtr]::Zero, 0x0185)
    Start-Sleep -Milliseconds 150
    $rect = New-Object NsisWin32+RECT
    [void][NsisWin32]::GetWindowRect($hwnd, [ref]$rect)
    $w = [Math]::Max(1, $rect.Right - $rect.Left)
    $h = [Math]::Max(1, $rect.Bottom - $rect.Top)

    $bmp = New-Object System.Drawing.Bitmap($w, $h, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    $ok = [NsisWin32]::PrintWindow($hwnd, $hdc, $PW_RENDERFULLCONTENT)
    if (-not $ok) {
        [void][NsisWin32]::PrintWindow($hwnd, $hdc, 0)
    }
    $g.ReleaseHdc($hdc)
    $g.Dispose()
    $bmp.Save($filePath, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    Write-Output "Saved screenshot: $filePath (${w}x${h})"
}

function Wait-DialogByPid {
    param([int]$procId, [int]$timeoutMs = 15000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $hwnd = [NsisWin32]::FindDialogByPid([uint32]$procId)
        if ($hwnd -ne [IntPtr]::Zero) { return $hwnd }
        Start-Sleep -Milliseconds 120
    }
    throw "Timed out waiting for NSIS dialog (PID $procId)"
}

function Wait-DialogByTitle {
    param([string]$titleSubstr, [int]$timeoutMs = 15000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $hwnd = [NsisWin32]::FindDialogByTitle($titleSubstr)
        if ($hwnd -ne [IntPtr]::Zero) { return $hwnd }
        Start-Sleep -Milliseconds 120
    }
    throw "Timed out waiting for NSIS dialog with title '$titleSubstr'"
}

function Wait-ChildAndClick {
    param([IntPtr]$dlg, [string]$substr, [int]$timeoutMs = 10000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $child = [NsisWin32]::FindChildByText($dlg, $substr, $true)
        if ($child -ne [IntPtr]::Zero) {
            [void][NsisWin32]::SetForegroundWindow($dlg)
            $ctrlId = [NsisWin32]::GetDlgCtrlID($child)
            $style = [NsisWin32]::GetWindowLong($child, -16) -band 0xF
            if ($style -eq 2 -or $style -eq 3) {
                # CheckBox: BM_CLICK toggles state and notifies parent
                [void][NsisWin32]::PostMessage($child, $BM_CLICK, [IntPtr]::Zero, [IntPtr]::Zero)
            } else {
                # PushButton: send WM_COMMAND (BN_CLICKED = 0) directly to dialog
                [void][NsisWin32]::PostMessage($dlg, 0x0111, [IntPtr]$ctrlId, $child)
            }
            Write-Output "Clicked '$substr' (id=$ctrlId, style=$style)"
            return
        }
        Start-Sleep -Milliseconds 120
    }
    throw "Timed out waiting for enabled Button containing '$substr'"
}

function Wait-ChildEnabled {
    param([IntPtr]$dlg, [string]$substr, [int]$timeoutMs = 20000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $child = [NsisWin32]::FindChildByText($dlg, $substr, $true)
        if ($child -ne [IntPtr]::Zero) { return $child }
        Start-Sleep -Milliseconds 150
    }
    throw "Timed out waiting for enabled control containing '$substr'"
}

function Render-FolderSnapshot {
    param([string]$folderPath, [string]$outFile)
    $items = Get-ChildItem -Path $folderPath | Sort-Object @{Expression={-not $_.PSIsContainer}}, Name
    $licItems = Get-ChildItem -Path (Join-Path $folderPath "license") -ErrorAction SilentlyContinue | Sort-Object Name

    $w = 820
    $rowH = 34
    $headerH = 74
    $totalRows = $items.Count + 1 + $licItems.Count
    $h = $headerH + ($totalRows * $rowH) + 32

    $bmp = New-Object System.Drawing.Bitmap($w, $h, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::ClearTypeGridFit
    $g.Clear([System.Drawing.Color]::FromArgb(255, 255, 255, 255))

    $fontTitle = New-Object System.Drawing.Font("Segoe UI", 11, [System.Drawing.FontStyle]::Bold)
    $fontSub = New-Object System.Drawing.Font("Segoe UI", 9, [System.Drawing.FontStyle]::Regular)
    $fontRow = New-Object System.Drawing.Font("Segoe UI", 9.5, [System.Drawing.FontStyle]::Regular)
    $fontMono = New-Object System.Drawing.Font("Consolas", 8.5, [System.Drawing.FontStyle]::Regular)

    $slateBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 15, 23, 42))
    $mutedBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 100, 116, 139))
    $emeraldBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 16, 185, 129))
    $borderPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 226, 232, 240), 1)
    $stripeBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 248, 250, 252))

    $g.FillRectangle($stripeBrush, 0, 0, $w, $headerH)
    $g.DrawLine($borderPen, 0, $headerH, $w, $headerH)
    $g.DrawString("Installed App Directory (3 Naked Files Standard)", $fontTitle, $slateBrush, 20, 14)
    $g.DrawString($folderPath, $fontMono, $mutedBrush, 20, 40)

    $y = $headerH + 8
    foreach ($it in $items) {
        if ($it.Name -eq "sc.exe" -or $it.Name -eq "uninstall.exe") {
            $ico = [System.Drawing.Icon]::ExtractAssociatedIcon($it.FullName)
            if ($null -ne $ico) { $g.DrawIcon($ico, [System.Drawing.Rectangle]::new(22, $y + 6, 22, 22)); $ico.Dispose() }
        } elseif ($it.PSIsContainer) {
            $folderBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 245, 158, 11))
            $g.FillRectangle($folderBrush, 22, $y + 10, 20, 14)
            $folderBrush.Dispose()
        } else {
            $docPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 100, 116, 139), 1.4)
            $g.DrawRectangle($docPen, 25, $y + 8, 14, 18)
            $docPen.Dispose()
        }

        $g.DrawString($it.Name, $fontRow, $slateBrush, 54, $y + 7)
        $kind = if ($it.PSIsContainer) { "Folder" } else { "{0:N0} KB" -f [Math]::Ceiling($it.Length / 1024.0) }
        $g.DrawString($kind, $fontSub, $mutedBrush, 500, $y + 8)
        $g.DrawString($it.LastWriteTime.ToString("yyyy-MM-dd HH:mm:ss"), $fontMono, $mutedBrush, 610, $y + 9)
        $g.DrawLine($borderPen, 20, $y + $rowH - 1, $w - 20, $y + $rowH - 1)
        $y += $rowH
    }

    $g.DrawString("license\ contents:", $fontSub, $emeraldBrush, 32, $y + 8)
    $y += $rowH
    foreach ($lit in $licItems) {
        $g.DrawString("  - " + $lit.Name, $fontMono, $mutedBrush, 44, $y + 8)
        $g.DrawString(("{0:N0} B" -f $lit.Length), $fontSub, $mutedBrush, 500, $y + 8)
        $y += $rowH
    }

    $bmp.Save($outFile, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $g.Dispose()
    Write-Output "Saved folder snapshot: $outFile"
}

# --- 1. INSTALL FLOW ---
$setupExe = "C:\GITHUB\all-base-app\scsetup.exe"
$installDir = Join-Path $env:LOCALAPPDATA "Programs\sc"

Write-Output "Launching $setupExe..."
$proc = Start-Process -FilePath $setupExe -PassThru
$dlg = Wait-DialogByPid -procId $proc.Id
Save-WindowScreenshot -hwnd $dlg -filePath "$outDir\nsis_01_agreement.png"

Wait-ChildAndClick -dlg $dlg -substr "I accept the agreement"
Start-Sleep -Milliseconds 200
Wait-ChildAndClick -dlg $dlg -substr "Next"
Start-Sleep -Milliseconds 400

# Screen 2: Preferences
Save-WindowScreenshot -hwnd $dlg -filePath "$outDir\nsis_02_preferences.png"
Wait-ChildAndClick -dlg $dlg -substr "Install"

# Screen 3: Completed
$closeHwnd = Wait-ChildEnabled -dlg $dlg -substr "Close"
Save-WindowScreenshot -hwnd $dlg -filePath "$outDir\nsis_03_installed.png"
$closeId = [NsisWin32]::GetDlgCtrlID($closeHwnd)
[void][NsisWin32]::PostMessage($dlg, 0x0111, [IntPtr]$closeId, $closeHwnd)
$proc.WaitForExit(5000) | Out-Null

# Verify 3 Naked Files Standard
$rootItems = Get-ChildItem -Path $installDir
$nakedFiles = ($rootItems | Where-Object { -not $_.PSIsContainer } | Select-Object -ExpandProperty Name) | Sort-Object
$dirs = ($rootItems | Where-Object { $_.PSIsContainer } | Select-Object -ExpandProperty Name) | Sort-Object
Write-Output "Naked files in $installDir : $($nakedFiles -join ', ')"
Write-Output "Subdirectories in $installDir : $($dirs -join ', ')"
if (($nakedFiles -join ',') -ne "README.txt,sc.exe,uninstall.exe") {
    throw "3 Naked Files check failed! Found: $($nakedFiles -join ', ')"
}

Render-FolderSnapshot -folderPath $installDir -outFile "$outDir\nsis_04_app_files.png"

# --- 2. UNINSTALL FLOW ---
$uninstExe = Join-Path $installDir "uninstall.exe"
Write-Output "Launching $uninstExe..."
$uproc = Start-Process -FilePath $uninstExe -PassThru
$udlg = Wait-DialogByTitle -titleSubstr "sc v0.0.1 Uninstall"
Save-WindowScreenshot -hwnd $udlg -filePath "$outDir\nsis_05_uninstall.png"

Wait-ChildAndClick -dlg $udlg -substr "Uninstall"
$ucloseHwnd = Wait-ChildEnabled -dlg $udlg -substr "Close"
Save-WindowScreenshot -hwnd $udlg -filePath "$outDir\nsis_06_uninstalled.png"
$ucloseId = [NsisWin32]::GetDlgCtrlID($ucloseHwnd)
[void][NsisWin32]::PostMessage($udlg, 0x0111, [IntPtr]$ucloseId, $ucloseHwnd)
$uproc.WaitForExit(5000) | Out-Null
Start-Sleep -Milliseconds 1500

$stillExists = Test-Path $installDir
$regExists = Test-Path "HKCU:\Software\sc"
$runExists = $null -ne (Get-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "sc" -ErrorAction SilentlyContinue)
Write-Output "Post-uninstall check -> InstallDir exists: $stillExists, HKCU\Software\sc exists: $regExists, Run\sc exists: $runExists"
