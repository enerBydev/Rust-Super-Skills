use anyhow::Result;
use clap::Parser;
use ruststack::ask::{self, AskOptions};
use ruststack::capabilities;
use ruststack::cli::{Cli, Command, SymbolsAction};
use ruststack::eval;
use ruststack::feedback;
use ruststack::fetch::{self, FetchOptions, UreqTransport};
use ruststack::hook;
use ruststack::index;
use ruststack::install::{self, InstallOptions, InstallReport, Target};
use ruststack::lint;
use ruststack::mcp;
use ruststack::metrics::MetricsRecorder;
use ruststack::new_skill;
use ruststack::notice;
use ruststack::observability;
use ruststack::project::Project;
use ruststack::route;
use ruststack::scan;
use ruststack::schema;
use ruststack::search;
use ruststack::status;
use ruststack::symbols;
use ruststack::validate;
use ruststack::verify;
use ruststack::versions;

fn main() -> std::process::ExitCode {
    observability::init();
    let cli = Cli::parse();
    match execute(cli) {
        Ok(code) => std::process::ExitCode::from(code),
        Err(err) => {
            tracing::error!("{err:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Run a command, always persisting its metrics (even when it fails).
fn execute(cli: Cli) -> Result<u8> {
    // Prompt hooks must fail open even when no pack is discoverable, so they
    // run before project discovery and never record metrics (the activation
    // log is the only write).
    if let Command::Hook { agent, skills_root } = &cli.command {
        // One deadline covers reading stdin, routing and writing stdout.
        hook::emit(agent, cli.root.as_deref(), skills_root.as_deref());
        return Ok(0);
    }

    // Adapter-facing fast path: explicit SKILL.md paths need no pack on disk,
    // so the OpenCode plugin can route from any installed layout. It is
    // read-only, which is why it records no metrics.
    if let Command::Route {
        query,
        limit,
        skill,
        router,
        stdin,
    } = &cli.command
        && !skill.is_empty()
    {
        let query = route_query(query, *stdin)?;
        let report = route::run_paths_for(skill, router.as_deref(), &query, *limit);
        if cli.json {
            emit_json(&report)?;
        } else {
            print!("{}", route::render_human(&report));
        }
        return Ok(0);
    }

    let project = Project::discover(cli.root.as_deref())?;
    let mut metrics = MetricsRecorder::new(cli.command.name());
    let span = tracing::info_span!("command", name = cli.command.name());
    let _guard = span.enter();

    let result = dispatch(&project, &cli, &mut metrics);
    let finished = metrics.finish();
    if let Err(err) = finished.write(&project.metrics_path()) {
        tracing::warn!(error = %err, "could not write metrics");
    }
    result
}

fn dispatch(project: &Project, cli: &Cli, metrics: &mut MetricsRecorder) -> Result<u8> {
    match &cli.command {
        Command::Validate => {
            let report = validate::validate(project)?;
            metrics.incr("skills", report.skills.len() as u64);
            metrics.incr("sources", report.sources as u64);
            metrics.incr("errors", report.errors.len() as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", validate::render_human(&report));
            }
            Ok(if report.ok() { 0 } else { 1 })
        }
        Command::NewSkill { name, domain } => {
            let report = new_skill::create(project, name, domain)?;
            metrics.incr("files_created", report.created.len() as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", new_skill::render_human(&report));
            }
            Ok(0)
        }
        Command::Fetch {
            source,
            dry_run,
            offline,
            allow_partial,
            report,
            prune,
            jobs,
        } => {
            let options = FetchOptions {
                sources: source.clone(),
                dry_run: *dry_run,
                offline: *offline,
                allow_partial: *allow_partial,
                report: report.clone(),
                prune: *prune,
                jobs: *jobs,
            };
            let report = fetch::run(project, &options, &UreqTransport::default(), metrics)?;
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", fetch::render_human(&report));
            }
            Ok(if report.failures() > 0 && !allow_partial {
                1
            } else {
                0
            })
        }
        Command::Index { check } => {
            if *check {
                let report = index::check(project)?;
                if cli.json {
                    emit_json(&report)?;
                } else {
                    print!("{}", index::render_human(&report));
                }
                Ok(if report.up_to_date { 0 } else { 1 })
            } else {
                let report = index::write(project)?;
                metrics.incr("sources_indexed", report.sources as u64);
                metrics.incr("files_indexed", report.files);
                if cli.json {
                    emit_json(&report)?;
                } else {
                    print!("{}", index::render_human(&report));
                }
                Ok(0)
            }
        }
        Command::Notice { check } => {
            let report = if *check {
                notice::check(project)?
            } else {
                notice::write(project)?
            };
            metrics.incr("sources_noticed", report.sources as u64);
            metrics.incr("notice_stale", u64::from(!report.up_to_date));
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", notice::render_human(&report));
            }
            Ok(if *check && !report.up_to_date { 1 } else { 0 })
        }
        Command::Install {
            target,
            dest,
            force,
            check,
            with_references,
            references_for,
            with_cli,
            hooks,
            global,
            link,
            max_bundle_bytes,
        } => {
            let targets = Target::expand(target)?;
            let options = InstallOptions {
                targets,
                dest: dest.clone().unwrap_or_else(|| project.root.clone()),
                force: *force,
                check: *check,
                with_references: *with_references,
                with_cli: *with_cli,
                hooks: *hooks,
                references_for: references_for.clone(),
                link: *link,
                max_bundle_bytes: *max_bundle_bytes,
            };
            if *global {
                let matrix = capabilities::Capabilities::load(
                    &project.path(capabilities::CAPABILITIES_PATH),
                )?;
                let env = install::GlobalEnv::from_env(&matrix)?;
                let reports = install::install_global(project, &options, &env)?;
                metrics.incr(
                    "files_written",
                    reports
                        .iter()
                        .map(|report| report.written.len() as u64)
                        .sum(),
                );
                metrics.incr(
                    "conflicts",
                    reports
                        .iter()
                        .map(|report| report.conflicts.len() as u64)
                        .sum(),
                );
                if cli.json {
                    emit_json(&reports)?;
                } else {
                    for report in &reports {
                        print!("{}", install::render_human(report));
                    }
                }
                Ok(if reports.iter().all(InstallReport::ok) {
                    0
                } else {
                    1
                })
            } else {
                let report = install::install(project, &options)?;
                metrics.incr("files_written", report.written.len() as u64);
                metrics.incr("conflicts", report.conflicts.len() as u64);
                if cli.json {
                    emit_json(&report)?;
                } else {
                    print!("{}", install::render_human(&report));
                }
                Ok(if report.ok() { 0 } else { 1 })
            }
        }
        Command::Capabilities { check } => {
            let report = capabilities::write_doc(project, *check)?;
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", capabilities::render_doc_report(&report));
            }
            Ok(if *check && !report.up_to_date { 1 } else { 0 })
        }
        Command::Status { fail_on_stale } => {
            let report = status::status(project)?;
            metrics.incr("stale_sources", report.stale_sources as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", status::render_human(&report));
            }
            Ok(if *fail_on_stale && report.stale_sources > 0 {
                1
            } else {
                0
            })
        }
        Command::Doctor => {
            let report = status::doctor(project);
            metrics.incr("failed_checks", report.failed() as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", status::render_doctor(&report));
            }
            Ok(if report.failed() > 0 { 1 } else { 0 })
        }
        Command::Feedback { message, kind } => {
            let path = feedback::record(project, kind, message)?;
            if cli.json {
                emit_json(&serde_json::json!({ "recorded": path }))?;
            } else {
                println!("feedback recorded in {}", path.display());
            }
            Ok(0)
        }
        Command::Lint { online } => {
            let report = lint::run(project, *online, &UreqTransport::default())?;
            metrics.incr("files_checked", report.files_checked as u64);
            metrics.incr("broken_links", report.broken_links.len() as u64);
            metrics.incr("fence_errors", report.fence_errors.len() as u64);
            metrics.incr("snippet_errors", report.snippet_errors.len() as u64);
            metrics.incr("snippets_checked", report.snippets_checked as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", lint::render_human(&report));
            }
            Ok(if report.ok() { 0 } else { 1 })
        }
        Command::VersionDrift {
            base,
            fail_on_drift,
        } => {
            let report = versions::run(project, base)?;
            metrics.incr("crates_checked", report.checked as u64);
            metrics.incr("version_drifts", report.drifts.len() as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", versions::render_human(&report));
            }
            Ok(if *fail_on_drift && report.has_drift() {
                1
            } else {
                0
            })
        }
        Command::Search {
            query,
            domain,
            source,
            limit,
            context,
            token_budget,
            max_per_file,
            semantic,
        } => {
            let options = search::SearchOptions {
                query: query.clone(),
                domain: domain.clone(),
                source: source.clone(),
                limit: *limit,
                context: *context,
                token_budget: *token_budget,
                max_per_file: *max_per_file,
                semantic: *semantic,
            };
            let report = search::run(project, &options)?;
            metrics.incr("hits", report.hits.len() as u64);
            metrics.incr("tokens", report.estimated_tokens as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", search::render_human(&report));
            }
            Ok(0)
        }
        Command::Ask {
            query,
            domain,
            source,
            limit,
            context,
            token_budget,
        } => {
            let options = AskOptions {
                domain: domain.clone(),
                source: source.clone(),
                limit: *limit,
                context: *context,
                token_budget: *token_budget,
            };
            let report = ask::run(project, query, &options)?;
            metrics.incr("hits", report.hits.len() as u64);
            metrics.incr("tokens", report.estimated_tokens as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", ask::render_human(&report));
            }
            Ok(0)
        }
        Command::Mcp => {
            mcp::serve(project, std::io::stdin().lock(), std::io::stdout().lock())?;
            Ok(0)
        }
        Command::Symbols { action } => {
            match action {
                SymbolsAction::Build => {
                    let report = symbols::build(project)?;
                    metrics.incr("symbols", report.items as u64);
                    if cli.json {
                        emit_json(&report)?;
                    } else {
                        print!("{}", symbols::render_build(&report));
                    }
                }
                SymbolsAction::Query { symbol, limit } => {
                    let report = symbols::query(project, symbol, *limit)?;
                    metrics.incr("matches", report.matches.len() as u64);
                    if cli.json {
                        emit_json(&report)?;
                    } else {
                        print!("{}", symbols::render_query(&report));
                    }
                }
            }
            Ok(0)
        }
        // Handled before project discovery in `execute`.
        Command::Hook { .. } => Ok(0),
        Command::Route {
            query,
            limit,
            stdin,
            ..
        } => {
            let query = route_query(query, *stdin)?;
            let report = route::run(project, &query, *limit)?;
            metrics.incr("candidates", report.candidates.len() as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", route::render_human(&report));
            }
            Ok(0)
        }
        Command::Scan { strict } => {
            let report = scan::run(project)?;
            metrics.incr("matches", report.high() as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", scan::render_human(&report));
            }
            Ok(if *strict && report.high() > 0 { 1 } else { 0 })
        }
        Command::Metrics => {
            let stats = ruststack::metrics::aggregate(&project.metrics_path());
            metrics.incr("commands", stats.len() as u64);
            if cli.json {
                emit_json(&stats)?;
            } else {
                print!("{}", ruststack::metrics::render_aggregate(&stats));
            }
            Ok(0)
        }
        Command::Verify { digest } => {
            // The anchor may come from the flag or, in CI, the environment.
            let expected = digest
                .clone()
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var("RUSTSTACK_LOCK_DIGEST").ok())
                .filter(|value| !value.is_empty());
            let report = verify::run(project, expected.as_deref())?;
            metrics.incr("sources_verified", report.checked as u64);
            metrics.incr("verify_issues", report.issues.len() as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", verify::render_human(&report));
            }
            Ok(if report.ok() { 0 } else { 1 })
        }
        Command::Eval => {
            let report = eval::run(project)?;
            metrics.incr("cases", report.cases.len() as u64);
            metrics.incr("failed_cases", report.failed as u64);
            if cli.json {
                emit_json(&report)?;
            } else {
                print!("{}", eval::render_human(&report));
            }
            Ok(if report.failed > 0 { 1 } else { 0 })
        }
    }
}

/// Resolve a `route` query from the positional argument or stdin.
fn route_query(query: &Option<String>, stdin: bool) -> Result<String> {
    if stdin {
        let mut buffer = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut buffer)?;
        return Ok(buffer);
    }
    query
        .clone()
        .ok_or_else(|| anyhow::anyhow!("route needs a query argument or --stdin"))
}

/// Emit a JSON report. Every CLI report carries a root `schema_version`:
/// object reports get the field injected, and non-object reports (the metrics
/// aggregate is an array) are wrapped as `{ "schema_version", "data" }`, so an
/// empty result is versioned too.
fn emit_json<T: serde::Serialize>(value: &T) -> Result<()> {
    let json = serde_json::to_value(value)?;
    let versioned = match json {
        serde_json::Value::Object(mut fields) => {
            fields.insert("schema_version".to_string(), schema::VERSION.into());
            serde_json::Value::Object(fields)
        }
        data => serde_json::json!({ "schema_version": schema::VERSION, "data": data }),
    };
    println!("{}", serde_json::to_string_pretty(&versioned)?);
    Ok(())
}
