//! Liga as decisões (`policy`) ao Windows (`win`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::{self, Config};
use crate::journal::{Entry, Journal, BELOW_NORMAL};
use crate::policy::{self, Action, Governor, Limits, Usage};
use crate::stats::Stats;
use crate::tray::Tray;
use crate::win::{self, CpuTimes, Instance, OpenError, Process, ProcessInfo};

const TICK: Duration = Duration::from_secs(1);
const IDLE_PRIORITY: u32 = 0x40;

struct Log(PathBuf);

impl Log {
    fn write(&self, message: &str) {
        let now = win::local_time();
        if self.expired(&now).unwrap_or(false) {
            let _ = fs::rename(&self.0, self.0.with_extension("old.log"));
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.0) {
            let _ = writeln!(f, "{now} {message}");
        }
    }

    fn expired(&self, now: &str) -> std::io::Result<bool> {
        let file = fs::File::open(&self.0)?;
        let bytes = file.metadata()?.len();
        let mut first = String::new();
        BufReader::new(file).read_line(&mut first)?;
        Ok(policy::log_expired(&first, now, bytes))
    }
}

/// Fotografia dos processos; o consumo sai da diferença entre duas delas.
struct Snapshot {
    cpu_total: u64,
    processes: Vec<ProcessInfo>,
}

impl Snapshot {
    fn usage_since(&self, before: &Snapshot) -> Vec<Usage> {
        let elapsed = self.cpu_total.saturating_sub(before.cpu_total).max(1) as f64;
        let old: HashMap<_, _> = before.processes.iter().map(|p| ((p.pid, p.created), p.cpu_time)).collect();
        self.processes
            .iter()
            .map(|p| {
                // Processo novo: tudo o que ele consumiu foi neste intervalo.
                let start = old.get(&(p.pid, p.created)).copied().unwrap_or(0);
                let used = p.cpu_time.saturating_sub(start) as f64;
                Usage { pid: p.pid, name: p.name.clone(), cpu: used / elapsed * 100.0 }
            })
            .collect()
    }

    fn name_of(&self, pid: u32) -> Option<String> {
        self.processes.iter().find(|p| p.pid == pid).map(|p| p.name.to_lowercase())
    }
}

struct Sentinel {
    config: Config,
    log: Log,
    journal_path: PathBuf,
    system_mask: usize,
    /// Núcleos que continuam disponíveis para quem está na trava.
    mask: usize,
    /// Vazio (`since == 0`) quando a trava está desligada.
    journal: Journal,
    /// Processos já examinados desde que a trava ligou.
    seen: HashSet<(u32, u64)>,
    peak: bool,
    /// Já avisou no log que não consegue gravar o estado.
    save_failed: bool,
    stats: Stats,
    stats_path: PathBuf,
}

pub fn run(instance: &Instance, dir: &Path, force_observe: bool) {
    let log = Log(dir.join("cpu-guard.log"));
    let config_path = dir.join("config.txt");
    let text = fs::read_to_string(&config_path).unwrap_or_else(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            let _ = fs::write(&config_path, config::DEFAULT_TEXT);
        } else {
            log.write(&format!("não consegui ler a configuração ({e}); usando os padrões"));
        }
        String::new()
    });
    let (mut config, warnings) = config::parse(&text);
    config.observe |= force_observe;
    warnings.iter().for_each(|w| log.write(w));

    let system_mask = win::system_mask();
    let cores = system_mask.count_ones();
    let reserved = config
        .reserved
        .unwrap_or_else(|| policy::reserved_cores(cores, config.limit))
        .min(cores.saturating_sub(1));
    let release = policy::effective_release(config.release, cores, reserved);
    let mut governor = Governor::new(Limits {
        limit: config.limit,
        release,
        hot_secs: config.hot_secs,
        cool_secs: config.cool_secs,
        lock_secs: config.lock_secs,
    });

    let stats_path = dir.join("estatisticas.txt");
    let mut s = Sentinel {
        journal_path: dir.join("estado.txt"),
        system_mask,
        mask: policy::limited_mask(system_mask, reserved),
        journal: Journal::default(),
        seen: HashSet::new(),
        peak: false,
        save_failed: false,
        stats: Stats::decode(&fs::read_to_string(&stats_path).unwrap_or_default()),
        stats_path,
        config,
        log,
    };
    s.recover();
    s.log.write(&format!(
        "iniciado: {cores} núcleos, {reserved} para reservar, age em {}%, trava solta após {:.0} min de calma{}",
        s.config.limit,
        s.config.lock_secs / 60.0,
        if s.config.observe { ", somente observando" } else { "" }
    ));

    let tray = Tray::start();
    let mut buffer = Vec::new();
    let mut before: Option<Snapshot> = None;
    let mut last_cpu = win::cpu_times();
    let mut last_tick = Instant::now();

    while !instance.stop_requested(TICK) {
        // Teto no intervalo: voltar de suspensão não pode contar como minutos de carga.
        let dt = last_tick.elapsed().min(TICK * 2).as_secs_f64();
        last_tick = Instant::now();
        let cpu = win::cpu_times();
        let (Some(a), Some(b)) = (last_cpu, cpu) else {
            last_cpu = cpu;
            continue;
        };
        last_cpu = cpu;
        let total = busy_percent(a, b);
        let today = win::today();
        if s.locked() {
            s.stats.held(&today, dt, total);
        }

        // Com a trava desligada e a máquina tranquila, nem lista os processos.
        let current = (s.locked() || total >= release).then(|| Snapshot {
            cpu_total: b.total,
            processes: win::processes(&mut buffer),
        });
        let action = governor.step(total, dt);
        if let Some(now) = &current {
            if action == Action::Peak {
                let usage = before.as_ref().map(|old| now.usage_since(old)).unwrap_or_default();
                s.on_peak(total, now, &usage);
            } else if s.locked() {
                s.lock_newcomers(now);
            }
            s.favor_foreground(now);
        }
        match action {
            Action::Relax => s.relax(total),
            Action::Unlock => s.unlock("calma prolongada"),
            _ => {}
        }
        before = current;
        tray.show(s.stats.tooltip(&today, s.locked()), s.stats.summary(&today));
    }
    s.unlock("encerrando");
    s.log.write("encerrado");
}

fn busy_percent(a: CpuTimes, b: CpuTimes) -> f64 {
    let total = b.total.saturating_sub(a.total);
    let idle = b.idle.saturating_sub(a.idle);
    if total == 0 {
        return 0.0;
    }
    total.saturating_sub(idle) as f64 / total as f64 * 100.0
}

impl Sentinel {
    fn locked(&self) -> bool {
        self.journal.since != 0
    }

    /// Se a execução anterior caiu com a trava ligada, desfaz o que ela deixou.
    fn recover(&mut self) {
        let Ok(text) = fs::read_to_string(&self.journal_path) else { return };
        match Journal::decode(&text) {
            Some(journal) => {
                self.journal = journal;
                self.unlock("execução anterior interrompida");
            }
            None => {
                let _ = fs::remove_file(&self.journal_path);
            }
        }
    }

    fn on_peak(&mut self, total: f64, now: &Snapshot, usage: &[Usage]) {
        let first = !self.peak;
        self.peak = true;
        let who = policy::summary(usage, total, 6);
        if self.config.observe {
            if first {
                self.report(total, &format!("ligaria a trava. Quem usa: {who}"));
            }
            return;
        }

        let turning_on = !self.locked();
        if turning_on {
            self.journal = Journal { since: win::now(), mask: self.mask, entries: Vec::new() };
        }
        let (locked, denied) = self.lock_newcomers(now);
        let lowered = self.lower_priority(now, usage);

        let today = win::today();
        if first {
            self.stats.acted(&today, total);
        }
        self.stats.limited(&today, lowered);
        self.save_stats();
        if turning_on {
            self.report(total, &format!("trava ligada em {locked} processos. Quem usa: {who}"));
            if !denied.is_empty() {
                self.log.write(&format!("o Windows não deixa limitar: {}", denied.join(", ")));
            }
        } else if first {
            self.report(total, &format!("pico com a trava ligada. Quem usa: {who}"));
        }
    }

    /// Examina cada processo uma vez: tira os núcleos reservados de todos os que não são
    /// protegidos e devolve aos protegidos que nasceram limitados por herança.
    /// Devolve quantos entraram na trava e os nomes dos que o Windows não deixa mexer.
    fn lock_newcomers(&mut self, now: &Snapshot) -> (usize, Vec<String>) {
        let me = std::process::id();
        let alive: HashSet<_> = now.processes.iter().map(|p| (p.pid, p.created)).collect();
        let mut opened = Vec::new();
        let mut denied = Vec::new();
        for info in now.processes.iter().filter(|p| p.pid != me && !self.seen.contains(&(p.pid, p.created))) {
            let protected = self.config.protected.contains(&info.name.to_lowercase());
            // Um protegido que já existia antes da trava não herdou nada dela.
            if protected && info.created < self.journal.since {
                continue;
            }
            let process = match Process::open(info.pid, info.created) {
                Ok(process) => process,
                Err(OpenError::Denied) if !protected => {
                    denied.push(info.name.clone());
                    continue;
                }
                Err(_) => continue,
            };
            let current = (process.affinity(), process.priority());
            let inherited = self.journal.inherited(current.0, current.1, info.created, self.system_mask);
            let (affinity, priority) = inherited.unwrap_or(current);
            if protected {
                if inherited.is_some() {
                    process.set_affinity(affinity);
                    process.set_priority(priority);
                }
                continue;
            }
            let lowered = priority != current.1;
            opened.push((process, Entry { pid: info.pid, created: info.created, affinity, priority, lowered }));
        }

        if !opened.is_empty() {
            // Grava antes de alterar: uma queda a partir daqui ainda pode ser desfeita.
            let known = self.journal.entries.len();
            self.journal.entries.extend(opened.iter().map(|(_, e)| e.clone()));
            if !self.save_journal() {
                self.journal.entries.truncate(known);
                return (0, denied);
            }
            for (process, entry) in &opened {
                // Afinidade 0 = processo em vários grupos de núcleos; não dá para restringir assim.
                let wanted = entry.affinity & self.journal.mask;
                if wanted != 0 && process.affinity() != wanted {
                    process.set_affinity(wanted);
                }
            }
            if !self.peak {
                // Filho de um rebaixado que nasceu quando o pico já tinha acabado.
                self.restore_priority(|_| true);
            }
            self.journal.prune(&alive, self.system_mask);
        }
        self.seen = alive;
        denied.sort_unstable();
        denied.dedup();
        (opened.len(), denied)
    }

    /// Baixa a prioridade dos mais pesados, menos a janela em uso. Devolve quantos mudaram.
    fn lower_priority(&mut self, now: &Snapshot, usage: &[Usage]) -> u32 {
        let front = now.name_of(win::foreground_pid());
        let heavy: HashSet<_> =
            policy::pick_hogs(usage, self.config.min_share, &self.config.protected, front.as_deref())
                .iter()
                .map(|p| p.pid)
                .collect();
        let mut opened = Vec::new();
        for entry in self.journal.entries.iter_mut().filter(|e| !e.lowered && heavy.contains(&e.pid)) {
            let Ok(process) = Process::open(entry.pid, entry.created) else { continue };
            let priority = process.priority();
            if ![0, IDLE_PRIORITY, BELOW_NORMAL].contains(&priority) {
                entry.priority = priority;
                entry.lowered = true;
                opened.push(process);
            }
        }
        if opened.is_empty() || !self.save_journal() {
            return 0;
        }
        opened.iter().filter(|p| p.set_priority(BELOW_NORMAL)).count() as u32
    }

    /// Devolve a prioridade dos rebaixados escolhidos por `which`.
    fn restore_priority(&mut self, which: impl Fn(&Entry) -> bool) {
        for entry in self.journal.entries.iter_mut().filter(|e| e.lowered && which(e)) {
            entry.lowered = false;
            if let Ok(p) = Process::open(entry.pid, entry.created) {
                // Se outro programa já mudou a prioridade, a escolha dele fica.
                if p.priority() == BELOW_NORMAL {
                    p.set_priority(entry.priority);
                }
            }
        }
    }

    /// Quem passa para a frente recupera a prioridade na hora.
    fn favor_foreground(&mut self, now: &Snapshot) {
        if !self.journal.entries.iter().any(|e| e.lowered) {
            return;
        }
        let Some(front) = now.name_of(win::foreground_pid()) else { return };
        let same_program: HashSet<_> =
            now.processes.iter().filter(|p| p.name.to_lowercase() == front).map(|p| (p.pid, p.created)).collect();
        self.restore_priority(|e| same_program.contains(&(e.pid, e.created)));
    }

    /// Fim do pico: devolve as prioridades e mantém os núcleos reservados.
    fn relax(&mut self, total: f64) {
        self.peak = false;
        self.restore_priority(|_| true);
        if self.locked() {
            self.save_journal();
            self.report(total, "pico encerrado; a trava continua ligada");
        }
    }

    fn unlock(&mut self, reason: &str) {
        self.peak = false;
        if !self.locked() {
            return;
        }
        self.restore_priority(|_| true);
        self.seen.clear();
        let journal = std::mem::take(&mut self.journal);
        let mut restored = 0;
        for e in &journal.entries {
            if let Ok(p) = Process::open(e.pid, e.created) {
                // Só desfaz o que ainda é nosso; mudanças feitas por outros ficam.
                if p.affinity() == e.affinity & journal.mask {
                    p.set_affinity(e.affinity);
                }
                restored += 1;
            }
        }
        // Depois dos pais, os filhos que nasceram já limitados e ainda não foram vistos.
        for info in win::processes(&mut Vec::new()).iter().filter(|p| p.created >= journal.since) {
            if journal.entries.iter().any(|e| e.pid == info.pid && e.created == info.created) {
                continue;
            }
            let Ok(p) = Process::open(info.pid, info.created) else { continue };
            let current = (p.affinity(), p.priority());
            if let Some(original) = journal.inherited(current.0, current.1, info.created, self.system_mask) {
                if original != current {
                    p.set_affinity(original.0);
                    p.set_priority(original.1);
                    restored += 1;
                }
            }
        }
        let _ = fs::remove_file(&self.journal_path);
        self.save_stats();
        self.log.write(&format!("trava desligada, {restored} processos soltos ({reason})"));
    }

    fn save_journal(&mut self) -> bool {
        let saved = replace(&self.journal_path, &self.journal.encode());
        if !saved && !self.save_failed {
            self.log.write("não consegui gravar o estado; sem isso não limito nada");
        }
        self.save_failed = !saved;
        saved
    }

    fn save_stats(&self) {
        replace(&self.stats_path, &self.stats.encode());
    }

    fn report(&self, total: f64, message: &str) {
        self.log.write(&format!("CPU em {total:.0}%, RAM livre {} MB: {message}", win::free_ram_mb()));
    }
}

/// Troca o arquivo de uma vez: uma queda no meio não o deixa pela metade.
fn replace(path: &Path, text: &str) -> bool {
    let temp = path.with_extension("tmp");
    fs::write(&temp, text).and_then(|_| fs::rename(&temp, path)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_older_than_a_week_becomes_the_previous_one() {
        let dir = std::env::temp_dir().join(format!("cpu-guard-log-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (current, previous) = (dir.join("cpu-guard.log"), dir.join("cpu-guard.old.log"));
        fs::write(&current, "2026-01-01 10:00:00 antigo\n").unwrap();
        let log = Log(current.clone());
        log.write("primeira");
        log.write("segunda");
        let (new, old) = (fs::read_to_string(&current).unwrap(), fs::read_to_string(&previous).unwrap_or_default());
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(old, "2026-01-01 10:00:00 antigo\n");
        assert_eq!(new.lines().count(), 2, "{new}");
        assert!(new.contains("primeira") && new.contains("segunda"), "{new}");
    }
}
