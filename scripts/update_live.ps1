#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Atomically swaps the running RunaPanel binary with the newly built staged release binary,
    cleans up the obsolete legacy TempMonitor_8 task if present, and restarts RunaPanel.
#>
$ErrorActionPreference = 'Stop'
$workDir = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$logFile = Join-Path $workDir 'local\update.log'
New-Item -ItemType Directory -Force -Path (Split-Path $logFile) | Out-Null
Start-Transcript -Path $logFile -Force | Out-Null

$staged = Join-Path $workDir 'target_stage\release\runa-panel.exe'
$dest   = Join-Path $workDir 'target\release\runa-panel.exe'

if (-not (Test-Path $staged)) {
    throw "Staged binary not found: $staged (build with: cargo build --release --target-dir target_stage)"
}

Write-Output "[1/4] Stopping active RunaPanel..."
Stop-ScheduledTask -TaskName 'RunaPanel' -ErrorAction SilentlyContinue
Get-Process -Name 'runa-panel' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

Write-Output "[2/4] Swapping release binary..."
New-Item -ItemType Directory -Force -Path (Split-Path $dest) | Out-Null
Copy-Item -Path $staged -Destination $dest -Force

Write-Output "[3/4] Removing obsolete legacy TempMonitor_8 task (if present)..."
$old = Get-ScheduledTask -TaskName 'TempMonitor_8' -ErrorAction SilentlyContinue
if ($old) {
    Unregister-ScheduledTask -TaskName 'TempMonitor_8' -Confirm:$false
}

Write-Output "[4/4] Starting updated RunaPanel..."
Start-ScheduledTask -TaskName 'RunaPanel'
Start-Sleep -Seconds 2

$proc = Get-Process -Name 'runa-panel' -ErrorAction SilentlyContinue
if ($proc) {
    $privMb = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
    Write-Output "OK! Updated RunaPanel active (PID=$($proc.Id), Priv=${privMb} MB)."
} else {
    Write-Warning "Process has not appeared yet; inspect $workDir\local\runa-panel.log"
}
Stop-Transcript | Out-Null
