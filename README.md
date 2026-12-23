# cpu-guard

Sentinela leve para Windows, em Rust, que impede a CPU de travar o computador. Quando o uso **total** passa de 90%, ele limita os processos mais pesados e devolve tudo ao normal quando a carga baixa.

## Como funciona

1. A cada segundo, lê o uso total da CPU. Com a máquina tranquila, não faz mais nada.
2. **90% ou mais por 2 segundos:** os processos em segundo plano que mais consomem perdem prioridade e deixam de usar alguns núcleos, que ficam livres para o resto do sistema (3 de 16, 2 de 8, 1 de 4).
3. **Se não bastar:** a janela em uso também cede esses núcleos, mas mantém a prioridade.
4. **Abaixo de 70% por 10 segundos:** tudo volta ao estado original. Com poucos núcleos, esse ponto é menor (65% com 4).

Ele nunca encerra processos. Explorer, processos do Windows e o terminal são protegidos, mas **o que o terminal inicia pode ser limitado**. O estado original fica gravado em disco: se o sentinela cair, a próxima execução desfaz o que ficou pendente.

O custo é tempo: com os núcleos reservados, tarefas pesadas demoram mais para terminar.

## Instalar

Precisa de Windows 10 ou 11 de 64 bits. Com o [Rust](https://rustup.rs) instalado, num PowerShell **como administrador**:

```powershell
cargo build --release
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

Ele passa a iniciar com o Windows. Para remover: `powershell -ExecutionPolicy Bypass -File .\install.ps1 -Remover`.

## Usar

Um escudo verde fica perto do relógio (se não aparecer, está na setinha **^**; arraste-o para fora). Passe o mouse para ver a situação e clique para ver o resumo de hoje e dos últimos 7 dias:

```
Agiu 40 vezes e limitou 240 processos, por 2 h 13 min.
CPU: 97% ao agir, 84% em média depois.
```

Um processo limitado em duas ocasiões conta duas vezes.

Log e configuração ficam em `%LOCALAPPDATA%\cpu-guard`. O log recomeça a cada 7 dias e o anterior fica em `cpu-guard.old.log`. Para acompanhar ao vivo:

```powershell
Get-Content "$env:LOCALAPPDATA\cpu-guard\cpu-guard.log" -Wait -Encoding UTF8
```

Edite `config.txt` para mudar limites ou proteger programas. Depois, num PowerShell como administrador, reinicie:

```powershell
Start-Process "$env:ProgramFiles\cpu-guard\cpu-guard.exe" parar -Wait
Start-ScheduledTask cpu-guard
```

Para parar, use só a primeira linha. Não encerre pelo Gerenciador de Tarefas: os processos continuariam limitados até a próxima execução.

## Limites conhecidos

- **WSL2, Hyper-V e Docker Desktop:** o Windows não deixa limitar a máquina virtual (`vmmem`). No WSL2, defina `processors=` em `%USERPROFILE%\.wslconfig`.
- **Gerenciador de Tarefas:** pode mostrar um valor maior que o do log, porque algumas versões do Windows consideram a frequência turbo. Se ele marcar 100% e o sentinela não agir, reduza `limite`.
- **Só CPU:** não evita travamentos por falta de RAM ou disco lento. O log mostra a RAM livre em cada ação.
- **Mais de 64 núcleos lógicos:** nem todos os processos podem ter os núcleos restringidos.

## Desenvolver

`cargo test` roda os testes de lógica em qualquer sistema. No Windows, também roda testes que saturam a CPU de verdade.
