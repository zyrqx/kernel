use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde::Serialize;

use kernel::walk::{self, SourceFile};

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

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Index the project (for now: find its source files)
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
        Cmd::Scan => scan(&cli.root, cli.json),
        Cmd::Impact { .. } => not_built("impact", "phase 2: import graph"),
        Cmd::Find { .. } => not_built("find", "phase 3: symbol linking"),
        Cmd::Tests { .. } => not_built("tests", "phase 3: test mapping"),
    }
}

fn not_built(cmd: &str, phase: &str) -> Result<()> {
    bail!("`kernel {cmd}` is not built yet ({phase})")
}

#[derive(Serialize)]
struct ScanReport {
    root: String,
    elapsed_ms: u128,
    total: usize,
    typescript: usize,
    javascript: usize,
    tests: usize,
    files: Vec<SourceFile>,
}

fn scan(root: &Path, json: bool) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| format!("cannot open {}", root.display()))?;
    let start = Instant::now();
    let files = walk::walk(&root)?;
    let elapsed_ms = start.elapsed().as_millis();

    let typescript = files.iter().filter(|f| f.language.is_typescript()).count();
    let report = ScanReport {
        root: root.display().to_string(),
        elapsed_ms,
        total: files.len(),
        typescript,
        javascript: files.len() - typescript,
        tests: files.iter().filter(|f| f.is_test).count(),
        files,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Scanned {} in {} ms", report.root, report.elapsed_ms);
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        println!(
            "  {}: {} TypeScript, {} JavaScript ({})",
            plural(report.total, "source file"),
            report.typescript,
            report.javascript,
            plural(report.tests, "test")
        );
        println!("  Parsing and the import graph come next; nothing is indexed yet.");
    }
    Ok(())
}
