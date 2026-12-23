//! Roda o executável de verdade contra carga de verdade. Exige Windows.
#![cfg(windows)]

use std::fs;
use std::mem::zeroed;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetPriorityClass, GetProcessAffinityMask, GetProcessTimes, GetSystemTimes,
    OpenProcess, SetPriorityClass, HIGH_PRIORITY_CLASS, PROCESS_QUERY_LIMITED_INFORMATION,
};

const EXE: &str = env!("CARGO_BIN_EXE_cpu-guard");
const NORMAL: u32 = 0x20;
const BELOW_NORMAL: u32 = 0x4000;

// Só pode haver um sentinela por vez.
static SERIAL: Mutex<()> = Mutex::new(());

struct Lab {
    dir: PathBuf,
    children: Vec<Child>,
    _serial: MutexGuard<'static, ()>,
}

impl Lab {
    fn new(name: &str) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // Sem isto, a carga deixaria o próprio teste sem CPU.
        unsafe { SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) };
        let dir = std::env::temp_dir().join(format!("cpu-guard-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("cpu-guard")).unwrap();
        let lab = Lab { dir, children: vec![], _serial: serial };
        lab.config("");
        lab
    }
    /// O próprio teste fica protegido; senão entraria na trava e tudo o que ele abrisse
    /// depois já nasceria limitado, sem exercitar a chegada de um programa de fora.
    fn config(&self, text: &str) {
        let me = std::env::current_exe().unwrap();
        let me = me.file_name().unwrap().to_string_lossy();
        fs::write(self.dir.join("cpu-guard/config.txt"), format!("protegidos={me}\n{text}")).unwrap();
    }
    fn guard(&self) -> Child {
        Command::new(EXE).env("LOCALAPPDATA", &self.dir).spawn().unwrap()
    }
    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("cpu-guard/cpu-guard.log")).unwrap_or_default()
    }
    fn powershell(&mut self, script: &str) -> u32 {
        self.spawn("powershell", &["-NoProfile", "-Command", script])
    }
    fn spawn(&mut self, program: &str, args: &[&str]) -> u32 {
        // Prioridade explícita: sem isto, herdaria a do executor de testes.
        let child = Command::new(program).args(args).creation_flags(NORMAL).spawn().unwrap();
        self.children.push(child);
        self.children.last().unwrap().id()
    }
    /// Completa um processo em laço infinito por núcleo. Com mais que isso, o excedente
    /// caberia no núcleo reservado e o total ficaria abaixo do limite sem ele ser limitado.
    fn saturate(&mut self) -> Vec<u32> {
        let cores = std::thread::available_parallelism().unwrap().get();
        (self.children.len()..cores).map(|_| self.powershell("while($true){}")).collect()
    }
    fn wait(&self, what: &str, secs: u64, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed().as_secs() < secs, "esperando: {what}\nlog:\n{}", self.log());
            sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = Command::new(EXE).arg("parar").status();
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
        println!("--- log\n{}", self.log());
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn state(pid: u32) -> (usize, u32) {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        assert!(!h.is_null(), "processo {pid} não existe mais");
        let (mut mask, mut system) = (0, 0);
        GetProcessAffinityMask(h, &mut mask, &mut system);
        let priority = GetPriorityClass(h);
        CloseHandle(h);
        (mask, priority)
    }
}

fn ticks(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

fn cpu_time(pid: u32) -> Duration {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let (mut c, mut e, mut k, mut u) = (zeroed(), zeroed(), zeroed(), zeroed());
        assert!(GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0);
        CloseHandle(h);
        Duration::from_nanos((ticks(k) + ticks(u)) * 100)
    }
}

fn total_cpu(over: Duration) -> f64 {
    let read = || unsafe {
        let (mut i, mut k, mut u) = (zeroed(), zeroed(), zeroed());
        GetSystemTimes(&mut i, &mut k, &mut u);
        (ticks(i), ticks(k) + ticks(u))
    };
    let a = read();
    sleep(over);
    let b = read();
    (1.0 - (b.0 - a.0) as f64 / (b.1 - a.1) as f64) * 100.0
}

fn stop() {
    assert!(Command::new(EXE).arg("parar").status().unwrap().success());
}

#[test]
fn saturated_machine_is_brought_below_the_limit_and_then_restored() {
    let mut lab = Lab::new("full");
    let hogs = lab.saturate();
    let full = state(hogs[0]).0;
    let mut before = 0.0;
    lab.wait("carga saturar a máquina", 40, || {
        before = total_cpu(Duration::from_secs(3));
        before > 95.0
    });
    assert!(hogs.iter().all(|p| state(*p) == (full, NORMAL)), "{:x?}", state(hogs[0]));

    let started = Instant::now();
    let mut guard = lab.guard();
    lab.wait("todos limitados", 20, || {
        hogs.iter().all(|p| { let s = state(*p); s.0 != full && s.1 == BELOW_NORMAL })
    });
    let reaction = started.elapsed().as_secs_f64();
    let (used, start) = (cpu_time(guard.id()), Instant::now());
    let after = total_cpu(Duration::from_secs(10));
    let cost = (cpu_time(guard.id()) - used).as_secs_f64() / start.elapsed().as_secs_f64() * 100.0;
    println!("RESULTADO cpu antes={before:.0}% depois={after:.0}% reação={reaction:.1}s custo do sentinela={cost:.2}% de um núcleo");
    assert!(after < 90.0, "continuou em {after:.0}%");
    assert!(cost < 2.0, "sentinela pesado: {cost:.2}% de um núcleo");

    stop();
    assert!(guard.wait().unwrap().success());
    assert!(hogs.iter().all(|p| state(*p) == (full, NORMAL)));
}

#[test]
fn everything_is_released_when_the_load_ends() {
    let mut lab = Lab::new("calm");
    lab.config("segundos_para_liberar=1\nminutos_de_trava=0.15");
    let quiet = lab.powershell("$t=(Get-Date).AddSeconds(15); while((Get-Date) -lt $t){}; Start-Sleep 120");
    let full = state(quiet).0;
    let hogs = lab.saturate();
    let mut guard = lab.guard();
    lab.wait("limitar", 14, || state(quiet).0 != full);
    for c in lab.children.iter_mut().filter(|c| hogs.contains(&c.id())) {
        c.kill().unwrap();
    }
    // Primeiro volta a prioridade; os núcleos continuam reservados até a calma se prolongar.
    lab.wait("fim do pico", 15, || state(quiet).1 == NORMAL);
    assert_ne!(state(quiet).0, full, "a trava deveria durar mais que o pico");
    lab.wait("trava desligar sozinha", 40, || state(quiet) == (full, NORMAL));
    stop();
    guard.wait().unwrap();
    // data, ações, processos, segundos...
    let stats = fs::read_to_string(lab.dir.join("cpu-guard/estatisticas.txt")).unwrap();
    let day: Vec<f64> = stats.trim().split(' ').skip(1).map(|n| n.parse().unwrap()).collect();
    assert!(day[0] >= 1.0 && day[1] >= 1.0 && day[2] > 0.0, "{stats}");
}

#[test]
fn crash_is_undone_by_the_next_run() {
    let mut lab = Lab::new("crash");
    let hogs = lab.saturate();
    let full = state(hogs[0]).0;
    let mut guard = lab.guard();
    lab.wait("limitar", 20, || hogs.iter().all(|p| state(*p).0 != full));
    guard.kill().unwrap();
    guard.wait().unwrap();
    assert!(hogs.iter().all(|p| state(*p).0 != full), "deveriam continuar limitados após a queda");

    lab.config("somente_observar=sim");
    let mut guard = lab.guard();
    lab.wait("recuperar", 10, || hogs.iter().all(|p| state(*p) == (full, NORMAL)));
    stop();
    guard.wait().unwrap();
}

#[test]
fn child_born_during_the_intervention_is_restored_too() {
    let mut lab = Lab::new("child");
    let file = lab.dir.join("filho.txt");
    lab.powershell(&format!(
        "$t=(Get-Date).AddSeconds(15); while((Get-Date) -lt $t){{}}; \
         $p=Start-Process ping -ArgumentList '-n','300','127.0.0.1' -NoNewWindow -PassThru; \
         Set-Content -Path '{}' -Value $p.Id; while($true){{}}",
        file.display()
    ));
    let hogs = lab.saturate();
    let full = state(hogs[0]).0;
    let mut guard = lab.guard();
    let mut child = 0;
    lab.wait("filho nascer", 60, || {
        child = fs::read_to_string(&file).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        child != 0
    });
    assert_ne!(state(child).0, full, "o filho deveria ter nascido limitado");
    stop();
    guard.wait().unwrap();
    let result = state(child);
    let _ = Command::new("taskkill").args(["/F", "/PID", &child.to_string()]).status();
    assert_eq!(result, (full, NORMAL));
}

#[test]
fn observe_mode_changes_nothing() {
    let mut lab = Lab::new("observe");
    lab.config("somente_observar=sim");
    let hogs = lab.saturate();
    let full = state(hogs[0]).0;
    let mut guard = lab.guard();
    lab.wait("registrar", 20, || lab.log().contains("ligaria a trava"));
    assert!(hogs.iter().all(|p| state(*p) == (full, NORMAL)));
    stop();
    guard.wait().unwrap();
}

#[test]
fn only_one_instance_runs_and_stop_explains_itself() {
    let lab = Lab::new("instance");
    let run = |arg: &[&str]| Command::new(EXE).args(arg).env("LOCALAPPDATA", &lab.dir).output().unwrap();
    let idle = run(&["parar"]);
    let message = String::from_utf8_lossy(&idle.stderr).into_owned();
    assert!(!idle.status.success() && message.contains("não está rodando"), "{message}");

    let mut guard = lab.guard();
    lab.wait("iniciar", 10, || lab.log().contains("iniciado"));
    let mut second = lab.guard();
    lab.wait("segunda instância recusar", 5, || second.try_wait().unwrap().is_some_and(|s| !s.success()));
    assert!(guard.try_wait().unwrap().is_none(), "a primeira deveria continuar");
    stop();
    assert!(guard.wait().unwrap().success());
}

#[test]
fn whoever_arrives_after_the_lock_is_limited_too() {
    let mut lab = Lab::new("late");
    let hogs = lab.saturate();
    let full = state(hogs[0]).0;
    // Já aberto e quase sem consumo: entra na trava, mas não perde prioridade.
    let light = lab.spawn("ping", &["-n", "300", "127.0.0.1"]);
    let mut guard = lab.guard();
    lab.wait("trava ligar", 20, || state(light).0 != full);
    assert_eq!(state(light).1, NORMAL);

    let late: Vec<_> = hogs.iter().map(|_| lab.powershell("while($true){}")).collect();
    let arrived = Instant::now();
    lab.wait("recém-chegados entrarem", 10, || late.iter().all(|p| state(*p).0 != full));
    let delay = arrived.elapsed().as_secs_f64();
    sleep(Duration::from_secs(3));
    let total = total_cpu(Duration::from_secs(8));
    println!("RESULTADO dobro da carga={total:.0}% recém-chegados limitados em {delay:.1}s");
    assert!(total < 90.0, "os recém-chegados lotaram a CPU: {total:.0}%");
    stop();
    guard.wait().unwrap();
    assert!(late.iter().chain(&hogs).chain([&light]).all(|p| state(*p) == (full, NORMAL)));
}

#[test]
fn protected_program_opened_by_a_limited_one_is_not_limited() {
    let mut lab = Lab::new("vital");
    lab.config("protegidos=ping.exe");
    let file = lab.dir.join("filho.txt");
    let go = lab.dir.join("ja");
    let parent = lab.powershell(&format!(
        "while(-not (Test-Path '{}')){{}}; \
         $p=Start-Process ping -ArgumentList '-n','300','127.0.0.1' -NoNewWindow -PassThru; \
         Set-Content -Path '{}' -Value $p.Id; while($true){{}}",
        go.display(),
        file.display()
    ));
    let full = state(parent).0;
    lab.saturate();
    let mut guard = lab.guard();
    lab.wait("pai limitado", 30, || state(parent).0 != full);
    fs::write(&go, "").unwrap();
    let mut child = 0;
    lab.wait("filho nascer", 30, || {
        child = fs::read_to_string(&file).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        child != 0
    });
    let start = Instant::now();
    while state(child) != (full, NORMAL) && start.elapsed().as_secs() < 5 {
        sleep(Duration::from_millis(100));
    }
    let result = state(child);
    let _ = Command::new("taskkill").args(["/F", "/PID", &child.to_string()]).status();
    assert_eq!(result, (full, NORMAL));
    assert_ne!(state(parent).0, full, "o pai deveria continuar limitado");
    stop();
    guard.wait().unwrap();
}
