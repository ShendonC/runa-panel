#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Rollback: stops runa-panel, disables RunaPanel task, re-enables legacy TempMonitor_8 and starts TURZX.exe.
#>
$ErrorActionPreference = 'Stop'

Write-Output "[1/3] Parando runa-panel..."
Stop-ScheduledTask -TaskName 'RunaPanel' -ErrorAction SilentlyContinue
Disable-ScheduledTask -TaskName 'RunaPanel' -ErrorAction SilentlyContinue | Out-Null
Get-Process -Name 'runa-panel' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

Write-Output "[2/3] Reabilitando tarefa TempMonitor_8..."
$legacyTask = Get-ScheduledTask -TaskName 'TempMonitor_8' -ErrorAction SilentlyContinue
if ($legacyTask) {
    Enable-ScheduledTask -TaskName 'TempMonitor_8' | Out-Null
    Write-Output "[3/3] Iniciando TURZX.exe..."
    Start-ScheduledTask -TaskName 'TempMonitor_8'
} else {
    Write-Warning "Tarefa TempMonitor_8 nao encontrada."
}
Write-Output "Rollback concluido."
