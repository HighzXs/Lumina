# 08 - Historico e pendencias

## Feito (resumo)
- Animacao Bloco (abrir/minimizar) + editor + predefinicoes; mola estilo Apple; desfoque de movimento liso.
- Fluidez 60 fps real ([[03-Animacoes-e-fluidez]]).
- Lancador estilo Spotlight (tecla Windows) com animacao e dock subindo; busca por apelido ("cmd" acha o Prompt de Comando).
- Barra do topo: bloco de musica (gradiente da capa + mini player com hover), aviso "Preciso da sua atencao" do Claude, uso do Claude/Codex.
- Menus nativos e paineis com animacao Bloco; janelas novas nascem do clique.
- Zoom do dock: nao cai mais com o cursor sobre a parte transparente entre icones (`mouse_over` em `WM_MOUSELEAVE` e `edge_tick`).
- Vidro proprio (beta) + personalizacao + predefinicoes ([[04-Vidro-e-desfoque]]); pacote instalador para amigo.

## Pendente / ideias
- **Arrumar o desfoque proprio e o Liquid Glass** (marcados beta; dono quer revisitar).
- Salvar mais preferencias como predefinicoes (animacao e vidro ja tem).
- Quadro de 33 ms ocasional no 2o quadro do minimizar.
- Testar no Windows 10 (nao testado; icones usam Segoe MDL2 la).
- Integracao com o otimizador do dono ([[07-Integracao-com-o-otimizador]]).

## Historico detalhado
Veja `../PROXIMOS.md` (anotacoes datadas do dono/Claude) e os `//!` no topo de cada arquivo de `src/`.

## 0.6.0: virou Lumina (fork do ArcDockWin, repo HighzXs/Lumina)

- Nome novo em exe, classes de janela, `%APPDATA%\Lumina` e chave Run. Quem tinha o ArcDockWin é migrado pelo WebDark (`dock.py`).
- Ícones do lançador: `WM_ICONS` (WM_APP+58) vai para a janela do dock, não para a barra do topo (que pode estar desligada). A pré-carga carrega o ícone de todos os apps do dia a dia.
- Rolagem do lançador desliza: `Widget::List.offset`, `PanelContent::animating/step`, `TIMER_ANIM` em `panel.rs`.
- A atualização é feita pelo WebDark (release `vX.Y.Z` com `lumina.exe`); `auto_update=0`.
