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
      [router.path]: "---\ntriggers: [rust, tokio]\nrelated: [domain-a, domain-b]\n---\n",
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

test("counts distinct triggers and attaches no domain on a tie", async () => {
  const files = {
    [router.path]: "---\ntriggers: [rust]\nrelated: [domain-b, domain-a]\n---\n",
    [domainA.path]: "---\ntriggers: [tokio, tokio]\n---\n",
    [domainB.path]: "---\ntriggers: [tokio, channel]\n---\n",
  }
  const distinct = await prompt("Rust tokio channel", { files })
  assert.deepEqual(ids(distinct), ["rust-super-skills", "domain-b"])

  files[domainA.path] = "---\ntriggers: [server function]\n---\n"
  files[domainB.path] = "---\ntriggers: [server function]\n---\n"
  const tied = await prompt("Rust server function", { files })
  assert.deepEqual(ids(tied), ["rust-super-skills"])
})

test("derives the Rust gate from router triggers with a minimal fallback", async () => {
  const files = {
    [router.path]: "---\ntriggers: [rust, borrow checker, bevy]\nrelated: [domain-a]\n---\n",
    [domainA.path]: "---\ntriggers: [borrow checker]\n---\n",
  }
  const gated = await prompt("Fix the borrow checker error", { files })
  assert.deepEqual(ids(gated), ["rust-super-skills", "domain-a"])

  const noRouterTriggers = {
    ...files,
    [router.path]: "---\nrelated: [domain-a]\n---\n",
  }
  const fallback = await prompt("Rust borrow checker", { files: noRouterTriggers })
  assert.deepEqual(ids(fallback), ["rust-super-skills", "domain-a"])

  const noFallback = await prompt("borrow checker", { files: noRouterTriggers })
  assert.deepEqual(ids(noFallback), [])
})

test("matches whole words exactly and ignores generic single-word triggers", async () => {
  const files = {
    [router.path]: "---\ntriggers: [rust, http]\nrelated: [domain-a, domain-b]\n---\n",
    [domainA.path]: "---\ntriggers: [Send, channel]\n---\n",
    [domainB.path]: "---\ntriggers: [json]\n---\n",
  }
  const notHttp = await prompt("https request", { files })
  assert.deepEqual(ids(notHttp), [])

  const plural = await prompt("Rust https channels", { files })
  assert.deepEqual(ids(plural), ["rust-super-skills"])

  const generic = await prompt("Rust send json request", { files })
  assert.deepEqual(ids(generic), ["rust-super-skills"])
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

test("leaves non-array skills untouched and creates attachments when absent", async () => {
  const nonArray = await prompt("Rust tokio", { skills: {} })
  assert.deepEqual(nonArray.skills, {})
  assert.equal(nonArray.text, "Rust tokio")

  const absent = await prompt("Rust tokio")
  assert.deepEqual(ids(absent), ["rust-super-skills", "domain-a"])
  assert.equal(absent.text, "Rust tokio")
})

test("parses CRLF frontmatter and quoted list values", async () => {
  const files = {
    [router.path]:
      '---\r\ntriggers: ["rust", "tokio"]\r\nrelated: ["domain-a"]\r\n---\r\n',
    [domainA.path]: "---\r\ntriggers: ['tokio', 'channel']\r\n---\r\n",
  }
  const result = await prompt("Rust tokio", { files })
  assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  assert.equal(result.text, "Rust tokio")
})

test("parses list fields with or without space before the colon", async () => {
  const compact = {
    [router.path]: "---\ntriggers: [rust, tokio]\nrelated: [domain-a]\n---\n",
    [domainA.path]: "---\ntriggers: [tokio]\n---\n",
  }
  const spaced = {
    [router.path]: "---\ntriggers : [rust, tokio]\nrelated : [domain-a]\n---\n",
    [domainA.path]: "---\ntriggers : [tokio]\n---\n",
  }
  for (const files of [compact, spaced]) {
    const result = await prompt("Rust tokio", { files })
    assert.deepEqual(ids(result), ["rust-super-skills", "domain-a"])
  }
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
