// oncebitten-managed: written by `oncebitten hooks install pi`; remove with `hooks uninstall`.
// After an edit, write or shell command, asks `oncebitten post-edit --host pi` for rule findings
// and appends them to the tool result the model reads. Fails open.
import { spawn } from "node:child_process";

const COMMAND = __ONCEBITTEN_COMMAND__;
const TIMEOUT_MS = 10000;

function ask(payload) {
  if (process.env.ONCEBITTEN_TRIAGE === "1") return Promise.resolve(null);
  return new Promise((resolve) => {
    try {
      const child = spawn(COMMAND, { shell: true, stdio: ["pipe", "pipe", "ignore"], windowsHide: true });
      let out = "";
      const timer = setTimeout(() => {
        child.kill();
        resolve(null);
      }, TIMEOUT_MS);
      child.stdout.on("data", (chunk) => {
        out += chunk;
      });
      child.on("error", () => {
        clearTimeout(timer);
        resolve(null);
      });
      child.on("close", () => {
        clearTimeout(timer);
        try {
          resolve(out.trim() ? JSON.parse(out) : null);
        } catch {
          resolve(null);
        }
      });
      child.stdin.on("error", () => {});
      child.stdin.end(JSON.stringify(payload));
    } catch {
      // a post-edit failure never reaches the agent
      resolve(null);
    }
  });
}

export default function oncebittenPostEdit(pi) {
  pi.on("tool_result", async (event, ctx) => {
    // A shell command that fails may still have written files.
    if (event.isError && event.toolName !== "bash") return;
    const answer = await ask({
      hook_event_name: "tool_result",
      session_id: ctx.sessionManager.getSessionId(),
      tool_use_id: event.toolCallId,
      cwd: ctx.cwd,
      toolName: event.toolName,
      input: event.input,
    });
    if (answer?.context) {
      const content = [...(event.content ?? []), { type: "text", text: answer.context }];
      // A content patch without structuredContent would drop it.
      return event.structuredContent === undefined ? { content } : { content, structuredContent: event.structuredContent };
    }
  });
}
