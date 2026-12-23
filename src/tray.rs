//! Ícone perto do relógio: situação ao passar o mouse, resumo ao clicar.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut, without_provenance};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{mpsc, Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
    KillTimer, LoadImageW, MessageBoxW, PostMessageW, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    SetTimer, IMAGE_ICON, LR_SHARED, MB_SETFOREGROUND, MB_TOPMOST, MSGFLT_ALLOW, SM_CXSMICON, SM_CYSMICON, WM_APP,
    WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

use crate::win::wide;

const CLASS: &str = "cpu-guard-tray";
const ICON_ID: u32 = 1;
const RETRY_MS: u32 = 5000;
const CLICKED: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;

#[derive(PartialEq)]
struct Texts {
    tip: String,
    summary: String,
}

static TEXTS: Mutex<Texts> = Mutex::new(Texts { tip: String::new(), summary: String::new() });
static SUMMARY_OPEN: AtomicBool = AtomicBool::new(false);
/// Mensagem que o Explorer envia quando a barra é criada: no logon ou depois de ele reiniciar.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn texts() -> MutexGuard<'static, Texts> {
    TEXTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Janela invisível que recebe os cliques, na própria thread: um resumo aberto não
/// pode parar o sentinela. O identificador fica como número para passar entre threads.
pub struct Tray(isize);

impl Tray {
    pub fn start() -> Self {
        let (ready, window) = mpsc::channel();
        std::thread::spawn(move || run(&ready));
        Self(window.recv().unwrap_or(0))
    }

    pub fn show(&self, tip: String, summary: String) {
        let new = Texts { tip, summary };
        let mut current = texts();
        if *current != new {
            *current = new;
            unsafe { PostMessageW(self.0 as HWND, REFRESH, 0, 0) };
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // Sem isto o ícone continuaria na barra até o mouse passar por ele.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon(self.0 as HWND)) };
    }
}

fn run(ready: &mpsc::Sender<isize>) {
    unsafe {
        let class = wide(CLASS);
        let instance = GetModuleHandleW(null());
        let definition = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&definition);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Relaxed);
        let window = CreateWindowExW(
            0, class.as_ptr(), null(), 0, 0, 0, 0, 0, null_mut(), null_mut(), instance, null(),
        );
        // O Explorer roda sem privilégio; sem isto o Windows barraria as mensagens dele.
        for message in [TASKBAR_CREATED.load(Relaxed), CLICKED] {
            ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, null_mut());
        }
        let _ = ready.send(window as isize);
        let mut message = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        CLICKED if [WM_LBUTTONUP, WM_RBUTTONUP].contains(&(l as u32)) => show_summary(window),
        REFRESH | WM_TIMER => refresh(window),
        m if m == TASKBAR_CREATED.load(Relaxed) => refresh(window),
        _ => return unsafe { DefWindowProcW(window, message, w, l) },
    }
    0
}

/// Atualiza o ícone, ou o cria se ainda não existir. No logon a barra pode não estar
/// pronta, então tenta de novo até conseguir.
fn refresh(window: HWND) {
    let data = icon(window);
    unsafe {
        if Shell_NotifyIconW(NIM_MODIFY, &data) != 0 || Shell_NotifyIconW(NIM_ADD, &data) != 0 {
            KillTimer(window, 1);
        } else {
            SetTimer(window, 1, RETRY_MS, None);
        }
    }
}

fn show_summary(window: HWND) {
    if SUMMARY_OPEN.swap(true, Relaxed) {
        return;
    }
    let text = wide(&texts().summary);
    unsafe {
        SetForegroundWindow(window);
        MessageBoxW(null_mut(), text.as_ptr(), wide("cpu-guard").as_ptr(), MB_SETFOREGROUND | MB_TOPMOST);
    }
    SUMMARY_OPEN.store(false, Relaxed);
}

fn icon(window: HWND) -> NOTIFYICONDATAW {
    unsafe {
        let mut data: NOTIFYICONDATAW = zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = window;
        data.uID = ICON_ID;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = CLICKED;
        // O ícone que o build.rs embute tem o identificador 1.
        let (width, height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        let embedded = without_provenance(1);
        data.hIcon = LoadImageW(GetModuleHandleW(null()), embedded, IMAGE_ICON, width, height, LR_SHARED);
        let last = data.szTip.len() - 1;
        for (to, from) in data.szTip[..last].iter_mut().zip(texts().tip.encode_utf16()) {
            *to = from;
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, GetWindowTextW, WM_CLOSE,
    };

    fn find(class: &str, title: Option<&str>) -> HWND {
        let title = title.map(wide);
        unsafe { FindWindowW(wide(class).as_ptr(), title.as_ref().map_or(null(), |t| t.as_ptr())) }
    }
    fn wait(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "esperando: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn icon_is_on_the_taskbar(window: HWND) -> bool {
        unsafe {
            let mut id: NOTIFYICONIDENTIFIER = zeroed();
            id.cbSize = size_of::<NOTIFYICONIDENTIFIER>() as u32;
            id.hWnd = window;
            id.uID = ICON_ID;
            Shell_NotifyIconGetRect(&id, &mut zeroed()) == 0
        }
    }

    #[test]
    fn icon_appears_shows_the_summary_when_clicked_and_leaves_with_the_program() {
        let tray = Tray::start();
        tray.show("dica".into(), "resumo de teste".into());
        let window = find(CLASS, None);
        assert!(!window.is_null(), "sem janela do ícone");
        // Sem a barra do Windows (alguns servidores) só dá para conferir o clique.
        let taskbar = !find("Shell_TrayWnd", None).is_null();
        println!("barra do Windows presente: {taskbar}");
        if taskbar {
            wait("ícone aparecer", || icon_is_on_the_taskbar(window));
        }

        unsafe { PostMessageW(window, CLICKED, 0, WM_LBUTTONUP as isize) };
        wait("resumo abrir", || !find("#32770", Some("cpu-guard")).is_null());
        let summary = find("#32770", Some("cpu-guard"));
        let mut text = [0u16; 256];
        let len = unsafe {
            let label = FindWindowExW(summary, null_mut(), wide("Static").as_ptr(), null());
            GetWindowTextW(label, text.as_mut_ptr(), 256)
        };
        assert_eq!(String::from_utf16_lossy(&text[..len as usize]), "resumo de teste");
        unsafe { PostMessageW(summary, WM_CLOSE, 0, 0) };
        wait("resumo fechar", || find("#32770", Some("cpu-guard")).is_null());

        drop(tray);
        if taskbar {
            wait("ícone sumir", || !icon_is_on_the_taskbar(window));
        }
    }
}
