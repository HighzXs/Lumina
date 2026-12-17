// Gancho do aviso da barra da Lumina.
//   node attention.js on|done|off claude|codex      (o JSON do gancho chega no stdin)
// "on": a sessão PRECISA do usuário (pergunta ou permissão): a barra diz "Preciso da sua atenção"
//       e toca um sino. "done": a sessão terminou e espera uma nova ordem: a barra diz "Terminei".
// "off": o usuário respondeu. Nunca falha: um erro aqui não pode atrapalhar a sessão.
// Grava fora do %APPDATA% (veja src/waiting.rs).
const fs = require("fs");
const os = require("os");
const path = require("path");

let input = "";
try {
  input = fs.readFileSync(0, "utf8");
} catch {}

try {
  const [, , action, tool = "claude"] = process.argv;
  let id = "";
  let kind = "";
  try {
    const data = JSON.parse(input);
    id = String(data.session_id || "").replace(/[^\w-]/g, "");
    kind = String(data.notification_type || "");
  } catch {}
  // O lembrete de "esperando você" que o Claude manda depois de terminar não é um pedido novo.
  if (action === "on" && kind === "idle_prompt") process.exit(0);
  const home =
    tool === "codex"
      ? process.env.CODEX_HOME || path.join(os.homedir(), ".codex")
      : process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), ".claude");
  const dir = path.join(home, "lumina_attention");
  const file = path.join(dir, id || "sessao");
  if (action === "on" || action === "done") {
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(file, action === "on" ? "need" : "done");
  } else {
    fs.rmSync(file, { force: true });
  }
} catch {}
