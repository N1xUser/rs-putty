#![windows_subsystem = "windows"]
fn main() {
    if let Err(err) = rs_putty::agent::main() {
        rs_putty::fail("RS-Pageant", &format!("{err:#}"));
    }
}
