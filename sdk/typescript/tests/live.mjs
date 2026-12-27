// Runs the shared live corpus (sdk/conformance/live/*.json) through the
// TypeScript SDK, against a real helper and real sandboxes. The format of a
// case and the meaning of its steps: sdk/conformance/README.md, "The live
// corpus".
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { closeSync, existsSync, mkdtempSync, openSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { inspect } from "node:util";

import { NanosbError, SandboxClient } from "../nanosandbox/index.mjs";
import { findRuntimeBin, nanosbHome, serveCommand } from "../nanosandbox/runtime.mjs";

export const LANGUAGE = "typescript";
/** For the `skip` option of a live test: false, or why it does not run. */
export const SKIP =
  process.env.NANOSB_E2E === "1" ? false : "a live test: set NANOSB_E2E=1 to run it (docs/ci.md)";
export const IMAGE = process.env.NANOSB_TEST_IMAGE || "library/alpine:latest";
/** Part of every name the tests give: scripts/sdk/live.py removes what is left by it. */
export const RUN = process.env.NANOSB_LIVE_RUN || `ts${randomBytes(4).toString("hex")}`;
export const LIMIT = 60; // seconds for a step
export const CREATE_LIMIT = 180; // the first one pulls the image
const CONFORMANCE = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "conformance");

/** The helper to test. One that is asked for and missing is a failure, never a
 * reason to take another one, to download one or to skip. */
export function helperBin() {
  const asked = process.env.NANOSB_RUNTIME_BIN;
  assert.ok(!asked || existsSync(asked), `NANOSB_RUNTIME_BIN=${asked}: there is no such helper`);
  const found = findRuntimeBin();
  assert.ok(found, "no nanosb-runtime: set NANOSB_RUNTIME_BIN or NANOSB_HOME");
  return found;
}

/** `work()`, or a failure when it takes longer than `seconds`. */
export async function limited(what, seconds, work) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`no end after ${seconds} s: ${what}`)), seconds * 1000);
  });
  try {
    return await Promise.race([work(), late]);
  } finally {
    clearTimeout(timer);
  }
}

export function tail(path, lines = 40) {
  try {
    return readFileSync(path, "utf8").trimEnd().split("\n").slice(-lines).join("\n");
  } catch (err) {
    return `(${err.message})`;
  }
}

/** What the runtime says about these sandboxes. */
export function boxLogs(names) {
  let out = "";
  for (const name of names) {
    for (const file of ["state.json", "logs/supervisor.log"]) {
      const path = join(nanosbHome(), "sandboxes", name, file);
      if (existsSync(path)) out += `\n--- ${name}/${file}\n${tail(path)}`;
    }
  }
  return out;
}

/** `limited`, whose failure shows what the runtime says about `names`. */
export async function withLogs(names, what, seconds, work) {
  try {
    return await limited(what, seconds, work);
  } catch (err) {
    throw new Error(`${err.stack}${boxLogs(names)}`);
  }
}

/** Whether a sandbox, volume or snapshot is of this run: exactly its id. */
export const ofRun = (name, run) => name === run || name.startsWith(`${run}-`);

/** Remove every sandbox of `run`, and its snapshots and volumes. Returns the
 * names of the sandboxes. */
export function cleanUp(socket, run) {
  return limited("clean up", LIMIT, async () => {
    const client = await SandboxClient.connect(socket);
    const names = (await client.list(true)).map((s) => s.name).filter((name) => ofRun(name, run));
    for (const { id, sandbox } of await client.snapshots()) {
      if (ofRun(id, run) || ofRun(sandbox, run)) await client.sandbox(run).snapshotRemove(id);
    }
    for (const name of names) {
      const box = client.sandbox(name);
      try {
        // A running sandbox answers for the volumes.
        for (const volume of await box.volumeList()) {
          if (ofRun(volume.name, run)) await box.volumeRemove(volume.name);
        }
      } catch (err) {
        if (!(err instanceof NanosbError)) throw err; // it has ended
      }
      await box.remove(true);
    }
    return names;
  });
}

/** `work()`, then `clean()` however that ended. When both fail, both are
 * reported. */
export async function thenCleanUp(work, clean) {
  const problems = [];
  await work().catch((err) => problems.push(err.message));
  await clean().catch((err) => problems.push(`the clean-up failed: ${err.message}`));
  if (problems.length) throw new Error(problems.join("\n--- "));
}

/** A helper of our own whose output is kept, for the report of a failure
 * (`ManagedRuntime` is tested by e2e.test.mjs and first-use.test.mjs). */
export class Helper {
  static async start() {
    const helper = new Helper();
    const binary = helperBin();
    helper.dir = mkdtempSync(join(tmpdir(), `nsb-${RUN}-`));
    helper.socket = join(helper.dir, "helper.sock");
    helper.log = join(helper.dir, "helper.log");
    const log = openSync(helper.log, "w");
    const [exe, args] = serveCommand(binary, helper.socket);
    const { NANOSB_HELPER_LOG, ...env } = process.env; // its log comes here
    helper.proc = spawn(exe, args, { stdio: ["ignore", log, log], windowsHide: true, env });
    closeSync(log);
    helper.ended = new Promise((resolve) => {
      helper.proc.once("exit", () => resolve(true));
      helper.proc.once("error", () => resolve(true));
    });
    const deadline = Date.now() + 30_000;
    while (!existsSync(helper.socket)) {
      if ((await Promise.race([helper.ended, sleep(50)])) || Date.now() > deadline) {
        const said = tail(helper.log);
        await helper.close();
        throw new Error(`${binary} serves no socket; it said:\n${said}`);
      }
    }
    return helper;
  }

  async close() {
    this.proc.kill("SIGTERM");
    if (!(await Promise.race([this.ended, sleep(5000)]))) this.proc.kill("SIGKILL");
    await this.ended;
    rmSync(this.dir, { recursive: true, force: true, maxRetries: 5 });
  }
}

export function dataOf(spec) {
  if (typeof spec === "string") return Buffer.from(spec);
  if ("repeat" in spec) return Buffer.from(spec.repeat.repeat(spec.times));
  const out = Buffer.alloc(spec.random);
  let x = spec.seed;
  for (let i = 0; i < out.length; i++) {
    x = (Math.imul(x, 1664525) + 1013904223) >>> 0;
    out[i] = x >>> 24;
  }
  return out;
}

const digest = (data) => ({
  bytes: Buffer.byteLength(data),
  sha256: createHash("sha256").update(data).digest("hex"),
});

export function resultOf({ exit_code, stdout, stderr }, step = {}) {
  return step.digest
    ? { exit_code, stdout: digest(stdout), stderr: digest(stderr) }
    : { exit_code, stdout, stderr };
}

/** The value with `${name}` replaced in every string. */
function filled(value, names) {
  if (typeof value === "string") {
    return value.replace(/\$\{(\w+)\}/g, (whole, name) => names[name] ?? whole);
  }
  if (Array.isArray(value)) return value.map((v) => filled(v, names));
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [filled(k, names), filled(v, names)]));
}

/** One run of one case. */
export class Case {
  constructor(client, name, run, folder) {
    this.client = client;
    this.steps = stepsOf(name);
    this.run = run;
    this.vars = { run, image: IMAGE, tmp: folder };
    this.names = [];
    this.tasks = {};
    this.output = {};
    this.console = "";
  }

  async all() {
    for (const [i, step] of this.steps.entries()) {
      try {
        await this.step(step);
      } catch (err) {
        const what = JSON.stringify(step).slice(0, 600);
        throw new Error(`step ${i + 1}, ${what}:\n${err}${boxLogs(this.names)}`);
      }
    }
    this.session?.close();
  }

  async step(step) {
    const limit = step.limit ?? (step.op === "create" ? CREATE_LIMIT : LIMIT);
    if (step.op === "join") {
      await limited(step.of, limit, async () => {
        const err = await this.tasks[step.of];
        if (err) throw err;
      });
    } else if (step.start) {
      this.output[step.start] = "";
      // The error is kept for `join`.
      this.tasks[step.start] = this.check(step).then(
        () => null,
        (err) => err,
      );
    } else {
      await limited(step.op, limit, () => this.check(step));
    }
  }

  async check(step) {
    for (let i = 0; i < (step.times ?? 1); i++) {
      const now = filled(step, { ...this.vars, i: String(i) });
      let got;
      try {
        got = await OPS[now.op](this, now);
      } catch (err) {
        if (err instanceof NanosbError && now.error && err.code === now.error) continue;
        throw err;
      }
      const shown = () => inspect(got, { depth: 5 }).slice(0, 2000);
      if (now.error) throw new Error(`expected the error ${now.error}, got ${shown()}`);
      assert.deepStrictEqual(got, now.expect);
    }
  }

  box(step) {
    return this.client.sandbox(step.box);
  }

  /** name: state of the sandboxes of this run; other tests may use the same machine. */
  states(sandboxes) {
    const ours = sandboxes.filter((s) => ofRun(s.name, this.run));
    return Object.fromEntries(ours.map((s) => [s.name, s.state]));
  }

  ours(items, key) {
    return items.map((item) => item[key]).filter((id) => ofRun(id, this.run)).sort();
  }

  async streamed(step, call) {
    const got = { stdout: "", stderr: "" };
    const exit_code = await call((event) => {
      if (!(event.event in got)) return;
      got[event.event] += event.data;
      if (step.start) this.output[step.start] += event.data;
    });
    return resultOf({ exit_code, ...got }, step);
  }

  lines(lines, step) {
    lines.reduce((last, { cursor }) => {
      assert.ok(cursor > last, `cursors that do not rise: ${last}, ${cursor}`);
      return cursor;
    }, -1);
    return lines
      .filter((line) => line.data.startsWith(step.prefix))
      .map(({ source, data }) => ({ source, data }));
  }
}

/** Every step this SDK can do. One that is not here must be `missing` for this
 * language in live-methods.json. */
export const OPS = {
  async create(c, s) {
    if (!c.names.includes(s.box)) c.names.push(s.box);
    await c.client.create({ image: IMAGE, name: s.box, cpus: 1, memory_mb: 256, detached: true, ...s.spec });
  },
  state: (c, s) => c.box(s).state(),
  async get(c, s) {
    for (const deadline = Date.now() + (LIMIT - 5) * 1000; ; await sleep(50)) {
      const { name, state, paused = false, labels } = await c.client.get(s.box);
      if (state === (s.until ?? state) || Date.now() > deadline) return { name, state, paused, labels };
    }
  },
  list: async (c) => c.states(await c.client.list(true)),
  list_label: async (c, s) => c.states(await c.client.listWithLabel(s.label, true)),
  start: (c, s) => c.box(s).start(),
  stop: (c, s) => c.box(s).stop(s.force ?? false),
  restart: (c, s) => c.box(s).restart(),
  pause: (c, s) => c.box(s).pause(),
  resume: (c, s) => c.box(s).resume(),
  kill_with: (c, s) => c.box(s).killWith(s.signal),
  async wait(c, s) {
    const { exitCode, state } = await c.box(s).wait(s.timeout);
    return { exit_code: exitCode, state };
  },
  async wait_until_stopped(c, s) {
    await c.box(s).waitUntilStopped(s.timeout);
  },
  remove: (c, s) => c.box(s).remove(s.force ?? false),
  exec: async (c, s) => resultOf(await c.box(s).exec(s.command, s.args), s),
  exec_with: async (c, s) => resultOf(await c.box(s).execWith(s.request), s),
  shell: async (c, s) => resultOf(await c.box(s).shell(s.script), s),
  exec_stream: (c, s) =>
    c.streamed(s, (on) => c.box(s).execStream({ command: s.command, args: s.args }, on)),
  shell_stream: (c, s) => c.streamed(s, (on) => c.box(s).shellStream(s.script, on)),
  async seen(c, s) {
    const deadline = Date.now() + (LIMIT - 5) * 1000;
    while (!c.output[s.of].includes(s.text)) {
      assert.ok(Date.now() < deadline, `not seen; so far: ${JSON.stringify(c.output[s.of])}`);
      await sleep(20);
    }
  },
  async attach(c, s) {
    c.session = await c.box(s).attachSession();
  },
  attach_input: (c, s) => c.session.sendInput(Buffer.from(s.data)),
  attach_resize: (c, s) => c.session.resize(s.cols, s.rows),
  async attach_read(c, s) {
    while (!c.console.includes(s.until)) {
      const event = await c.session.readEvents();
      assert.ok(event, `the console ended: ${JSON.stringify(c.console)}`);
      c.console += event.data ?? "";
    }
  },
  async attach_end(c) {
    while ((await c.session.readEvents()) !== null);
  },
  fs_read: async (c, s) => digest(await c.box(s).fsRead(s.path)),
  fs_read_range: async (c, s) => digest(await c.box(s).fsReadRange(s.path, s.offset, s.length)),
  async fs_read_stream(c, s) {
    const chunks = [];
    await c.box(s).fsReadStream(s.path, s.chunk, (chunk) => chunks.push(chunk));
    return { chunks: chunks.map((chunk) => chunk.length), ...digest(Buffer.concat(chunks)) };
  },
  async fs_read_to_string(c, s) {
    const text = await c.box(s).fsReadToString(s.path);
    return s.digest ? digest(text) : text;
  },
  async fs_write(c, s) {
    const data = dataOf(s.data);
    const size = s.pieces ?? data.length;
    for (let at = 0; at < data.length; at += size) {
      await c.box(s).fsWrite(s.path, data.subarray(at, at + size), (s.append ?? false) || at > 0);
    }
  },
  fs_write_stream: (c, s) => c.box(s).fsWriteStream(s.path, dataOf(s.data), s.chunk),
  async fs_list(c, s) {
    const entries = await c.box(s).fsList(s.path);
    return Object.fromEntries(entries.map((e) => [e.name, e.is_dir ? "dir" : e.size]));
  },
  async fs_stat(c, s) {
    const { is_dir, size } = await c.box(s).fsStat(s.path);
    return { is_dir, size };
  },
  fs_exists: (c, s) => c.box(s).fsExists(s.path),
  fs_mkdir: (c, s) => c.box(s).fsMkdir(s.path, s.recursive),
  fs_remove: (c, s) => c.box(s).fsRemove(s.path),
  fs_remove_dir: (c, s) => c.box(s).fsRemoveDir(s.path, s.recursive),
  fs_copy: (c, s) => c.box(s).fsCopy(s.from, s.to),
  fs_rename: (c, s) => c.box(s).fsRename(s.from, s.to),
  fs_copy_from_host: (c, s) => c.box(s).fsCopyFromHost(s.host_path, s.path),
  fs_copy_to_host: (c, s) => c.box(s).fsCopyToHost(s.path, s.host_path),
  host_read: async (c, s) => readFileSync(s.path, "utf8"),
  host_write: async (c, s) => writeFileSync(s.path, dataOf(s.data)),
  logs: async (c, s) => c.lines(await c.box(s).logs(s.tail), s),
  async logs_with(c, s) {
    let cursor;
    if (s.after) {
      cursor = (await c.box(s).logsWith()).find((line) => line.data === s.after).cursor + 1;
    }
    return c.lines(await c.box(s).logsWith(undefined, cursor, s.source), s);
  },
  async logs_follow(c, s) {
    const got = [];
    await c.box(s).logsFollow((line) => {
      if (!line.data.startsWith(s.prefix)) return;
      got.push(line.data);
      c.output[s.start] += `${line.data}\n`;
    });
    return got;
  },
  async metrics(c, s) {
    const { cpus, memory_total_bytes } = await c.box(s).metrics();
    return { cpus, memory_total_bytes };
  },
  async volume_create(c, s) {
    const { dir } = await c.box(s).volumeCreate(s.volume);
    if (s.save) c.vars[s.save] = dir;
  },
  volume_list: async (c, s) => c.ours(await c.box(s).volumeList(), "name"),
  volume_get: async (c, s) => (await c.box(s).volumeGet(s.volume)).name,
  volume_remove: (c, s) => c.box(s).volumeRemove(s.volume),
  secret_set: (c, s) => c.box(s).secretSet(s.key, s.value),
  async secret_list(c, s) {
    return Object.fromEntries((await c.box(s).secretList()).map((e) => [e.key, e.value ?? ""]));
  },
  secret_remove: (c, s) => c.box(s).secretRemove(s.key),
  snapshot_create: async (c, s) => (await c.box(s).snapshotCreate(s.snapshot)).id,
  snapshots: async (c) => c.ours(await c.client.snapshots(), "id"),
  async snapshot_restore(c, s) {
    c.names.push(s.to);
    await c.box(s).snapshotRestore(s.snapshot, s.to);
  },
  snapshot_remove: (c, s) => c.box(s).snapshotRemove(s.snapshot),
};

const LIVE = join(CONFORMANCE, "live");

export function stepsOf(name, folder = LIVE) {
  const { steps } = JSON.parse(readFileSync(join(folder, `${name}.json`), "utf8"));
  assert.ok(steps.length, `${name} has no steps`);
  const joined = steps.filter((s) => s.op === "join").map((s) => s.of);
  for (const { start, expect, error } of steps) {
    const looked = !start || joined.includes(start) || (expect === undefined && !error);
    assert.ok(looked, `${name}: ${start} expects something and is never joined`);
  }
  return steps;
}

export function cases(folder = LIVE) {
  const files = readdirSync(folder).filter((f) => f.endsWith(".json"));
  assert.ok(files.length, `no cases in ${folder}`);
  return files.map((f) => basename(f, ".json")).sort();
}

/** The steps live-methods.json says this SDK has no method for. */
export function missingOps() {
  const { ops } = JSON.parse(readFileSync(join(CONFORMANCE, "live-methods.json"), "utf8"));
  return Object.keys(ops).filter((op) => ops[op].missing?.includes(LANGUAGE)).sort();
}

export function missingFor(name) {
  const needed = new Set(stepsOf(name).map((s) => s.op));
  return [...needed].filter((op) => op !== "join" && !(op in OPS)).sort();
}
