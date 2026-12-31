# 02 - Mapa de modulos (`src/`)

Linhas aproximadas. Cada arquivo comeca com um comentario `//!` explicando o proposito.

## Nucleo
- `main.rs` - `main`, estrutura `Dock`, laco, molas (`spring`), auto-ocultar, zoom, janelas de vidro/conteudo, timers. Ver [[01-Arquitetura]].
- `render.rs` - layout com zoom estilo macOS (`layout`, `box_rect`) e desenho do dock (`draw`, `Theme`, tinta, Liquid Glass).
- `apps.rs` - apps fixados e abertos, icones (app novo: extraido numa thread a parte, `WM_ICONS`, cache), acoes de clique, importacao dos fixados da barra do Windows.
- `skin.rs` - temas dos icones do dock (`Skin`: Normal, Preto e branco, Grafite, Minimalista, Claro, Liquid Glass). Pega o icone em 256 px,
  tira a placa colorida (`on_plate`) ou usa a silhueta, e poe num quadrado (`tile`). O Minimalista so tem preto e branco: divisas viram linhas
  (`outline`) e os itens do Windows usam a fonte de icones dele (`symbol`; app novo do Windows: acrescentar ali). Roda na thread de icones;
  trocar o tema passa por `main::restyle`. Ver tudo com icones reais: teste ignorado `folha_dos_temas`.
- `style.rs` - icones criados pelo usuario (aba Icones, tema `custom`): fundo, duas cores, degrade, cor do desenho, forma, sombra e simbolo.
  Uma receita para todos (`*`) ou por app, em `styles.txt`; mudar chama `REV`, e o dock e o lancador refazem os icones.
- `rest.rs` - mouse parado 5 s no wallpaper: some o dock, a barra e os icones da area de trabalho daquele monitor. Janelas abertas ficam.
  `desktop_icons_hidden` em disco faz o vigia devolver os icones se o dock morrer.
- `iconpick.rs` - "Trocar icone..." do menu do app: escolhe a imagem num processo a parte (`lumina.exe --icon <fonte>`, para as extensoes do Explorer nao ficarem na RAM do dock), copia para `icons\` e grava o `icons.txt`; tambem le a imagem (WIC) como icone. O tema atual vale por cima.
- `config.rs` - le/grava `settings.txt` (`get/set/flag/number`) e todos os getters das opcoes.
- `settings.rs` - janela de Configuracoes (paginas Dock, Aparencia, Animacoes, Barra do topo, Geral).
- `i18n.rs` + `locales/*.tsv` - traducao embutida (chave = texto em portugues).
- `log.rs` - `%APPDATA%\Lumina\lumina.log` (gira para `.old.log` acima de 64 KB).
- `guard.rs`, `update.rs` - vigia e atualizador (ver [[01-Arquitetura]]).
- `taskbar.rs` - esconde/restaura a barra de tarefas do Windows.

## Animacoes e fluidez ([[03-Animacoes-e-fluidez]])
- `minimize.rs` (~2300 linhas) - **o coracao**: animacao "Bloco" de abrir/minimizar janelas e de menus/paineis, thread de animacao, pool, pacing por vblank, benchmarks.
- `animcfg.rs` - efeito escolhido (Bloco/Genio/Escala) e liga/desliga (`animation.txt`).
- `animprof.rs` - perfil editavel do Bloco (curvas, duracao, mola, desfoque de movimento) e predefinicoes.
- `attention.rs` - icone pulando quando um app pede atencao.
- `drag.rs` - arrastar icones (reordenar/fixar).
- `preview.rs`, `tooltip.rs` - previa de janelas e balao com o nome do app.

## Vidro ([[04-Vidro-e-desfoque]])
- `glass.rs` - `Glass`: modos `Dwm`, `Still`, `Live` e `Solid` ([[04-Vidro-e-desfoque]]).
- `lens.rs` - lente do Liquid Glass: refracao na borda do dock (`paint`, `Backdrop`) ([[04-Vidro-e-desfoque]]).
- `magnify.rs` - le a tela sem as janelas da Lumina, pela Lupa do Windows ([[04-Vidro-e-desfoque]]). `screen.rs` so diz o monitor de um retangulo.
- `still.rs` - foto borrada do plano de fundo para o vidro parado.
- `stall.rs` - vigia de travamentos da thread do dock: registra mensagem lenta (>100 ms) e "TRAVOU" (>1 s sem responder), com o timer e a etapa mais demorada (`stall::step`).
- `slim.rs` - com o dock parado, solta da RAM as DLLs que ele nao usa (algo externo le a memoria inteira e deixa 210 MB presos) e, depois de 90 s, tambem a memoria propria. Chamado pelo `load.rs`.
- `load.rs` - vigia do PC numa thread propria: chama o modo jogo, mede CPU/GPU/RAM, decide o alivio (`tight`) e escreve o `consumo.log` ([[07-Integracao-com-o-otimizador]]).
- `gamemode.rs` - modo jogo: detecta o jogo, diz o que cortar, mensagens `Lumina.*` ([[07-Integracao-com-o-otimizador]]).
- `glassprof.rs` - ajustes do vidro (desfoque, saturacao, brilho, cor) e predefinicoes de vidro.
- `tint.rs`, `colordb.rs` - cor do app maximizado (topbar toma a cor) e cache SQLite das cores.

## Barra do topo e paineis
- `topbar.rs` - a barra por monitor: modulos, relogio, bandeja, bloco de musica/Claude.
  `TIMER_SCREEN` (0,4 s; 1 s no modo jogo): `follow_fullscreen` esconde a barra atras de app em tela cheia e `keep_reserved` pede de novo a reserva do topo se o Explorer a perdeu.
- `disk.rs` - thread unica que grava em disco (registro e banco de cores). Codigo da interface nao grava direto: usa `disk::run`.
- `bg.rs` - cria threads de segundo plano fora da thread do dock. Usar `bg::spawn` no lugar de `std::thread::spawn` em codigo da interface.
- `panel.rs` (~2700) - sistema de paineis suspensos (widgets, paleta, animacao Bloco ao abrir/fechar).
- Paineis: `calendar.rs`, `volume.rs`, `wifi.rs`, `bluetooth.rs`, `brightness.rs`, `control.rs` (Central de Controle),
  `perf.rs` (CPU/RAM/GPU), `power.rs`, `keyboard.rs`, `pack.rs` (fotos de janela compactadas, usadas por `minimize.rs`), `music.rs` + `media.rs` (midia tocando; uma conexao so com o servico, em `manager()`: pedir outra a cada leitura vaza),
  `overflow.rs`, `tray.rs` (host da bandeja; o repasse dos ícones ao Explorer roda numa thread à parte, para a barra não esperar por ele; arrastar um ícone até a seta dos ocultos, que vira lixeira, chama `close_app` e pede ao app que feche, sem matar o processo. `elevate.rs`: com a Lumina como admin, libera as mensagens dos programas comuns e abre tudo pelo Explorer, sem admin), `status.rs` (relogio/bateria/rede), `usage.rs` (uso do Claude/Codex), `waiting.rs` (aviso "precisa de voce").
- `launcher.rs` - lancador tipo Spotlight (tecla Windows) com busca de apps, configuracoes, acoes, contas. Busca por apelido de executavel (`alias`): "cmd" acha o Prompt de Comando.
- `winkey.rs` - tecla Windows sozinha abre o lancador. Com programa de administrador em foco o gancho nao recebe a tecla: `winkey::foreground` ve o Iniciar abrir e poe o lancador por cima.
- `stacks.rs` - Downloads e Lixeira no fim do dock.
- `wallpaper.rs` - plano de fundo animado por shader (`wallpaper.hlsl`).
