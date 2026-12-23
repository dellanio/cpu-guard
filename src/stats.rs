//! Resumo por dia do que o sentinela fez, para mostrar se ele está ajudando.

use crate::policy::day_number;

const WEEK: i64 = 7;

/// Últimos sete dias, um registro por dia em que ele agiu.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stats {
    days: Vec<Day>,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Day {
    date: String,
    times: u32,
    processes: u32,
    /// Tempo com processos limitados.
    secs: f64,
    /// Soma da CPU no momento de cada ação.
    cpu_acting: f64,
    /// Soma de CPU x segundos enquanto havia processos limitados.
    cpu_held: f64,
}

impl Stats {
    pub fn decode(text: &str) -> Self {
        Self { days: text.lines().filter_map(Day::decode).collect() }
    }

    pub fn encode(&self) -> String {
        let line = |d: &Day| {
            format!("{} {} {} {} {} {}\n", d.date, d.times, d.processes, d.secs, d.cpu_acting, d.cpu_held)
        };
        self.days.iter().map(line).collect()
    }

    /// Começou a limitar, com a CPU em `cpu`%.
    pub fn acted(&mut self, today: &str, cpu: f64) {
        let day = self.day(today);
        day.times += 1;
        day.cpu_acting += cpu;
    }

    pub fn limited(&mut self, today: &str, processes: u32) {
        self.day(today).processes += processes;
    }

    /// Passaram `secs` segundos com processos limitados e a CPU em `cpu`%.
    pub fn held(&mut self, today: &str, secs: f64, cpu: f64) {
        let day = self.day(today);
        day.secs += secs;
        day.cpu_held += cpu * secs;
    }

    /// Texto curto para o ícone; o Windows aceita até 127 caracteres.
    pub fn tooltip(&self, today: &str, active: bool) -> String {
        let state = if active { "limitando agora" } else { "nada limitado agora" };
        let d = self.total(today, 1);
        if d.times == 0 {
            return format!("cpu-guard: {state}\nHoje: não precisou agir");
        }
        let after = d.cpu_after().map_or(String::new(), |c| format!(", {c:.0}% depois"));
        format!(
            "cpu-guard: {state}\nHoje: agiu {}, limitou {}\nCPU: {:.0}% ao agir{after}",
            plural(d.times, "vez", "vezes"),
            plural(d.processes, "processo", "processos"),
            d.cpu_before(),
        )
    }

    pub fn summary(&self, today: &str) -> String {
        format!(
            "Hoje\n{}\n\nÚltimos 7 dias\n{}",
            self.total(today, 1).describe(),
            self.total(today, WEEK).describe()
        )
    }

    fn day(&mut self, today: &str) -> &mut Day {
        // Só os antigos: um relógio atrasado por um instante não pode apagar os recentes.
        self.days.retain(|d| age(&d.date, today).is_some_and(|days| days < WEEK));
        let at = self.days.iter().position(|d| d.date == today).unwrap_or_else(|| {
            self.days.push(Day { date: today.to_string(), ..Day::default() });
            self.days.len() - 1
        });
        &mut self.days[at]
    }

    fn total(&self, today: &str, days: i64) -> Day {
        self.days.iter().filter(|d| age(&d.date, today).is_some_and(|a| (0..days).contains(&a))).fold(Day::default(), |t, d| Day {
            date: t.date,
            times: t.times + d.times,
            processes: t.processes + d.processes,
            secs: t.secs + d.secs,
            cpu_acting: t.cpu_acting + d.cpu_acting,
            cpu_held: t.cpu_held + d.cpu_held,
        })
    }
}

impl Day {
    fn decode(line: &str) -> Option<Self> {
        let mut f = line.split(' ');
        let date = f.next().filter(|d| day_number(d).is_some())?.to_string();
        let (times, processes) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?);
        let mut number = || f.next()?.parse().ok().filter(|v: &f64| v.is_finite());
        Some(Self { date, times, processes, secs: number()?, cpu_acting: number()?, cpu_held: number()? })
    }

    fn cpu_before(&self) -> f64 {
        self.cpu_acting / f64::from(self.times.max(1))
    }

    fn cpu_after(&self) -> Option<f64> {
        (self.secs > 0.0).then(|| self.cpu_held / self.secs)
    }

    fn describe(&self) -> String {
        if self.times == 0 {
            return "Não precisou agir.".into();
        }
        let after = self.cpu_after().map_or(String::new(), |c| format!(", {c:.0}% em média depois"));
        format!(
            "Agiu {} e limitou {}, por {}.\nCPU: {:.0}% ao agir{after}.",
            plural(self.times, "vez", "vezes"),
            plural(self.processes, "processo", "processos"),
            duration(self.secs),
            self.cpu_before(),
        )
    }
}

/// Dias entre `date` e `today`; negativo se `date` vier depois.
fn age(date: &str, today: &str) -> Option<i64> {
    Some(day_number(today)? - day_number(date)?)
}

fn plural(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn duration(secs: f64) -> String {
    match (secs / 60.0) as u64 {
        0 => "menos de 1 min".into(),
        m @ 1..=59 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um dia com 2 ações, 5 processos e 3 min 20 s de limitação.
    fn busy(stats: &mut Stats, today: &str) {
        stats.acted(today, 94.0);
        stats.limited(today, 3);
        stats.held(today, 50.0, 90.0);
        stats.acted(today, 98.0);
        stats.limited(today, 2);
        stats.held(today, 150.0, 78.0);
    }

    #[test]
    fn summary_shows_what_was_done_and_the_cpu_before_and_after() {
        let mut s = Stats::default();
        busy(&mut s, "2026-12-22");
        // Depois: (50 s a 90% + 150 s a 78%) / 200 s = 81%.
        assert_eq!(
            s.summary("2026-12-22"),
            "Hoje\nAgiu 2 vezes e limitou 5 processos, por 3 min.\nCPU: 96% ao agir, 81% em média depois.\n\n\
             Últimos 7 dias\nAgiu 2 vezes e limitou 5 processos, por 3 min.\nCPU: 96% ao agir, 81% em média depois."
        );
    }
    #[test]
    fn week_adds_up_the_days_and_forgets_the_ones_before_it() {
        let mut s = Stats::default();
        busy(&mut s, "2026-12-25"); // sai: 7 dias antes de 1º de janeiro
        busy(&mut s, "2026-12-26"); // fica: 6 dias antes
        busy(&mut s, "2027-01-01");
        let text = s.summary("2027-01-01");
        let (today, week) = text.split_once("\n\n").unwrap();
        assert!(today.contains("Agiu 2 vezes e limitou 5 processos"), "{today}");
        assert!(week.contains("Agiu 4 vezes e limitou 10 processos, por 6 min"), "{week}");
        assert!(!s.encode().contains("2026-12-25"), "{}", s.encode());
    }
    #[test]
    fn clock_set_back_for_a_moment_does_not_erase_the_newer_days() {
        let mut s = Stats::default();
        busy(&mut s, "2026-12-22");
        busy(&mut s, "2020-01-01");
        assert!(s.summary("2026-12-22").starts_with("Hoje\nAgiu 2 vezes"), "{}", s.summary("2026-12-22"));
    }
    #[test]
    fn quiet_day_says_there_was_no_need_to_act() {
        let mut s = Stats::default();
        busy(&mut s, "2026-12-21");
        assert!(s.summary("2026-12-22").starts_with("Hoje\nNão precisou agir.\n\n"), "{}", s.summary("2026-12-22"));
        assert_eq!(s.tooltip("2026-12-22", false), "cpu-guard: nada limitado agora\nHoje: não precisou agir");
    }
    #[test]
    fn singular_and_long_durations_read_well() {
        let mut s = Stats::default();
        s.acted("2026-12-22", 95.0);
        s.limited("2026-12-22", 1);
        s.held("2026-12-22", 20.0, 80.0);
        assert!(s.summary("2026-12-22").contains("Agiu 1 vez e limitou 1 processo, por menos de 1 min."));
        s.held("2026-12-22", 7500.0, 80.0);
        assert!(s.summary("2026-12-22").contains("por 2 h 5 min."));
    }
    #[test]
    fn tooltip_fits_the_windows_limit() {
        let mut s = Stats::default();
        for _ in 0..12_345 {
            s.acted("2026-12-22", 100.0);
            s.limited("2026-12-22", 9);
        }
        s.held("2026-12-22", 1.0, 100.0);
        let tip = s.tooltip("2026-12-22", true);
        assert_eq!(tip, "cpu-guard: limitando agora\nHoje: agiu 12345 vezes, limitou 111105 processos\nCPU: 100% ao agir, 100% depois");
        assert!(tip.encode_utf16().count() < 128);
    }
    #[test]
    fn stopped_right_after_acting_shows_no_average() {
        let mut s = Stats::default();
        s.acted("2026-12-22", 95.0);
        s.limited("2026-12-22", 1);
        assert!(s.summary("2026-12-22").contains("CPU: 95% ao agir.\n"), "{}", s.summary("2026-12-22"));
        assert!(s.tooltip("2026-12-22", true).ends_with("CPU: 95% ao agir"));
    }
    #[test]
    fn file_round_trips_and_survives_damage() {
        let mut s = Stats::default();
        busy(&mut s, "2026-12-21");
        busy(&mut s, "2026-12-22");
        assert!(!s.encode().is_empty());
        assert_eq!(Stats::decode(&s.encode()), s);
        assert_eq!(Stats::decode(&(s.encode() + "2026-12-23 quebrado\nlixo\n")), s);
        assert_eq!(Stats::decode("lixo"), Stats::default());
    }
}
