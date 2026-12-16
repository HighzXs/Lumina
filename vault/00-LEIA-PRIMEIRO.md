# 00 - LEIA PRIMEIRO (para o Claude que vai integrar)

Este e um cofre Obsidian (so markdown com `[[links]]`). Abra a pasta `vault/` no Obsidian ou leia na ordem.

## O que e este projeto
**ArcDockWin (versao modificada)**: dock + barra de menus estilo macOS para Windows 11, escrito em **Rust**
(Win32 + Windows.UI.Composition + GDI, sem runtime, um unico `arcdockwin.exe`). O original e do projeto
open source ArcDockWin (licenca MIT, arquivo `LICENSE`). Esta copia tem muitas modificacoes feitas com o
dono para ficar **fluida (60 fps reais)** e bonita.

## Objetivo do dono (por que voce esta lendo isto)
O dono tem um **otimizador de Windows** proprio e quer **integrar este projeto nele** para trazer
**fluidez ao sistema** (animacoes, dock, barra, vidro). **O resto das instrucoes de integracao o dono
passa para voce na conversa.** Nao decida a integracao sozinho: leia [[07-Integracao-com-o-otimizador]]
(pontos de encaixe e perguntas a fazer) e pergunte.

## Ordem de leitura
1. [[01-Arquitetura]] - threads, janelas, laco principal.
2. [[02-Mapa-de-modulos]] - o que cada arquivo de `src/` faz.
3. [[03-Animacoes-e-fluidez]] - o trabalho de 60 fps (o mais valioso para o otimizador).
4. [[04-Vidro-e-desfoque]] - vidro, desfoque proprio (beta), Liquid Glass (beta).
5. [[05-Configuracao-e-arquivos]] - arquivos e chaves de configuracao.
6. [[06-Compilar-e-instalar]] - build, instalar, testar, armadilhas.
7. [[07-Integracao-com-o-otimizador]] - como encaixar.
8. [[08-Historico-e-pendencias]] - o que foi feito e o que falta.

## Regras importantes (nao quebre)
- **Nao clicar em "Atualizar" no menu do dock**: troca este exe modificado pelo oficial do GitHub.
  Se integrar, mantenha `auto_update=0` (chave em `settings.txt`).
- O dono testa visualmente; **agrupe mudancas e compile uma vez por lote**.
- **Pergunte antes de usar muitos agentes/Workflow**: o dono usa plano com limite de 5 h.
- Idioma do dono: **portugues do Brasil**. Textos da interface sao chaves em portugues
  (`tr("...")`), traduzidos por `locales/en.tsv` (e `zh-TW.tsv`).
- O shell do Claude no Windows do dono e **virtualizado (MSIX)**: ler/escrever `%APPDATA%` pelo shell
  pode ir para uma copia virtual. Veja [[06-Compilar-e-instalar]].
- O app **esconde as proprias janelas de capturas de tela** quando o desfoque proprio esta ativo
  (screenshots nao mostram o dock). Veja [[04-Vidro-e-desfoque]].
