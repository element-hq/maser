// No console window beside the GUI on Windows (eprintln output is then dropped).
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    maser::run()
}
