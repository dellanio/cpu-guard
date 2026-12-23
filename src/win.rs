//! Única camada que fala com o Windows.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, FILETIME, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows_sys::Win32::System::SystemInformation::{
    GetLocalTime, GetSystemTimeAsFileTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetPriorityClass, GetProcessAffinityMask,
    GetProcessTimes, GetSystemTimes, OpenEventW, OpenProcess, SetEvent, SetPriorityClass,
    SetProcessAffinityMask, WaitForSingleObject, EVENT_MODIFY_STATE, HIGH_PRIORITY_CLASS,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const STOP_EVENT: &str = "Local\\cpu-guard-stop";
const INSTANCE_MUTEX: &str = "Local\\cpu-guard-instance";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn ticks(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

struct Handle(HANDLE);

impl Handle {
    fn new(raw: HANDLE) -> Option<Self> {
        // `then`, não `then_some`: descartar um Handle nulo sobrescreveria GetLastError.
        (!raw.is_null()).then(|| Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Tempo acumulado de todos os núcleos.
#[derive(Clone, Copy)]
pub struct CpuTimes {
    pub idle: u64,
    pub total: u64,
}

pub fn cpu_times() -> Option<CpuTimes> {
    unsafe {
        let (mut idle, mut kernel, mut user) = (zeroed(), zeroed(), zeroed());
        // O tempo de kernel já inclui o ocioso.
        (GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0)
            .then(|| CpuTimes { idle: ticks(idle), total: ticks(kernel) + ticks(user) })
    }
}

pub fn now() -> u64 {
    unsafe {
        let mut t = zeroed();
        GetSystemTimeAsFileTime(&mut t);
        ticks(t)
    }
}

pub fn local_time() -> String {
    unsafe {
        let mut t = zeroed();
        GetLocalTime(&mut t);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )
    }
}

/// `AAAA-MM-DD`
pub fn today() -> String {
    let mut now = local_time();
    now.truncate(10);
    now
}

pub fn free_ram_mb() -> u64 {
    unsafe {
        let mut m: MEMORYSTATUSEX = zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        m.ullAvailPhys >> 20
    }
}

pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub created: u64,
    pub cpu_time: u64,
}

/// Começo de SYSTEM_PROCESS_INFORMATION; o restante não é usado.
#[repr(C)]
struct RawProcess {
    next: u32,
    threads: u32,
    private_ws: i64,
    hard_faults: u32,
    threads_peak: u32,
    cycles: u64,
    created: u64,
    user: u64,
    kernel: u64,
    name_len: u16,
    name_cap: u16,
    name: *const u16,
    base_priority: i32,
    pid: usize,
}

#[link(name = "ntdll", kind = "raw-dylib")]
extern "system" {
    fn NtQuerySystemInformation(class: i32, info: *mut c_void, len: u32, needed: *mut u32) -> i32;
}

const SYSTEM_PROCESS_INFORMATION: i32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// Todos os processos em uma única chamada, sem abrir nenhum deles.
/// `buffer` é reaproveitado entre chamadas (u64 garante o alinhamento).
pub fn processes(buffer: &mut Vec<u64>) -> Vec<ProcessInfo> {
    let mut out = Vec::new();
    loop {
        let len = buffer.len() * 8;
        let mut needed = 0;
        let status = unsafe {
            NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buffer.as_mut_ptr().cast(), len as u32, &mut needed)
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            buffer.resize((needed as usize).max(len) / 8 + 8192, 0);
            continue;
        }
        if status < 0 {
            return out;
        }
        break;
    }
    let mut at = buffer.as_ptr().cast::<u8>();
    loop {
        // SAFETY: o kernel preencheu a lista; cada `next` leva a um registro alinhado
        // dentro do buffer, e `name` também aponta para dentro dele.
        let p = unsafe { &*at.cast::<RawProcess>() };
        if p.pid != 0 {
            let name = if p.name.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(p.name, usize::from(p.name_len) / 2)
                })
            };
            out.push(ProcessInfo { pid: p.pid as u32, name, created: p.created, cpu_time: p.user + p.kernel });
        }
        if p.next == 0 {
            return out;
        }
        at = unsafe { at.add(p.next as usize) };
    }
}

pub fn foreground_pid() -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
    pid
}

pub struct Process(Handle);

pub enum OpenError {
    Denied,
    /// Já fechou, ou o PID agora é de outro processo.
    Gone,
}

impl Process {
    pub fn open(pid: u32, created: u64) -> Result<Self, OpenError> {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION;
        let Some(handle) = Handle::new(unsafe { OpenProcess(access, 0, pid) }) else {
            let denied = unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
            return Err(if denied { OpenError::Denied } else { OpenError::Gone });
        };
        let mut t: [FILETIME; 4] = unsafe { zeroed() };
        let [c, e, k, u] = &mut t;
        let ok = unsafe { GetProcessTimes(handle.0, c, e, k, u) } != 0;
        if ok && ticks(t[0]) == created { Ok(Self(handle)) } else { Err(OpenError::Gone) }
    }

    pub fn affinity(&self) -> usize {
        affinity_of(self.0 .0).0
    }

    pub fn set_affinity(&self, mask: usize) -> bool {
        unsafe { SetProcessAffinityMask(self.0 .0, mask) != 0 }
    }

    pub fn priority(&self) -> u32 {
        unsafe { GetPriorityClass(self.0 .0) }
    }

    pub fn set_priority(&self, class: u32) -> bool {
        unsafe { SetPriorityClass(self.0 .0, class) != 0 }
    }
}

/// (máscara do processo, máscara do sistema)
fn affinity_of(handle: HANDLE) -> (usize, usize) {
    let (mut process, mut system) = (0, 0);
    unsafe { GetProcessAffinityMask(handle, &mut process, &mut system) };
    (process, system)
}

pub fn system_mask() -> usize {
    affinity_of(unsafe { GetCurrentProcess() }).1
}

/// Sem isto o próprio sentinela ficaria sem CPU justamente na hora de agir.
pub fn raise_own_priority() {
    unsafe { SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) };
}

pub fn attach_console() {
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// Garante uma única instância e recebe o pedido de parada.
pub struct Instance {
    stop: Handle,
    _mutex: Handle,
}

impl Instance {
    pub fn acquire() -> Option<Self> {
        // Fora da expressão: liberar memória antes de GetLastError poderia alterá-lo.
        let name = wide(INSTANCE_MUTEX);
        unsafe {
            let mutex = Handle::new(CreateMutexW(null(), 0, name.as_ptr()))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return None;
            }
            let stop = Handle::new(CreateEventW(null(), 0, 0, wide(STOP_EVENT).as_ptr()))?;
            Some(Self { stop, _mutex: mutex })
        }
    }

    /// Dorme até `timeout`; devolve `true` se pediram para parar.
    pub fn stop_requested(&self, timeout: Duration) -> bool {
        unsafe { WaitForSingleObject(self.stop.0, timeout.as_millis() as u32) == WAIT_OBJECT_0 }
    }
}

/// Pede à instância ativa que desfaça tudo e saia; espera ela terminar.
pub fn stop_running_instance() -> Result<(), &'static str> {
    let name = wide(STOP_EVENT);
    let open = || unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    let Some(event) = Handle::new(open()) else {
        return match unsafe { GetLastError() } {
            ERROR_FILE_NOT_FOUND => Err("o cpu-guard não está rodando"),
            _ => Err("sem permissão; execute como administrador"),
        };
    };
    unsafe { SetEvent(event.0) };
    drop(event);
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        if Handle::new(open()).is_none() {
            return Ok(());
        }
    }
    Err("o cpu-guard não respondeu em 10 segundos")
}
