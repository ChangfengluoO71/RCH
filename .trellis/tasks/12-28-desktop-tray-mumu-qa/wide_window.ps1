param([string]$Action = "max", [int]$X = 0, [int]$Y = 0, [string]$Text = "", [string]$Keys = "")
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WideWin {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
"@
Add-Type -AssemblyName System.Windows.Forms
$p = Get-Process RCH -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $p) { Write-Output "NO_RCH"; exit 1 }
$h = $p.MainWindowHandle
[WideWin]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 250
if ($Action -eq "max") {
  [WideWin]::ShowWindow($h, 3) | Out-Null
  Start-Sleep -Milliseconds 700
  $r = New-Object WideWin+RECT
  [WideWin]::GetWindowRect($h, [ref]$r) | Out-Null
  Write-Output ("MAX " + $r.Left + "," + $r.Top + "," + $r.Right + "," + $r.Bottom)
}
if ($Action -eq "click") {
  [WideWin]::SetCursorPos($X, $Y) | Out-Null
  Start-Sleep -Milliseconds 120
  [WideWin]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
  [WideWin]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 350
  Write-Output "CLICK $X,$Y"
}
if ($Action -eq "type") {
  [System.Windows.Forms.SendKeys]::SendWait("^a")
  Start-Sleep -Milliseconds 100
  if ($Text -ne "") { [System.Windows.Forms.SendKeys]::SendWait($Text) }
  Start-Sleep -Milliseconds 350
  Write-Output "TYPED"
}
if ($Action -eq "keys") {
  Start-Sleep -Milliseconds 150
  [System.Windows.Forms.SendKeys]::SendWait($Keys)
  Start-Sleep -Milliseconds 350
  Write-Output "KEYS"
}
