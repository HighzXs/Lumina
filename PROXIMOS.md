# Próximas tarefas (ArcDockWin modificado)

Pedidas em 07/12/2026, para fazer depois de terminar a animação "Bloco" (abrir/minimizar).

1. **Música na barra de cima** — um pequeno retângulo mostrando a música que está tocando.
2. **Esconder a barra de tarefas (dock)** — só aparecer quando o mouse for até ela.
   - Medir quanto isso gasta (CPU/RAM) e informar.
3. **Animações fluidas iguais às da Apple** (mola já feita no efeito Bloco; falta dock/painéis) — pesquisar como a Apple faz as animações
   (curvas de mola / spring, duração, etc.) e aplicar na dock, nos painéis e nas janelas.
   Se precisar, usar um agente para pesquisar (perguntar antes, por causa do limite de uso).
4. **Salvar preferências da animação** (pedido depois do editor, fazer por último) — poder
   guardar as configurações do editor de animação Bloco como predefinições com nome e
   escolher/voltar para elas depois. (O ajuste atual já fica salvo sozinho em
   `%APPDATA%\ArcDockWin\anim_custom.txt`.)

**Feito em 08/12 (aguardando teste):** item 2 já existia (a dock se esconde sozinha);
item 3 = molas no esconder/mostrar e no zoom da dock (`spring` em `main.rs`) e nos painéis
(via efeito Bloco); item 4 = predefinições em Animações → Predefinições
(`%APPDATA%\ArcDockWinnim_presets.txt`).
Custo medido (08/12): parado ~0,06% da CPU do PC (0,7% de um núcleo), RAM privada ~23–26 MB
(working set ~200 MB, quase tudo DLL compartilhada); cada animação de abrir janela ~0,6 s de
CPU somando os núcleos (~0,3 s de duração).
Modo leve (Animações → "Modo leve", chave `light_anim=1`): sem desfoque de movimento e, em
telas > 75 Hz, um quadro sim, um não. Medido (`bench_morph`, janela 1000×700): normal
14,1 ms/quadro, leve 6,6 ms/quadro (~2× menos; monitor do usuário é 60 Hz).

Fluidez (08/12, madrugada): o log real mostrava abrir com 7–8 quadros em ~380 ms (~20/s).
Causas: (1) `DwmFlush` depois do trabalho espera um quadro inteiro (quadro = trabalho + 16,7 ms)
→ trocado por `IDXGIOutput::WaitForVBlank` (`minimize::wait_frame`); (2) 8 threads criadas a
cada quadro (~3 ms) → threads fixas (`mod pool`); (3) laço de cor mais enxuto, foto em 1/2 e
1/4 para bloco pequeno/rápido, e amostras de desfoque que se adaptam ao tempo do quadro.
`bench_present` (janela 1600×900 de verdade): normal 25 → 58 quadros/s, leve 35 → 61.
Depois: o abrir ainda ficava em ~35/s porque a thread do dock recebia uma enxurrada de avisos
de janela do Windows enquanto o app abria (10–40 ms por quadro). Agora a animação de janelas
roda numa thread própria (`anim_thread`, prioridade alta, janela `ArcDockWinAnim`); o dock só
monta o quadro 0 e entrega (`send_job`). Timers pesados (vidro, lista de apps, stats/música da
barra) esperam enquanto `busy()`. Medido abrindo o Explorer: 60/s, intervalos de 17 ms.
Foto da janela nova: tenta aos 35 ms e repete se vier vazia, até ~150 ms.
09/12: menus e painéis também na thread da animação (antes os quadros saíam fora de compasso:
2/31/6/27 ms); foto em 1/2 e 1/4 feita antes do 1º quadro (minimizar) e na thread da foto
(abrir, sem usar as threads de desenho); amostras de cor com teto pela área do bloco (~3 M
leituras por quadro); foto que chega depois de 60% do abrir é ignorada. Explorer em tela
cheia: 60/s, intervalos de 17 ms.
Para medir: linhas `anim ...` no `arcdockwin.log` (ler a cópia real: ver memória do APPDATA).

## Pedido de 08/12/2026 (decisões da entrevista) — fazer em 2 levas

**Leva 1**
- **Aviso do Claude**: o bloco do limite do Claude na barra cresce e escreve "Preciso da sua
  atenção" quando o Claude termina e espera mensagem ou faz pergunta/pede permissão. Some
  quando o usuário manda mensagem. Clique traz o app do Claude para a frente. (Hooks do
  Claude Code gravam/apagam `%APPDATA%\ArcDockWin\claude_attention`.)
- **Motion blur liso**: rastro borrado contínuo em vez de cópias; usa o controle
  "Desfoque de movimento" do editor (de "Sem" até 3×).
- **Bloco da música**: gradiente com 2 cores da capa (forte junto da capa, suave à direita),
  texto com contraste. Hover de ~0,15 s abre mini player: capa grande + título/artista/álbum
  com o gradiente, barra de progresso clicável, anterior/tocar/próxima, volume só do app da
  música. Fecha quando o mouse sai do bloco e do player. Clique no bloco: tocar/pausar.

*Leva 1 feita e aprovada: `media.rs` (álbum, tempo, pular, volume por app,
cores da capa), `music.rs` (mini player), `Widget::Player` no `panel.rs`, hover em `topbar.rs`.*

**Leva 2**
- Animação de bloco (mesma curva/duração/desfoque do editor) em: menus da barra e da dock
  (saem do ícone e voltam para ele ao fechar), lançador e **toda janela que abrir**
  (inclusive diálogos e janelas pequenas). Janela aberta fora da dock nasce do ponto onde o
  mouse clicou.
- **Tecla Windows**: a dock sobe ~10 px com mola, o lançador sai do topo dela como bloco, e a
  dock desce quando o lançador fecha.

*Leva 2 feita e aprovada (08/12), com a dock aparecendo/subindo com o lançador e a mola estilo Apple (`animprof::spring`, controle "Mola" no editor): `minimize.rs` (camada de animação de interface
`ui_morph`, menus nativos via gancho no próprio processo, janela nova nasce do clique,
diálogos/janelas pequenas), `panel.rs` (bloco ao abrir/fechar, `origin`), `launcher.rs`
(sai do topo do dock), `main.rs` (dock sobe com mola: `WM_DOCK_LIFT`).*

## Estado atual (para lembrar)

- Código: esta pasta (`ArcDockWin/`), compilar com `cargo build --release`.
- Instalado em `%LOCALAPPDATA%\Programs\ArcDockWin\arcdockwin.exe` (copiar o build para lá).
- Não clicar em "Atualizar" na dock: troca este exe modificado pelo oficial.
- Já feito: launcher com animação estilo Iniciar (sobe de baixo), altura fixa, rodinha rola a
  lista, uso do Claude na barra, blur + Liquid Glass nos menus, efeito "Bloco" (aprovado) e
  editor da animação Bloco em Configurações → Animações (`animprof.rs`, aprovado).
