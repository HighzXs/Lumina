# 07 - Integracao com o otimizador

**Status: nenhuma decisao de integracao foi tomada.** O dono vai passar as instrucoes. Este arquivo lista pontos de
encaixe e perguntas para nao supor nada.

## Perguntas para o dono antes de mexer
1. O otimizador e em que linguagem/stack? Roda como processo, servico ou app com UI?
2. Integrar = (a) embutir o codigo Rust no otimizador, (b) o otimizador instala/inicia/configura o `arcdockwin.exe`,
   ou (c) extrair so tecnicas (ex.: pacing por vblank, pool, thread de animacao) para o codigo dele?
3. O dock continua um app separado (com o vigia) ou vira modulo do otimizador?
4. O otimizador desliga "Efeitos de transparencia" ou animacoes do Windows? Isso quebra o vidro padrao
   (ver [[04-Vidro-e-desfoque]]) e e o motivo do desfoque proprio (beta).
5. Licenca: o projeto e MIT (`LICENSE`); manter o aviso.

## Pontos de encaixe prontos
- **Configuracao por arquivo**: tudo se controla por `%APPDATA%\ArcDockWin\settings.txt` ([[05-Configuracao-e-arquivos]]);
  um otimizador pode escrever `light_anim=1`, `autostart=1`, `auto_update=0`, `own_blur`, etc. **O app so le
  `settings.txt` no inicio (cache em memoria): para aplicar, reinicie o dock** (ou use a janela de Configuracoes).
- **Executavel**: unico e portatil; `Instalar.bat` mostra o procedimento de instalacao.
- **Sair/restaurar**: matar o processo aciona o vigia (`guard.rs`), que restaura barra do Windows e animacao nativa.
- **Modo leve** (`light_anim=1`): reduz custo de animacao em PCs fracos.
- **Funcoes reaproveitaveis** em `minimize.rs`: `wait_frame` (vblank), `mod pool` + `par_rows`, `anim_thread`,
  `half_size` (mips), desfoque de movimento adaptativo ([[03-Animacoes-e-fluidez]]); em `glass.rs`: `capture_blur`, `box_blur`.

## Nao existe (ainda)
API/IPC/CLI para controle externo, nem DLL. Se precisar, sera trabalho novo: ex. flags de linha de comando
(`--guard` e `--after` ja existem em `main.rs`/`guard.rs`/`update.rs`) ou canal por arquivo/named pipe.

## Cuidados
- Rodar dois otimizadores de vidro/animacao ao mesmo tempo gera conflito (ex.: animacao nativa de minimizar desligada por este app via `MinAnimate`).
- Prioridade alta da `anim_thread` e o pool de ate 8 threads: considerar em PCs com poucos nucleos.
