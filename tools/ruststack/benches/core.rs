//! Criterion benchmarks for `ruststack`'s hot paths.
//!
//! Run with `cargo bench -p ruststack`. Everything is local and synthetic:
//! temporary packs are owned by `tempfile` and no benchmark touches the
//! network.

use std::fs;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use tempfile::TempDir;

use ruststack::config::{Settings, SourcesFile};
use ruststack::frontmatter;
use ruststack::index;
use ruststack::project::Project;
use ruststack::route;
use ruststack::search::{self, SearchOptions};

/// The real router document shipped at the repository root.
const ROUTER_SKILL: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../SKILL.md"));
/// A real domain skill, larger than the router.
const DOMAIN_SKILL: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../skills/rust-web/SKILL.md"
));

/// A temporary pack root plus the `Project` that points at it.
///
/// The `TempDir` owns the files and must stay alive while the benchmark runs,
/// so callers keep both values together.
fn temporary_project() -> (TempDir, Project) {
    let dir = tempfile::tempdir().expect("temporary pack");
    let project = Project {
        root: dir.path().to_path_buf(),
        sources: SourcesFile {
            settings: Settings::default(),
            sources: Vec::new(),
        },
    };
    (dir, project)
}

/// Pack mirroring the domain skills of the real knowledge pack, with the
/// trigger vocabulary routing actually matches against.
fn routing_project() -> (TempDir, Project) {
    let (dir, project) = temporary_project();
    let skills = [
        (
            "rust-core",
            "[rust, borrow checker, lifetime, ownership, trait, error]",
        ),
        (
            "rust-async",
            "[tokio, async, future, channel, select, cancellation]",
        ),
        (
            "rust-web",
            "[axum, http, api, middleware, auth, sqlx, server function]",
        ),
        (
            "dioxus",
            "[dioxus, rsx, component, signal, ui, ssr, hydration]",
        ),
        (
            "rust-data",
            "[sqlx, diesel, seaorm, migration, transaction, polars, data]",
        ),
        (
            "rust-tooling",
            "[cargo, clippy, miri, criterion, ci, release, workspace]",
        ),
    ];
    for (name, triggers) in skills {
        let skill_dir = project.skills_dir().join(name);
        fs::create_dir_all(&skill_dir).expect("skill dir");
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} skill\ntriggers: {triggers}\n---\n# {name}\n"),
        )
        .expect("skill document");
    }
    (dir, project)
}

/// A small but realistic references snapshot: 3 domains x 3 sources x 4 files.
fn search_project() -> (TempDir, Project) {
    let (dir, project) = temporary_project();
    for domain in ["core", "web", "ui"] {
        for source in ["rust-book", "axum", "dioxus"] {
            let source_dir = project.references_dir().join(domain).join(source);
            fs::create_dir_all(&source_dir).expect("source dir");
            for file in 0..4 {
                let mut body = String::new();
                for line in 0..80 {
                    if line % 17 == 0 {
                        body.push_str("let signal = use_signal(|| 0); // signals drive the UI\n");
                    } else {
                        body.push_str("fn handler() -> impl IntoResponse { todo!() }\n");
                    }
                }
                fs::write(source_dir.join(format!("doc-{file}.md")), body).expect("reference file");
            }
        }
    }
    (dir, project)
}

fn frontmatter_parse(c: &mut Criterion) {
    for (name, document) in [("router", ROUTER_SKILL), ("rust-web", DOMAIN_SKILL)] {
        c.bench_function(&format!("frontmatter/parse/{name}"), |b| {
            b.iter(|| frontmatter::parse(black_box(document)).expect("valid frontmatter"))
        });
    }
}

fn route_run(c: &mut Criterion) {
    let (_dir, project) = routing_project();
    c.bench_function("route/run", |b| {
        b.iter(|| {
            route::run(
                black_box(&project),
                black_box("fix a borrow checker error in tokio async code"),
                3,
            )
            .expect("route succeeds")
        })
    });
}

fn search_run(c: &mut Criterion) {
    let (_dir, project) = search_project();
    // A high limit forces a full walk instead of the default early truncation.
    let options = SearchOptions {
        query: "signal".to_string(),
        limit: 1_000,
        ..SearchOptions::default()
    };
    c.bench_function("search/run", |b| {
        b.iter(|| search::run(black_box(&project), black_box(&options)).expect("search succeeds"))
    });
}

fn human_bytes(c: &mut Criterion) {
    for bytes in [0u64, 999, 1024, 3 * 1024 * 1024, 5 * 1024 * 1024 * 1024] {
        c.bench_function(&format!("index/human_bytes/{bytes}"), |b| {
            b.iter(|| index::human_bytes(black_box(bytes)))
        });
    }
}

criterion_group!(
    benches,
    frontmatter_parse,
    route_run,
    search_run,
    human_bytes
);
criterion_main!(benches);
