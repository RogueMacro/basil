use std::{
    io::{self},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    time::Instant,
};

use basil::{
    Compiler,
    synthesize::{
        arch::{LinkableCode, arm::ArmAssembler},
        exe::mac::AppleExecutable,
    },
};
use clap::{Parser, Subcommand};
use colored::Colorize;

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[clap(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Build {
        file: PathBuf,

        #[arg(long = "asm", help = "Show generated assembly")]
        asm: bool,

        #[arg(long = "ir", help = "Show intermediate representation")]
        ir: bool,

        #[arg(long = "colorful", short = 'c', help = "Enable colorful errors")]
        colorful: bool,
    },
    Run {
        file: PathBuf,

        #[arg(long = "vm", help = "Run the ARM instruction using a debug VM")]
        vm: bool,

        #[arg(long = "colorful", short = 'c', help = "Enable colorful errors")]
        colorful: bool,
    },
}

fn main() -> Result<(), Error> {
    color_eyre::install().expect("color-eyre init failed");

    let args = Cli::parse();

    if let Err(err) = cli(args) {
        eprintln!("{} {}", "error:".bright_red().bold(), err);
        std::process::exit(1);
    }

    Ok(())
}

fn cli(args: Cli) -> Result<(), Error> {
    match args.command {
        Command::Build {
            file,
            asm,
            ir,
            colorful,
        } => {
            build(&file, asm, ir, colorful)?;
        }
        Command::Run { file, vm, colorful } => {
            build_and_run(&file, vm, colorful)?;
        }
    }

    Ok(())
}

fn build_and_run(file: &Path, use_vm: bool, colorful: bool) -> Result<(), Error> {
    if use_vm {
        let code = build_vm(file, colorful)?;

        println!("{:>12} Arm VM", "Launching".bright_green().bold());
        basil::vm::arm::debug_tui(code);
        return Ok(());
    }

    let exe = build(file, false, false, colorful)?;

    println!(
        "{:>12} `{}`",
        "Running".bright_green().bold(),
        exe.to_string_lossy(),
    );

    let status = std::process::Command::new(exe)
        .stdout(std::io::stdout())
        .stderr(std::io::stderr())
        .status()?;

    if let Some(signal) = status.signal() {
        match signal {
            11 => println!("Program exited with segmentation fault"),
            other => println!("Program exited with signal {}", other),
        }
    }

    std::process::exit(status.code().unwrap_or(-1));
}

fn build_vm(file: &Path, colorful: bool) -> Result<LinkableCode<ArmAssembler>, Error> {
    let Some(module) = file.file_stem() else {
        return Err(Error::InvalidFile);
    };

    println!(
        "{:>12} {}",
        "Compiling".bright_green().bold(),
        module.to_string_lossy(),
    );

    let compiler = Compiler::<AppleExecutable, ArmAssembler>::new(colorful);

    compiler
        .compile_for_vm(file)
        .map_err(Error::CompilationFailed)
}

fn build(file: &Path, asm: bool, ir: bool, colorful: bool) -> Result<PathBuf, Error> {
    let Some(module) = file.file_stem() else {
        return Err(Error::InvalidFile);
    };

    print!(
        "{:>12} {}",
        "Compiling".bright_green().bold(),
        module.to_string_lossy(),
    );

    let compiler = Compiler::<AppleExecutable, ArmAssembler>::new(colorful);

    let out_path = basil::files::target_mod(module)?;

    let start = Instant::now();
    if let Err(error_count) = compiler.compile(file, &out_path, ir) {
        println!(
            "\r{:>12} {}",
            "Failed".bright_red().bold(),
            module.to_string_lossy()
        );
        return Err(Error::CompilationFailed(error_count));
    }
    let end = Instant::now();
    let dur = end - start;

    println!(
        "\r{:>12} {} in {:.2}s",
        "Compiled".bright_green().bold(),
        module.to_string_lossy(),
        dur.as_secs_f32(),
    );

    if asm {
        print_assembly(&out_path);
    }

    Ok(out_path)
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("path is not a compilable file")]
    InvalidFile,
    #[error("failed to compile due to {0} error(s)")]
    CompilationFailed(usize),
    #[error("io error")]
    Io(#[from] io::Error),
}

#[cfg(target_os = "macos")]
fn print_assembly(exe: &Path) {
    std::process::Command::new("otool")
        .arg("-vt")
        .arg(exe)
        .status()
        .expect("program failed");
}
