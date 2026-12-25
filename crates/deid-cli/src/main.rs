use std::process::ExitCode;

fn main() -> ExitCode {
    deid_cli::run(std::env::args_os().collect())
}
