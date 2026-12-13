import { Plugin } from "@opencode/plugin"

const ROUTER_ID = "rust-super-skills"
const ROUTE_TIMEOUT_MS = 1500
const BIN_RELATIVE = ".rust-super-skills/bin"
// Coarse Rust signal, used only when `ruststack route` cannot answer.
const RUST_FALLBACK = /\b(?:rust|cargo)\b|\.rs\b/i

function executableName() {
  return process.platform === "win32" ? "ruststack.exe" : "ruststack"
}

async function exists(path) {
  try {
    return await Bun.file(path).exists()
  } catch {
    return false
  }
}

// The CLI ships in .rust-super-skills/bin with `install --with-cli`; PATH is
// the fallback and RUSTSTACK_BIN overrides both.
async function findRuststack(skillPaths) {
  const configured = Bun.env?.RUSTSTACK_BIN
  if (typeof configured === "string" && configured.length > 0) return configured
  for (const skillPath of skillPaths) {
    let dir = skillPath
    for (let depth = 0; depth < 6; depth += 1) {
      const slash = Math.max(dir.lastIndexOf("/"), dir.lastIndexOf("\\"))
      if (slash <= 0) break
      dir = dir.slice(0, slash)
      const candidate = `${dir}/${BIN_RELATIVE}/${executableName()}`
      if (await exists(candidate)) return candidate
    }
  }
  const local = `${BIN_RELATIVE}/${executableName()}`
  if (await exists(local)) return local
  try {
    return Bun.which?.("ruststack") ?? null
  } catch {
    return null
  }
}

// Ask the Rust router for the decision. Returns null on any failure so the
// caller can fail open; this adapter owns no matching rules of its own.
async function routeQuery(paths, query) {
  const binary = await findRuststack(paths)
  if (!binary) return null
  const args = [binary, "route", "--json", "--limit", "0"]
  for (const path of paths) args.push("--skill", path)
  args.push("--", query)
  let proc
  try {
    proc = Bun.spawn(args, { stdin: "ignore", stdout: "pipe", stderr: "ignore" })
  } catch {
    return null
  }
  const timer = setTimeout(() => {
    try {
      proc.kill()
    } catch {
      // The process already exited.
    }
  }, ROUTE_TIMEOUT_MS)
  try {
    const output = await new Response(proc.stdout).text()
    const code = await proc.exited
    if (code !== 0) return null
    const report = JSON.parse(output)
    return Array.isArray(report?.candidates) ? report : null
  } catch {
    return null
  } finally {
    clearTimeout(timer)
  }
}

// Attach the router plus at most one domain. `route` sorts candidates by
// score descending, so the first domain is the winner and an equal second
// score is a tie. No router candidate means the prompt is not a Rust task.
function attachmentsFor(report, selected) {
  const router = report.candidates.find((candidate) => candidate?.skill === ROUTER_ID)
  if (!router) return []
  const ids = [ROUTER_ID]
  const domains = report.candidates.filter((candidate) => candidate?.skill !== ROUTER_ID)
  const top = domains[0]
  if (!top) return ids
  const tied = domains.some((candidate, index) => index > 0 && candidate.score === top.score)
  const alreadySelected = selected.some((skill) => skill?.id && skill.id !== ROUTER_ID)
  if (!tied && !alreadySelected) ids.push(top.skill)
  return ids
}

export default Plugin.define({
  id: ROUTER_ID,
  async setup(ctx) {
    try {
      await ctx.session.hook("prompt", async (event) => {
        try {
          const text = event.prompt?.text
          if (typeof text !== "string") return

          const selected = (event.prompt.skills ??= [])
          if (!Array.isArray(selected)) return

          let catalog
          try {
            const result = await ctx.skill.list()
            catalog = Array.isArray(result) ? result : result?.data
          } catch {
            return
          }
          if (!Array.isArray(catalog)) return
          const router = catalog.find((skill) => skill?.id === ROUTER_ID)
          if (!router) return

          const paths = catalog
            .map((skill) => skill?.path)
            .filter((path) => typeof path === "string" && path.length > 0)

          let attachments = []
          if (typeof router.path === "string" && router.path.length > 0) {
            const report = await routeQuery(paths, text)
            if (report) {
              attachments = attachmentsFor(report, selected)
            } else if (RUST_FALLBACK.test(text)) {
              // Broken metadata or a missing CLI: degrade to the router only.
              attachments = [ROUTER_ID]
            }
          } else if (RUST_FALLBACK.test(text)) {
            attachments = [ROUTER_ID]
          }

          for (const id of attachments) {
            if (!selected.some((skill) => skill?.id === id)) {
              selected.push({ id })
            }
          }
        } catch {
          // A draft error must not block the prompt.
        }
      })
    } catch {
      // A hook registration error must not block future prompts.
    }
  },
})
