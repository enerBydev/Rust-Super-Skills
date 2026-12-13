import { Plugin } from "@opencode/plugin"

const ROUTER_ID = "rust-super-skills"
const RUST_FALLBACK = /\b(?:rust|cargo)\b|\.rs\b/i
// Single-word triggers too common to pick a domain on their own.
const GENERIC_TRIGGERS = new Set([
  "api",
  "apis",
  "auth",
  "component",
  "config",
  "data",
  "error",
  "errors",
  "http",
  "https",
  "json",
  "macro",
  "macros",
  "model",
  "props",
  "query",
  "request",
  "response",
  "router",
  "select",
  "send",
  "server",
  "session",
  "sessions",
  "signal",
  "signals",
  "state",
  "stream",
  "streams",
  "sync",
  "test",
  "tests",
  "testing",
  "tower",
  "transaction",
])

function parseList(source, field) {
  if (typeof source !== "string") return []
  const header = source.match(/^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/)
  if (!header) return []
  const match = header[1].match(
    new RegExp(`^${field}\\s*:\\s*\\[([^\\]]*)\\]\\s*$`, "m"),
  )
  if (!match) return []
  return match[1]
    .split(",")
    .map((value) => value.trim())
    .map((value) => {
      const quoted =
        value.length >= 2 &&
        ((value.startsWith('"') && value.endsWith('"')) ||
          (value.startsWith("'") && value.endsWith("'")))
      return quoted ? value.slice(1, -1).trim() : value
    })
    .filter(Boolean)
}

function words(text) {
  return text.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? []
}

function matchesTrigger(queryWords, trigger) {
  const triggerWords = words(trigger)
  if (triggerWords.length === 0 || triggerWords.length > queryWords.length) {
    return false
  }
  return queryWords.some((_, start) => {
    if (start + triggerWords.length > queryWords.length) return false
    return triggerWords.every(
      (triggerWord, offset) => queryWords[start + offset] === triggerWord,
    )
  })
}

function triggerWeight(trigger) {
  const triggerWords = words(trigger)
  if (triggerWords.length > 1) return 2
  return GENERIC_TRIGGERS.has(triggerWords[0]) ? 0 : 1
}

function scoreTriggers(queryWords, triggers) {
  const distinct = new Set(
    triggers.map((trigger) => trigger.trim().toLowerCase()).filter(Boolean),
  )
  let score = 0
  for (const trigger of distinct) {
    if (matchesTrigger(queryWords, trigger)) score += triggerWeight(trigger)
  }
  return score
}

function hasRustSignal(text, queryWords, triggers) {
  if (triggers.length === 0) return RUST_FALLBACK.test(text)
  return triggers.some((trigger) => matchesTrigger(queryWords, trigger))
}

async function routeDomain(catalog, routerSource, promptText) {
  const related = new Set(parseList(routerSource, "related"))
  const installed = new Map(catalog.map((skill) => [skill?.id, skill]))
  const domains = [...related].filter(
    (id) => id !== ROUTER_ID && installed.has(id),
  )
  const candidates = []

  for (const id of domains) {
    const skill = installed.get(id)
    if (typeof skill.path !== "string" || skill.path.length === 0) return null
    const source = await Bun.file(skill.path).text()
    candidates.push({ id, triggers: parseList(source, "triggers") })
  }

  const queryWords = words(promptText)
  let winner
  let bestScore = 0
  let tied = false
  for (const candidate of candidates) {
    const score = scoreTriggers(queryWords, candidate.triggers)
    if (score > bestScore) {
      bestScore = score
      winner = candidate.id
      tied = false
    } else if (score === bestScore && score > 0) {
      tied = true
    }
  }
  return { domains, winner: tied ? undefined : winner }
}

export default Plugin.define({
  id: ROUTER_ID,
  async setup(ctx) {
    try {
      await ctx.session.hook("prompt", async (event) => {
        try {
          const text = event.prompt.text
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

          let routerSource = ""
          try {
            routerSource = await Bun.file(router.path).text()
          } catch {
            // Missing router metadata falls back to the minimal Rust gate.
          }
          const queryWords = words(text)
          const triggers = parseList(routerSource, "triggers")
          if (!hasRustSignal(text, queryWords, triggers)) return

          const attachments = [ROUTER_ID]
          try {
            const routing = await routeDomain(catalog, routerSource, text)
            if (
              routing?.winner &&
              !selected.some((skill) => routing.domains.includes(skill?.id))
            ) {
              attachments.push(routing.winner)
            }
          } catch {
            // Domain metadata failures degrade to the router only.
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
