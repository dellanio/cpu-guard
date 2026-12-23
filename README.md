# cpu-guard

Sentinela leve para Windows, em Rust, que impede a CPU de travar o computador. Quando o uso **total** passa de 90%, ele limita os processos mais pesados e devolve tudo ao normal quando a carga baixa.

## Como funciona

Pense num salão de festa: quando lota, quem chega ainda entra, mas ninguém pisa na área reservada.

1. A cada segundo, lê o uso total da CPU. Com a máquina tranquila, não faz mais nada.
2. **90% ou mais por 2 segundos:** liga a trava. Todos os programas deixam de usar alguns núcleos, que ficam reservados para o Windows (3 de 16, 2 de 8, 1 de 4). Os que usam 1% ou mais da CPU também perdem prioridade, menos a janela em uso.
3. **Quem chegar depois também entra na trava:** na hora, se foi aberto por um programa já limitado, ou em cerca de 1 segundo. Não é preciso cadastrar nada.
4. **Abaixo de 70% por 10 segundos:** devolve as prioridades. Com poucos núcleos, esse ponto é menor (65% com 4).
5. **10 minutos de calma:** desliga a trava e tudo volta ao estado original.

Só ficam de fora os processos essenciais do Windows, a janela do terminal (não o que roda nela) e o que o Windows não deixa alterar, como o antivírus. Ele nunca encerra processos. O estado original fica gravado em disco: se o sentinela cair, a próxima execução desfaz o que ficou pendente.

O custo é tempo: com a trava ligada, tarefas pesadas podem demorar mais para terminar.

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
