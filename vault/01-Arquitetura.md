# 01 - Arquitetura

Binario unico (`src/main.rs`, ~2000 linhas) + modulos. Windows 11, DPI per-monitor v2, COM em STA.

## Processos
- **Dock principal** (`arcdockwin.exe`): so uma copia (mutex `ArcDockWin.Single`).
- **Vigia** (`guard.rs`): o mesmo exe com `--guard <pid>`; se o dock morrer, restaura a barra de tarefas
  do Windows e a animacao nativa de minimizar. Por isso aparecem 2 processos `arcdockwin` - e normal.
- `--after <pid>` (`update.rs`): usado so no auto-atualizador (desligado nesta copia).

## Threads
| Thread | Faz | Onde |
|---|---|---|
| **Principal (UI)** | janelas do dock/barra/paineis, mouse, timers, laco `Peek/Dispatch -> step_docks -> wait_frame` | `main.rs` |
| **anim_thread** (prioridade HIGHEST) | dona das janelas `ArcDockWinAnim`: desenha e apresenta os quadros das animacoes de janela e de menus/paineis | `minimize.rs` |
| **hook_thread** | ganchos do Windows (minimizar/abrir janela, clique de mouse, menus nativos) | `minimize.rs` |
| **pool** (ate 8 threads fixas) | `par_rows()` desenha linhas do quadro em paralelo | `minimize.rs` (`mod pool`) |
| fotos / icones / rede / midia | threads curtas por tarefa | varios |

## Janelas (cada superficie tem um par "vidro + conteudo")
- **Janela de vidro** (`ArcDockWinGlass`, `WS_EX_NOREDIRECTIONBITMAP`): so Composition. Mostra o fundo
  desfocado. Controlada por [[04-Vidro-e-desfoque]] (`glass.rs`).
- **Janela de conteudo** (`ArcDockWin`, camada `UpdateLayeredWindow`, pixels com alfa): tinta, icones, texto.
  Desenhada em CPU com `tiny-skia` num `Pixmap` e copiada para um DIB.
- Mesma ideia para: dock, topbar (por monitor), paineis (`panel.rs`), tooltip, lancador.
- **Camadas de animacao** `ArcDockWinAnim`: `ANIM_LAYER` (janelas abrindo/minimizando) e `UI_LAYER`
  (menus e paineis "Bloco"). Ficam na `anim_thread`.

## Laco principal (resumo)
`PeekMessage/Dispatch` -> `step_docks()` (molas de zoom, slide, mouse) -> `minimize::wait_frame()`
(espera o vblank). Timers pesados (vidro, lista de apps, stats da barra) **pausam enquanto
`minimize::busy()`** (animacao rodando) para nao tomar tempo do quadro.

## Bibliotecas
`windows` 0.62 (muitas features em `Cargo.toml`), `tiny-skia` 0.12, `serde_json`, `windows-numerics/-core/-future`,
`embed-resource` (build, icone). Perfil release: `lto`, `codegen-units=1`, `strip`, `panic=abort`.
