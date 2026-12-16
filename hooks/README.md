# Ganchos do aviso "Preciso da sua atenção"

A barra só sabe que o Claude ou o Codex esperam você se eles avisarem. Copie `attention.js` para uma
pasta sua e ligue os eventos abaixo. Precisa do Node.

## Claude Code (`~/.claude/settings.json`, dentro de `hooks`)

| Evento | matcher | comando |
|---|---|---|
| `Stop`, `Notification` | | `node <pasta>/attention.js on claude` |
| `PreToolUse` | `AskUserQuestion` | `node <pasta>/attention.js on claude` |
| `UserPromptSubmit`, `SessionEnd` | | `node <pasta>/attention.js off claude` |
| `PostToolUse` | `*` | `node <pasta>/attention.js off claude` |

## Codex (`~/.codex/hooks.json`)

| Evento | comando |
|---|---|
| `Stop` | `node <pasta>/attention.js on codex` |
| `UserPromptSubmit` | `node <pasta>/attention.js off codex` |

O Codex pede para você revisar ganchos novos antes de rodá-los.
