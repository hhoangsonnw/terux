const LABELS: Record<string, string> = {
  claude: "Claude Code",
  agy: "Antigravity",
  codex: "Codex",
  gemini: "Gemini",
  cursor: "Cursor",
  pi: "Pi",
  opencode: "OpenCode",
  qwen: "Qwen",
  copilot: "Copilot",
  grok: "Grok",
  aider: "Aider",
  terax: "Terax",
};

export function displayAgent(agent: string): string {
  if (!agent) return "Agent";
  return (
    LABELS[agent.toLowerCase()] ??
    agent.charAt(0).toUpperCase() + agent.slice(1)
  );
}
