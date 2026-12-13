import { Plugin } from "@opencode/plugin"

const ROUTER_ID = "rust-super-skills"
const RUST_SIGNAL = /\b(?:rust|cargo|tokio|axum|dioxus|sqlx|serde)\b|\.rs\b/i

export default Plugin.define({
  id: ROUTER_ID,
  async setup(ctx) {
    try {
      await ctx.session.hook("prompt", async (event) => {
        try {
          const text = event.prompt.text
          if (typeof text !== "string" || !RUST_SIGNAL.test(text)) return

          const result = await ctx.skill.list()
          const catalog = Array.isArray(result) ? result : result?.data
          if (
            !Array.isArray(catalog) ||
            !catalog.some((skill) => skill?.id === ROUTER_ID)
          ) {
            return
          }

          const selected = (event.prompt.skills ??= [])
          if (!Array.isArray(selected)) return
          if (!selected.some((skill) => skill?.id === ROUTER_ID)) {
            selected.push({ id: ROUTER_ID })
          }
        } catch {
          // A catalog or draft error must not block the prompt.
        }
      })
    } catch {
      // A hook registration error must not block future prompts.
    }
  },
})
