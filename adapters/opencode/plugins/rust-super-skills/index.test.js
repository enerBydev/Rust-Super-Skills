import assert from "node:assert/strict"
import { spawn as spawnProcess, spawnSync } from "node:child_process"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { Readable } from "node:stream"
import test from "node:test"
import vm from "node:vm"
import { fileURLToPath } from "node:url"

const source = readFileSync(new URL("./index.js", import.meta.url), "utf8")
const repoRoot = fileURLToPath(new URL("../../../../", import.meta.url))
const router = { id: "rust-super-skills", path: "/pack/skills/rust-super-skills/SKILL.md" }
const domainA = { id: "domain-a", path: "/pack/skills/domain-a/SKILL.md" }
const domainB = { id: "domain-b", path: "/pack/skills/domain-b/SKILL.md" }

function report(candidates) {
  return JSON.stringify({ query: "", candidates })
}

function candidate(skill, score) {
  return { skill, score, matched: [] }
}

async function prompt(text, options = {}) {
  const {
    catalog = [router, domainA, domainB],
    binary = "/fake/ruststack",
    which = null,
    route = () => report([]),
    catalogError = false,
    hookError = false,
    skills,
    timers = { setTimeout, clearTimeout },
    existsPaths = new Set(),
    warn = () => {},
  } = options

  const spawned = []
  const context = {
    Plugin: { define: (definition) => definition },
    Response,
    TextDecoder,
    console: { warn },
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
    process: { platform: "linux" },
    Bun: {
      env: binary ? { RUSTSTACK_BIN: binary } : {},
      which: () => which,
      file(path) {
        return {
          async exists() {
            return existsPaths.has(path)
          },
          // The adapter must delegate metadata parsing to ruststack.
          async text() {
            throw new Error("the plugin must not read SKILL.md")
          },
        }
      },
      spawn(args, spawnOptions) {
        const stdin = {
          text: "",
          write(chunk) {
            this.text += chunk
          },
          end() {},
        }
        const result = route(args, spawnOptions)
        if (result instanceof Error) throw result
        const proc =
          typeof result === "string"
            ? { stdout: result, exited: Promise.resolve(0), kill() {} }
            : result
        const merged = { stdin, ...proc }
        spawned.push({ args, options: spawnOptions, stdin: merged.stdin })
        return merged
      },
    },
  }
  const executable = source
    .replace(
      'import { Plugin } from "@opencode/plugin"',
      "const Plugin = globalThis.Plugin",
    )
    .replace("export default Plugin.define", "globalThis.plugin = Plugin.define")
  vm.runInNewContext(executable, context)

  let hook
  const ctx = {
    session: {
      async hook(name, callback) {
        if (hookError) throw new Error("hook unavailable")
        assert.equal(name, "prompt")
        hook = callback
      },
    },
    skill: {
      async list() {
        if (catalogError) throw new Error("catalog unavailable")
        return catalog
      },
    },
  }
  await context.plugin.setup(ctx)
  if (hookError) return { text, skills, spawned }
  const event = { prompt: { text, ...(skills ? { skills } : {}) } }
  await hook(event)
  return { ...event.prompt, spawned }
}

function ids(result) {
  return Array.from(result.skills ?? [], (skill) => skill.id)
}

function skillArgs(spawned) {
  const args = spawned[0].args
  const paths = []
  for (let index = 0; index < args.length; index += 1) {
    if (args[index] === "--skill") paths.push(args[index + 1])
  }
  return paths
}

/// A Bun-like subprocess backed by a real OS process.
function realProcess(command, args, hooks = {}) {
  const child = spawnProcess(command, args, { stdio: ["pipe", "pipe", "ignore"] })
  child.stdin.on("error", () => {})
  const stdout = Readable.toWeb(child.stdout)
  const getReader = stdout.getReader.bind(stdout)
  stdout.getReader = (...args) => {
    const reader = getReader(...args)
    const cancel = reader.cancel.bind(reader)
    reader.cancel = async (reason) => {
      hooks.onCancel?.()
      return cancel(reason)
    }
    return reader
  }
  return {
    stdin: {
      write(chunk) {
        try {
          child.stdin.write(chunk)
        } catch {}
      },
      end() {
        try {
          child.stdin.end()
        } catch {}
      },
    },
    stdout,
    exited: new Promise((resolve) => {
      child.on("exit", (code, signal) => resolve(code ?? (signal ? 1 : 0)))
    }),
    kill(signal) {
      hooks.onKill?.(signal)
      try {
        child.kill(signal)
      } catch {}
    },
  }
}

/// A Bun-like subprocess whose command runs only once stdin is complete.
function stdinProcess(run) {
  let input = ""
  let controller
  const stdout = new ReadableStream({
    start(value) {
      controller = value
    },
  })
  let resolveExited
  const exited = new Promise((resolve) => {
    resolveExited = resolve
  })
  return {
    stdin: {
      write(chunk) {
        input += chunk
      },
      end() {
        const result = run(input)
        controller.enqueue(new TextEncoder().encode(result.stdout))
        controller.close()
        resolveExited(result.code)
      },
    },
    stdout,
    exited,
    kill() {
      try {
        controller.close()
      } catch {}
      resolveExited(1)
    },
  }
}

test("attaches the router and the top domain from the Rust decision", async () => {
  const result = await prompt("Rust tokio channel", {
    route: () =>
      report([candidate("domain-a", 2), candidate("rust-super-skills", 1)]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  assert.equal(result.text, "Rust tokio channel")
})

test("sends the prompt over stdin instead of argv", async () => {
  const result = await prompt("Rust tokio", {
    route: () =>
      report([candidate("rust-super-skills", 1), candidate("domain-a", 1)]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  const [{ args, options, stdin }] = result.spawned
  assert.equal(args[1], "route")
  assert.ok(args.includes("--json"))
  assert.ok(args.includes("--stdin"))
  assert.ok(args.includes("--skill"))
  assert.ok(!args.includes("Rust tokio"), "the prompt must not be an argument")
  assert.equal(options.stdin, "pipe")
  assert.equal(stdin.text, "Rust tokio")
})

test("attaches no domain on a tie", async () => {
  const result = await prompt("Rust server function", {
    route: () =>
      report([
        candidate("rust-super-skills", 1),
        candidate("domain-a", 2),
        candidate("domain-b", 2),
      ]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills"])
})

test("attaches the router alone when only the router matches", async () => {
  const result = await prompt("Rust", {
    route: () => report([candidate("rust-super-skills", 1)]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills"])
})

test("fails open to the router when router metadata is missing", async () => {
  const brokenRouter = await prompt("Rust tokio", {
    route: () => report([candidate("domain-a", 2)]),
  })
  assert.deepEqual(ids(brokenRouter), ["rust-super-skills"])

  const rustFile = await prompt("Review src/lib.rs", {
    route: () => report([]),
  })
  assert.deepEqual(ids(rustFile), ["rust-super-skills"])

  const nonRust = await prompt("make a pie", {
    route: () => report([candidate("domain-a", 2)]),
  })
  assert.deepEqual(ids(nonRust), [])
})

test("ignores malformed or unknown candidates", async () => {
  const result = await prompt("Rust tokio", {
    route: () =>
      report([
        { skill: null, score: 9 },
        { skill: 123, score: 9 },
        { skill: "unknown-skill", score: 9 },
        { skill: "domain-a", score: null },
        candidate("rust-super-skills", 1),
      ]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills"])
})

test("routes only skills from the router's pack", async () => {
  const packA = "/work/a/.opencode/skills"
  const packB = "/work/b/.opencode/skills"
  const result = await prompt("Rust tokio", {
    catalog: [
      { id: "rust-super-skills", path: `${packA}/rust-super-skills/SKILL.md` },
      { id: "domain-b", path: `${packB}/domain-b/SKILL.md` },
      { id: "domain-a", path: `${packA}/domain-a/SKILL.md` },
    ],
    route: () => report([candidate("rust-super-skills", 1)]),
  })
  assert.deepEqual(skillArgs(result.spawned).sort(), [
    `${packA}/domain-a/SKILL.md`,
    `${packA}/rust-super-skills/SKILL.md`,
  ])
  const args = result.spawned[0].args
  assert.equal(args[args.indexOf("--router") + 1], "rust-super-skills")
})

test("fails open when ruststack errors", async () => {
  const failed = await prompt("Rust tokio", {
    route: () => new Error("spawn failed"),
  })
  assert.deepEqual(ids(failed), ["rust-super-skills"])

  const nonzero = await prompt("Rust tokio", {
    route: () => ({ stdout: "", exited: Promise.resolve(1), kill() {} }),
  })
  assert.deepEqual(ids(nonzero), ["rust-super-skills"])

  const garbage = await prompt("Rust tokio", {
    route: () => "not json",
  })
  assert.deepEqual(ids(garbage), ["rust-super-skills"])

  const nonRust = await prompt("make a pie", {
    route: () => new Error("spawn failed"),
  })
  assert.deepEqual(ids(nonRust), [])
})

test("retries the positional form when the CLI rejects --stdin", async () => {
  const calls = []
  const warnings = []
  const result = await prompt("Rust tokio", {
    warn: (message) => warnings.push(message),
    route: (args) => {
      calls.push(args)
      if (args.includes("--stdin")) {
        return { stdout: "", exited: Promise.resolve(2), kill() {} }
      }
      return report([
        candidate("rust-super-skills", 1),
        candidate("domain-a", 2),
      ])
    },
  })
  assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  assert.equal(calls.length, 2)
  assert.ok(calls[0].includes("--stdin"))
  assert.ok(calls[1].includes("Rust tokio"))
  assert.ok(!calls[1].includes("--stdin"))
  assert.ok(!calls[1].includes("--router"))
  assert.equal(warnings.length, 1)
  assert.match(warnings[0], /rejected --stdin/)
})

test("does not retry the positional form for oversized prompts", async () => {
  const calls = []
  const big = "Rust tokio " + "x".repeat(40 * 1024)
  const result = await prompt(big, {
    route: (args) => {
      calls.push(args)
      return { stdout: "", exited: Promise.resolve(2), kill() {} }
    },
  })
  assert.equal(calls.length, 1)
  assert.deepEqual(ids(result), ["rust-super-skills"])
})

test("fails open when no ruststack binary is available", async () => {
  const result = await prompt("Rust tokio", { binary: null, which: null })
  assert.deepEqual(ids(result), ["rust-super-skills"])
  assert.equal(result.spawned.length, 0)

  const nonRust = await prompt("make a pie", { binary: null, which: null })
  assert.deepEqual(ids(nonRust), [])
})

test("finds ruststack next to the installed skills", async () => {
  const skill = {
    id: "domain-a",
    path: "/work/project/.opencode/skills/domain-a/SKILL.md",
  }
  const localRouter = {
    id: "rust-super-skills",
    path: "/work/project/.opencode/skills/rust-super-skills/SKILL.md",
  }
  const result = await prompt("Rust tokio", {
    catalog: [localRouter, skill],
    binary: null,
    which: null,
    existsPaths: new Set(["/work/project/.rust-super-skills/bin/ruststack"]),
    route: () => report([candidate("rust-super-skills", 1)]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills"])
  assert.equal(
    result.spawned[0].args[0],
    "/work/project/.rust-super-skills/bin/ruststack",
  )
})

test("timeout escalates SIGTERM to SIGKILL and cancels stdout", async () => {
  const signals = []
  let cancelled = false
  let resolveExited
  const exited = new Promise((resolve) => {
    resolveExited = resolve
  })
  const stdout = new ReadableStream({
    cancel() {
      cancelled = true
    },
  })
  const result = await prompt("Rust tokio", {
    timers: {
      setTimeout: (callback) => {
        callback()
        return 1
      },
      clearTimeout() {},
    },
    route: () => ({
      stdout,
      exited,
      kill(signal) {
        signals.push(signal)
        if (signal === "SIGKILL") resolveExited(0)
      },
    }),
  })
  assert.deepEqual(signals, ["SIGTERM", "SIGKILL"])
  assert.equal(cancelled, true)
  assert.deepEqual(ids(result), ["rust-super-skills"])
})

test(
  "a real child that ignores SIGTERM is escalated to SIGKILL",
  { skip: process.platform === "win32" },
  async () => {
    const signals = []
    const result = await prompt("Rust tokio", {
      route: () =>
        realProcess(
          process.execPath,
          [
            "-e",
            "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000)",
          ],
          { onKill: (signal) => signals.push(signal) },
        ),
    })
    assert.deepEqual(ids(result), ["rust-super-skills"])
    assert.deepEqual(signals, ["SIGTERM", "SIGKILL"])
  },
)

test(
  "a real child that keeps stdout open is cut at the deadline",
  { skip: process.platform === "win32" },
  async () => {
    let cancelled = false
    const started = Date.now()
    const result = await prompt("Rust tokio", {
      route: () =>
        realProcess(
          process.execPath,
          [
            "-e",
            "require('node:child_process').spawn('sleep', ['2'], { stdio: 'inherit' })",
          ],
          {
            onCancel: () => {
              cancelled = true
            },
          },
        ),
    })
    assert.deepEqual(ids(result), ["rust-super-skills"])
    assert.equal(cancelled, true)
    assert.ok(Date.now() - started < 3000)
  },
)

test("respects an existing domain and never duplicates attachments", async () => {
  const existing = await prompt("Rust tokio channel", {
    skills: [{ id: "domain-b" }],
    route: () =>
      report([candidate("rust-super-skills", 1), candidate("domain-a", 2)]),
  })
  assert.deepEqual(ids(existing).sort(), ["domain-b", "rust-super-skills"])

  const loaded = await prompt("Rust tokio channel", {
    skills: [{ id: "rust-super-skills" }, { id: "domain-a" }],
    route: () =>
      report([candidate("rust-super-skills", 1), candidate("domain-a", 2)]),
  })
  assert.deepEqual(ids(loaded), ["rust-super-skills", "domain-a"])
})

test("leaves non-array skills untouched and creates attachments when absent", async () => {
  const nonArray = await prompt("Rust tokio", { skills: {} })
  assert.deepEqual(nonArray.skills, {})
  assert.equal(nonArray.text, "Rust tokio")

  const absent = await prompt("Rust tokio", {
    route: () =>
      report([candidate("rust-super-skills", 1), candidate("domain-a", 2)]),
  })
  assert.deepEqual(ids(absent), ["rust-super-skills", "domain-a"])
  assert.equal(absent.text, "Rust tokio")
})

test("catalog failures attach nothing and hook failures fail open", async () => {
  const catalogFailure = await prompt("Rust tokio", { catalogError: true })
  assert.deepEqual(ids(catalogFailure), [])
  assert.equal(catalogFailure.text, "Rust tokio")

  const invalidCatalog = await prompt("Rust tokio", {
    catalog: { data: "unavailable" },
  })
  assert.deepEqual(ids(invalidCatalog), [])
  assert.equal(invalidCatalog.text, "Rust tokio")

  const missingRouter = await prompt("Rust tokio", { catalog: [domainA] })
  assert.deepEqual(ids(missingRouter), [])
  assert.equal(missingRouter.text, "Rust tokio")

  const hookFailure = await prompt("Rust tokio", { hookError: true })
  assert.equal(hookFailure.text, "Rust tokio")
  assert.equal(hookFailure.skills, undefined)
})

// Shared parity corpus, also executed by the Rust router test
// (tools/ruststack/src/route.rs).
const corpus = JSON.parse(
  readFileSync(join(repoRoot, "evals/routing-fixtures.json"), "utf8"),
)
const realCatalog = [
  { id: "rust-super-skills", path: join(repoRoot, "SKILL.md") },
  ...readdirSync(join(repoRoot, "skills"))
    .sort()
    .map((name) => ({ id: name, path: join(repoRoot, "skills", name, "SKILL.md") })),
]

function findRuststackBinary() {
  const names = process.platform === "win32" ? ["ruststack.exe"] : ["ruststack"]
  const roots = [process.env.CARGO_TARGET_DIR, join(repoRoot, "target")].filter(
    Boolean,
  )
  const candidates = [
    process.env.RUSTSTACK_BIN,
    ...roots.flatMap((root) =>
      ["debug", "release"].flatMap((profile) =>
        names.map((name) => join(root, profile, name)),
      ),
    ),
    ...names.map((name) => join(repoRoot, ".rust-super-skills/bin", name)),
  ].filter(Boolean)
  return candidates.find((candidate) => existsSync(candidate))
}

test("shared routing corpus matches the Rust router", async () => {
  const binary = findRuststackBinary()
  assert.ok(
    binary,
    "build ruststack first (cargo build -p ruststack) or set RUSTSTACK_BIN",
  )
  assert.ok(corpus.cases.length >= 20, "the parity corpus needs 20+ cases")
  for (const item of corpus.cases) {
    const result = await prompt(item.prompt, {
      catalog: realCatalog,
      binary,
      route: (args) =>
        stdinProcess((input) => {
          const output = spawnSync(binary, args.slice(1), {
            input,
            encoding: "utf8",
          })
          return { stdout: output.stdout ?? "", code: output.status ?? 1 }
        }),
    })
    const expected = item.expect === "none" ? [] : ["rust-super-skills"]
    if (!["none", "router", "tie"].includes(item.expect)) {
      expected.push(item.expect)
    }
    assert.deepEqual(ids(result), expected, item.id)
  }
})
