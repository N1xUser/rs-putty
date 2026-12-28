fn main() {
    let args: Vec<_> = std::env::args().collect();
    let result = if args.len() == 3 && args[1] == "--rs-session" {
        rs_putty::console::receive(&args[2]).map(|_| 0)
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(rs_putty::cli::main_for(env!("CARGO_BIN_NAME")))
    };
    match result {
        Ok(status) => std::process::exit(status),
        Err(err) => {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
    }
}
