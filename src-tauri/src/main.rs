// Pas de console en plus de la fenêtre sous Windows, en version publiée.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Mode auxiliaire élevé (relancé par l'appli via UAC) : pas d'interface.
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() == 3 && args[1] == "--helper" {
        std::process::exit(runnerdeck_lib::helper_main(std::path::Path::new(&args[2])));
    }
    runnerdeck_lib::run()
}
