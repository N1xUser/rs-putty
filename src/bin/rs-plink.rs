fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() == 3 && args[1] == "--rs-session" {
        if let Err(err) = rs_putty::console::receive(&args[2].to_string_lossy()) {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
        return;
    }
    let status = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rs_putty::cli::main_for(env!("CARGO_BIN_NAME")));
    std::process::exit(status);
}
