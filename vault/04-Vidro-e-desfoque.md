# 04 - Vidro e desfoque

Arquivos: `glass.rs`, `glassprof.rs`, `render.rs` (tinta/Liquid), `panel.rs` (`Palette`), `topbar.rs`.

## Os quatro modos (`glass::mode`, `choose`)
| Modo | Quando | Custo | Aparece em print/transmissao |
|---|---|---|---|
| `Solid` | modo jogo com o corte `game_solid`, ou a escolha "Cor lisa" (`solid_glass=1`) | nenhum | sim |
| `Live` | so com `own_blur=1` (opcao do usuario) | o mais alto | sim (desde 2026-12-30) |
| `Still` | transparencia do Windows desligada ou modo leve | uma foto, refeita so quando muda | sim |
| `Dwm` | o resto (transparencia do Windows ligada) | o do Windows | sim |

A transparencia do Windows e opcional: o dono nao quer que o app peca para ligar.

## Vidro padrao (`Dwm`)
`glass::Glass::new(hwnd, raio)`: `DwmSetWindowAttribute(DWMWA_USE_HOSTBACKDROPBRUSH)` + `Compositor` +
`CreateHostBackdropBrush` num `SpriteVisual` recortado em retangulo arredondado. A janela de **conteudo**
fica por cima e desenha so a tinta. Com `EnableTransparency=0` o Windows entregaria um fundo solido escuro,
por isso o modo vira `Still`.

## Vidro na animacao do dock (`main.rs` `update_glass`, `glass_window`)
O vidro e uma janela separada (`LuminaGlass`) atras do desenho. No zoom do mouse a caixa muda a cada quadro;
mover a janela junto custava 1,5-3 ms por quadro (medido) e chegava a tela um quadro atras do desenho. Agora,
animando, a janela so cresce com folga (`icon_size` dos lados, metade em cima/baixo; 1-2 vezes por hover) e
cada quadro muda so o recorte (`Glass::clip`: `Offset` + `Size` da geometria): 0,01 ms. Parado, volta ao
tamanho exato da caixa (cliques ao lado do dock passam para o que esta atras).

## Vidro parado (`Still`, `still.rs`)
O plano de fundo de cada monitor (`IDesktopWallpaper`, decodificado e encaixado com WIC em 1/4 do tamanho) e
borrado uma vez e usado como pincel; a janela so desloca o pincel (`Offset` = origem da foto - janela).
Refaz quando o plano de fundo muda (`SPI_SETDESKWALLPAPER`), ou a cada 60 s se quem pinta e outro programa
(Wallpaper Engine: `PrintWindow` do Progman). Falha fica em cache 30 s (nao tenta a cada quadro).
**Nao le a tela**, entao nao mostra janelas atras: so o plano de fundo.

## Desfoque ao vivo (`Live`, o padrao desde 2026-12-26)
Configuracoes -> Aparencia -> "Desfoque proprio" (`own_blur`; ausente = ligado, menos no modo leve). Pedido do dono,
depois de a leitura da tela ficar leve. Ate 2026-12-30 o dock se marcava com `WDA_EXCLUDEFROMCAPTURE` para nao sair na
propria foto, e por isso **sumia de prints, Meet e OBS**. Agora quem tira o dock da foto e a Lupa (`magnify.rs`), e ele aparece
em toda captura. `capture_blur`: foto em tamanho cheio
da janela com folga, reduzida pela **media** de cada bloco 4x4 (`glass::shrink`) e desfocada. A area lida fica
presa a grade de 4 px da tela (`snap`) e o pincel e posto como no vidro parado (`Scale` 4 + `Offset`): o que nao
se mexe atras do dock sai igual em toda foto. Antes era `StretchBlt` `COLORONCOLOR` (1 pixel de cada 16, grade
andando com a janela): o fundo tremia na animacao e texto atras piscava.

## Leitura da tela pela Lupa (`magnify.rs`, 2026-12-30)
API de Ampliacao do Windows: `MagSetWindowFilterList` ignora as janelas da Lumina so nesta leitura, e a imagem chega por
`MagSetImageScalingCallback`. Trocou o Desktop Duplication (`screen.rs`), que so sabia ignorar janelas marcadas como fora das
capturas. Medido: 60 quadros/s na area de trabalho com 30 e 60 fotos/s, sem quadro perdido; foto de 8 a 15 ms (espera o
compositor, numa thread a parte); CPU por foto de painel 1,3 -> ~3 ms, dock ~2 ms.

Tres armadilhas, todas achadas em teste:
- **Nunca redimensionar a janela da Lupa**: ela guarda a memoria do tamanho em que nasceu e le-la depois derruba o programa.
  Uma janela por tamanho (`Lens`), em tamanhos arredondados.
- **Nunca encerrar a thread**: depois de encerrada, a Lupa nao funciona em outra. `release` so solta as janelas.
- A thread precisa bombear mensagens (janela de topo sem bomba prende quem manda mensagem a todas).

Ritmo pelo movimento (`change`, `pace`, 2026-12-31): diferenca invisivel nao refaz nada; mudanca leve (papel de parede
animado) espaca as fotos ate 10/s; mudanca forte volta a 30/s (60 com a lente). A lista de janelas a ignorar sai so das nossas
threads (`own_windows`). Foto do dock: 1,95 -> 1,17 ms de CPU. Dock a vista com o fundo parado: 0,8% de um nucleo no total.
Etapas: `cargo test --release etapas_da_foto -- --ignored --nocapture`.

Demora nao e defeito (2026-12-31): passou de 500 ms, o vidro segue com a foto anterior e nada novo e pedido ate aquela
terminar. Presa por mais de 8 s, ou sem imagem: plano de fundo (`broken`), e volta sozinho. Antes a demora descartava a thread
e o lancador ficava 30 s com o papel de parede por cima do Discord. Nunca voltar a esconder o dock das capturas.
Testes de tela: `cargo test --release lupa_ -- --ignored --nocapture`.

## Foto ao vivo fora da thread do dock
Ler a tela (`BitBlt`) espera o compositor: ~20 ms. Antes isso rodava na thread do dock a cada movimento do
vidro (dock crescendo, dica andando, dock parando) e derrubava o hover rapido para 42-50 quadros/s. Agora
`refresh_live` tira a foto e desfoca numa thread a parte; um timer curto no proprio vidro (`LIVE_TIMER`,
`live_tick` -> `flush`) aplica quando fica pronta. `Glass` virou `Rc<Inner>` com registro por thread
(`GLASSES`). Enquanto a nova nao chega, a foto atual acompanha a janela (`place_live`). Pedido durante uma
foto vira `again` (uma so de cada vez).

## Dica do dock (`tooltip.rs`)
Ja visivel, trocar o texto ou mover so atualiza a imagem/posicao (`fresh`); antes escondia e mostrava de novo
(18-28 ms por troca). Entre dois icones a dica anterior fica (nao some e volta). No movimento do mouse a dica
so e posta se o dock nao esta animando (o quadro ja poe).

Medido com o mouse varrendo rapido (`own_blur=1`): 42-50 quadros/s com 25-43 atrasados em ~110 -> 60/s com 3-5
atrasados em 140.

## Desfoque (`glass::finish`, vale para `Still` e `Live`)
Tres passadas de caixa (quase gaussiano) em 16 bits (`FRAC` = 64) e um unico arredondamento final com
pontilhado Bayer 4x4. Antes cada uma das 6 passadas cortava para baixo em 8 bits: vidro mais escuro e faixas
nos degrades escuros (a ampliacao de 4x vira degraus de 16-32 px). Testes: `desfoque_nao_escurece`,
`degrade_escuro_sem_faixas`, `imagem_lisa_continua_igual`. Custo medido: ~86 ms para 1120x360 (dois monitores,
vidro parado, numa thread, uma vez); a foto ao vivo do dock e ~50x menor.

A imagem (`Still` e `Live`) vai para a Composition por um D3D11 **WARP**: o dispositivo de video carregava o
driver e o compilador de shaders no processo (medido: 61 MB -> 24 MB de memoria privada parada).

## Personalizacao ([[05-Configuracao-e-arquivos]])
Configuracoes -> Aparencia -> "Personalizar o vidro": `glass_blur` (0-100, padrao 50), `glass_sat` (0-200, 100),
`glass_bright` (-50..50, 0), `glass_tint` (`auto` ou `RRGGBB`). Blur/sat/brilho **so valem no desfoque proprio**;
a cor vale em dock, paineis e barra. Predefinicoes com nome em `glass_presets.txt` (`glassprof.rs`).

## Liquid Glass (BETA)
Chave `liquid_glass=1`. Padrao desligado.

**Dock: lente de verdade (`lens.rs`).** O fundo do dock e uma placa de vidro de borda curva (superelipse). Cada
ponto da borda (`BEZEL` = 42% da altura) mostra a imagem de tras em outro lugar, pelo desvio da lei de Snell
(`shift`, indice 1,5), com o azul dobrando um pouco mais que o vermelho (`SPREAD`) e brilho conforme o lado para
onde a borda aponta (`LIGHT`). No meio o vidro so amplia de leve (`ZOOM`). `dome` da o relevo das pontas (pilula esticada ate o canto
real: sem vinco nem risco). Entre as pontas a borda e reta, entao a conta e por linha: ~1,4 ms por quadro.

- E desenhada na imagem dos icones (`render::draw_back`), nao na janela de vidro: acompanha o zoom no mesmo
  quadro. A janela de vidro fica coberta e so recebe a primeira foto.
- Imagem de tras (`Backdrop`, `Glass::lens`): no `Live`, a foto da tela em 1/2 com desfoque leve; no `Still`, o
  plano de fundo em 1/4. No `Dwm` (transparencia do Windows ligada, sem desfoque proprio) e no `Solid` nao ha como
  ler o que esta atras: continua o brilho pintado (`glass_sheen`).
- O fundo quase nitido denunciaria foto velha, entao o vidro do dock acompanha a tela (`watch`, `follow`): fotos
  seguidas (`PACE`) enquanto algo muda, e 5 por segundo depois de 6 iguais (`PACE_CALM`; comparadas por hash,
  sem desfocar). Escondido, o timer para. Foto nova posta `WM_LENS`, que redesenha so o fundo (os icones ficam
  guardados em `Dock::front`).
- `glass_blur` = 0 deixa o vidro limpo, com a distorcao mais visivel; perto de 100 ela quase some.

Medido (mouse simulado rapido, 60 Hz): 58 quadros/s sem lente, 56,5-57,6 com a lente ao vivo e 55,6 com a do
plano de fundo; quadros atrasados 7-8 -> 8-12 em ~170; desenho p95 8-9 -> 12-15 ms. CPU com o dock visivel e o mouse parado, em % de um
nucleo: 0,9 sem lente; 2,5 com o fundo parado; ~21 com tudo mudando atras (video).

**Paineis (Central, calendario, lancador...): a mesma lente (`lens::pane`, `panel::glaze`).** Diferencas do dock:
- Borda curva de largura fixa (`BEZEL` 34 px; cartoes `CARD_BEZEL` 19 px), nao proporcional a altura.
- A ponta mostra o fundo quase nitido e distorcido; dali para dentro passa ao fundo bem desfocado (`Glaze::frost`,
  `frosted`), para o texto continuar legivel. A ponta tambem leva menos tinta.
- Cada cartao da Central e uma placa de vidro propria, desenhada junto com o fundo.
- `Glass::watch_panel` traz as duas imagens (`panes`) e avisa a janela do painel (`WM_LENS`); com algo se mexendo atras,
  uma foto a cada 33 ms no maximo (`PACE_PANEL`), e nenhum redesenho com tudo parado.
- O fundo pronto fica em `Drawn` (`px`); a sombra, a parte (`shade`). Hover e controles so copiam memoria.
- Sem imagem do fundo (`Dwm`, `Solid`, ou antes da primeira foto) continua o brilho pintado (`glass_sheen`). No efeito
  Bloco a animacao de abrir ainda usa a pintura e a lente entra no fim.

Medido: 5 a 6,5 ms por fundo (340x420 com 6 cartoes, ou 680x600). Falta medir por mais tempo com video atras do painel.

**Vidro mais forte (2026-12-23).** O dono via pouca distorcao na borda e um borrao comum no centro. O que mudou:
- `CURVE` 2,5 (era 4) espalha a curva pela borda toda, e `GAP` 1,8 (era 1) faz a ponta mostrar o fundo espelhado.
- Brilho nos dois cantos opostos (cima-esquerda e baixo-direita), reflexo em toda a volta na ponta e uma linha escura a
  3 px da borda, que da espessura.
- Centro: ampliacao (`ZOOM`), cor mais viva (`VIVID`), reflexo leve em cima (`SHEEN`) e, nos paineis, 22% da imagem nitida
  por baixo do desfoque (`glass::frost_over`), para as formas de tras aparecerem.
- Leitura do texto: `CALM` escurece fundo claro no tema escuro (e o contrario no claro).
- Peso: as cores saem prontas na resolucao da foto (`pack`) e por pixel sobra uma mistura de duas vizinhas (`between`).
  Comparado na mesma hora com a versao anterior: dock 2,2 -> 1,6 ms; painel com 6 cartoes 4,9 -> 6,4; painel 680x600 igual.
- Fontes: kube.io/blog/liquid-glass-css-svg (perfis de borda e Snell), Prismal TECHNICAL.md (perfil em arco, reflexo na
  ponta) e `@ybouane/liquidglass` (centro ampliado, nitido misturado com desfocado).

**Barra do topo:** ainda so pintura (`liquid_sheen`).

## Pendente
Refracao na barra do topo, se o dono quiser.

## Liquid Glass sem o desfoque proprio (2026-12-31)
`own_blur=0` com a transparencia do Windows ligada dava o modo `Dwm`, que nao se le: sem lente no dock nem no lancador, so brilho.
Com o Liquid Glass ligado, esse caso agora le a tela (`Live`). O modo leve continua parado.
