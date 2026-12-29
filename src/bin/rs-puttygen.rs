fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if rs_putty::keygen::wants_window(&args) {
        rs_putty::keygen::gui(args.into_iter().next());
        return;
    }
    match rs_putty::keygen::main(&args) {
        Ok(status) => std::process::exit(status),
        Err(err) => {
            eprintln!("rs-puttygen: {err:#}");
            std::process::exit(1);
        }
    }
}
