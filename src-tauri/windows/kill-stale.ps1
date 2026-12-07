# Close leftover Anvil processes before the installer overwrites its runtime.
# Runs from the NSIS PREINSTALL hook with $INSTDIR as the first argument.
# Writes everything it does to stdout (the hook captures it into the log).

$ErrorActionPreference = 'Continue'
$installDir = $args[0]
Write-Output "script start, INSTDIR=$installDir"

# Pi's node.exe lives under <InstallDir>\runtime\pi\node\node.exe. Match by
# executable path so an unrelated Node.js process is never touched. Use CIM so
# we get the full path; fall back to Get-Process when WMI is unavailable.
$killCount = 0
try {
  $nodes = Get-CimInstance Win32_Process -Filter "Name = 'node.exe'" -ErrorAction Stop
  foreach ($p in $nodes) {
    $path = $p.ExecutablePath
    Write-Output ("node pid=" + $p.ProcessId + " path=" + $path)
    if ($path -and $path -like "*Anvil*runtime*pi*") {
      try {
        Stop-Process -Id $p.ProcessId -Force -ErrorAction Stop
        Write-Output ("  KILLED node " + $p.ProcessId)
        $killCount++
      } catch {
        Write-Output ("  FAILED to kill node " + $p.ProcessId + ": " + $_.Exception.Message)
      }
    } else {
      Write-Output "  left alone (not an Anvil runtime node)"
    }
  }
} catch {
  Write-Output ("CIM node enumeration failed: " + $_.Exception.Message)
  try {
    $nodes = Get-Process node -ErrorAction SilentlyContinue
    foreach ($p in $nodes) {
      $path = $p.Path
      Write-Output ("node pid=" + $p.Id + " path=" + $path)
      if ($path -and $path -like "*Anvil*runtime*pi*") {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        Write-Output ("  KILLED node " + $p.Id)
        $killCount++
      }
    }
  } catch {
    Write-Output ("Get-Process fallback failed: " + $_.Exception.Message)
  }
}

# A still-running Anvil.exe can hold the same files during a busy shutdown.
try {
  $apps = Get-CimInstance Win32_Process -Filter "Name = 'Anvil.exe'" -ErrorAction Stop
  foreach ($p in $apps) {
    Write-Output ("Anvil pid=" + $p.ProcessId + " path=" + $p.ExecutablePath)
    try {
      Stop-Process -Id $p.ProcessId -Force -ErrorAction Stop
      Write-Output ("  KILLED Anvil " + $p.ProcessId)
      $killCount++
    } catch {
      Write-Output ("  FAILED to kill Anvil " + $p.ProcessId + ": " + $_.Exception.Message)
    }
  }
} catch {
  Write-Output ("CIM Anvil enumeration failed: " + $_.Exception.Message)
}

Write-Output ("total killed=" + $killCount)
Write-Output "script end"
