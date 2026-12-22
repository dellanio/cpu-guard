#Requires -RunAsAdministrator
# Instala o cpu-guard e o inicia junto com o Windows, com permissao de administrador.
# Uso: .\install.ps1            (procura cpu-guard.exe nesta pasta ou em target\release)
#      .\install.ps1 -Remover
param([string]$Exe, [switch]$Remover)
$ErrorActionPreference = 'Stop'
$nome = 'cpu-guard'
# Program Files: so administradores alteram o executavel que roda com privilegio.
$pasta = Join-Path $env:ProgramFiles $nome
$destino = Join-Path $pasta 'cpu-guard.exe'

if (-not $Remover) {
    if (-not $Exe) {
        $Exe = "$PSScriptRoot\cpu-guard.exe", "$PSScriptRoot\target\release\cpu-guard.exe" |
            Where-Object { Test-Path $_ } | Select-Object -First 1
    }
    if (-not $Exe -or -not (Test-Path $Exe)) { throw 'cpu-guard.exe nao encontrado. Compile com: cargo build --release' }
}

# Para pelo proprio programa, para ele soltar os processos antes de sair.
if ((Test-Path $destino) -and (Get-Process $nome -ErrorAction SilentlyContinue)) {
    $p = Start-Process $destino 'parar' -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw 'O cpu-guard em execucao nao parou.' }
    Start-Sleep 1
}

if ($Remover) {
    Unregister-ScheduledTask $nome -Confirm:$false -ErrorAction SilentlyContinue
    if (Test-Path $destino) { Remove-Item $destino }
    if ((Test-Path $pasta) -and -not (Get-ChildItem $pasta)) { Remove-Item $pasta }
    "Removido. Configuracao e log continuam em $env:LOCALAPPDATA\$nome"
    return
}

New-Item $pasta -ItemType Directory -Force | Out-Null
Copy-Item $Exe $destino -Force
Unblock-File $destino

$usuario = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$tarefa = @{
    TaskName  = $nome
    Action    = New-ScheduledTaskAction -Execute $destino
    Trigger   = New-ScheduledTaskTrigger -AtLogOn -User $usuario
    Principal = New-ScheduledTaskPrincipal -UserId $usuario -LogonType Interactive -RunLevel Highest
    Settings  = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit ([TimeSpan]::Zero) -Priority 4 -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
}
Register-ScheduledTask @tarefa -Force | Out-Null
Start-ScheduledTask $nome
Start-Sleep 3
if (Get-Process $nome -ErrorAction SilentlyContinue) {
    "Instalado e rodando. Log e configuracao: $env:LOCALAPPDATA\$nome"
} else {
    Write-Warning 'Instalado, mas ainda nao esta rodando. Saia e entre de novo no Windows.'
}
