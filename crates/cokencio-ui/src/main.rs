#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

fn main() -> std::process::ExitCode {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    if let Err(error) = desktop_entry() {
        eprintln!("Cokencio: {error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn desktop_entry() -> Result<(), cokencio_ui::Error> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--inspeccionar") {
        let input = args.next();
        cokencio_ui::inspect(input.as_deref().map(std::path::Path::new))
    } else {
        cokencio_ui::run()
    }
}
