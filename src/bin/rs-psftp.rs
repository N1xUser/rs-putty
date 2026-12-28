#[tokio::main(flavor = "current_thread")]
async fn main() {
    match rs_putty::cli::main_for(env!("CARGO_BIN_NAME")).await {
        Ok(status) => std::process::exit(status),
        Err(err) => {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
    }
}
