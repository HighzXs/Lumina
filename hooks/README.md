# Ganchos do aviso "Preciso da sua atenção"

A barra só sabe que o Claude ou o Codex esperam você se eles avisarem. Copie `attention.js` para uma
pasta sua e ligue os eventos abaixo. Precisa do Node.

`on` = precisa de você (barra: "Preciso da sua atenção" + sino do Windows); `done` = terminou (barra: "Terminei", sem som); `off` = você respondeu.

## Claude Code (`~/.claude/settings.json`, dentro de `hooks`)

| Evento | matcher | comando |
|---|---|---|
| `Stop` | | `node <pasta>/attention.js done claude` |
| `Notification` | | `node <pasta>/attention.js on claude` |
| `PreToolUse` | `AskUserQuestion` | `node <pasta>/attention.js on claude` |
| `UserPromptSubmit`, `SessionEnd` | | `node <pasta>/attention.js off claude` |
| `PostToolUse` | `*` | `node <pasta>/attention.js off claude` |

## Codex (`~/.codex/hooks.json`)

| Evento | comando |
|---|---|
| `Stop` | `node <pasta>/attention.js done codex` |
| `PermissionRequest` | `node <pasta>/attention.js on codex` |
| `UserPromptSubmit`, `PostToolUse` | `node <pasta>/attention.js off codex` |

Gancho novo ou alterado só roda depois que você o revisa e marca como confiável (`/hooks` no Codex).
Referência: https://developers.openai.com/codex/hooks
