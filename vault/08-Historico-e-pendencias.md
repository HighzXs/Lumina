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

## Depois da 0.6.0 (branch `claude/leve-modo-jogo`, ainda sem release)

- Vidro parado, desfoque ao vivo so como opcao, envio por WARP ([[04-Vidro-e-desfoque]]).
- Modo jogo e conversa com o WebDark ([[07-Integracao-com-o-otimizador]]).
- Corrigido: dock subindo e descendo em tela cheia com o cursor na borda; sair do dock reabria pelo vigia.
- Medido (i7-9750H, jogo falso): memoria na RAM no jogo 79 -> 12 MB (privada igual, ~26 MB); CPU com o cursor na borda 12,4% -> ~0.
- Para chegar nos usuarios: subir a versao, publicar o release e copiar o exe novo para `dock/` do WebDark.
- Sem teste em jogo de verdade, Windows 10 ou outro PC.

## Uso e aviso do Claude/Codex (depois da 0.6.0)
Bugs corrigidos: o gancho gravava na pasta antiga (`ArcDockWin`) e dentro da copia privada MSIX; um arquivo so para
todas as sessoes (uma apagava o aviso da outra); o Codex nao tinha aviso; sem a API, o % velho ficava na barra mesmo
depois de renovar. O limite do Codex agora sai dos logs dele (`rate_limits`) quando o login vence.
Falta: instalar os ganchos (so o dono pode aprovar; nada os instala para outros usuarios) e sair uma release.

## Barra por cima da tela cheia e dos apps (2026-12-23)
- Tela cheia: a barra so se escondia com o aviso do Explorer (`ABN_FULLSCREENAPP`), que nao veio para uma janela de 1920x1081. Agora ela mesma olha a janela em foco (`fills`) e continua escondida se o foco for para o outro monitor.
- Topo dos apps coberto: a bandeja falsa (`tray.rs`) fica na frente da do Explorer, e o `SHAppBarMessage` do proprio dock passava por ela. O registro chegava ao Explorer; a posicao nao, embora a resposta fosse "ok". Ao abrir funcionava porque a barra reserva antes de a bandeja existir; qualquer pedido depois disso perdia a reserva. `taskbar::direct` poe a barra do Explorer na frente so durante o pedido (barra e modo barra de tarefas).
- Rede de seguranca: `keep_reserved` confere a reserva e pede de novo (log `reserva do topo perdida`). Provocado nos dois monitores: volta em 0,6 a 3 s.
- A 0.6.0 instalada ficou presa ao fechar com um app em tela cheia aberto e so saiu quando ele fechou. Causa nao investigada: fechar o app em tela cheia antes de trocar o dock.

## Wallpaper Engine cai quando o dock abre (aberto, 2026-12-23)
As duas quedas do `wallpaper64.exe` que o registro do dock cobre foram ate 2 s depois de o dock abrir: 22/12 00:46:19 (dock
00:46:18) e 23/12 08:54:17 (dock 08:54:16). Nem toda abertura derruba (23/12 08:31, 08:47 e 08:48 nao). A falha e
em `cloneextensions64.dll_unloaded`: o programa executa uma DLL dele que ja descarregou. Suspeita: o aviso
`TaskbarCreated` que o `tray.rs` manda a todos ao abrir e fechar (e repete pouco depois), que o Wallpaper Engine
trata como reinicio do Explorer. Nao corrigido nem provado.
