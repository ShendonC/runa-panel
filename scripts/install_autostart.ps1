#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Switch from legacy TURZX.exe (~340 MB RAM) to native Rust runa-panel (~30-45 MB RAM).
    Stops TURZX.exe, disables TempMonitor_8 scheduled task (kept for rollback), registers
    a silent Highest-level RunaPanel logon task (for PawnIO + WinUSB + tray), and starts it.
#>
$ErrorActionPreference = 'Stop'
$workDir = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$logFile = Join-Path $workDir 'local\install.log'
New-Item -ItemType Directory -Force -Path (Split-Path $logFile) | Out-Null
Start-Transcript -Path $logFile -Force | Out-Null

$exe = Join-Path $workDir 'target\release\runa-panel.exe'

if (-not (Test-Path $exe)) {
    throw "Release binary not found: $exe (run 'cargo build --release' first)"
}

Write-Output "[1/4] Stopping legacy TURZX.exe..."
Get-Process -Name 'TURZX' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 600

Write-Output "[2/4] Disabling legacy TempMonitor_8 task (kept intact for rollback)..."
$legacyTask = Get-ScheduledTask -TaskName 'TempMonitor_8' -ErrorAction SilentlyContinue
if ($legacyTask) {
    Disable-ScheduledTask -TaskName 'TempMonitor_8' | Out-Null
}

Write-Output "[3/4] Registering silent RunaPanel logon task (Highest, no UAC on logon)..."
$existing = Get-ScheduledTask -TaskName 'RunaPanel' -ErrorAction SilentlyContinue
if ($existing) {
    Stop-ScheduledTask -TaskName 'RunaPanel' -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName 'RunaPanel' -Confirm:$false
}
Get-Process -Name 'runa-panel' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

$action = New-ScheduledTaskAction -Execute $exe -WorkingDirectory $workDir
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1)

Register-ScheduledTask `
    -TaskName 'RunaPanel' `
    -Description 'Runa Panel - Native Rust WinUSB Hardware Monitor & Scene Studio for TURZX 8.8' `
    -Action $action `
    -Trigger $trigger `
    -Principal $principal `
    -Settings $settings | Out-Null

Write-Output "[4/4] Starting RunaPanel..."
Start-ScheduledTask -TaskName 'RunaPanel'
Start-Sleep -Seconds 2

$proc = Get-Process -Name 'runa-panel' -ErrorAction SilentlyContinue
if ($proc) {
    $privMb = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
    $wsMb = [math]::Round($proc.WorkingSet64 / 1MB, 1)
    Write-Output "OK! runa-panel.exe active (PID=$($proc.Id), Priv=${privMb} MB, WS=${wsMb} MB)."
} else {
    Write-Warning "Task started, but process has not appeared yet - inspect $workDir\local\runa-panel.log"
}
Stop-Transcript | Out-Null
