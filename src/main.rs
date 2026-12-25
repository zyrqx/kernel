use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use serde::Serialize;

use kernel::index;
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
    /// Show what a change affects: a file, a symbol (file#name), or your git diff if omitted
    Impact { target: Option<String> },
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
        Cmd::Impact { .. } => not_built("impact", "phase 2: impact queries"),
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
