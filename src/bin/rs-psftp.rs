#[tokio::main(flavor = "current_thread")]
async fn main() {
    std::process::exit(rs_putty::cli::main_for(env!("CARGO_BIN_NAME")).await);
}
