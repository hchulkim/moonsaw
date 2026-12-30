use munseo::{convert, edit, Format};
use std::io::{self, Read, Write};
use std::{env, fs, path::Path, process::ExitCode};

const USAGE: &str = "\
munseo - convert Korean HWP/HWPX and Word documents

USAGE:
    munseo convert <input.hwp|input.hwpx> <output.docx|output.pdf> [--force] [--strict]
    munseo convert <input.docx|input.hwp> <output.hwpx> [--force] [--strict]
    munseo text <file.hwpx|file.docx|file.hwp>
    munseo patch <file.hwpx|file.docx> [<old.txt>] < new.txt

OPTIONS:
    --force     overwrite the output file if it exists
    --strict    write nothing and exit with code 3 if anything would be lost

EDITING:
    `text` prints one line for each paragraph. Change the lines and give them to `patch`, which
    changes only that text in the file. With <old.txt>, the text you started from, `patch` stops
    if the file has other text by now.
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
    let result = match words[..] {
        ["convert", input, output] => {
            if let Some(bad) = flags.iter().find(|f| !["--force", "--strict"].contains(f)) {
                eprintln!("error: unknown option {bad}");
                return ExitCode::from(2);
            }
            run(input, output, flags.contains(&"--force"), flags.contains(&"--strict"))
        }
        ["text", file] if flags.is_empty() => show(file),
        ["patch", file] if flags.is_empty() => patch(file, None),
        ["patch", file, old] if flags.is_empty() => patch(file, Some(old)),
        _ => {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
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

fn show(file: &str) -> munseo::Result<ExitCode> {
    let bytes = fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    io::stdout().write_all(edit::text(&bytes)?.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

fn patch(file: &str, old: Option<&str>) -> munseo::Result<ExitCode> {
    let bytes = fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    if let Some(old) = old {
        let old = fs::read_to_string(old).map_err(|e| format!("{old}: {e}"))?;
        if !edit::same_text(&edit::text(&bytes)?, &old) {
            return Err(format!("{file} was changed by another program, so nothing was saved").into());
        }
    }
    let mut new = String::new();
    io::stdin().read_to_string(&mut new)?;
    let patched = edit::patch(&bytes, &new)?;
    if patched == bytes {
        return Ok(ExitCode::SUCCESS);
    }
    // Write beside the file and swap, so that a crash cannot leave half a document.
    let real = fs::canonicalize(file)?;
    let mut name = real.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".munseo-{}", std::process::id()));
    let temporary = real.with_file_name(name);
    let written = fs::write(&temporary, patched)
        .and_then(|()| fs::set_permissions(&temporary, fs::metadata(&real)?.permissions()))
        .and_then(|()| fs::rename(&temporary, &real));
    if let Err(e) = written {
        let _ = fs::remove_file(&temporary);
        return Err(format!("{file}: {e}").into());
    }
    Ok(ExitCode::SUCCESS)
}
