use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use serde::Serialize;

use kernel::index;
use kernel::query::{self, ImpactReport, Project, Scope};
use kernel::resolve::Target;
use kernel::scan::{self, Timings, Unresolved};
use kernel::walk::SourceFile;

#[derive(Parser)]
#[command(
    name = "kernel",
    version,
    about = "Understand your codebase before you change it"
)]
struct Cli {
    /// Project root to analyze
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,

    /// Print JSON instead of text (for scripts, CI and AI agents)
    #[arg(long, global = true)]
    json: bool,

    /// Where the index lives [default: <root>/.kernel/index.db]
    #[arg(long, global = true)]
    index: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Index the project: parse every file, resolve imports, save the graph
    Scan,
    /// Show what a change affects: files, a symbol (file#name), or your git changes if omitted
    Impact {
        /// Files to check; leave out to use your uncommitted git changes
        targets: Vec<String>,
        /// Also include commits since this branch left BASE (e.g. main)
        #[arg(long)]
        base: Option<String>,
        /// Show at most this many affected files (0 = all)
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Stop after this many import steps
        #[arg(long)]
        depth: Option<u32>,
    },
    /// Find where a symbol is defined and every place it is used
    Find { name: String },
    /// List the tests that cover a file or symbol, or your git diff if omitted
    Tests { target: Option<String> },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Scan => run_scan(&cli.root, cli.index, cli.json),
        Cmd::Impact {
            targets,
            base,
            limit,
            depth,
        } => {
            let project = Project::open(&cli.root, cli.index)?;
            let scope = if targets.is_empty() {
                Scope::Diff { base }
            } else {
                if base.is_some() {
                    bail!("--base only works without file targets");
                }
                Scope::Files(targets)
            };
            let report = query::impact(&project, scope, limit, depth)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_impact(&report);
            }
            Ok(())
        }
        Cmd::Find { .. } => not_built("find", "phase 3: symbol linking"),
        Cmd::Tests { .. } => not_built("tests", "phase 3: test mapping"),
    }
}

fn not_built(cmd: &str, phase: &str) -> Result<()> {
    bail!("`kernel {cmd}` is not built yet ({phase})")
}

#[derive(Serialize)]
struct ImportCounts {
    total: usize,
    project: usize,
    packages: usize,
    unresolved: usize,
    type_only: usize,
}

#[derive(Serialize)]
struct ScanReport {
    root: String,
    index: String,
    elapsed_ms: u128,
    timings: Timings,
    save_ms: u128,
    total: usize,
    typescript: usize,
    javascript: usize,
    tests: usize,
    imports: ImportCounts,
    unresolved: Vec<Unresolved>,
    files: Vec<SourceFile>,
}

/// How many unresolved items the text output lists before summarizing.
const SHOW_UNRESOLVED: usize = 10;

fn run_scan(root: &std::path::Path, db: Option<PathBuf>, json: bool) -> Result<()> {
    let start = Instant::now();
    let scan = scan::scan(root)?;

    let save_start = Instant::now();
    let db = db.unwrap_or_else(|| index::default_path(&scan.root));
    index::save(&scan, &db)?;
    let save_ms = save_start.elapsed().as_millis();

    let count = |pred: fn(&Target) -> bool| scan.imports().filter(|(_, i)| pred(&i.target)).count();
    let imports = ImportCounts {
        total: scan.imports().count(),
        project: count(|t| matches!(t, Target::File(_))),
        packages: count(|t| matches!(t, Target::Package(_))),
        unresolved: count(|t| matches!(t, Target::Unresolved(_))),
        type_only: scan.imports().filter(|(_, i)| i.type_only).count(),
    };

    let files: Vec<SourceFile> = scan.files.iter().map(|f| f.file.clone()).collect();
    let typescript = files.iter().filter(|f| f.language.is_typescript()).count();
    let report = ScanReport {
        root: scan.root.display().to_string(),
        index: db.display().to_string(),
        elapsed_ms: start.elapsed().as_millis(),
        timings: scan.timings,
        save_ms,
        total: files.len(),
        typescript,
        javascript: files.len() - typescript,
        tests: files.iter().filter(|f| f.is_test).count(),
        imports,
        unresolved: scan.unresolved.clone(),
        files,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_text(&report);
    }
    Ok(())
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn print_text(r: &ScanReport) {
    println!("Scanned {} in {} ms", r.root, r.elapsed_ms);
    println!(
        "  {}: {} TypeScript, {} JavaScript ({})",
        plural(r.total, "source file"),
        r.typescript,
        r.javascript,
        plural(r.tests, "test")
    );
    println!(
        "  {}: {} to project files, {} to packages",
        plural(r.imports.total, "import"),
        r.imports.project,
        r.imports.packages
    );
    if r.unresolved.is_empty() {
        println!("  Nothing unresolved");
    } else {
        println!(
            "  {} Kernel could not follow:",
            plural(r.unresolved.len(), "place")
        );
        for u in r.unresolved.iter().take(SHOW_UNRESOLVED) {
            println!("    {}:{}  {}", u.file, u.line, u.reason);
        }
        if r.unresolved.len() > SHOW_UNRESOLVED {
            println!(
                "    ...and {} more (see --json)",
                r.unresolved.len() - SHOW_UNRESOLVED
            );
        }
    }
    println!("  Index saved to {}", r.index);
}

/// How many changed files the impact output lists.
const SHOW_CHANGED: usize = 10;

/// How many unresolved items the impact output lists.
const SHOW_IMPACT_UNRESOLVED: usize = 5;

fn print_impact(r: &ImpactReport) {
    match &r.changes {
        Some(c) => {
            println!(
                "Impact of your changes ({} vs {})",
                plural(c.changed.len(), "changed file"),
                c.against
            );
            for f in c.changed.iter().take(SHOW_CHANGED) {
                println!("    {f}");
            }
            if c.changed.len() > SHOW_CHANGED {
                println!("    ...and {} more", c.changed.len() - SHOW_CHANGED);
            }
            if !c.deleted.is_empty() {
                println!("  Deleted: {}", c.deleted.join(", "));
            }
            if !c.skipped.is_empty() {
                println!(
                    "  Skipped {} Kernel doesn't track",
                    plural(c.skipped.len(), "changed file")
                );
            }
        }
        None => println!("Impact of {}", r.targets.join(", ")),
    }
    if r.targets.is_empty() {
        println!("  No changed files that Kernel tracks, so nothing is affected.");
        return;
    }

    let tests = r.affected.iter().filter(|h| h.is_test).count();
    let mut summary = format!("  {} affected", plural(r.total, "file"));
    if tests > 0 {
        summary += &format!(" ({} among them)", plural(tests, "test"));
    }
    if let Some(why) = &r.index_refreshed {
        summary += &format!("; index rebuilt first ({why})");
    }
    println!("{summary}");
    for n in &r.notes {
        println!("  Note: {n}");
    }

    let width = r
        .affected
        .iter()
        .map(|h| h.path.len() + h.line.to_string().len() + 1)
        .max()
        .unwrap_or(0);
    let mut last = 0;
    for h in &r.affected {
        if h.distance != last {
            last = h.distance;
            println!("\n  {} away", plural(h.distance as usize, "step"));
        }
        let at = format!("{}:{}", h.path, h.line);
        let verb = match h.kind.as_str() {
            "reexport" => "re-exports",
            "dynamic" => "dynamically imports",
            "require" => "requires",
            _ => "imports",
        };
        let mut line = format!("    {at:width$}  {verb} '{}'", h.specifier);
        if h.via.len() > 1 {
            line += &format!("  via {}", h.via[..h.via.len() - 1].join(" → "));
        }
        if h.type_only {
            line += "  [types only]";
        }
        if h.is_test {
            line += "  [test]";
        }
        println!("{line}");
    }
    if r.shown < r.total {
        println!(
            "    ...and {} more (use --limit 0 or --json)",
            r.total - r.shown
        );
    }

    if !r.tests.is_empty() {
        println!("\n  Tests to run ({})", r.tests.len());
        for t in &r.tests {
            println!("    {t}");
        }
    }
    if !r.unresolved.is_empty() {
        println!(
            "\n  {} in the project Kernel could not follow (any may also use this):",
            plural(r.unresolved.len(), "place")
        );
        for u in r.unresolved.iter().take(SHOW_IMPACT_UNRESOLVED) {
            println!("    {}:{}  {}", u.file, u.line, u.reason);
        }
        if r.unresolved.len() > SHOW_IMPACT_UNRESOLVED {
            println!(
                "    ...and {} more (see --json)",
                r.unresolved.len() - SHOW_IMPACT_UNRESOLVED
            );
        }
    }
}
