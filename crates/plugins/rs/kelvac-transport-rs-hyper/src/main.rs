fn main() -> std::process::ExitCode {
    kelvac_ir::run_transport_cli(&kelvac_transport_rs_hyper::HyperTransportPlugin)
}
