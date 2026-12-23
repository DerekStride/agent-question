import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, test } from "node:test";

import agentQuestionExtension, {
  ANSWER_MESSAGE_TYPE,
  DELIVERED_ENTRY_TYPE,
  normalizeAskParams,
  type QuestionRequestRecord,
} from "./agent-question.ts";
import {
  createHostAdapter,
  type ExtensionAPI,
  type SessionContext,
  type SessionEntryLike,
  type ToolDefinition,
} from "./lib/host.ts";

const PI_EVENTS = new Set([
  "session_start",
  "session_tree",
  "session_shutdown",
  "tool_call",
]);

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
  // Self-contained Node-backed fake `agent-question` CLI for isolated extension CI tests.
  const cliPath = join(binDir, "agent-question");
  writeFileSync(
    cliPath,
    `#!/usr/bin/env node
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
    id: "01JQTEST00000000000000000" + (active.length + 1),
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

function harness(options?: {
  sessionId?: string;
  sessionFile?: string;
  cwd?: string;
  branch?: SessionEntryLike[];
}) {
  const sessionId = options?.sessionId ?? "pi-session-1";
  const sessionFile = options?.sessionFile ?? "/tmp/pi-sessions/session-1.jsonl";
  const cwd = options?.cwd ?? "/tmp/project";
  const branch: SessionEntryLike[] = [...(options?.branch ?? [])];
  const handlers = new Map<string, Parameters<ExtensionAPI["on"]>[1]>();
  const tools = new Map<string, ToolDefinition>();
  const sent: Array<Parameters<ExtensionAPI["sendMessage"]>> = [];
  const appended: Array<{ customType: string; data: unknown }> = [];
  const statuses: Array<{ key: string; text: string | undefined }> = [];
  const state = { failSend: false };

  const context: SessionContext = {
    cwd,
    ui: {
      setStatus(key, text) {
        statuses.push({ key, text });
      },
    },
    sessionManager: {
      getSessionId: () => sessionId,
      getSessionFile: () => sessionFile,
      getBranch: () => branch,
    },
  };

  const api: ExtensionAPI = {
    on(event, handler) {
      assert(PI_EVENTS.has(event), `Unsupported Pi event: ${event}`);
      handlers.set(event, handler);
    },
    registerTool(definition) {
      tools.set(definition.name, definition);
    },
    sendMessage(...args) {
      if (state.failSend) throw new Error("host busy");
      sent.push(args);
    },
    appendEntry(customType, data) {
      appended.push({ customType, data });
      branch.push({ type: "custom", customType, data });
    },
  };

  agentQuestionExtension(api);

  return {
    context,
    handlers,
    tools,
    sent,
    appended,
    statuses,
    state,
    emit(event: string, input: unknown = {}) {
      return handlers.get(event)?.(input, context);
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
  root = mkdtempSync(join(tmpdir(), "agent-question-pi-"));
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

test("Pi registers the ask tool with full single/multi/free-text schema and detects host", () => {
  const h = harness();
  assert.equal(createHostAdapter(h.context).kind, "pi");
  const askTool = h.tools.get("ask");
  assert.ok(askTool, "ask tool must be registered");
  assert.equal(askTool.name, "ask");
  assert.ok(askTool.promptSnippet?.includes("agent-question"));
  for (const guideline of askTool.promptGuidelines ?? []) {
    assert.ok(guideline.includes("ask"), `guideline must name ask: ${guideline}`);
  }
});

test("normalizeAskParams handles single object, multi array, string shorthand, and kind inference", () => {
  const single = normalizeAskParams(
    {
      questions: {
        id: "mode",
        label: "Mode",
        question: "Pick one",
        multi: false,
        options: [
          "Fast",
          { label: "Safe", value: "safe", description: "Run full checks", recommended: true },
        ],
      },
      metadata: { pr: 7 },
    },
    "call-1",
  );
  assert.equal(single.questions.length, 1);
  assert.equal(single.questions[0].kind, "single_select");
  assert.deepEqual(single.questions[0].options, [
    { label: "Fast", value: "Fast" },
    { label: "Safe", value: "safe", description: "Run full checks", recommended: true },
  ]);
  assert.deepEqual(single.metadata, { pr: 7, tool_call_id: "call-1" });

  const multi = normalizeAskParams({
    subject: "Preferences",
    questions: [
      { id: "tags", label: "Tags", question: "Pick tags", options: ["a", "b"] },
      { id: "notes", label: "Notes", question: "Any extra details?" },
    ],
  });
  assert.equal(multi.subject, "Preferences");
  assert.equal(multi.questions[0].kind, "multi_select");
  assert.equal(multi.questions[1].kind, "free_text");
});

test("ask tool queues via CLI and delivers initial answer AND history revision asynchronously", async () => {
  const h = harness({ sessionId: "pi-async-1", sessionFile: "/tmp/sessions/async-1.jsonl" });
  h.emit("session_start");

  try {
    const askTool = h.tools.get("ask")!;
    const result = await askTool.execute(
      "tc-1",
      {
        subject: "Cache choice",
        questions: {
          id: "backend",
          label: "Backend",
          question: "Which cache backend?",
          multi: false,
          options: [
            { label: "Redis", value: "redis", recommended: true },
            { label: "Memory", value: "memory" },
          ],
        },
      },
      undefined,
      undefined,
      h.context,
    );

    const req = result.details.request as QuestionRequestRecord;
    assert.equal(req.status, "pending");
    assert.equal(req.agent.session_id, "pi-async-1");
    assert.equal(req.agent.session_file, "/tmp/sessions/async-1.jsonl");
    assert.match(result.content[0].text, /Question queued/);

    // Verify active.jsonl has the queued request.
    const activeLines = readFileSync(join(stateDir, "active.jsonl"), "utf8").trim().split("\n");
    assert.equal(activeLines.length, 1);

    // Simulate human answering the question (moves to history.jsonl with revision 1).
    writeFileSync(join(stateDir, "active.jsonl"), "");
    const answeredRev1: QuestionRequestRecord = {
      ...req,
      status: "answered",
      revision: 1,
      updated_at: "2026-12-18T15:01:00Z",
      answered_at: "2026-12-18T15:01:00Z",
      response: {
        answers: [
          {
            question_id: "backend",
            selected: [{ value: "redis", label: "Redis" }],
            notes: "Use a 5m TTL",
          },
        ],
        answered_by: "human",
      },
    };
    writeHistory([answeredRev1]);

    await waitFor(() => h.sent.length === 1);
    assert.equal(h.sent[0][0].customType, ANSWER_MESSAGE_TYPE);
    assert.match(h.sent[0][0].content, /answer received/);
    assert.match(h.sent[0][0].content, /Selected: Redis \(redis\)/);
    assert.match(h.sent[0][0].content, /Notes: Use a 5m TTL/);
    assert.deepEqual(h.sent[0][1], { deliverAs: "steer", triggerTurn: true });
    assert.deepEqual(h.appended[0], {
      customType: DELIVERED_ENTRY_TYPE,
      data: { id: req.id, revision: 1 },
    });

    // Simulate human modifying the answer in history (revision 2, notes-only override!).
    const answeredRev2: QuestionRequestRecord = {
      ...answeredRev1,
      revision: 2,
      updated_at: "2026-12-18T15:02:00Z",
      response: {
        answers: [
          {
            question_id: "backend",
            selected: [],
            notes: "Neither — skip caching and add an index instead",
          },
        ],
        answered_by: "human",
      },
    };
    writeHistory([answeredRev2]);

    await waitFor(() => h.sent.length === 2);
    assert.match(h.sent[1][0].content, /updated answer from history \(rev 2\)/);
    assert.match(
      h.sent[1][0].content,
      /Notes \(instead of predefined options\): Neither — skip caching/,
    );
    assert.equal(h.sent[1][0].details?.updated, true);
    assert.equal(h.sent[1][0].details?.revision, 2);
    assert.deepEqual(h.appended[1], {
      customType: DELIVERED_ENTRY_TYPE,
      data: { id: req.id, revision: 2 },
    });
  } finally {
    h.emit("session_shutdown");
  }
});

test("restored delivered entries prevent duplicate delivery after reload while allowing newer revisions", async () => {
  const existingRecord: QuestionRequestRecord = {
    version: 1,
    id: "01JQEXISTING00000000000001",
    status: "answered",
    revision: 1,
    agent: { id: "pi-reload", session_id: "pi-reload" },
    subject: "Already delivered",
    questions: [{ id: "q1", label: "Q1", prompt: "Proceed?", kind: "free_text" }],
    metadata: {},
    response: {
      answers: [{ question_id: "q1", notes: "Yes" }],
    },
    created_at: "2026-12-18T14:00:00Z",
    updated_at: "2026-12-18T14:01:00Z",
    answered_at: "2026-12-18T14:01:00Z",
  };
  writeHistory([existingRecord]);

  const h = harness({
    sessionId: "pi-reload",
    branch: [
      {
        type: "custom",
        customType: DELIVERED_ENTRY_TYPE,
        data: { id: existingRecord.id, revision: 1 },
      },
    ],
  });
  h.emit("session_start");

  try {
    // Wait briefly to confirm rev 1 is NOT re-delivered.
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal(h.sent.length, 0);

    // Updating history to rev 2 DOES deliver asynchronously!
    writeHistory([
      {
        ...existingRecord,
        revision: 2,
        updated_at: "2026-12-18T14:05:00Z",
        response: {
          answers: [{ question_id: "q1", notes: "Wait, stop first" }],
        },
      },
    ]);
    await waitFor(() => h.sent.length === 1);
    assert.match(h.sent[0][0].content, /updated answer from history \(rev 2\)/);
  } finally {
    h.emit("session_shutdown");
  }
});

test("multiple newly answered questions are batched into one immediate steer delivery", async () => {
  const mk = (id: string, subject: string, text: string): QuestionRequestRecord => ({
    version: 1,
    id,
    status: "answered",
    revision: 1,
    agent: { id: "pi-batch", session_id: "pi-batch" },
    subject,
    questions: [{ id: "q1", label: "Q1", prompt: subject, kind: "free_text" }],
    metadata: {},
    response: { answers: [{ question_id: "q1", notes: text }] },
    created_at: "2026-12-18T14:00:00Z",
    updated_at: "2026-12-18T14:01:00Z",
    answered_at: "2026-12-18T14:01:00Z",
  });
  writeHistory([
    mk("01JQBATCH00000000000000001", "First batch", "Answer one"),
    mk("01JQBATCH00000000000000002", "Second batch", "Answer two"),
  ]);

  const h = harness({ sessionId: "pi-batch" });
  h.emit("session_start");
  try {
    await waitFor(() => h.sent.length === 1);
    assert.deepEqual(h.sent[0][1], { deliverAs: "steer", triggerTurn: true });
    assert.match(h.sent[0][0].content, /Answer one/);
    assert.match(h.sent[0][0].content, /Answer two/);
    assert.equal(h.sent[0][0].details?.count, 2);
    assert.equal(h.appended.length, 2);
  } finally {
    h.emit("session_shutdown");
  }
});

test("Pi mutates Bash tool_call input in place to supply session identity without leaking", () => {
  const h = harness({
    sessionId: "pi-session'; echo nope; #",
    sessionFile: "/tmp/sessions/my file.jsonl",
  });
  h.emit("session_start");

  try {
    const event = {
      toolName: "bash",
      input: { command: "agent-question env-dump", timeout: 10 },
    };
    const originalInput = event.input;
    assert.equal(h.emit("tool_call", event), undefined);
    assert.equal(event.input, originalInput);
    assert.equal(event.input.timeout, 10);

    const out = execFileSync(
      "/bin/bash",
      ["-c", `${event.input.command}\nprintf '%s' "\${AGENT_QUESTION_SESSION_ID-unset}"`],
      { encoding: "utf8", env: { ...process.env } },
    );
    const [jsonLine, after] = out.split("\n");
    const parsed = JSON.parse(jsonLine);
    assert.equal(parsed.sessionId, "pi-session'; echo nope; #");
    assert.equal(parsed.sessionFile, "/tmp/sessions/my file.jsonl");
    assert.equal(after, "unset");

    // Preserves inline override and ignores unrelated commands.
    const overrideEvent = {
      toolName: "bash",
      input: { command: "AGENT_QUESTION_SESSION_ID='custom' agent-question env-dump" },
    };
    h.emit("tool_call", overrideEvent);
    const overrideOut = execFileSync("/bin/bash", ["-c", overrideEvent.input.command], {
      encoding: "utf8",
      env: { ...process.env },
    });
    assert.equal(JSON.parse(overrideOut).sessionId, "custom");

    const unrelated = { toolName: "bash", input: { command: "echo agent-question" } };
    const before = structuredClone(unrelated);
    h.emit("tool_call", unrelated);
    assert.deepEqual(unrelated, before);

    // Preserves exit code.
    const exitEvent = { toolName: "bash", input: { command: "agent-question env-dump; exit 7" } };
    h.emit("tool_call", exitEvent);
    const res = spawnSync("/bin/bash", ["-c", exitEvent.input.command], {
      env: { ...process.env },
    });
    assert.equal(res.status, 7);
  } finally {
    h.emit("session_shutdown");
  }
});

if (process.env.AGENT_QUESTION_TEST_BIN_DIR) {
  test("real SQLite CLI delivers each revision once", async () => {
    process.env.PATH = `${process.env.AGENT_QUESTION_TEST_BIN_DIR}:${process.env.PATH}`;
    process.env.AGENT_QUESTION_BACKEND = "sqlite";
    const h = harness({sessionId: "sqlite-pi", sessionFile: "/tmp/sqlite-pi.jsonl"});
    execFileSync("agent-question", ["list"]);
    const { DatabaseSync } = await import("node:sqlite");
    const db = new DatabaseSync(join(stateDir, "questions.sqlite3"));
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
      await waitFor(() => h.statuses.some(({ text }) => text?.includes("1 pending") === true));
      execFileSync("agent-question", ["ask", "--session-id", "sqlite-pi", "--question", "External?"]);
      await waitFor(() => h.statuses.some(({ text }) => text?.includes("2 pending") === true));
      for (const revision of [1, 2, 3]) {
        if (revision === 2) db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
        if (revision === 3) {
          db.close();
          closed = true;
          await waitFor(() => !existsSync(wal));
        }
        execFileSync("agent-question", ["answer", id, "--notes", "decision " + revision]);
        await waitFor(() => h.sent.length === revision);
        assert.equal(h.sent[revision - 1][0].details?.revision, revision);
      }
      execFileSync("agent-question", ["ask", "--question", "Another request?"]);
      await new Promise((resolve) => setTimeout(resolve, 350));
      assert.equal(h.sent.length, 3);
    } finally {
      h.emit("session_shutdown");
      if (!closed) db.close();
    }
  });
}
