param([string]$Action = "dump")
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Win32 {
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
}
"@
$p = Get-Process RCH -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $p) { Write-Output "NO_RCH"; exit 1 }
$h = $p.MainWindowHandle
Write-Output ("PID=" + $p.Id + " TITLE=" + $p.MainWindowTitle + " HWND=" + $h + " VISIBLE=" + [Win32]::IsWindowVisible($h) + " RESPONDING=" + $p.Responding)
if ($Action -eq "close") {
  [Win32]::PostMessage($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
  Start-Sleep -Milliseconds 1500
  $p.Refresh()
  Write-Output ("AFTER_CLOSE ALIVE=" + (-not $p.HasExited) + " VISIBLE=" + [Win32]::IsWindowVisible($h))
}
if ($Action -eq "closedump") {
  [Win32]::PostMessage($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
  Start-Sleep -Milliseconds 1800
  $p.Refresh()
  Write-Output ("AFTER_CLOSE ALIVE=" + (-not $p.HasExited) + " VISIBLE=" + [Win32]::IsWindowVisible($h))
}
if ($Action -eq "dump" -or $Action -eq "closedump") {
  $root = [System.Windows.Automation.AutomationElement]::FromHandle($h)
  $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
  Write-Output ("UIA_COUNT=" + $all.Count)
  foreach ($el in $all) {
    $name = $el.Current.Name
    $ct = $el.Current.ControlType.ProgrammaticName
    if ($name -and ($name.Length -gt 0)) { Write-Output ("UIA " + $ct + " | " + $name) }
  }
}
if ($Action -eq "kill") {
  Stop-Process -Id $p.Id -Force
  Write-Output "KILLED"
}
if ($Action -eq "show") {
  [Win32]::ShowWindow($h, 9) | Out-Null
  [Win32]::SetForegroundWindow($h) | Out-Null
  Write-Output "SHOWN"
}
