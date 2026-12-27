import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { ExtensionAPI, SessionContext, ToolDefinition } from "../../extensions/lib/host.ts";

type Host = {
  context: SessionContext;
  tools: Map<string, ToolDefinition>;
  sent: Array<Parameters<ExtensionAPI["sendMessage"]>>;
  emit(event: string): unknown;
  statuses?: Array<{ text?: string }>;
};

type Database = { exec(sql: string): unknown; close(): void };

export const backends = ["filesystem", "sqlite"] as const;

// Both hosts use the same CLI behavior. Only the SQLite fixture holds a WAL
// connection open, using the database driver available in the host runtime.
export async function deliverySpec(
  backend: typeof backends[number],
  dir: string,
  createHost: (sessionId: string) => Host,
  openDatabase: (path: string) => Promise<Database>,
  waitFor: (condition: () => boolean) => Promise<void>,
) {
  process.env.PATH = `${process.env.AGENT_QUESTION_TEST_BIN_DIR}:${process.env.PATH}`;
  process.env.AGENT_QUESTION_BACKEND = backend;
  const cli = (args: string[]) => execFileSync("agent-question", args, { env: { ...process.env } });
  const session = "delivery-spec";
  const host = createHost(session);
  const path = join(dir, "shared", "tools.db");
  if (backend === "sqlite") {
    delete process.env.AGENT_QUESTION_BACKEND;
    const config = join(process.env.XDG_CONFIG_HOME!, "agent-question");
    mkdirSync(config, { recursive: true });
    writeFileSync(join(config, "config.toml"), `backend="sqlite"\n[sqlite]\npath=${JSON.stringify(path)}`);
  }
  const wal = path + "-wal";
  let db: Database | undefined;
  let release: ReturnType<typeof setTimeout> | undefined;
  try {
    if (backend === "sqlite") {
      cli(["list"]);
      assert.ok(existsSync(path));
      db = await openDatabase(path);
      // Hold a peer writer past the former 10s host timeout. Releasing it
      // on this event loop also verifies the ask does not block the host.
      db.exec("BEGIN IMMEDIATE");
      release = setTimeout(() => db!.exec("COMMIT"), 11_000);
    }
    host.emit("session_start");
    const result = await host.tools.get("ask")!.execute(
      "delivery", { questions: [{ id: "target", question: "Where to deploy?", options: ["staging", "production"] }] },
      undefined, undefined, host.context,
    );
    const { id } = result.details.request as { id: string };
    assert.equal(existsSync(path), backend === "sqlite");
    assert.equal(existsSync(join(dir, "active.jsonl")), backend === "filesystem");
    if (db) await waitFor(() => existsSync(wal));
    const statuses = host.statuses;
    if (statuses) {
      await waitFor(() => statuses.some(({ text }) => text?.includes("1 pending") === true));
      cli(["ask", "--session-id", session, "--question", "External?"]);
      await waitFor(() => statuses.some(({ text }) => text?.includes("2 pending") === true));
    }
    for (const revision of [1, 2, 3]) {
      if (db && revision === 2) db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
      if (db && revision === 3) {
        db.close();
        db = undefined;
        await waitFor(() => !existsSync(wal));
      }
      cli(["answer", id, "--notes", "decision " + revision]);
      await waitFor(() => host.sent.length === revision);
      assert.equal(host.sent[revision - 1][0].details?.revision, revision);
    }
    assert.equal(existsSync(join(dir, "history.jsonl")), backend === "filesystem");
    cli(["ask", "--question", "Another request?"]);
    await new Promise((resolve) => setTimeout(resolve, 350));
    assert.equal(host.sent.length, 3);
  } finally {
    clearTimeout(release);
    host.emit("session_shutdown");
    db?.close();
  }
}
