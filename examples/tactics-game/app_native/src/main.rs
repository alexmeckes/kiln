fn main() {
    if let Err(error) = engine_runtime::install_application(game::application) {
        eprintln!("Application registration failed: {error}");
        std::process::exit(1);
    }
    engine_cli::main_entry();
}
