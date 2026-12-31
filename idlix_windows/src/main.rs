#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod imaging;
mod ui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = ui::run(&args) {
        eprintln!("IDLIX for Windows could not start: {error}");
    }
}
