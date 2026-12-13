import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import vm from "node:vm"
import { fileURLToPath } from "node:url"

const source = readFileSync(new URL("./index.js", import.meta.url), "utf8")
const repoRoot = fileURLToPath(new URL("../../../../", import.meta.url))
const router = { id: "rust-super-skills", path: "/pack/SKILL.md" }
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
  } = options

  const spawned = []
  const context = {
    Plugin: { define: (definition) => definition },
    Response,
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
      spawn(args) {
        spawned.push(args)
        const result = route(args)
        if (result instanceof Error) throw result
        if (typeof result === "string") {
          return { stdout: result, exited: Promise.resolve(0), kill() {} }
        }
        return result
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

test("attaches the router and the top domain from the Rust decision", async () => {
  const result = await prompt("Rust tokio channel", {
    route: () =>
      report([
        candidate("domain-a", 2),
        candidate("rust-super-skills", 1),
      ]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  assert.equal(result.text, "Rust tokio channel")
})

test("delegates matching to ruststack instead of reading SKILL.md", async () => {
  const result = await prompt("Rust tokio", {
    route: () =>
      report([
        candidate("rust-super-skills", 1),
        candidate("domain-a", 1),
      ]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  assert.equal(result.spawned.length, 1)
  const args = result.spawned[0]
  assert.equal(args[1], "route")
  assert.ok(args.includes("--json"))
  assert.ok(args.includes("--skill"))
  assert.equal(args[args.length - 2], "--")
  assert.equal(args[args.length - 1], "Rust tokio")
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

test("attaches nothing when the router does not match", async () => {
  const result = await prompt("Write a Python script that parses JSON", {
    route: () => report([candidate("domain-a", 2)]),
  })
  assert.deepEqual(ids(result), [])
  assert.equal(result.text, "Write a Python script that parses JSON")
})

test("fails open to the router when ruststack errors", async () => {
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

test("fails open when no ruststack binary is available", async () => {
  const result = await prompt("Rust tokio", { binary: null, which: null })
  assert.deepEqual(ids(result), ["rust-super-skills"])
  assert.equal(result.spawned.length, 0)

  const nonRust = await prompt("make a pie", { binary: null, which: null })
  assert.deepEqual(ids(nonRust), [])
})

test("finds ruststack next to the installed skills", async () => {
  const skill = { id: "domain-a", path: "/work/project/.opencode/skills/domain-a/SKILL.md" }
  const result = await prompt("Rust tokio", {
    catalog: [router, skill],
    binary: null,
    which: null,
    existsPaths: new Set(["/work/project/.rust-super-skills/bin/ruststack"]),
    route: () => report([candidate("rust-super-skills", 1)]),
  })
  assert.deepEqual(ids(result), ["rust-super-skills"])
  assert.equal(result.spawned[0][0], "/work/project/.rust-super-skills/bin/ruststack")
})

test("kills a hanging route subprocess and fails open", async () => {
  let killed = false
  let resolveExited
  const exited = new Promise((resolve) => {
    resolveExited = resolve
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
      stdout: "",
      exited,
      kill() {
        killed = true
        resolveExited(0)
      },
    }),
  })
  assert.equal(killed, true)
  assert.deepEqual(ids(result), ["rust-super-skills"])
})

test("respects an existing domain and never duplicates attachments", async () => {
  const existing = await prompt("Rust tokio channel", {
    skills: [{ id: "domain-b" }],
    route: () =>
      report([
        candidate("rust-super-skills", 1),
        candidate("domain-a", 2),
      ]),
  })
  assert.deepEqual(ids(existing).sort(), ["domain-b", "rust-super-skills"])

  const loaded = await prompt("Rust tokio channel", {
    skills: [{ id: "rust-super-skills" }, { id: "domain-a" }],
    route: () =>
      report([
        candidate("rust-super-skills", 1),
        candidate("domain-a", 2),
      ]),
  })
  assert.deepEqual(ids(loaded), ["rust-super-skills", "domain-a"])
})

test("leaves non-array skills untouched and creates attachments when absent", async () => {
  const nonArray = await prompt("Rust tokio", { skills: {} })
  assert.deepEqual(nonArray.skills, {})
  assert.equal(nonArray.text, "Rust tokio")

  const absent = await prompt("Rust tokio", {
    route: () =>
      report([
        candidate("rust-super-skills", 1),
        candidate("domain-a", 2),
      ]),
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
  const roots = [
    process.env.CARGO_TARGET_DIR,
    join(repoRoot, "target"),
  ].filter(Boolean)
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

function runRuststack(binary, args) {
  try {
    const stdout = execFileSync(binary, args.slice(1), { encoding: "utf8" })
    return { stdout, exited: Promise.resolve(0), kill() {} }
  } catch (error) {
    return {
      stdout: error.stdout ?? "",
      exited: Promise.resolve(error.status ?? 1),
      kill() {},
    }
  }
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
      route: (args) => runRuststack(binary, args),
    })
    const expected = item.expect === "none" ? [] : ["rust-super-skills"]
    if (!["none", "router", "tie"].includes(item.expect)) {
      expected.push(item.expect)
    }
    assert.deepEqual(ids(result), expected, item.id)
  }
})
