use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use serde::Serialize;

use kernel::index;
use kernel::query::{self, FindReport, ImpactReport, InfoReport, Project, Scope, TestsReport};
use kernel::resolve::Target;
use kernel::scan::{self, Timings, Unresolved};
use kernel::walk::SourceFile;
use kernel::{server, viz};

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
    /// Find where a symbol is defined and every place it is used (name or file#name)
    Find { name: String },
    /// The tests that reach a change, and the command to run just those
    Tests {
        /// Files or file#symbol; leave out to use your uncommitted git changes
        targets: Vec<String>,
        /// Also include commits since this branch left BASE (e.g. main)
        #[arg(long)]
        base: Option<String>,
    },
    /// Package manager, scripts, test runner and most used packages
    Info,
    /// Serve these answers to AI agents over MCP (stdio)
    Mcp,
    /// Draw the import graph: one offline HTML page (default) or Mermaid
    Graph {
        /// With --mermaid: draw these files (or file#name) and what they affect
        targets: Vec<String>,
        /// Print a Mermaid diagram instead (paste it into a ```mermaid block)
        #[arg(long)]
        mermaid: bool,
        /// Where to write the HTML page (default: .kernel/graph.html)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Open the page in your browser when it's written
        #[arg(long)]
        open: bool,
        /// With --mermaid and targets: stop after this many import steps
        #[arg(long)]
        depth: Option<u32>,
    },
    /// Open the live map of your code in the browser; it updates as you edit
    Map {
        /// Port to serve on (the next free one is used if it's taken)
        #[arg(long, default_value_t = 4747)]
        port: u16,
        /// Don't open the browser
        #[arg(long)]
        no_open: bool,
    },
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
            let report = query::impact(&project, scope(targets, base)?, limit, depth)?;
            output(cli.json, &report, print_impact)
        }
        Cmd::Find { name } => {
            let project = Project::open(&cli.root, cli.index)?;
            output(cli.json, &query::find(&project, &name)?, print_find)
        }
        Cmd::Tests { targets, base } => {
            let project = Project::open(&cli.root, cli.index)?;
            output(
                cli.json,
                &query::tests(&project, scope(targets, base)?)?,
                print_tests,
            )
        }
        Cmd::Mcp => kernel::mcp::serve(&cli.root, cli.index),
        Cmd::Graph {
            targets,
            mermaid,
            out,
            open,
            depth,
        } => {
            let project = Project::open(&cli.root, cli.index)?;
            if mermaid {
                print!("{}", viz::mermaid(&project, targets, depth)?);
                return Ok(());
            }
            if !targets.is_empty() {
                bail!(
                    "file targets only work with --mermaid; the HTML page shows the whole project"
                );
            }
            let data = viz::graph_data(&project)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&data)?);
                return Ok(());
            }
            let html = viz::page(Some(&data))?;
            let out = out.unwrap_or_else(|| project.db.with_file_name("graph.html"));
            if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&out, &html)?;
            println!(
                "Map of {} files and {} imports saved to {} ({} KB)",
                data.files.len(),
                data.edges.len(),
                out.display(),
                html.len() / 1024
            );
            if open {
                server::open_browser(&out.display().to_string());
            } else {
                println!("  Open it in any browser; it works offline and can be shared.");
            }
            Ok(())
        }
        Cmd::Map { port, no_open } => {
            let listener = server::bind(port)?;
            let srv = server::Server::new(&cli.root, cli.index, &listener)?;
            let url = srv.url();
            // The server keeps running if whoever started it stops reading.
            use std::io::Write as _;
            let mut out = std::io::stdout();
            let _ = writeln!(out, "Kernel map running at {url}");
            let _ = writeln!(out, "  It updates as you edit. Press Ctrl+C to stop.");
            if !no_open {
                server::open_browser(&url);
            }
            srv.run(listener)
        }
        Cmd::Info => {
            let project = Project::open(&cli.root, cli.index)?;
            output(cli.json, &query::project_info(&project)?, print_info)
        }
    }
}

fn scope(targets: Vec<String>, base: Option<String>) -> Result<Scope> {
    if targets.is_empty() {
        return Ok(Scope::Diff { base });
    }
    if base.is_some() {
        bail!("--base only works without file targets");
    }
    Ok(Scope::Files(targets))
}

fn output<T: Serialize>(json: bool, report: &T, text: fn(&T)) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(report)?);
    } else {
        text(report);
    }
    Ok(())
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

    let hidden: Vec<_> = r
        .co_changed
        .iter()
        .filter(|c| !c.linked && !r.affected.iter().any(|h| h.path == c.file))
        .collect();
    if !hidden.is_empty() {
        println!("\n  Usually changed in the same commits, with no import between them:");
        for c in hidden {
            println!(
                "    {}  {}% of {} commits to {}",
                c.file,
                (c.score * 100.0).round(),
                c.commits,
                c.with
            );
        }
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

/// How many lines of use the find output shows per file.
const SHOW_REFS: usize = 3;

fn print_find(r: &FindReport) {
    if r.results.is_empty() {
        println!("No exported symbol named `{}`", r.query);
        if !r.suggestions.is_empty() {
            println!("  Did you mean: {}", r.suggestions.join(", "));
        }
        return;
    }
    for (i, s) in r.results.iter().enumerate() {
        if i > 0 {
            println!();
        }
        let d = &s.definition;
        println!("{}  defined at {}:{}", d.name, d.file, d.line);
        println!("    {}", d.code);
        for f in &s.reexported_by {
            println!("  Re-exported by {}:{}  '{}'", f.file, f.line, f.specifier);
        }
        if s.uses.is_empty() {
            println!("  Not imported anywhere");
            continue;
        }
        println!(
            "  Used in {} ({}):",
            plural(s.files, "file"),
            plural(s.places, "place")
        );
        for u in &s.uses {
            let mut how = Vec::new();
            if u.local != d.name && !u.local.is_empty() {
                how.push(format!("as {}", u.local));
            }
            if u.via.len() > 1 {
                how.push(format!("through {}", u.via[..u.via.len() - 1].join(" → ")));
            }
            if u.whole_module {
                how.push("imports the whole module".into());
            }
            if u.type_only {
                how.push("types only".into());
            }
            let how = if how.is_empty() {
                String::new()
            } else {
                format!("  ({})", how.join(", "))
            };
            if u.refs.is_empty() {
                println!(
                    "    {}:{}  imported, no direct uses{how}",
                    u.file, u.import_line
                );
                continue;
            }
            for (j, r) in u.refs.iter().take(SHOW_REFS).enumerate() {
                let tail = if j == 0 { how.as_str() } else { "" };
                println!("    {}:{}  {}{tail}", u.file, r.line, r.code);
            }
            if u.refs.len() > SHOW_REFS {
                println!(
                    "    {}  ...and {} more lines",
                    u.file,
                    u.refs.len() - SHOW_REFS
                );
            }
        }
    }
}

fn print_tests(r: &TestsReport) {
    if r.targets.is_empty() {
        println!("No changed files that Kernel tracks, so no tests to run.");
        return;
    }
    println!(
        "{} reach {}",
        plural(r.tests.len(), "test file"),
        r.targets.join(", ")
    );
    for t in &r.tests {
        println!("    {t}");
    }
    if !r.helpers.is_empty() {
        println!("  Test helpers that also reach it (not run on their own):");
        for h in &r.helpers {
            println!("    {h}");
        }
    }
    match &r.command {
        Some(cmd) => println!("\n  Run them:\n    {cmd}"),
        None if r.tests.is_empty() => println!("  Nothing to run."),
        None => {}
    }
    if let Some(script) = &r.test_script {
        println!("  The project's own test script: {script}");
    }
    for n in &r.notes {
        println!("  Note: {n}");
    }
}

fn print_info(r: &InfoReport) {
    let i = &r.info;
    println!("{}", i.name.as_deref().unwrap_or("(no package name)"));
    println!("  Root: {}", i.root);
    println!(
        "  {}, {}",
        plural(i.source_files as usize, "source file"),
        plural(i.test_files as usize, "test file")
    );
    println!("  Package manager: {}", i.package_manager);
    println!(
        "  Test runner: {}",
        i.test_runner.as_deref().unwrap_or("unknown")
    );
    if !i.scripts.is_empty() {
        println!("  Scripts ({} run <name>):", i.package_manager);
        for (k, v) in &i.scripts {
            println!("    {k:12} {v}");
        }
    }
    if !r.top_packages.is_empty() {
        let top: Vec<String> = r
            .top_packages
            .iter()
            .map(|p| format!("{} ({})", p.name, p.files))
            .collect();
        println!("  Most used packages: {}", top.join(", "));
    }
    if r.unresolved > 0 {
        println!(
            "  {} Kernel could not follow (see kernel scan)",
            plural(r.unresolved, "place")
        );
    }
}
