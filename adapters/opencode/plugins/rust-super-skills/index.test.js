import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import vm from "node:vm"

const source = readFileSync(new URL("./index.js", import.meta.url), "utf8")
const router = { id: "rust-super-skills", path: "/router/SKILL.md" }
const domainA = { id: "domain-a", path: "/a/SKILL.md" }
const domainB = { id: "domain-b", path: "/b/SKILL.md" }

function fixture(overrides = {}) {
  return {
    catalog: [router, domainA, domainB],
    files: {
      [router.path]: "---\nrelated: [domain-a, domain-b]\n---\n",
      [domainA.path]: "---\ntriggers: [tokio, channel, server function, auth]\n---\n",
      [domainB.path]: "---\ntriggers: [axum, server function, auth]\n---\n",
    },
    ...overrides,
  }
}

async function prompt(text, options = {}) {
  const { catalog, files, skills, catalogError, hookError } = fixture(options)
  const context = {
    Plugin: { define: (definition) => definition },
    Bun: {
      file(path) {
        return {
          async text() {
            if (!(path in files)) throw new Error("missing fixture")
            return files[path]
          },
        }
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
  if (hookError) return { text, skills }
  const event = { prompt: { text, ...(skills ? { skills } : {}) } }
  await hook(event)
  return event.prompt
}

function ids(result) {
  return Array.from(result.skills ?? [], (skill) => skill.id)
}

test("attaches the router and highest-scoring domain from installed metadata", async () => {
  const result = await prompt("RuSt ToKiO channel", {
    catalog: { data: [router, domainA, domainB] },
  })
  assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  assert.equal(result.text, "RuSt ToKiO channel")
})

test("counts distinct triggers and breaks ties in router related order", async () => {
  const files = {
    [router.path]: "---\nrelated: [domain-b, domain-a]\n---\n",
    [domainA.path]: "---\ntriggers: [tokio, tokio]\n---\n",
    [domainB.path]: "---\ntriggers: [tokio, channel]\n---\n",
  }
  const distinct = await prompt("Rust tokio channel", { files })
  assert.deepEqual(ids(distinct), ["rust-super-skills", "domain-b"])

  files[domainA.path] = "---\ntriggers: [server function]\n---\n"
  files[domainB.path] = "---\ntriggers: [server function]\n---\n"
  const tied = await prompt("Rust server functions", { files })
  assert.deepEqual(ids(tied), ["rust-super-skills", "domain-b"])
})

test("uses word boundaries and attaches only the router without a domain score", async () => {
  const noMatch = await prompt("Rust author")
  assert.deepEqual(ids(noMatch), ["rust-super-skills"])

  const noGate = await prompt("server functions")
  assert.deepEqual(ids(noGate), [])
})

test("respects an existing domain and never duplicates attachments", async () => {
  const existing = await prompt("Rust tokio channel", {
    skills: [{ id: "domain-b" }],
  })
  assert.deepEqual(ids(existing).sort(), ["domain-b", "rust-super-skills"])

  const loaded = await prompt("Rust tokio channel", {
    skills: [{ id: "rust-super-skills" }, { id: "domain-a" }],
  })
  assert.deepEqual(ids(loaded), ["rust-super-skills", "domain-a"])
})

test("metadata read failures degrade to router only", async () => {
  const files = {
    [router.path]: "---\nrelated: [domain-a, domain-b]\n---\n",
    [domainB.path]: "---\ntriggers: [axum]\n---\n",
  }
  const result = await prompt("Rust axum", { files })
  assert.deepEqual(ids(result), ["rust-super-skills"])
  assert.equal(result.text, "Rust axum")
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
