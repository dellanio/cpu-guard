#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod config;
mod journal;
mod policy;
#[cfg(windows)]
mod sentinel;
mod stats;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    let fail = |message: &str| -> ! {
        win::attach_console();
        eprintln!("cpu-guard: {message}");
        std::process::exit(1)
    };
    let argument = std::env::args().nth(1);
    let observe = match argument.as_deref() {
        None => false,
        Some("--observar") => true,
        Some("parar") => {
            if let Err(e) = win::stop_running_instance() {
                fail(e);
            }
            return;
        }
        Some(_) => fail("uso: cpu-guard [--observar | parar]"),
    };
    let Some(base) = std::env::var_os("LOCALAPPDATA") else { fail("LOCALAPPDATA não definida") };
    let dir = std::path::Path::new(&base).join("cpu-guard");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        fail(&format!("não consegui criar {}: {e}", dir.display()));
    }
    let Some(instance) = win::Instance::acquire() else { fail("já está rodando") };
    win::raise_own_priority();
    sentinel::run(&instance, &dir, observe);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("cpu-guard só funciona no Windows");
    std::process::exit(1);
}
