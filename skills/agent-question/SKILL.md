---
name: agent-question
description: Asynchronous human-in-the-loop question queue for asking users structured questions and receiving answers and history revisions asynchronously.
---

# agent-question

`agent-question` queues structured questions in persistent local XDG state (`active.jsonl` / `history.jsonl`) and delivers answers—and later history revisions—back to coding-agent sessions asynchronously.

Prefer the `ask` tool when the `agent-question` extension is loaded. For direct CLI workflows, commands, schema rules, and options, run:

```bash
agent-question --skill
```
