//! Embute no .exe o ícone e o nome que aparecem no Gerenciador de Tarefas.

fn main() {
    println!("cargo:rerun-if-changed=assets/cpu-guard.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/cpu-guard.ico")
            .compile()
            .expect("não consegui embutir o ícone");
    }
}
