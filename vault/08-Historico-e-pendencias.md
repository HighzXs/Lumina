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

## Wallpaper Engine cai quando o dock abre (reduzido, nao resolvido; 2026-12-23)
Quedas do `wallpaper64.exe` 1 a 2 s depois de o dock abrir: 22/12 00:46, 23/12 08:54 e 09:15. A maioria das aberturas nao
derruba. Os despejos mostram sempre o mesmo ponto: `CreateClone` da `cloneextensions64.dll` volta de um `CreateWindowExW` e
a DLL ja foi descarregada. Ou seja, ele cai no meio de uma recarga do papel de parede. E defeito dele.

Duas coisas do dock provocam recarga (medido):
- `TaskbarCreated` na janela `WPEEventWindow`. A mesma janela devolve o icone da bandeja, entao nao da para nunca avisar.
- A area util da tela mudar (barra do Windows some, topo reservado). Quem avisa e o Windows; nao da para evitar.

O que mudou (`taskbar::announce`): essa janela nao e avisada ao fechar nem ao abrir; so no segundo pedido (3 s), se o icone
nao estiver aqui, e por `PostMessage` (nao interrompe uma recarga). Antes: 3 avisos por troca, 3 a 4 recargas.
A queda nao foi reproduzida so com avisos (58 tentativas por jeito), entao a colisao aviso + area util e hipotese.
A queda das 09:15 foi com uma versao intermediaria, que ainda avisava ao abrir.
Se voltar a cair: no Wallpaper Engine, usar papel de parede por monitor em vez de duplicado deve evitar o `CreateClone`
(nao testado).
Cuidado ao testar: caido, o processo continua vivo enquanto a janela de erro esta aberta. Conferir os `.mdmp`.

## Instalada no PC do dono para uso real (2026-12-23 11:55)
Codigo de `f424cf4` mais a mudanca solta em `tray.rs` (log dos cliques na bandeja), ainda como 0.6.0.
Copia da anterior ao lado: `lumina.exe.0.6.0-antes-23dez.bak`. Antes de lancar: uso por uns dias, jogo de verdade, outro PC
e Windows 10, subir a versao, e corrigir `.github/workflows/release.yml` (ainda usa `arcdockwin.exe`).

12:20: trocada pelo codigo de `18c88b4` (vidro novo). Copia da anterior: `lumina.exe.antes-vidro-novo.bak`.

Primeiro jogo de verdade (12:28 a 12:31, Roblox, experiencia pesada de GPU): o modo jogo ligou e desligou sozinho, sem
travada no registro e sem queda do Wallpaper Engine. O dono nao notou problema. Quadros por segundo do jogo nao foram
medidos. Falta uma partida longa e outros jogos.

## Travada com o Virtual DJ e vidro que engasga (2026-12-26)
Virtual DJ aberto das 17:24 as 17:54. Das 17:35 as 17:44 tudo ficou lento ao mesmo tempo: ate ler a CPU levou 0,37 s, criar
thread 1,5 s e o Explorer nao respondia; o dock ficou 4,4 s parado numa pergunta do modo jogo. Quem encheu o PC nao da para
saber: o dock nao guardava CPU, placa nem RAM (agora guarda, em `consumo.log` e junto de cada travada).
Feito: leitura da tela pela placa ([[04-Vidro-e-desfoque]]); modo jogo, lista de apps e cor da barra fora da thread do dock;
esconder a barra do Windows sem esperar o Explorer (`ShowWindowAsync`); thread das janelas com prioridade acima do normal;
alivio com programa pesado ([[07-Integracao-com-o-otimizador]]); desfoque proprio como padrao.
**Aberto:** ao abrir painel, raramente (3 em ~40 no dia) o envio do 3o ou 4o quadro para 80 a 700 ms. Nao reproduzido em 207
aberturas imitadas; foto da tela, brilho por DDC/CI e leitura da NVIDIA testados isolados e descartados.

## Menu do Kaspersky na bandeja (2026-12-26)
O botao direito nao abria o menu: o icone dele e versao 3 e o dock so mandava `WM_CONTEXTMENU` (e `NIN_SELECT`) a partir da 4. O Explorer manda ja na 3. Confirmado no proprio Kaspersky; ver `tray::click_messages`.
