# 04 - Vidro e desfoque

Arquivos: `glass.rs`, `glassprof.rs`, `render.rs` (tinta/Liquid), `panel.rs` (`Palette`), `topbar.rs`.

## Os quatro modos (`glass::mode`, `choose`)
| Modo | Quando | Custo | Aparece em print/transmissao |
|---|---|---|---|
| `Solid` | modo jogo com o corte `game_solid` | nenhum | sim |
| `Live` | so com `own_blur=1` (opcao do usuario) | o mais alto | **nao** |
| `Still` | transparencia do Windows desligada ou modo leve | uma foto, refeita so quando muda | sim |
| `Dwm` | o resto (transparencia do Windows ligada) | o do Windows | sim |

A transparencia do Windows e opcional: o dono nao quer que o app peca para ligar.

## Vidro padrao (`Dwm`)
`glass::Glass::new(hwnd, raio)`: `DwmSetWindowAttribute(DWMWA_USE_HOSTBACKDROPBRUSH)` + `Compositor` +
`CreateHostBackdropBrush` num `SpriteVisual` recortado em retangulo arredondado. A janela de **conteudo**
fica por cima e desenha so a tinta. Com `EnableTransparency=0` o Windows entregaria um fundo solido escuro,
por isso o modo vira `Still`.

## Vidro parado (`Still`, `still.rs`)
O plano de fundo de cada monitor (`IDesktopWallpaper`, decodificado e encaixado com WIC em 1/4 do tamanho) e
borrado uma vez e usado como pincel; a janela so desloca o pincel (`Offset` = origem da foto - janela).
Refaz quando o plano de fundo muda (`SPI_SETDESKWALLPAPER`), ou a cada 60 s se quem pinta e outro programa
(Wallpaper Engine: `PrintWindow` do Progman). Falha fica em cache 30 s (nao tenta a cada quadro).
**Nao le a tela**, entao nao mostra janelas atras: so o plano de fundo.

## Desfoque ao vivo (`Live`, so opcional)
Configuracoes -> Aparencia -> "Desfoque proprio" (`own_blur=1`). `exclude_own_windows()` usa
`WDA_EXCLUDEFROMCAPTURE`, por isso **o dock some de prints, Meet e OBS**. Ate a 0.6.0 isto ligava sozinho com a
transparencia desligada (era a causa do dock sumir na transmissao). `capture_blur`: `StretchBlt` para 1/4 e blur de caixa.

A imagem (`Still` e `Live`) vai para a Composition por um D3D11 **WARP**: o dispositivo de video carregava o
driver e o compilador de shaders no processo (medido: 61 MB -> 24 MB de memoria privada parada).

## Personalizacao ([[05-Configuracao-e-arquivos]])
Configuracoes -> Aparencia -> "Personalizar o vidro": `glass_blur` (0-100, padrao 50), `glass_sat` (0-200, 100),
`glass_bright` (-50..50, 0), `glass_tint` (`auto` ou `RRGGBB`). Blur/sat/brilho **so valem no desfoque proprio**;
a cor vale em dock, paineis e barra. Predefinicoes com nome em `glass_presets.txt` (`glassprof.rs`).

## Liquid Glass (BETA)
Chave `liquid_glass=1`: tinta mais clara, brilho especular na borda e reflexo (`glass_sheen`, `liquid_sheen`). Padrao desligado.

## Pendente
Dono quer arrumar depois os dois recursos beta (desfoque proprio e Liquid Glass).
