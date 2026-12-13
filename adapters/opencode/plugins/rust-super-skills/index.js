import { Plugin } from "@opencode/plugin"

const ROUTER_ID = "rust-super-skills"
const RUST_SIGNAL = /\b(?:rust|cargo|tokio|axum|dioxus|sqlx|serde)\b|\.rs\b/i

function parseList(source, field) {
  if (typeof source !== "string") return []
  const header = source.match(/^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/)
  if (!header) return []
  const match = header[1].match(new RegExp(`^${field}:\\s*\\[([^\\]]*)\\]\\s*$`, "m"))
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

function wordMatches(queryWord, triggerWord) {
  return (
    queryWord === triggerWord ||
    (queryWord.endsWith("es") && queryWord.slice(0, -2) === triggerWord) ||
    (queryWord.endsWith("s") && queryWord.slice(0, -1) === triggerWord)
  )
}

function matchesTrigger(queryWords, trigger) {
  const triggerWords = words(trigger)
  if (triggerWords.length === 0 || triggerWords.length > queryWords.length) {
    return false
  }
  return queryWords.some((_, start) => {
    if (start + triggerWords.length > queryWords.length) return false
    return triggerWords.every((triggerWord, offset) =>
      wordMatches(queryWords[start + offset], triggerWord),
    )
  })
}

function scoreTriggers(queryWords, triggers) {
  const distinct = new Set(
    triggers.map((trigger) => trigger.trim().toLowerCase()).filter(Boolean),
  )
  let score = 0
  for (const trigger of distinct) {
    if (matchesTrigger(queryWords, trigger)) score += 1
  }
  return score
}

async function routeDomain(catalog, router, promptText) {
  if (typeof router.path !== "string" || router.path.length === 0) return null
  const routerSource = await Bun.file(router.path).text()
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
  for (const candidate of candidates) {
    const score = scoreTriggers(queryWords, candidate.triggers)
    if (score > bestScore) {
      bestScore = score
      winner = candidate.id
    }
  }
  return { domains, winner }
}

export default Plugin.define({
  id: ROUTER_ID,
  async setup(ctx) {
    try {
      await ctx.session.hook("prompt", async (event) => {
        try {
          const text = event.prompt.text
          if (typeof text !== "string" || !RUST_SIGNAL.test(text)) return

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

          const attachments = [ROUTER_ID]
          try {
            const routing = await routeDomain(catalog, router, text)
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
