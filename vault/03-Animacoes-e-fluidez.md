# 03 - Animacoes e fluidez (o trabalho de 60 fps)

Tudo em `src/minimize.rs`. Resultado medido no PC do dono (monitor 60 Hz): **abrir 57-60 quadros/s,
minimizar 57-62, menus 58-61, quase todos os intervalos de 17 ms** (antes: ~18-20 quadros/s, "3 quadros" na camera lenta).

## A animacao "Bloco"
Uma "foto" da janela vira um bloco retangular arredondado que voa entre a janela e o icone do dock
(minimizar) ou do ponto de clique/icone ate a janela (abrir). Tambem vale para menus e paineis
(saem do item e voltam a ele ao fechar). Perfil editavel em Configuracoes -> Animacoes ([[05-Configuracao-e-arquivos]]):
curva de velocidade (pontos), duracao, mola ("Apple"), arredondamento, desfoque de movimento, "comeca a sumir em".

## Causas da falta de fluidez e correcoes (o que o otimizador pode reaproveitar)
1. **`DwmFlush` depois do trabalho** custava trabalho + 16,7 ms por quadro. Trocado por
   `IDXGIOutput::WaitForVBlank` em `minimize::wait_frame()` (cai para `DwmFlush` se falhar).
   Ritmo: **trabalhar logo apos o vblank, nao depois**.
2. **Threads criadas a cada quadro** (~3 ms). Agora **pool fixo** (`mod pool`, ate 8 threads) com
   `par_rows()` dividindo as linhas do quadro.
3. **Laco de cor**: caminho de ponto fixo 16.16 quando ha 1 amostra; media por "lanes" empacotadas com varias;
   **mips da foto em 1/2 e 1/4** (`half_size`) para blocos pequenos/rapidos.
4. **Amostras de desfoque de movimento adaptativas**: `max_k` com orcamento de 45% do periodo do quadro;
   teto por area `cap = (3_000_000/area).clamp(1,max_k)`; `k=1` com movimento < 8 px; `max_k` comeca em 4 para DIB > 1 Mpx.
5. **Thread propria de animacao** (`anim_thread`, `THREAD_PRIORITY_HIGHEST`): o dock recebia uma enxurrada de
   avisos de janela do Windows enquanto o app abria (10-40 ms por quadro). Agora o dock so monta o quadro 0 e
   entrega (`send_job -> WM_ANIM_JOB`); a thread desenha e apresenta. Menus/paineis tambem (`ui_start -> WM_UI_JOB`).
6. **Timers pesados esperam** durante `busy()` (`STARTING || JOBS > 0`): vidro, lista de apps, stats/musica da barra.
7. **Foto da janela nova**: tirada aos 35 ms, repete a cada 20 ms se vier vazia (`blank()`), ate 150 ms;
   mips construidos na thread da foto; foto que chega depois de 60% da animacao e ignorada ("tarde (ignorada)").
8. **Primeiro passo espera um vblank** depois do quadro 0 (evita quadro duplo).

## Modo leve
Configuracoes -> Animacoes -> "Modo leve" (`light_anim=1`): sem desfoque de movimento e, em telas > 75 Hz,
um quadro sim, um nao. Medido: normal 14,1 ms/quadro, leve 6,6 ms (janela 1000x700).

## Como medir
- Linhas `anim ...` no `lumina.log`, ex.: `anim abrir: 21 quadros em 466 ms (45/s; tela 60 Hz), desenho medio 9.4 ms, ... intervalos [..]`.
- Benchmarks (release): `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`
  (`bench_morph`, `bench_present`, `bench_parts`). `bench_present` (janela 1600x900): 25 -> 58 quadros/s normal, 35 -> 61 leve.
- Problema restante (aceito): as vezes um quadro de 33 ms no 2o quadro do minimizar (~3 em 20).

## Molas (fluidez do dock)
`spring()` em `main.rs`: zoom do dock, esconder/mostrar, subida com o lancador (`WM_DOCK_LIFT`). Parametros
`HOVER_RESPONSE`, `SLIDE_RESPONSE`, `SLIDE_DAMPING`. Mudar o alvo no meio nao da tranco (a velocidade continua).
`animprof::spring` (controle "Mola") para o bloco.

## Nada pesado na thread do dock
Tudo que espera outro programa, o disco ou o compositor sai da thread do dock (ela desenha a animacao):
- Icone de app que acabou de abrir: `apps::request_icon` (thread propria com COM, cache de 48), chega por
  `apps::WM_ICONS`. Medido: ~25 ms por app no shell (80 ms com 3 apps novos) -> 0 na thread.
- Foto do desfoque proprio: ver [[04-Vidro-e-desfoque]].
- Repasse de icones da bandeja ao Explorer: `tray::forward_later`. Ainda sincrono: AppBar e outras
  mensagens que o app espera resposta (`tray::forward`, ate 1 s; visto 50-100 ms no registro).
- Avisos do Claude/Codex (`waiting::poll`): a barra perguntava a cada 0,4 s lendo a pasta e os arquivos; agora
  uma thread le e a barra recebe a ultima resposta (vale na pergunta seguinte, +0,4 s).
- Lixeira (`stacks::check_trash`): `SHQueryRecycleBin` levava 9 ms em geral e ate 70; se mudou, chega
  `stacks::WM_TRASH_STATE`.
- `stall.rs` registra no `lumina.log` o que passar de 100 ms ("lento: ...") e congelamento > 1 s ("TRAVOU").
  Diz o timer e a etapa mais demorada: quem faz varias coisas numa mensagem marca com `stall::step("nome")`.
  Menu aberto/arrastar nao conta: a vigia cutuca a janela com WM_NULL e, se responde, e laco proprio.

### Travadas de 2026-12-21/22 (causa ainda nao provada)
Registro: travadas de 1,3 a 20,6 s em timers da barra e do dock. As 4 copias de sombra do Windows (VSS) feitas com o
dock aberto coincidem com uma travada (a de 20,6 s: copia de 21:15:26 a 21:15:50). Suspeita: leitura de disco na thread do
dock (avisos e Lixeira, ja tiradas). Gravar 1 GB no disco nao reproduziu. As outras travadas nao tem copia de sombra
perto. Na proxima, ver a `etapa` no `lumina.log`.

Em 2026-12-23 a etapa apareceu quatro vezes: avisos (1,5 s e 3 s), musica (1,7 s) e Lixeira (0,27 s). As tres so tem em
comum criar uma thread. Agora quem cria e uma thread fixa (`bg::spawn`); se a criacao demorar mais de 100 ms, o registro
diz `thread nova levou N ms`. Confirmado em 2026-12-23 08:31:50, logo depois
de abrir: `thread nova levou 982 ms`, sem travar o dock. Por que o Windows demora a criar a thread nao se sabe, nem se
as travadas antigas, sem etapa no registro, tinham a mesma causa. Descartado: o sino (os
avisos eram `done`) e as opcoes (em memoria).

## Ideias para o sistema inteiro (se o otimizador quiser)
- Desligar a animacao nativa de minimizar enquanto a propria roda (`disable_native`/`restore_native`, `MinAnimate`).
- Padrao "thread de alta prioridade + pacing por vblank + pool fixo" serve para qualquer overlay animado.

## Pisca ao minimizar (2026-12-31)
A janela some no quadro em que minimiza, mas o aviso chega depois e o dock ainda calculava o destino (escondido, tinha de reaparecer)
antes de por a foto na tela: vao vazio. Agora: (1) ao soltar o "_" com certeza, a foto ja cobre a janela (`WM_COVER`, some em 350 ms se
nao minimizar); (2) no aviso, a foto vai antes do destino; (3) app que desenha os proprios botoes (Discord) e fotografado no clique, em
vez de usar a foto velha do foco. O registro diz `minimizar: aviso em N ms, preparo em N ms`.
No clique do icone do dock (`apps::activate`) a foto tambem cobre antes: `cover_now` espera o quadro chegar a tela e so depois minimiza.
O teste `minimizar_nao_pisca` (ignorado, abre um quadrado rosa por 7 s) filma: 4 de 4 antes, 0 de 4 depois. As threads que desenham o
bloco subiram de prioridade: com o PC a 97%, os primeiros quadros levavam ate 50 ms.

## Piscada no Alt+Tab (2026-12-31)
Quem restaura e o Windows: o aviso chega com a janela ja na tela, e esconde-la para animar fazia ela aparecer, sumir (18-38 ms depois)
e voltar 0,2 s depois. Filmado em 4 de 5. Agora so anima a volta quando foi o dock que restaurou (`prepare_restore` esconde antes);
no resto ela aparece direto. A foto de reserva a cada troca de foco vem da tela (`screen_shot`), nao do PrintWindow.
Botoes de minimizar proprios em cima dos apps: descartado (exigiria injetar codigo em cada app; anticheat). O gancho do clique ja faz
a parte util: a foto entra antes de o app receber o clique.

## Apps com botoes proprios (2026-12-31)
Discord, Claude e Spotify respondem HTCLIENT em cima do "_": a dock fotografava e nao cobria (24 de 25 minimizadas do dono). Agora ela
aprende: clique no canto que terminou em minimizar grava o lugar em `min_buttons.txt` (por .exe); os proximos cobrem. Se cobrir e a
janela nao minimizar em 350 ms, esquece. A primeira vez em cada app ainda pode piscar.
No registro, "mouse no dock" tambem sai quando o dock so aparece ou some: nao prova clique nele.

## Volta animada sem piscar (2026-12-31)
Tirar a animacao do Alt+Tab fez a janela "teleportar". Agora a janela minimizada pela nossa animacao fica transparente (`PARKED`,
`park_minimized`): volte de onde voltar, ja vem invisivel, o bloco anima e ela aparece no fim. A miniatura do Alt+Tab nao muda (testado).
Seguranca: `parked_windows` em disco para o vigia devolver se o dock morrer; `on_back` na thread dos ganchos mostra a janela em 0,4 s se
o dock estiver travado; desligar a animacao, sair ou cortar no jogo devolve todas. Teste: `clique_no_dock_cobre_a_janela`.

### Apps que ainda teleportavam (Claude, Chrome)
Nao era o tamanho da janela. O Claude ja usa WS_EX_LAYERED e era pulado: `can_fade` aceita se estiver opaco e sem cor transparente.
O Chrome minimizado sem foto (sem foco) nao era preparado: agora e, e a volta espera a foto. Teste: `maximizada_volta_animada`.
Navegador em tela cheia (F11/video) perde a moldura e tambem era pulado: `is_browser` o aceita pela classe. Outras janelas sem moldura (jogos) seguem fora.

## Icones e cor lisa ao passar o mouse (2026-12-31)
`render::draw_icon` faz a media dos pixels (um filtro so, parado ou animando); o tiny-skia reduzia 69 para 44 px olhando so os vizinhos
e serrilhava linha fina. Contraste falso 227 -> 134; custo igual (2,2 ms por quadro). A cor lisa e desenhada no proprio dock
(`glass::solid`), sem a janela de fundo: ela crescia durante o zoom e o recorte chegava depois, causa provavel do quadrado preto.

## Medir a fluidez do mouse (2026-12-31)
A linha "mouse no dock" so saia com 5% de perdas ou 50 ms: 1 quadro perdido por segundo ficava calado. Agora sai com qualquer atraso, com
o que segurou cada um (mensagem, timer, etapa), as paginas buscadas e quantas animacoes lisas vieram antes.
Descartado: soltar a RAM (`slim.rs`) so soma 0,3 ms ao primeiro desenho (`primeiros_quadros_depois_de_soltar`).

Achado pelo medidor: (1) WM_MOUSEMOVE com o zoom assentado redesenhava tudo a cada evento (7-10 ms) sem mudar nada: tirado; (2) com fundo
de vidro, a janela dele encolhia a cada pausa do mouse e crescia de novo (o dono notou: sem fundo ficava fluido): agora so encolhe quando o
zoom acaba (`update_glass`). O registro diz o fundo em uso (`fundo Live/Still/Dwm/Solid`).

## Dock travando com o PC cheio (2026-12-31)
O fundo nao explicava: a cor lisa ja estava ligada. Prioridade tambem nao: um degrau acima do normal (o de sempre) ja desenha sem atraso com o
processador em 100% (`quadros_com_o_pc_cheio`: normal 85 a 93 atrasados em 4 s, um degrau acima 0). No mesmo momento, a dock instalada
teve esperas de ate 169 ms com so 5 ms de trabalho anotado: o tempo sumia dentro do `PeekMessageW`, onde rodam os avisos de janela.
Quem abre consoles sem parar (PowerShell em laco) troca o foco umas 10 vezes por segundo (`avisos_de_janela_com_o_pc_cheio`), e cada
troca procurava janelas (ate 7 ms), redesenhava o dock e relia a cor da barra (ate 5 ms) no meio do zoom.
Agora `on_foreground` pede a lista a outra thread (`apps::ask_scan`), nao redesenha com o dock animando e aparece no registro.
Opcao `dock_first` (Geral > Prioridade para a dock): dock dois degraus acima do normal (um so com jogo na tela) e a barra do topo espera a animacao.
Falta confirmar na dock instalada; os 169 ms inteiros nao foram reproduzidos em teste. `quadros_na_tela` conta os quadros que chegam a tela.
