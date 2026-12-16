# 07 - Integracao com o otimizador

O WebDark leva o `lumina.exe` dentro dele, instala, atualiza e muda as opcoes (`dock.py`, tela Dock). O dock
continua um programa separado, com o vigia.

## Mensagens registradas (`RegisterWindowMessageW`, para as janelas de classe `Lumina`)
| Mensagem | Uso |
|---|---|
| `Lumina.Game` | `wParam` = PID do jogo, 0 = acabou. O aviso vence em 15 s (`gamemode::LEASE`): o WebDark repete a cada 4 s |
| `Lumina.Query` | resposta: bit 0 = entende os avisos, bit 1 = modo jogo ligado. Docks antigas respondem 0 |
| `Lumina.Reload` | le `settings.txt` e `animation.txt` de novo e aplica |

Mensagem registrada tem numero dado pelo Windows: dock antiga ignora, sem erro.

## Modo jogo (`gamemode.rs`)
Sem o WebDark tambem funciona: PID avisado na frente, ou tela cheia numa pasta de jogos / Direct3D exclusivo.
Volta 4 s depois de o jogo sair da tela. Cortes (`game_*`): vidro liso, sem animacao de minimizar (nem os ganchos
globais dela), barra parada, tecla Windows do Windows, plano de fundo pausado, memoria devolvida (prioridade
baixa so sem os ganchos globais ligados). O dock nunca muda ajuste do Windows.

## Cuidados
- Rodar dois otimizadores de vidro/animacao ao mesmo tempo gera conflito (ex.: animacao nativa de minimizar desligada por este app via `MinAnimate`).
- Prioridade alta da `anim_thread` e o pool de ate 8 threads: considerar em PCs com poucos nucleos.
