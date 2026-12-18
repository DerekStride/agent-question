// Structural host contracts: keep OMP-only and Pi-only APIs confined to this
// module so ../agent-question.ts interacts with one uniform adapter.

import path from "node:path";

export type SessionEntryLike = {
  type: string;
  customType?: string;
  data?: unknown;
};

export type SessionContext = {
  cwd?: string;
  ui?: {
    setStatus(key: string, text: string | undefined): void;
    theme?: { fg(color: string, text: string): string };
  };
  sessionManager: {
    getSessionId(): string | undefined;
    getSessionFile?(): string | undefined;
    getBranch?(): SessionEntryLike[];
    getEntries?(): SessionEntryLike[];
  };
  isIdle?(): boolean;
  hasPendingMessages?(): boolean;
  setInterval?(callback: () => void, delay: number): unknown;
  clearTimer?(timer: unknown): void;
};

export type ToolResult = {
  content: Array<{ type: "text"; text: string }>;
  details: Record<string, unknown>;
  isError?: boolean;
};

export type ToolDefinition = {
  name: string;
  label: string;
  description: string;
  promptSnippet?: string;
  promptGuidelines?: string[];
  parameters: Record<string, unknown>;
  execute(
    toolCallId: string,
    params: Record<string, unknown>,
    signal: AbortSignal | undefined,
    onUpdate: ((partial: ToolResult) => void) | undefined,
    ctx: SessionContext,
  ): Promise<ToolResult>;
};

type ToolCallEvent = {
  toolName: string;
  input: Record<string, unknown>;
};

export type InputReplacement = { input: Record<string, unknown> };
export type Handler = (event: unknown, context: SessionContext) => InputReplacement | void;

export type HostEventName =
  | "session_start"
  | "session_switch"
  | "session_branch"
  | "session_tree"
  | "session_shutdown"
  | "tool_call";

export type ExtensionAPI = {
  on(event: HostEventName, handler: Handler): void;
  registerTool(definition: ToolDefinition): void;
  sendMessage(
    message: {
      customType: string;
      content: string;
      display: boolean;
      details?: Record<string, unknown>;
    },
    options?: { deliverAs: "followUp" | "steer" | "nextTurn"; triggerTurn: boolean },
  ): void;
  appendEntry?(customType: string, data: unknown): void;
};

export type HostAdapter = {
  kind: "omp" | "pi";
  onSessionChange(api: ExtensionAPI, refresh: (context: SessionContext) => void): void;
  startTimer(context: SessionContext, callback: () => void, delay: number): () => void;
  injectIdentity(
    event: unknown,
    sessionId: string | undefined,
    sessionFile: string | undefined,
  ): InputReplacement | void;
  showStatus(context: SessionContext, text: string | undefined): void;
};

export const STATUS_UI_KEY = "agent-question";

const AGENT_QUESTION_COMMAND =
  /(?:^|[;&|`$()\n]\s*)(?:(?:[A-Za-z_][A-Za-z0-9_]*=(?:"[^"]*"|'[^']*'|\S+)\s+)*)(?:\S*\/)?agent-question(?=\s|$|[;&|)`])/;

function questionBashInput(event: unknown): ToolCallEvent | undefined {
  if (typeof event !== "object" || event === null) return;
  const call = event as Partial<ToolCallEvent>;
  if (call.toolName !== "bash" || !call.input) return;
  const command = call.input.command;
  if (typeof command !== "string" || !AGENT_QUESTION_COMMAND.test(command)) return;
  return call as ToolCallEvent;
}

function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

export function safeSessionFile(context: SessionContext): string | undefined {
  try {
    const file = context.sessionManager.getSessionFile?.();
    if (
      typeof file === "string" &&
      (path.posix.isAbsolute(file) || path.win32.isAbsolute(file))
    ) {
      return file;
    }
  } catch {
    // Ignore host errors when querying optional session file path.
  }
  return undefined;
}

export function withIdentity(
  command: string,
  sessionId: string,
  sessionFile?: string,
): string {
  const lines = [
    "(",
    `if [ "\${AGENT_QUESTION_SESSION_ID+x}" != x ]; then AGENT_QUESTION_SESSION_ID=${shellQuote(sessionId)}; fi`,
    "export AGENT_QUESTION_SESSION_ID",
  ];
  if (sessionFile) {
    lines.push(
      `if [ "\${AGENT_QUESTION_SESSION_FILE+x}" != x ]; then AGENT_QUESTION_SESSION_FILE=${shellQuote(sessionFile)}; fi`,
      "export AGENT_QUESTION_SESSION_FILE",
    );
  }
  lines.push(command, ")");
  return lines.join("\n");
}

function setHostStatus(context: SessionContext, text: string | undefined): void {
  if (!context.ui?.setStatus) return;
  if (text === undefined) {
    context.ui.setStatus(STATUS_UI_KEY, undefined);
    return;
  }
  const styled = context.ui.theme ? context.ui.theme.fg("dim", text) : text;
  context.ui.setStatus(STATUS_UI_KEY, styled);
}

export function createHostAdapter(context: SessionContext): HostAdapter {
  // Detect host capabilities rather than process.env markers (which nested agents inherit).
  const managedTimers =
    typeof context.setInterval === "function" && typeof context.clearTimer === "function";

  if (managedTimers) {
    return {
      kind: "omp",
      onSessionChange(api, refresh) {
        api.on("session_switch", (_event, ctx) => refresh(ctx));
        api.on("session_branch", (_event, ctx) => refresh(ctx));
      },
      startTimer(ctx, callback, delay) {
        const timer = ctx.setInterval!(callback, delay);
        return () => ctx.clearTimer!(timer);
      },
      injectIdentity(event, sessionId, sessionFile) {
        if (!sessionId) return;
        const call = questionBashInput(event);
        if (!call) return;
        call.input.command = withIdentity(
          call.input.command as string,
          sessionId,
          sessionFile,
        );
        return { input: call.input };
      },
      showStatus: setHostStatus,
    };
  }

  return {
    kind: "pi",
    onSessionChange(api, refresh) {
      api.on("session_tree", (_event, ctx) => refresh(ctx));
    },
    startTimer(_ctx, callback, delay) {
      const timer = setInterval(() => {
        try {
          callback();
        } catch (error) {
          console.error("agent-question: poll tick failed", error);
        }
      }, delay);
      timer.unref();
      return () => clearInterval(timer);
    },
    injectIdentity(event, sessionId, sessionFile) {
      if (!sessionId) return;
      const call = questionBashInput(event);
      if (!call) return;
      call.input.command = withIdentity(
        call.input.command as string,
        sessionId,
        sessionFile,
      );
    },
    showStatus: setHostStatus,
  };
}
