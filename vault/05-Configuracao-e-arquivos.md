# 05 - Configuracao e arquivos

Pasta: `%APPDATA%\Lumina\` (via `apps::config_path()`). Atencao ao shell virtualizado: [[06-Compilar-e-instalar]].

| Arquivo | Conteudo |
|---|---|
| `settings.txt` | `chave=valor` (cache em memoria; gravado a cada `set`) - ver chaves abaixo |
| `animation.txt` | `enabled=1`, `effect=block` (block/genie/scale), `none=1` com `enabled=0`: nenhuma, nem a do Windows |
| `styles.txt` | receitas da aba Icones: `*=...` ou `nome.exe=...` (`style.rs`) |
| `anim_custom.txt` | perfil do Bloco: `open_ms,min_ms,open_speed,min_speed,round,square,blur,fade,spring` |
| `anim_presets.txt` | predefinicoes da animacao (`[nome]` + linhas do perfil) |
| `glass_presets.txt` | predefinicoes do vidro (`[nome]` + `opacity,liquid,blur,sat,bright,tint`) |
| `pinned.txt` | apps fixados (um caminho por linha ou `shell:AppsFolder\...`) |
| `icons.txt` | icones trocados: `nome.exe=imagem` (`apps::icon_key`); o dock nota a mudanca do arquivo sozinho |
| `icons\` | copias das imagens escolhidas em "Trocar icone..."; a antiga sai quando troca ou volta ao original |
| `launches.txt` | contador de aberturas do lancador (pessoal; nao distribuir) |
| `colors.db` | cache SQLite das cores dos apps |
| `taskbar_state`, `minanimate_state`, `open_hidden` | estado para restaurar a barra do Windows / animacao nativa apos crash |
| `lumina.log` / `.old.log` | diario curto + linhas `anim ...`; travadas trazem CPU, placa e RAM do momento; `mouse no dock:` = o zoom perdeu quadros (`stall::dock_rest`) |
| `consumo.log` / `.old.log` | a cada 5 min: CPU e RAM do dock (e quantas vezes o `slim.rs` soltou), CPU/placa/RAM do PC (`load.rs`) |
| `pesados.txt` | em quantas sessoes cada programa pesou (pessoal; nao distribuir) |

## Chaves de `settings.txt` conhecidas
Dock: `icon_size`, `dock_radius`, `dock_opacity`, `dock_padding`, `icon_gap`, `dock_margin`, `magnify`, `magnify_scale`,
`icon_theme` (normal/mono/graphite/minimal/light/glass; ausente = normal), `autohide`, `show_downloads`, `show_trash`, `stacks`, `window_previews`, `dock_all_monitors`, `taskbar_mode`.
Vidro (Aparencia > Fundo, `config::Back`: Ao vivo / Do Windows ou Papel de parede / Cor lisa): `solid_glass` (1 = cor lisa, na cor de `glass_tint`; vale mais que `own_blur`), `liquid_glass`, `own_blur`, `glass_blur`, `glass_sat`, `glass_bright`, `glass_tint`.

Alivio com programa pesado (ausente = ligado): `relief`. Prioridade para a dock (ausente = ligado): `dock_first`.
Modo jogo (ausente = ligado): `game_mode`, `game_solid`, `game_anim`, `game_bar`, `game_winkey`, `game_wall`, `game_ram`.
Quem muda o arquivo por fora manda `Lumina.Reload` para valer sem reiniciar.
Animacao: `light_anim`. Barra: `topbar_enabled`, `bar_all_monitors`, `stats`, `tray_color`, `clock_24h`, `clock_seconds`, `clock_date`, `mod.<nome>=zona,ordem,on` (stats, tray, clock, claude, codex, keyboard, power, control, desktop).
Papel de parede animado: `wallpaper`, `wallpaper_last`, `wallpaper_dynamic`, `wallpaper_battery_pause`.
Geral: `autostart` (grava `HKCU\...\Run\Lumina`), `auto_update`, `pins_imported`, `win_key_launcher`.
Booleanos: ausente = **ligado** (`flag()`), exceto os que usam `get(...)=="1"` (liquid_glass, taskbar_mode...). Veja `config.rs`.

## Pacote do amigo (teste)
`Lumina-teste.zip`: `lumina.exe`, `Instalar.bat`, `Desinstalar.bat`, `LEIA-ME.txt`, `LICENSE.txt`, `settings.txt` (`autostart=0`, `auto_update=0`,
`liquid_glass=1`, `own_blur=1`; so entra se o PC nao tiver config). Instala em `%LOCALAPPDATA%\Programs\Lumina-teste`. O exe tem que ser compilado com
`RUSTFLAGS='-C target-feature=+crt-static'`: o normal depende da `VCRUNTIME140.dll`, que nem todo PC tem.

## Aviso "Preciso da sua atencao" (fora do %APPDATA%)
`~/.claude/lumina_attention/<session_id>` e `~/.codex/lumina_attention/<session_id>`: um arquivo por sessao esperando o
usuario; o conteudo e `need` (pergunta/permissao: barra diz "Preciso da sua atencao" e toca o sino `Notification.Default`) ou `done` (terminou: "Terminei", sem som). Os ganchos (`hooks/attention.js`, veja `hooks/README.md`) criam e apagam; o clique no aviso apaga todos;
arquivo com mais de 12 h e ignorado e removido. Nao pode ficar no %APPDATA%: Claude e Codex sao pacotes MSIX e o que
gravam la vai para uma copia privada.

Fundo do dock: `glass_tint` e `glass_tint2` (degrade; `none` = sem). `wallpaper_rest` (padrao 1): descanso do wallpaper.
