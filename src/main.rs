use munseo::{convert, Format};
use std::{env, fs, path::Path, process::ExitCode};

const USAGE: &str = "\
munseo - convert Korean HWP/HWPX and Word documents

USAGE:
    munseo convert <input.hwp|input.hwpx> <output.docx|output.pdf> [--force] [--strict]
    munseo convert <input.docx> <output.hwpx> [--force] [--strict]

OPTIONS:
    --force     overwrite the output file if it exists
    --strict    write nothing and exit with code 3 if anything would be lost
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("munseo {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let (flags, words): (Vec<&str>, Vec<&str>) = args.iter().map(String::as_str).partition(|a| a.starts_with("--"));
    let ["convert", input, output] = words[..] else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    if let Some(bad) = flags.iter().find(|f| !["--force", "--strict"].contains(f)) {
        eprintln!("error: unknown option {bad}");
        return ExitCode::from(2);
    }
    match run(input, output, flags.contains(&"--force"), flags.contains(&"--strict")) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(input: &str, output: &str, force: bool, strict: bool) -> munseo::Result<ExitCode> {
    let out = Path::new(output);
    let format = out
        .extension()
        .and_then(|e| e.to_str())
        .and_then(Format::from_extension)
        .ok_or("the output file must end in .docx, .pdf or .hwpx")?;
    if out.exists() && !force {
        return Err(format!("{output} already exists (use --force to replace it)").into());
    }
    let bytes = fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    let (converted, report) = convert(&bytes, format)?;
    eprint!("{report}");
    if strict && !report.is_empty() {
        eprintln!("error: --strict: nothing written");
        return Ok(ExitCode::from(3));
    }
    fs::write(out, converted).map_err(|e| format!("{output}: {e}"))?;
    Ok(ExitCode::SUCCESS)
}
