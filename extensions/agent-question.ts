import { execFile, spawn } from "node:child_process";
import { existsSync, statSync, watch, type FSWatcher } from "node:fs";

import {
  createHostAdapter,
  safeSessionFile,
  type ExtensionAPI,
  type HostAdapter,
  type SessionContext,
  type SessionEntryLike,
  type ToolResult,
} from "./lib/host.ts";

export const DELIVERED_ENTRY_TYPE = "dev.derekstride.agent-question.delivered";
export const ANSWER_MESSAGE_TYPE = "agent-question-answer";
const POLL_INTERVAL_MS = 2_000;
const WATCH_DEBOUNCE_MS = 50;
// Allow SQLite’s 15-second busy wait plus startup and response handling.
const CLI_TIMEOUT_MS = 20_000;

export type QuestionKind = "single_select" | "multi_select" | "free_text";

export type QuestionOptionRecord = {
  value: string;
  label: string;
  description?: string;
  recommended?: boolean;
};

export type QuestionRecord = {
  id: string;
  label?: string;
  prompt: string;
  context?: string;
  kind: QuestionKind;
  options?: QuestionOptionRecord[];
};

export type SelectedOptionRecord = {
  value: string;
  label: string;
};

export type AnswerRecord = {
  question_id: string;
  selected?: SelectedOptionRecord[];
  notes?: string;
  /** Legacy alias from older history entries. */
  guidance?: string;
  skipped?: boolean;
};

export type ResponseRecord = {
  answers: AnswerRecord[];
  notes?: string;
  /** Legacy alias from older history entries. */
  guidance?: string;
  answered_by?: string;
};

export type AgentInfoRecord = {
  id: string;
  session_id?: string;
  name?: string;
  slug?: string;
  session_file?: string;
  cwd?: string;
};

export type QuestionRequestRecord = {
  version: number;
  id: string;
  status: "pending" | "answered" | "dismissed";
  revision: number;
  agent: AgentInfoRecord;
  subject: string;
  context?: string;
  questions: QuestionRecord[];
  metadata: Record<string, unknown>;
  response?: ResponseRecord;
  created_at: string;
  updated_at: string;
  answered_at?: string;
};

type StorePaths =
  | { dir: string; database: string }
  | { dir: string; active: string; history: string };

type RawOptionInput =
  | string
  | {
      label: string;
      value?: string;
      description?: string;
      recommended?: boolean;
    };

type RawQuestionInput = {
  id: string;
  question?: string;
  prompt?: string;
  label?: string;
  context?: string;
  kind?: QuestionKind;
  multi?: boolean;
  options?: RawOptionInput[];
};

export type NormalizedAskPayload = {
  subject?: string;
  context?: string;
  metadata: Record<string, unknown>;
  questions: Array<{
    id: string;
    label?: string;
    prompt: string;
    context?: string;
    kind: QuestionKind;
    options?: Array<{
      value: string;
      label: string;
      description?: string;
      recommended?: boolean;
    }>;
  }>;
};

const OPTION_OBJECT_SCHEMA = {
  type: "object",
  required: ["label", "value"],
  properties: {
    label: { type: "string", description: "Display label" },
    value: { type: "string", description: "Value returned in answer.selected" },
    description: { type: "string", description: "Shown when option is focused" },
    recommended: { type: "boolean", description: "Show ★ badge and pre-focus" },
  },
};

const QUESTION_SCHEMA = {
  type: "object",
  required: ["id", "question", "label"],
  properties: {
    id: { type: "string", description: "Unique identifier for this question" },
    question: { type: "string", description: "The plain-text question prompt" },
    label: { type: "string", description: "Short 1-2 word tab label" },
    context: { type: "string", description: "Optional context or instruction for this question" },
    kind: {
      type: "string",
      enum: ["single_select", "multi_select", "free_text"],
      description:
        "Explicit answer type. When omitted, inferred from options and multi (free_text if no options, single_select if multi: false, otherwise multi_select).",
    },
    multi: {
      type: "boolean",
      description:
        "Whether multiple options can be selected. Defaults to true when options are provided. Set to false for mutually exclusive single-choice questions.",
    },
    options: {
      type: "array",
      items: { anyOf: [{ type: "string" }, OPTION_OBJECT_SCHEMA] },
      description: "Predefined choices. Strings are shorthand for { label, value }.",
    },
  },
};

export const ASK_TOOL_SCHEMA = {
  type: "object",
  required: ["questions"],
  properties: {
    subject: {
      type: "string",
      description: "Optional concise top-level subject shown in the question queue",
    },
    context: {
      type: "string",
      description: "Optional top-level background context shared across all questions",
    },
    questions: {
      anyOf: [
        QUESTION_SCHEMA,
        {
          type: "array",
          minItems: 1,
          items: QUESTION_SCHEMA,
        },
      ],
      description: "Single question object or array of questions to ask",
    },
    metadata: {
      type: "object",
      additionalProperties: true,
      description: "Optional arbitrary structured metadata for external integrations",
    },
  },
};

export function normalizeAskParams(
  params: Record<string, unknown>,
  toolCallId?: string,
): NormalizedAskPayload {
  const rawQuestions = params.questions;
  const list: RawQuestionInput[] = Array.isArray(rawQuestions)
    ? (rawQuestions as RawQuestionInput[])
    : rawQuestions && typeof rawQuestions === "object"
      ? [rawQuestions as RawQuestionInput]
      : [];

  if (list.length === 0) {
    throw new Error("ask requires at least one question");
  }

  const questions = list.map((raw) => {
    const prompt = (raw.question ?? raw.prompt ?? "").trim();
    if (!prompt) {
      throw new Error(`question '${raw.id ?? ""}' must include non-empty question text`);
    }
    const id = String(raw.id ?? "").trim();
    if (!id) {
      throw new Error("each question must include a non-empty id");
    }

    const options =
      Array.isArray(raw.options) && raw.options.length > 0
        ? raw.options.map((opt) => {
            if (typeof opt === "string") {
              const trimmed = opt.trim();
              return { label: trimmed, value: trimmed };
            }
            const label = String(opt.label ?? "").trim();
            const value = String(opt.value ?? label).trim();
            return {
              label,
              value,
              ...(opt.description?.trim() ? { description: opt.description.trim() } : {}),
              ...(opt.recommended ? { recommended: true } : {}),
            };
          })
        : undefined;

    let kind: QuestionKind;
    if (raw.kind) {
      kind = raw.kind;
    } else if (!options || options.length === 0) {
      kind = "free_text";
    } else if (raw.multi === false) {
      kind = "single_select";
    } else {
      kind = "multi_select";
    }

    return {
      id,
      ...(raw.label?.trim() ? { label: raw.label.trim() } : {}),
      prompt,
      ...(raw.context?.trim() ? { context: raw.context.trim() } : {}),
      kind,
      ...(options && options.length > 0 ? { options } : {}),
    };
  });

  const metadata: Record<string, unknown> =
    params.metadata && typeof params.metadata === "object" && !Array.isArray(params.metadata)
      ? { ...(params.metadata as Record<string, unknown>) }
      : {};
  if (toolCallId && metadata.tool_call_id === undefined) {
    metadata.tool_call_id = toolCallId;
  }

  const subject = typeof params.subject === "string" ? params.subject.trim() : "";
  const context = typeof params.context === "string" ? params.context.trim() : "";

  return {
    ...(subject ? { subject } : {}),
    ...(context ? { context } : {}),
    metadata,
    questions,
  };
}

export function restoreDeliveredRevisions(
  entries: readonly SessionEntryLike[],
): Map<string, number> {
  const delivered = new Map<string, number>();
  for (const entry of entries) {
    if (!entry || entry.type !== "custom" || entry.customType !== DELIVERED_ENTRY_TYPE) {
      continue;
    }
    const data = entry.data as { id?: unknown; revision?: unknown } | undefined;
    if (
      data &&
      typeof data.id === "string" &&
      typeof data.revision === "number" &&
      Number.isFinite(data.revision)
    ) {
      const prev = delivered.get(data.id) ?? 0;
      if (data.revision > prev) {
        delivered.set(data.id, data.revision);
      }
    }
  }
  return delivered;
}

export function formatAnswerMessage(
  record: QuestionRequestRecord,
  previousDeliveredRevision: number,
): string {
  const isUpdate = previousDeliveredRevision > 0;
  const header =
    record.status === "dismissed"
      ? isUpdate
        ? `agent-question — question dismissed (updated rev ${record.revision}): "${record.subject}" (id ${record.id})`
        : `agent-question — question dismissed: "${record.subject}" (id ${record.id})`
      : isUpdate
        ? `agent-question — updated answer from history (rev ${record.revision}): "${record.subject}" (id ${record.id})`
        : `agent-question — answer received: "${record.subject}" (id ${record.id})`;

  const lines: string[] = [header];
  if (isUpdate) {
    lines.push(
      `The human modified a previously answered question in history (previous rev ${previousDeliveredRevision} -> rev ${record.revision}). Treat this revision as the latest response.`,
    );
  }

  const answerById = new Map<string, AnswerRecord>();
  for (const ans of record.response?.answers ?? []) {
    answerById.set(ans.question_id, ans);
  }

  for (const q of record.questions) {
    const label = q.label ? `${q.label} (${q.id})` : q.id;
    lines.push(`- ${label}: ${q.prompt}`);
    const ans = answerById.get(q.id);
    if (!ans) {
      lines.push("  (no per-question answer; see overall notes below)");
      continue;
    }
    if (ans.skipped) {
      lines.push("  Skipped");
      continue;
    }
    const selected = ans.selected ?? [];
    if (selected.length > 0) {
      const rendered = selected
        .map((opt) => (opt.label && opt.label !== opt.value ? `${opt.label} (${opt.value})` : opt.value))
        .join(", ");
      lines.push(`  Selected: ${rendered}`);
    }
    const notes = ans.notes ?? ans.guidance;
    if (notes) {
      if (selected.length > 0) {
        lines.push(`  Notes: ${notes}`);
      } else if (q.kind !== "free_text") {
        lines.push(`  Notes (instead of predefined options): ${notes}`);
      } else {
        lines.push(`  Answer: ${notes}`);
      }
    }
  }

  const overallNotes = record.response?.notes ?? record.response?.guidance;
  if (overallNotes) {
    lines.push(`Overall notes: ${overallNotes}`);
  }

  const structured = {
    id: record.id,
    status: record.status,
    revision: record.revision,
    updated: isUpdate,
    subject: record.subject,
    response: record.response ?? null,
  };
  lines.push("", "Structured response:", JSON.stringify(structured));
  return lines.join("\n");
}

function databaseSignature(path: string): string {
  const main = fileSignature(path);
  return main === "missing" ? main : main + "|" + fileSignature(path + "-wal");
}

function fileSignature(filePath: string): string {
  try {
    const stat = statSync(filePath);
    return `${stat.ino}:${stat.mtimeMs}:${stat.size}`;
  } catch {
    return "missing";
  }
}

function execCli(
  args: string[],
  env: NodeJS.ProcessEnv,
  signal?: AbortSignal,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const child = execFile(
      "agent-question",
      args,
      { env, encoding: "utf8", timeout: CLI_TIMEOUT_MS, maxBuffer: 10 * 1024 * 1024 },
      (error, stdout, stderr) => {
        if (error) {
          const detail = stderr?.trim() || error.message;
          reject(new Error(`agent-question ${args[0] ?? ""} failed: ${detail}`));
          return;
        }
        resolve(stdout);
      },
    );

    if (signal) {
      const onAbort = () => child.kill();
      if (signal.aborted) {
        onAbort();
      } else {
        signal.addEventListener("abort", onAbort, { once: true });
        child.once("exit", () => signal.removeEventListener("abort", onAbort));
      }
    }
  });
}

function execCliWithStdin(
  args: string[],
  stdinText: string,
  env: NodeJS.ProcessEnv,
  signal?: AbortSignal,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const child = spawn("agent-question", args, {
      env,
      stdio: ["pipe", "pipe", "pipe"],
    });

    let stdout = "";
    let stderr = "";
    let settled = false;

    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        child.kill();
        reject(new Error(`agent-question ${args[0] ?? ""} timed out`));
      }
    }, CLI_TIMEOUT_MS);
    timer.unref();

    const finish = (fn: () => void) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      fn();
    };

    if (signal) {
      const onAbort = () => {
        child.kill();
        finish(() => reject(new Error("agent-question invocation aborted")));
      };
      if (signal.aborted) {
        onAbort();
        return;
      }
      signal.addEventListener("abort", onAbort, { once: true });
      child.once("exit", () => signal.removeEventListener("abort", onAbort));
    }

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk: string) => {
      stderr += chunk;
    });

    child.once("error", (error) => {
      finish(() =>
        reject(new Error(`failed to spawn agent-question: ${error.message}`)),
      );
    });

    child.once("close", (code) => {
      finish(() => {
        if (code !== 0) {
          const detail = stderr.trim() || `exit code ${code}`;
          reject(new Error(`agent-question ${args[0] ?? ""} failed: ${detail}`));
          return;
        }
        resolve(stdout);
      });
    });

    child.stdin.end(stdinText);
  });
}

type SessionState = {
  sessionId: string;
  sessionFile?: string;
  context: SessionContext;
  delivered: Map<string, number>;
  paths?: StorePaths;
  lastHistorySig?: string;
  lastActiveSig?: string;
  watcher?: FSWatcher;
  debounceTimer?: ReturnType<typeof setTimeout>;
  stopPoll?: () => void;
  inFlight: boolean;
  recheckNeeded: boolean;
  disposed: boolean;
};

export default function agentQuestionExtension(pi: ExtensionAPI): void {
  let host: HostAdapter | undefined;
  let active: SessionState | undefined;

  function ensureHost(context: SessionContext): HostAdapter {
    if (!host) {
      host = createHostAdapter(context);
      host.onSessionChange(pi, refreshSession);
    }
    return host;
  }

  function stopSession(): void {
    const previous = active;
    active = undefined;
    if (!previous) return;
    previous.disposed = true;
    if (previous.debounceTimer) clearTimeout(previous.debounceTimer);
    previous.watcher?.close();
    previous.stopPoll?.();
    host?.showStatus(previous.context, undefined);
  }

  function sessionEnv(state: { sessionId?: string; sessionFile?: string }): NodeJS.ProcessEnv {
    const env: NodeJS.ProcessEnv = { ...process.env };
    if (state.sessionId && env.AGENT_QUESTION_SESSION_ID === undefined) {
      env.AGENT_QUESTION_SESSION_ID = state.sessionId;
    }
    if (state.sessionFile && env.AGENT_QUESTION_SESSION_FILE === undefined) {
      env.AGENT_QUESTION_SESSION_FILE = state.sessionFile;
    }
    return env;
  }

  function readSessionEntries(context: SessionContext): SessionEntryLike[] {
    try {
      if (typeof context.sessionManager.getBranch === "function") {
        return context.sessionManager.getBranch();
      }
      if (typeof context.sessionManager.getEntries === "function") {
        return context.sessionManager.getEntries();
      }
    } catch {
      // Ignore host errors reading branch/entries.
    }
    return [];
  }

  function attachWatcherIfPossible(state: SessionState): void {
    if (state.disposed || state.watcher || !state.paths) return;
    if (!existsSync(state.paths.dir)) return;

    try {
      const watcher = watch(state.paths.dir, () => {
        if (state.disposed || active !== state) return;
        if (state.debounceTimer) clearTimeout(state.debounceTimer);
        state.debounceTimer = setTimeout(() => {
          state.debounceTimer = undefined;
          if (!state.disposed && active === state) {
            void checkState(state, false);
          }
        }, WATCH_DEBOUNCE_MS);
        state.debounceTimer.unref?.();
      });
      watcher.on("error", () => {
        watcher.close();
        if (state.watcher === watcher) state.watcher = undefined;
      });
      watcher.unref?.();
      state.watcher = watcher;
    } catch {
      // Fallback polling remains active even if fs.watch cannot attach.
    }
  }

  async function resolvePaths(state: SessionState): Promise<StorePaths | undefined> {
    if (state.paths) return state.paths;
    try {
      const raw = await execCli(["path", "--json"], sessionEnv(state));
      if (state.disposed || active !== state) return undefined;
      const parsed = JSON.parse(raw) as StorePaths;
      if (
        parsed && typeof parsed.dir === "string" &&
        ("database" in parsed
          ? typeof parsed.database === "string"
          : typeof parsed.active === "string" && typeof parsed.history === "string")
      ) {
        state.paths = parsed;
        attachWatcherIfPossible(state);
        return parsed;
      }
    } catch {
      // Binary may not be installed yet or PATH misconfigured; retry on next poll.
    }
    return undefined;
  }

  async function refreshPendingBadge(state: SessionState): Promise<void> {
    if (state.disposed || active !== state) return;
    try {
      const raw = await execCli(
        ["list", "--session-id", state.sessionId, "--json"],
        sessionEnv(state),
      );
      if (state.disposed || active !== state) return;
      const pending = JSON.parse(raw) as QuestionRequestRecord[];
      const count = Array.isArray(pending) ? pending.length : 0;
      const label =
        count > 0
          ? `⏳ ${count} pending question${count === 1 ? "" : "s"}`
          : undefined;
      ensureHost(state.context).showStatus(state.context, label);
    } catch {
      // Leave previous status untouched on transient CLI errors.
    }
  }

  async function checkHistoryUpdates(state: SessionState): Promise<void> {
    if (state.disposed || active !== state) return;
    let records: QuestionRequestRecord[];
    try {
      const raw = await execCli(
        ["list", "--history", "--session-id", state.sessionId, "--json"],
        sessionEnv(state),
      );
      if (state.disposed || active !== state) return;
      const parsed = JSON.parse(raw);
      if (!Array.isArray(parsed)) return;
      records = parsed as QuestionRequestRecord[];
    } catch {
      return;
    }

    records.sort((a, b) => {
      if (a.updated_at !== b.updated_at) {
        return a.updated_at < b.updated_at ? -1 : 1;
      }
      return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
    });

    const fresh = records
      .map((record) => ({
        record,
        prevRevision: state.delivered.get(record.id) ?? 0,
      }))
      .filter(({ record, prevRevision }) => record.revision > prevRevision);

    if (fresh.length === 0 || state.disposed || active !== state) return;

    const content =
      fresh.length === 1
        ? formatAnswerMessage(fresh[0].record, fresh[0].prevRevision)
        : fresh
            .map(({ record, prevRevision }) => formatAnswerMessage(record, prevRevision))
            .join("\n\n---\n\n");

    const details =
      fresh.length === 1
        ? {
            id: fresh[0].record.id,
            status: fresh[0].record.status,
            revision: fresh[0].record.revision,
            updated: fresh[0].prevRevision > 0,
            request: fresh[0].record,
          }
        : {
            count: fresh.length,
            items: fresh.map(({ record, prevRevision }) => ({
              id: record.id,
              status: record.status,
              revision: record.revision,
              updated: prevRevision > 0,
              request: record,
            })),
          };

    try {
      pi.sendMessage(
        {
          customType: ANSWER_MESSAGE_TYPE,
          content,
          display: true,
          details,
        },
        { deliverAs: "steer", triggerTurn: true },
      );
      for (const { record } of fresh) {
        state.delivered.set(record.id, record.revision);
        pi.appendEntry?.(DELIVERED_ENTRY_TYPE, {
          id: record.id,
          revision: record.revision,
        });
      }
    } catch {
      // Host was not ready to accept a steer message; retry on next poll tick.
      state.lastHistorySig = undefined;
    }
  }

  async function checkState(state: SessionState, force: boolean): Promise<void> {
    if (state.disposed || active !== state) return;
    if (state.inFlight) {
      state.recheckNeeded = true;
      return;
    }
    state.inFlight = true;
    try {
      const paths = await resolvePaths(state);
      if (!paths || state.disposed || active !== state) return;
      attachWatcherIfPossible(state);

      const historySig = "database" in paths
        ? databaseSignature(paths.database)
        : fileSignature(paths.history);
      const activeSig = "database" in paths ? historySig : fileSignature(paths.active);

      const historyChanged = force || historySig !== state.lastHistorySig;
      const activeChanged = force || activeSig !== state.lastActiveSig;

      if (historyChanged) {
        state.lastHistorySig = historySig;
        if (historySig !== "missing") {
          await checkHistoryUpdates(state);
        }
      }

      if (activeChanged) {
        state.lastActiveSig = activeSig;
        if (activeSig === "missing") {
          ensureHost(state.context).showStatus(state.context, undefined);
        } else {
          await refreshPendingBadge(state);
        }
      }
    } finally {
      state.inFlight = false;
      if (state.recheckNeeded && !state.disposed && active === state) {
        state.recheckNeeded = false;
        void checkState(state, false);
      }
    }
  }

  function refreshSession(context: SessionContext): void {
    const adapter = ensureHost(context);
    stopSession();

    const sessionId = context.sessionManager.getSessionId();
    if (!sessionId) return;

    const state: SessionState = {
      sessionId,
      sessionFile: safeSessionFile(context),
      context,
      delivered: restoreDeliveredRevisions(readSessionEntries(context)),
      inFlight: false,
      recheckNeeded: false,
      disposed: false,
    };
    active = state;

    state.stopPoll = adapter.startTimer(
      context,
      () => {
        if (!state.disposed && active === state) {
          // A checkpoint can reuse WAL space between polls. Reconcile from the CLI.
          void checkState(state, !!state.paths && "database" in state.paths);
        }
      },
      POLL_INTERVAL_MS,
    );

    void checkState(state, true);
  }

  pi.registerTool({
    name: "ask",
    label: "Ask User",
    description:
      "Queue one or more structured questions for the user via agent-question (single-select, multi-select, or free-text). Answers—and any later revisions made in history—are delivered asynchronously into the conversation.",
    promptSnippet:
      "Queue structured questions for the user via agent-question (single-select, multi-select, or free-text); answers arrive asynchronously.",
    promptGuidelines: [
      "Use ask when you need a human decision, preference, or clarification rather than guessing.",
      "Pass a single question object or an array of questions to ask. Each question needs id, label (1-2 words), and plain-text question prompt.",
      "For ask questions with predefined options, set multi: false (or kind: 'single_select') when only one choice applies, and leave multi: true (default) when multiple choices apply. Omit options (or set kind: 'free_text') for free-form text.",
      "Options in ask can be strings or objects with { label, value, description?, recommended? }. The user can always reply with free-form notes instead of or alongside predefined options.",
      "ask returns immediately after queueing the question. Do not poll for the answer: stop and wait if you are blocked, or continue only with work that does not depend on the answer. Answers and later history revisions are injected automatically.",
      "Keep all text fields in ask (subject, context, question, label, option labels/descriptions) plain text without markdown formatting.",
    ],
    parameters: ASK_TOOL_SCHEMA,
    async execute(
      toolCallId: string,
      params: Record<string, unknown>,
      signal: AbortSignal | undefined,
      _onUpdate,
      ctx: SessionContext,
    ): Promise<ToolResult> {
      const payload = normalizeAskParams(params, toolCallId);
      const sessionId = ctx.sessionManager.getSessionId();
      const sessionFile = safeSessionFile(ctx);

      const cliArgs = ["ask", "--input", "-", "--json"];
      if (sessionId) cliArgs.push("--session-id", sessionId);
      if (sessionFile) cliArgs.push("--session-file", sessionFile);
      if (ctx.cwd) cliArgs.push("--cwd", ctx.cwd);

      const rawOutput = await execCliWithStdin(
        cliArgs,
        JSON.stringify(payload),
        sessionEnv({ sessionId, sessionFile }),
        signal,
      );

      const created = JSON.parse(rawOutput) as QuestionRequestRecord;

      // Ensure our background watcher is tracking this session and update the pending indicator.
      if (sessionId && (!active || active.sessionId !== sessionId)) {
        refreshSession(ctx);
      } else if (active) {
        void checkState(active, true);
      }

      const questionLines = created.questions.map(
        (q) => `- ${q.label ?? q.id} (${q.id}, ${q.kind}): ${q.prompt}`,
      );

      const text = [
        `Question queued for human review via agent-question.`,
        `ID: ${created.id}`,
        `Subject: ${created.subject}`,
        `Status: ${created.status}`,
        `Questions:`,
        ...questionLines,
        "",
        "The user can answer this asynchronously via `agent-question answer`. When answered (or later edited in history), the response will be injected into this session automatically. Do not poll; either end your turn to wait if blocked, or continue only with independent work.",
      ].join("\n");

      return {
        content: [{ type: "text", text }],
        details: {
          id: created.id,
          status: created.status,
          revision: created.revision,
          subject: created.subject,
          questionCount: created.questions.length,
          request: created,
        },
      };
    },
  });

  pi.on("session_start", (_event, context) => refreshSession(context));
  pi.on("session_shutdown", () => stopSession());
  pi.on("tool_call", (event, context) =>
    ensureHost(context).injectIdentity(
      event,
      context.sessionManager.getSessionId(),
      safeSessionFile(context),
    ),
  );
}
