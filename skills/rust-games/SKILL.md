---
name: rust-games
description: Game development in Rust with Bevy: ECS mental model, schedules and states, assets, fixed timesteps, input, wasm builds and frame-time profiling. Use when the task involves a game loop, entities/components/systems, sprites, physics or shipping a game to desktop/web.
version: 0.1.0
domain: ui
triggers: [game, bevy, ecs, sprite, physics, game loop, asset, wasm game, entity component system]
requires: [rust-core]
related: [dioxus, rust-performance]
sources: [bevy, rust-book, wasm-bindgen]
---

# Rust Games

Use this skill for gameplay architecture and frame-time problems in Rust game
engines, primarily Bevy.

## Mental model

- **ECS**: entities are ids, components are plain data, systems are functions
  that query components. Behavior emerges from systems running in a schedule.
- **Schedule, not a big loop**: Bevy orders systems in `Update`, `FixedUpdate`,
  `Startup`, states (`OnEnter(State)`) and run conditions. Determinism comes
  from explicit ordering, not from hoping.
- **Assets are handles**: components store `Handle<T>`; the asset server owns
  the bytes. Loading is async, so gameplay must handle "not loaded yet".
- **Frame time is the budget**: 16.6 ms at 60 Hz for everything. Profile before
  adding systems.

## Golden path: minimal Bevy app

```rust
use bevy::prelude::*;

#[derive(Component)]
struct Player {
    speed: f32,
}

fn spawn_player(mut commands: Commands) {
    commands.spawn((
        Player { speed: 220.0 },
        Transform::default(),
        Visibility::default(),
    ));
}

fn move_player(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut query: Query<(&Player, &mut Transform)>,
) {
    let mut direction = Vec3::ZERO;
    if keys.pressed(KeyCode::KeyW) { direction.y += 1.0; }
    if keys.pressed(KeyCode::KeyS) { direction.y -= 1.0; }
    if keys.pressed(KeyCode::KeyA) { direction.x -= 1.0; }
    if keys.pressed(KeyCode::KeyD) { direction.x += 1.0; }
    for (player, mut transform) in &mut query {
        transform.translation += direction.normalize_or_zero() * player.speed * time.delta_secs();
    }
}

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, spawn_player)
        .add_systems(Update, move_player)
        .run();
}
```

Rules:
- Use `FixedUpdate` for physics and gameplay ticks; `Update` for input, UI and
  interpolation.
- `time.delta_secs()` for frame-rate-independent movement; never assume 60 Hz.
- Keep systems small and ordered with `.chain()` / `.before()` when they touch
  the same data.
- Despawn with `commands.entity(entity).despawn()` (or `despawn_recursive`
  depending on the Bevy version); avoid stale entity ids.

## States and menus

```rust
#[derive(States, Debug, Clone, PartialEq, Eq, Hash, Default)]
enum GameState {
    #[default]
    Menu,
    Playing,
    GameOver,
}

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .init_state::<GameState>()
        .add_systems(OnEnter(GameState::Playing), start_level)
        .add_systems(Update, tick.run_if(in_state(GameState::Playing)))
        .run();
}
```

## Assets

- Load with `asset_server.load("sprite.png")`; react when ready
  (`AssetServer::is_loaded_with_dependencies` or an event).
- Hot reload is great for iteration, dangerous for assumptions: handle
  missing/modified assets.
- Prefer atlases and texture reuse over many small images.

## Performance

- Query as narrowly as possible (`&mut Transform` only where needed);
  `Without<T>` filters reduce archetype churn.
- Avoid allocation per frame (reuse `Vec`s, use `Local<T>`).
- Batch spawns with `Commands`; do heavy generation once at startup.
- Profile with `bevy_diagnostic` / `FrameTimeDiagnosticsPlugin` or Tracy.

## Shipping

- Desktop: `cargo build --release`; strip debug symbols; ship assets next to
  the binary.
- Web: `wasm-bindgen` target, `wasm-opt`, serve with the right MIME types;
  test in the target browsers.
- Keep a deterministic seed option for reproducing gameplay bugs.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| Panic on query | conflicting `&mut` queries for the same component | split with `ParamSet` or `Without` |
| Movement depends on FPS | using per-frame constants | multiply by delta |
| Entity silently gone | despawned while another system holds the id | check `get_entity` |
| Stutter | asset load inside the loop / allocations | preload, reuse buffers |
| Wasm black screen | asset paths / MIME / canvas size | serve at `/`, check console |

## References

`references/ui/bevy` (repository overview), `rust-book` (ownership and
generics), `wasm-bindgen` (web target). For exact Bevy APIs check docs.rs of
the pinned version: the engine changes quickly.
