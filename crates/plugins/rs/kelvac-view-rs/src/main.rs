use std::process::ExitCode;

fn main() -> ExitCode {
    kelvac_ir::run_view_cli(&kelvac_view_rs::RustViewPlugin)
}
