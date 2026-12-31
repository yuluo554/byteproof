use organ_core::cli;
use organ_core::exit::{ErrorStyle, OrganError};
use std::io::Write;

fn main() {
    let code = cli::run(ErrorStyle::standard(), || {
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let stdout = std::io::stdout();
        let mut out = std::io::BufWriter::new(stdout.lock());
        let code = byteproof_core::cli::run(&argv, &mut out)?;
        out.flush()
            .map_err(|e| OrganError::os_error(e.to_string()))?;
        Ok(code)
    });
    std::process::exit(code);
}
