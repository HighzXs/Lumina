# 04 - Vidro e desfoque

Arquivos: `glass.rs`, `glassprof.rs`, `render.rs` (tinta/Liquid), `panel.rs` (`Palette`), `topbar.rs`.

## Vidro padrao (desfoque do Windows)
`glass::Glass::new(hwnd, raio)`: `DwmSetWindowAttribute(DWMWA_USE_HOSTBACKDROPBRUSH)` + `Compositor` +
`CreateHostBackdropBrush` num `SpriteVisual` recortado em retangulo arredondado. A janela de **conteudo**
fica por cima e desenha so a tinta. **Problema:** se "Efeitos de transparencia" do Windows esta desligado
(`HKCU\...\Themes\Personalize\EnableTransparency=0`, comum com otimizadores/plano Ultra Performance) o
Windows entrega fundo **solido escuro** em vez de desfoque.

## Desfoque proprio (BETA)
Liga **automatico** quando `EnableTransparency=0`; ou forcado em Configuracoes -> Aparencia ("Desfoque proprio (beta)",
chave `own_blur`: ausente=auto, `1`=ligado, `0`=desligado). Como funciona (`Glass::refresh_own`):
1. `exclude_own_windows()`: `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE=0x11)` em todas as janelas do processo,
   para a foto nao pegar o proprio dock. **Efeito colateral: prints/gravacoes (Lightshot, OBS) nao mostram o dock.**
2. `capture_blur(rect)`: `StretchBlt` (COLORONCOLOR, `SRCCOPY|CAPTUREBLT`) da tela virtual para 1/4 do tamanho,
   com folga (`PAD`=32 px), 3 passadas de blur de caixa (raio 1-7 conforme "Intensidade do desfoque"), saturacao e brilho.
3. Envia por D3D11 (`d3d()`, `UpdateSubresource`) para uma `CompositionDrawingSurface` (`ICompositorInterop::CreateGraphicsDevice`),
   usada num `CompositionSurfaceBrush` (stretch Fill) no lugar do pincel do DWM.
4. Quando recapturar: `placed()` (janela de vidro mudou de lugar/tamanho; limite 80 ms), `settled()` (animacao do dock parou),
   `refresh()` (eventos/timers). **Nao** a cada quadro (travava o zoom).
- Desempenho: ~0,5% de um nucleo parado. Mais pesado com paineis grandes/animacoes. Foto estatica: video atras nao anima o vidro.
- `own_active()` decide o modo ao vivo (leitura do registro cacheada 1 s).

## Personalizacao ([[05-Configuracao-e-arquivos]])
Configuracoes -> Aparencia -> "Personalizar o vidro": `glass_blur` (0-100, padrao 50), `glass_sat` (0-200, 100),
`glass_bright` (-50..50, 0), `glass_tint` (`auto` ou `RRGGBB`). Blur/sat/brilho **so valem no desfoque proprio**;
a cor vale em dock, paineis e barra. Predefinicoes com nome em `glass_presets.txt` (`glassprof.rs`).

## Liquid Glass (BETA)
Chave `liquid_glass=1`: tinta mais clara, brilho especular na borda e reflexo (`glass_sheen`, `liquid_sheen`). Padrao desligado.

## Pendente
Dono quer arrumar depois os dois recursos beta (desfoque proprio e Liquid Glass).
