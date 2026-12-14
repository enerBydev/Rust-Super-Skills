import { Plugin } from "@opencode/plugin"

const ROUTER_ID = "rust-super-skills"
const ROUTE_TIMEOUT_MS = 1500
const ROUTE_KILL_GRACE_MS = 250
// A legacy CLI without --stdin is only retried when the prompt is small.
const ARG_FALLBACK_LIMIT = 32 * 1024
const BIN_RELATIVE = ".rust-super-skills/bin"
const TIMEOUT = Symbol("route timeout")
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

function parentOf(path) {
  const trimmed = path.replace(/[\\/]+$/, "")
  const slash = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"))
  return slash > 0 ? trimmed.slice(0, slash) : ""
}

function isUnder(path, root) {
  if (!root) return true
  const normalized = path.replace(/\\/g, "/")
  const prefix = root.replace(/\\/g, "/").replace(/\/$/, "")
  return normalized === prefix || normalized.startsWith(prefix + "/")
}

// Only route over this pack: the catalog may contain skills from other
// installed packs, and the router's related list must not cross packs.
function packSkillPaths(catalog, router) {
  const root = typeof router?.path === "string" ? parentOf(parentOf(router.path)) : ""
  return catalog
    .filter((skill) => typeof skill?.path === "string" && skill.path.length > 0)
    .filter((skill) => skill.id === ROUTER_ID || isUnder(skill.path, root))
    .map((skill) => skill.path)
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

// SIGTERM, then SIGKILL after a grace period, and never wait past it: a child
// that ignores signals or a wrapper that keeps stdout open must not hang the
// prompt.
async function terminate(proc) {
  try {
    proc.kill?.("SIGTERM")
  } catch {
    // Already gone.
  }
  const exited = Promise.resolve(proc.exited).catch(() => {})
  const grace = new Promise((resolve) => setTimeout(resolve, ROUTE_KILL_GRACE_MS))
  const first = await Promise.race([
    exited.then(() => "exited"),
    grace.then(() => "grace"),
  ])
  if (first === "exited") return
  try {
    proc.kill?.("SIGKILL")
  } catch {
    // Already gone.
  }
  const finalGrace = new Promise((resolve) => setTimeout(resolve, ROUTE_KILL_GRACE_MS))
  await Promise.race([exited, finalGrace])
}

let warnedAboutCli = false

function warnCliRejectedStdin() {
  if (warnedAboutCli) return
  warnedAboutCli = true
  try {
    console.warn(
      "rust-super-skills: ruststack rejected --stdin; retrying the positional route (update the CLI)",
    )
  } catch {
    // Sandboxed hosts may not provide a console.
  }
}

// One route invocation: { code, output }, TIMEOUT when the deadline won, or
// null when the process could not be spawned or read.
async function routeOnce(binary, paths, query, { stdin, router }) {
  const args = [binary, "route", "--json", "--limit", "0"]
  if (stdin) args.push("--stdin")
  if (router) args.push("--router", router)
  for (const path of paths) args.push("--skill", path)
  if (!stdin) args.push("--", query)
  let proc
  try {
    proc = Bun.spawn(args, {
      stdin: stdin ? "pipe" : "ignore",
      stdout: "pipe",
      stderr: "ignore",
    })
  } catch {
    return null
  }
  if (stdin) {
    try {
      proc.stdin?.write(query)
      proc.stdin?.end()
    } catch {
      await terminate(proc)
      return null
    }
  }

  let timer
  const deadline = new Promise((resolve) => {
    timer = setTimeout(() => resolve(TIMEOUT), ROUTE_TIMEOUT_MS)
  })
  // Keep the reader so a timeout can cancel the stream even while it is read.
  const reader =
    typeof proc.stdout?.getReader === "function" ? proc.stdout.getReader() : null
  const reading = (async () => {
    let output = ""
    if (reader) {
      const decoder = new TextDecoder()
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        output +=
          typeof value === "string"
            ? value
            : decoder.decode(value, { stream: true })
      }
      output += decoder.decode()
    } else {
      output = await new Response(proc.stdout).text()
    }
    const code = await proc.exited
    return { output, code }
  })().catch(() => null)

  try {
    const outcome = await Promise.race([reading, deadline])
    if (outcome === TIMEOUT) {
      await terminate(proc)
      try {
        if (reader) await reader.cancel()
        else await proc.stdout?.cancel?.()
      } catch {
        // The stream is already closed.
      }
      return TIMEOUT
    }
    return outcome
  } finally {
    clearTimeout(timer)
  }
}

// Ask the Rust router for the decision. Returns null on any failure so the
// caller can fail open; this adapter owns no matching rules of its own.
async function routeQuery(paths, query, router) {
  const binary = await findRuststack(paths)
  if (!binary) return null
  let outcome = await routeOnce(binary, paths, query, { stdin: true, router })
  if (outcome === TIMEOUT || outcome === null) return null
  if (outcome.code === 2) {
    // Legacy CLI without --stdin/--router: retry the positional form when the
    // prompt fits comfortably in argv, and say so instead of degrading
    // silently.
    warnCliRejectedStdin()
    if (query.length > ARG_FALLBACK_LIMIT) return null
    outcome = await routeOnce(binary, paths, query, { stdin: false, router: null })
  }
  if (!outcome || outcome === TIMEOUT || outcome.code !== 0) return null
  try {
    const report = JSON.parse(outcome.output)
    return Array.isArray(report?.candidates) ? report : null
  } catch {
    return null
  }
}

// Keep only well-formed candidates for skills the host actually installed:
// a broken or hostile report must never attach a domain that is not there.
function validCandidates(report, catalogIds) {
  return report.candidates.filter(
    (candidate) =>
      candidate &&
      typeof candidate.skill === "string" &&
      Number.isFinite(candidate.score) &&
      catalogIds.has(candidate.skill),
  )
}

// Attach the router plus at most one domain. `route` sorts candidates by
// score descending, so the first domain is the winner and an equal second
// score is a tie.
function attachmentsFor(report, selected, catalogIds) {
  const candidates = validCandidates(report, catalogIds)
  const router = candidates.find((candidate) => candidate.skill === ROUTER_ID)
  if (!router) return []
  const ids = [ROUTER_ID]
  const domains = candidates.filter((candidate) => candidate.skill !== ROUTER_ID)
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

          const catalogIds = new Set(
            catalog.map((skill) => skill?.id).filter((id) => typeof id === "string"),
          )
          const paths = packSkillPaths(catalog, router)

          let attachments = []
          const routerPath =
            typeof router.path === "string" && router.path.length > 0
          if (routerPath) {
            const report = await routeQuery(paths, text, router.id)
            if (report) {
              attachments = attachmentsFor(report, selected, catalogIds)
              // A valid report without the router can mean broken router
              // metadata: fail open to the router for Rust-looking prompts.
              if (attachments.length === 0 && RUST_FALLBACK.test(text)) {
                attachments = [ROUTER_ID]
              }
            } else if (RUST_FALLBACK.test(text)) {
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
