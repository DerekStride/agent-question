import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import agentQuestionExtension, {
  ANSWER_MESSAGE_TYPE,
  DELIVERED_ENTRY_TYPE,
  type QuestionRequestRecord,
} from "./agent-question.ts";
import {
  createHostAdapter,
  type ExtensionAPI,
  type SessionContext,
  type SessionEntryLike,
  type ToolDefinition,
} from "./lib/host.ts";

const ENV_KEYS = [
  "PATH",
  "AGENT_QUESTION_BACKEND",
  "AGENT_QUESTION_DIR",
  "AGENT_QUESTION_SESSION_ID",
  "AGENT_QUESTION_SESSION_FILE",
  "AGENT_QUESTION_TEST_DIR",
];

let savedEnv: Record<string, string | undefined>;
let root: string;
let stateDir: string;

function writeFakeCli(binDir: string): void {
  const cliPath = join(binDir, "agent-question");
  writeFileSync(
    cliPath,
    `#!/usr/bin/env bun
import { mkdirSync, readFileSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";

const dir = process.env.AGENT_QUESTION_DIR || process.env.AGENT_QUESTION_TEST_DIR;
const activePath = join(dir, "active.jsonl");
const historyPath = join(dir, "history.jsonl");
const args = process.argv.slice(2);
const cmd = args[0];

function readJsonl(filePath) {
  if (!existsSync(filePath)) return [];
  return readFileSync(filePath, "utf8")
    .split(/\\r?\\n/)
    .filter((line) => line.trim().length > 0)
    .map((line) => JSON.parse(line));
}

function writeJsonl(filePath, records) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(filePath, records.map((r) => JSON.stringify(r)).join("\\n") + (records.length ? "\\n" : ""));
}

function argVal(flag) {
  const idx = args.indexOf(flag);
  return idx >= 0 ? args[idx + 1] : undefined;
}

if (cmd === "path") {
  console.log(JSON.stringify({ dir, active: activePath, history: historyPath }));
  process.exit(0);
}

if (cmd === "ask") {
  const stdin = readFileSync(0, "utf8");
  const spec = JSON.parse(stdin);
  const sessionId = argVal("--session-id") || process.env.AGENT_QUESTION_SESSION_ID;
  const sessionFile = argVal("--session-file") || process.env.AGENT_QUESTION_SESSION_FILE;
  const cwd = argVal("--cwd");
  const active = readJsonl(activePath);
  const now = new Date().toISOString();
  const record = {
    version: 1,
    id: "01JQOMP000000000000000000" + (active.length + 1),
    status: "pending",
    revision: 0,
    agent: {
      id: sessionId || "unknown",
      ...(sessionId ? { session_id: sessionId } : {}),
      ...(sessionFile ? { session_file: sessionFile } : {}),
      ...(cwd ? { cwd } : {}),
    },
    subject: spec.subject || spec.questions[0].prompt,
    ...(spec.context ? { context: spec.context } : {}),
    questions: spec.questions,
    metadata: spec.metadata || {},
    created_at: now,
    updated_at: now,
  };
  active.push(record);
  writeJsonl(activePath, active);
  console.log(JSON.stringify(record));
  process.exit(0);
}

if (cmd === "list") {
  const isHistory = args.includes("--history");
  const sessionId = argVal("--session-id");
  let records = readJsonl(isHistory ? historyPath : activePath);
  if (sessionId) {
    records = records.filter((r) => r.agent?.session_id === sessionId);
  }
  console.log(JSON.stringify(records));
  process.exit(0);
}

if (cmd === "env-dump") {
  console.log(JSON.stringify({
    sessionId: process.env.AGENT_QUESTION_SESSION_ID ?? null,
    sessionFile: process.env.AGENT_QUESTION_SESSION_FILE ?? null,
  }));
  process.exit(0);
}

process.exit(1);
`,
    { mode: 0o755 },
  );
}

async function waitFor(predicate: () => boolean, timeoutMs = 4000): Promise<void> {
  const start = Date.now();
  while (!predicate()) {
    if (Date.now() - start > timeoutMs) {
      throw new Error(`Timed out after ${timeoutMs}ms waiting for condition`);
    }
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
}

function ompHarness(initialSessionId = "omp-session-1") {
  let sessionId = initialSessionId;
  const branch: SessionEntryLike[] = [];
  const handlers = new Map<string, Parameters<ExtensionAPI["on"]>[1]>();
  const tools = new Map<string, ToolDefinition>();
  const sent: Array<Parameters<ExtensionAPI["sendMessage"]>> = [];
  const timers = new Set<() => void>();
  const cleared: unknown[] = [];

  const context: SessionContext = {
    cwd: "/tmp/omp-project",
    sessionManager: {
      getSessionId: () => sessionId,
      getSessionFile: () => `/tmp/omp/${sessionId}.jsonl`,
      getBranch: () => branch,
    },
    setInterval(callback) {
      timers.add(callback);
      return callback;
    },
    clearTimer(timer) {
      cleared.push(timer);
      timers.delete(timer as () => void);
    },
  };

  const api: ExtensionAPI = {
    on(event, handler) {
      handlers.set(event, handler);
    },
    registerTool(definition) {
      tools.set(definition.name, definition);
    },
    sendMessage(...args) {
      sent.push(args);
    },
    appendEntry(customType, data) {
      branch.push({ type: "custom", customType, data });
    },
  };

  agentQuestionExtension(api);

  return {
    context,
    handlers,
    tools,
    sent,
    timers,
    cleared,
    emit(event: string, input: unknown = {}) {
      return handlers.get(event)?.(input, context);
    },
    switchSession(nextId: string) {
      sessionId = nextId;
      handlers.get("session_switch")?.({}, context);
    },
    tickTimers() {
      for (const fn of [...timers]) fn();
    },
  };
}

function writeHistory(records: QuestionRequestRecord[]): void {
  mkdirSync(stateDir, { recursive: true });
  writeFileSync(
    join(stateDir, "history.jsonl"),
    records.map((r) => JSON.stringify(r)).join("\n") + (records.length ? "\n" : ""),
  );
}

beforeEach(() => {
  savedEnv = Object.fromEntries(ENV_KEYS.map((key) => [key, process.env[key]]));
  root = mkdtempSync(join(tmpdir(), "agent-question-omp-"));
  stateDir = join(root, "state");
  writeFakeCli(root);
  process.env.PATH = `${root}:${process.env.PATH ?? "/usr/bin:/bin"}`;
  process.env.AGENT_QUESTION_DIR = stateDir;
  process.env.AGENT_QUESTION_TEST_DIR = stateDir;
  delete process.env.AGENT_QUESTION_SESSION_ID;
  delete process.env.AGENT_QUESTION_SESSION_FILE;
});

afterEach(() => {
  for (const key of ENV_KEYS) {
    if (savedEnv[key] === undefined) delete process.env[key];
    else process.env[key] = savedEnv[key];
  }
  rmSync(root, { recursive: true, force: true });
});

describe("OMP agent-question extension", () => {
  test("detects OMP managed timers, hooks session_switch/session_branch, and returns rewritten tool_call input", () => {
    const h = ompHarness();
    expect(createHostAdapter(h.context).kind).toBe("omp");
    h.emit("session_start");
    expect(h.timers.size).toBe(1);
    expect(h.handlers.has("session_switch")).toBe(true);
    expect(h.handlers.has("session_branch")).toBe(true);

    const event = { toolName: "bash", input: { command: "agent-question env-dump" } };
    const replacement = h.emit("tool_call", event);
    expect(replacement).toEqual({ input: event.input });
    const out = execFileSync("/bin/bash", ["-c", event.input.command], {
      encoding: "utf8",
      env: { ...process.env },
    });
    expect(JSON.parse(out)).toEqual({
      sessionId: "omp-session-1",
      sessionFile: "/tmp/omp/omp-session-1.jsonl",
    });

    h.switchSession("omp-session-2");
    expect(h.cleared.length).toBe(1);
    expect(h.timers.size).toBe(1);

    h.emit("session_shutdown");
    expect(h.timers.size).toBe(0);
  });

  test("ask tool queues and delivers answers and history edits via OMP host", async () => {
    const h = ompHarness("omp-live");
    h.emit("session_start");

    try {
      const askTool = h.tools.get("ask")!;
      const result = await askTool.execute(
        "omp-tc-1",
        {
          subject: "Deploy target",
          questions: [
            {
              id: "env",
              label: "Env",
              question: "Which environment?",
              multi: false,
              options: ["staging", "production"],
            },
          ],
        },
        undefined,
        undefined,
        h.context,
      );

      const req = result.details.request as QuestionRequestRecord;
      expect(req.status).toBe("pending");

      const rev1: QuestionRequestRecord = {
        ...req,
        status: "answered",
        revision: 1,
        updated_at: "2026-12-18T16:00:00Z",
        answered_at: "2026-12-18T16:00:00Z",
        response: {
          answers: [
            {
              question_id: "env",
              selected: [{ value: "staging", label: "staging" }],
            },
          ],
        },
      };
      writeHistory([rev1]);
      h.tickTimers();

      await waitFor(() => h.sent.length === 1);
      expect(h.sent[0][0].customType).toBe(ANSWER_MESSAGE_TYPE);
      expect(h.sent[0][1]).toEqual({ deliverAs: "steer", triggerTurn: true });
      expect(h.sent[0][0].content).toContain("Selected: staging");

      // Revise in history -> rev 2 delivered asynchronously!
      writeHistory([
        {
          ...rev1,
          revision: 2,
          updated_at: "2026-12-18T16:01:00Z",
          response: {
            answers: [
              {
                question_id: "env",
                selected: [{ value: "production", label: "production" }],
                notes: "Approved by ops",
              },
            ],
          },
        },
      ]);
      h.tickTimers();

      await waitFor(() => h.sent.length === 2);
      expect(h.sent[1][0].content).toContain("updated answer from history (rev 2)");
      expect(h.sent[1][0].content).toContain("Notes: Approved by ops");
      expect(h.sent[1][0].details?.revision).toBe(2);
      expect(DELIVERED_ENTRY_TYPE).toBe("dev.derekstride.agent-question.delivered");
    } finally {
      h.emit("session_shutdown");
    }
  });
});

if (process.env.AGENT_QUESTION_TEST_BIN_DIR) {
  test("real SQLite CLI delivers each revision once", async () => {
    process.env.PATH = `${process.env.AGENT_QUESTION_TEST_BIN_DIR}:${process.env.PATH}`;
    process.env.AGENT_QUESTION_BACKEND = "sqlite";
    const h = ompHarness("sqlite-omp");
    const runCli = (args: string[]) => execFileSync("agent-question", args, { env: { ...process.env } });
    runCli(["list"]);
    const { Database } = await import("bun:sqlite");
    const db = new Database(join(stateDir, "questions.sqlite3"));
    db.exec("PRAGMA journal_mode=WAL; SELECT count(*) FROM requests");
    let closed = false;
    h.emit("session_start");
    try {
      const result = await h.tools.get("ask")!.execute(
        "sqlite", { questions: [{ id: "target", question: "Where to deploy?", options: ["staging", "production"] }] }, undefined, undefined, h.context,
      );
      const { id } = result.details.request as QuestionRequestRecord;
      const wal = join(stateDir, "questions.sqlite3-wal");
      await waitFor(() => existsSync(wal));
      for (const revision of [1, 2, 3]) {
        if (revision === 2) db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
        if (revision === 3) {
          db.close();
          closed = true;
          await waitFor(() => !existsSync(wal));
        }
        runCli(["answer", id, "--notes", "decision " + revision]);
        await waitFor(() => h.sent.length === revision);
        expect(h.sent[revision - 1][0].details?.revision).toBe(revision);
      }
      runCli(["ask", "--question", "Another request?"]);
      await new Promise((resolve) => setTimeout(resolve, 350));
      expect(h.sent.length).toBe(3);
    } finally {
      h.emit("session_shutdown");
      if (!closed) db.close();
    }
  });
}
