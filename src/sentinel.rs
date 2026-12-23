//! Liga as decisões (`policy`) ao Windows (`win`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::{self, Config};
use crate::journal::{Entry, Journal, BELOW_NORMAL};
use crate::policy::{self, Action, Governor, Usage};
use crate::stats::Stats;
use crate::tray::Tray;
use crate::win::{self, CpuTimes, Instance, Process, ProcessInfo};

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
    /// Vazio (`since == 0`) quando não há intervenção em andamento.
    journal: Journal,
    /// Nomes dos processos com prioridade rebaixada, por PID.
    lowered: HashMap<u32, String>,
    /// PIDs já citados no log nesta intervenção.
    reported: HashSet<u32>,
    /// PIDs limitados nesta intervenção.
    limited: HashSet<u32>,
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
    let mut governor = Governor::new(config.limit, release, config.hot_secs, config.cool_secs);

    let stats_path = dir.join("estatisticas.txt");
    let mut s = Sentinel {
        journal_path: dir.join("estado.txt"),
        system_mask,
        journal: Journal::default(),
        lowered: HashMap::new(),
        reported: HashSet::new(),
        limited: HashSet::new(),
        stats: Stats::decode(&fs::read_to_string(&stats_path).unwrap_or_default()),
        stats_path,
        config,
        log,
    };
    s.recover();
    s.log.write(&format!(
        "iniciado: {cores} núcleos, {reserved} reservados, age em {}%, solta em {release:.0}%{}",
        s.config.limit,
        if s.config.observe { ", somente observando" } else { "" }
    ));

    let tray = Tray::start();
    let mask = policy::limited_mask(system_mask, reserved);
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
        if !s.limited.is_empty() {
            s.stats.held(&today, dt, total);
        }

        // Com a máquina tranquila, nem lista os processos.
        let current = (total >= release).then(|| Snapshot {
            cpu_total: b.total,
            processes: win::processes(&mut buffer),
        });
        match (governor.step(total, dt), &current, &before) {
            (Action::Throttle, Some(now), Some(old)) => s.throttle(total, now, &now.usage_since(old), mask),
            (Action::Release, ..) => s.release(&format!("CPU em {total:.0}%")),
            _ => {}
        }
        if let Some(now) = &current {
            s.favor_foreground(now);
        }
        before = current;
        tray.show(s.stats.tooltip(&today, !s.limited.is_empty()), s.stats.summary(&today));
    }
    s.release("encerrando");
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
    /// Se a execução anterior caiu no meio de uma intervenção, desfaz o que ela deixou.
    fn recover(&mut self) {
        let Ok(text) = fs::read_to_string(&self.journal_path) else { return };
        match Journal::decode(&text) {
            Some(journal) => {
                self.journal = journal;
                self.release("execução anterior interrompida");
            }
            None => {
                let _ = fs::remove_file(&self.journal_path);
            }
        }
    }

    fn throttle(&mut self, total: f64, now: &Snapshot, usage: &[Usage], mask: usize) {
        let foreground = now.name_of(win::foreground_pid());
        let me = std::process::id();
        let created: HashMap<_, _> = now.processes.iter().map(|p| (p.pid, p.created)).collect();
        let all: Vec<_> = policy::pick_hogs(usage, self.config.min_share, &self.config.protected, None)
            .into_iter()
            .filter(|p| p.pid != me)
            .collect();
        let (front, hogs): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|p| foreground.as_deref() == Some(p.name.to_lowercase().as_str()));

        if self.config.observe {
            let fresh: Vec<_> = hogs.iter().filter(|p| self.reported.insert(p.pid)).map(|p| label(p)).collect();
            if !fresh.is_empty() {
                self.report(total, "limitaria", &fresh);
            }
            return;
        }

        if self.journal.since == 0 {
            self.journal = Journal { since: win::now(), mask, entries: Vec::new() };
        }
        let changed = self.limit(&hogs, &created, true);
        if !changed.is_empty() {
            self.record(total, "limitou", &changed);
            return;
        }
        // Não sobrou ninguém em segundo plano: a janela em uso cede os núcleos
        // reservados, mas mantém a prioridade.
        let changed = self.limit(&front, &created, false);
        if !changed.is_empty() {
            self.record(total, "reservou núcleos da janela em uso", &changed);
        }
    }

    /// Conta cada processo uma vez por intervenção, mesmo que ele precise ser limitado de novo.
    fn record(&mut self, total: f64, verb: &str, changed: &[&Usage]) {
        let today = win::today();
        if self.limited.is_empty() {
            self.stats.acted(&today, total);
        }
        let fresh = changed.iter().filter(|p| self.limited.insert(p.pid)).count();
        self.stats.limited(&today, fresh as u32);
        self.save_stats();
        self.report(total, verb, &changed.iter().map(|p| label(p)).collect::<Vec<_>>());
    }

    fn limit<'a>(&mut self, targets: &[&'a Usage], created: &HashMap<u32, u64>, lower: bool) -> Vec<&'a Usage> {
        let mut opened = Vec::new();
        for &target in targets {
            let Some(&born) = created.get(&target.pid) else { continue };
            let Some(process) = Process::open(target.pid, born) else {
                if self.reported.insert(target.pid) {
                    self.log.write(&format!("sem permissão para limitar {}", label(target)));
                }
                continue;
            };
            let known = self.journal.entries.iter().find(|e| e.pid == target.pid && e.created == born);
            let entry = known.cloned().unwrap_or_else(|| {
                let (affinity, priority) = (process.affinity(), process.priority());
                let (affinity, priority) = self
                    .journal
                    .inherited(affinity, priority, born, self.system_mask)
                    .unwrap_or((affinity, priority));
                let entry = Entry { pid: target.pid, created: born, affinity, priority };
                self.journal.entries.push(entry.clone());
                entry
            });
            opened.push((target, process, entry));
        }
        // Grava antes de alterar: uma queda a partir daqui ainda pode ser desfeita.
        if !opened.is_empty() && !self.save_journal() {
            self.log.write("não consegui gravar o estado; nada foi limitado");
            return Vec::new();
        }

        let mut changed = Vec::new();
        for (target, process, entry) in opened {
            // Afinidade 0 = processo em vários grupos de núcleos; não dá para restringir assim.
            let wanted = entry.affinity & self.journal.mask;
            let mut any = wanted != 0 && process.affinity() != wanted && process.set_affinity(wanted);
            let priority = process.priority();
            if lower && ![0, IDLE_PRIORITY, BELOW_NORMAL].contains(&priority) && process.set_priority(BELOW_NORMAL) {
                self.lowered.insert(target.pid, target.name.to_lowercase());
                any = true;
            }
            if any {
                changed.push(target);
            }
        }
        changed
    }

    /// Quem passa para a frente recupera a prioridade na hora.
    fn favor_foreground(&mut self, now: &Snapshot) {
        if self.lowered.is_empty() {
            return;
        }
        let Some(front) = now.name_of(win::foreground_pid()) else { return };
        let pids: Vec<_> = self.lowered.iter().filter(|(_, n)| **n == front).map(|(p, _)| *p).collect();
        for pid in pids {
            self.lowered.remove(&pid);
            for e in self.journal.entries.iter().filter(|e| e.pid == pid) {
                if let Some(p) = Process::open(pid, e.created) {
                    p.set_priority(e.priority);
                }
            }
        }
    }

    fn release(&mut self, reason: &str) {
        self.reported.clear();
        self.lowered.clear();
        if self.journal.since == 0 {
            return;
        }
        let journal = std::mem::take(&mut self.journal);
        let mut restored = 0;
        for e in &journal.entries {
            if let Some(p) = Process::open(e.pid, e.created) {
                // Só desfaz o que ainda é nosso; mudanças feitas por outros ficam.
                if p.affinity() == e.affinity & journal.mask {
                    p.set_affinity(e.affinity);
                }
                if p.priority() == BELOW_NORMAL {
                    p.set_priority(e.priority);
                }
                restored += 1;
            }
        }
        // Depois dos pais, os filhos que nasceram já limitados.
        for info in win::processes(&mut Vec::new()).iter().filter(|p| p.created >= journal.since) {
            if journal.entries.iter().any(|e| e.pid == info.pid && e.created == info.created) {
                continue;
            }
            let Some(p) = Process::open(info.pid, info.created) else { continue };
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
        self.limited.clear();
        self.save_stats();
        self.log.write(&format!("soltou {restored} processos ({reason})"));
    }

    fn save_journal(&self) -> bool {
        replace(&self.journal_path, &self.journal.encode())
    }

    fn save_stats(&self) {
        replace(&self.stats_path, &self.stats.encode());
    }

    fn report(&self, total: f64, verb: &str, who: &[String]) {
        self.log.write(&format!(
            "CPU em {total:.0}%, RAM livre {} MB: {verb} {}",
            win::free_ram_mb(),
            who.join(", ")
        ));
    }
}

/// Troca o arquivo de uma vez: uma queda no meio não o deixa pela metade.
fn replace(path: &Path, text: &str) -> bool {
    let temp = path.with_extension("tmp");
    fs::write(&temp, text).and_then(|_| fs::rename(&temp, path)).is_ok()
}

fn label(p: &Usage) -> String {
    format!("{} (pid {}, {:.0}%)", p.name, p.pid, p.cpu)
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
