# 06 - Compilar e instalar

## Build
```powershell
cd ArcDockWin
cargo build --release          # ~1 min (LTO); saida: target\release\arcdockwin.exe (~1,8 MB)
cargo test --release           # testes unitarios
cargo test --release bench_ -- --ignored --nocapture --test-threads=1   # benchmarks de animacao
```
Requer Rust (edition 2024) com toolchain MSVC e Windows SDK (`build.rs` embute icone/manifest via `embed-resource`).

## Instalar o exe do dono
Local: `%LOCALAPPDATA%\Programs\ArcDockWin\arcdockwin.exe`. Para trocar: encerrar `arcdockwin` (e o vigia),
copiar, iniciar de novo. Para sair com seguranca pelo app: menu do dock -> Sair (restaura a barra do Windows).
**Nunca** usar "Atualizar" (troca pelo exe oficial).

## Armadilhas
- **Shell do Claude virtualizado (MSIX)**: o `%APPDATA%` visto pelo shell e uma copia virtual. Para ler o log/config
  **reais**, copie por WMI: `Invoke-CimMethod Win32_Process Create "cmd /c copy /y %APPDATA%\ArcDockWin\arcdockwin*.log <destino>"`.
  Para **iniciar** o exe novo use tambem `Win32_Process Create` (fora da virtualizacao).
- **Screenshots nao mostram o dock** quando o desfoque proprio esta ativo (`WDA_EXCLUDEFROMCAPTURE`). Validar visual com o dono.
- Dois processos `arcdockwin` = dock + vigia. Matar so um pode acionar o vigia (restaura a barra do Windows).
- `panic = "abort"`: um panic derruba o dock.
- Arquivos `.rs` usam CRLF/LF mistos; ao editar por script, normalizar antes de buscar texto.
- Strings de interface em portugues sao as chaves de traducao; ao adicionar texto novo, acrescentar a linha em `locales/en.tsv`
  (`texto pt<TAB>english`).

## Gerar o pacote de instalacao do amigo
Montar `dist/ArcDockWin/` (exe + `Instalar.bat` + `Desinstalar.bat` + `LEIA-ME.txt` + `config/`) e `Compress-Archive`.
Detalhes em [[05-Configuracao-e-arquivos]].
