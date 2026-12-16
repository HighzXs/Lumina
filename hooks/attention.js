// Gancho do aviso "Preciso da sua atenção" da barra da Lumina.
//   node attention.js on|off claude|codex      (o JSON do gancho chega no stdin)
// "on" marca que esta sessão espera o usuário; "off" desmarca. Nunca falha: um erro aqui não
// pode atrapalhar a sessão. Grava fora do %APPDATA% (veja src/waiting.rs).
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
  try {
    id = String(JSON.parse(input).session_id || "").replace(/[^\w-]/g, "");
  } catch {}
  const home =
    tool === "codex"
      ? process.env.CODEX_HOME || path.join(os.homedir(), ".codex")
      : process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), ".claude");
  const dir = path.join(home, "lumina_attention");
  const file = path.join(dir, id || "sessao");
  if (action === "on") {
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(file, String(Date.now()));
  } else {
    fs.rmSync(file, { force: true });
  }
} catch {}
