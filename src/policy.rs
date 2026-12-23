//! Decisões puras: quando agir, em quem e com quais núcleos. Nada aqui toca no Windows.

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Action {
    None,
    Throttle,
    Release,
}

/// Decide pelo total da máquina, exigindo que a condição se sustente.
pub struct Governor {
    limit: f64,
    release: f64,
    hot_secs: f64,
    cool_secs: f64,
    hot: f64,
    cool: f64,
    active: bool,
}

impl Governor {
    pub fn new(limit: f64, release: f64, hot_secs: f64, cool_secs: f64) -> Self {
        Self { limit, release, hot_secs, cool_secs, hot: 0.0, cool: 0.0, active: false }
    }

    pub fn step(&mut self, total: f64, dt: f64) -> Action {
        self.hot = if total >= self.limit { self.hot + dt } else { 0.0 };
        self.cool = if total < self.release { self.cool + dt } else { 0.0 };
        if self.hot >= self.hot_secs && total >= self.limit {
            self.hot = 0.0;
            self.active = true;
            return Action::Throttle;
        }
        if self.active && self.cool >= self.cool_secs && total < self.release {
            self.active = false;
            return Action::Release;
        }
        Action::None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub pid: u32,
    pub name: String,
    /// Percentual da máquina inteira.
    pub cpu: f64,
}

/// Processos que podem ser limitados, do mais pesado para o mais leve.
/// `protected` e `foreground` devem estar em minúsculas.
pub fn pick_hogs<'a>(
    all: &'a [Usage],
    min_share: f64,
    protected: &[String],
    foreground: Option<&str>,
) -> Vec<&'a Usage> {
    let mut hogs: Vec<_> = all
        .iter()
        .filter(|p| {
            let name = p.name.to_lowercase();
            p.cpu >= min_share && foreground != Some(name.as_str()) && !protected.contains(&name)
        })
        .collect();
    hogs.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    hogs
}

fn ceiling(cores: u32, reserved: u32) -> f64 {
    f64::from(cores - reserved) / f64::from(cores) * 100.0
}

/// Menor reserva que mantém os processos limitados 5 pontos abaixo do limite.
pub fn reserved_cores(cores: u32, limit: f64) -> u32 {
    let most = cores.saturating_sub(1);
    (0..most).find(|r| ceiling(cores, *r) <= limit - 5.0).unwrap_or(most)
}

/// Retira os `reserved` núcleos mais baixos, onde o Windows concentra as interrupções.
pub fn limited_mask(system: usize, reserved: u32) -> usize {
    (0..reserved).fold(system, |mask, _| mask & mask.wrapping_sub(1))
}

/// O ponto de soltura precisa ficar abaixo do que os processos limitados conseguem
/// atingir; senão o sentinela soltaria com a carga ainda no máximo e ficaria oscilando.
pub fn effective_release(configured: f64, cores: u32, reserved: u32) -> f64 {
    if reserved == 0 {
        return configured;
    }
    configured.min(ceiling(cores, reserved) - 10.0).max(5.0)
}

/// Conta os dias desde 1970 a partir de um texto que começa com `AAAA-MM-DD`.
pub fn day_number(date: &str) -> Option<i64> {
    let mut parts = date.get(..10)?.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Ano começando em março: o dia bissexto fica no fim.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    Some(365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 719_469)
}

const LOG_DAYS: i64 = 7;
const MAX_LOG_BYTES: u64 = 20_000_000;

/// O log cobre uma semana; o tamanho é só uma trava contra crescimento anormal.
pub fn log_expired(first_line: &str, today: &str, bytes: u64) -> bool {
    let age = day_number(today).zip(day_number(first_line)).map(|(now, start)| now - start);
    bytes > MAX_LOG_BYTES || age.is_some_and(|days| days >= LOG_DAYS)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn gov() -> Governor { Governor::new(90.0, 70.0, 2.0, 10.0) }
    fn u(pid: u32, name: &str, cpu: f64) -> Usage { Usage { pid, name: name.into(), cpu } }

    #[test]
    fn short_spike_is_ignored() {
        let mut g = gov();
        assert_eq!(g.step(100.0, 1.0), Action::None);
        assert_eq!(g.step(50.0, 1.0), Action::None);
        assert_eq!(g.step(100.0, 1.0), Action::None);
        assert_eq!(g.step(100.0, 1.0), Action::Throttle);
    }
    #[test]
    fn throttles_again_while_still_hot() {
        let mut g = gov();
        let a: Vec<_> = (0..4).map(|_| g.step(95.0, 1.0)).collect();
        assert_eq!(a, [Action::None, Action::Throttle, Action::None, Action::Throttle]);
    }
    #[test]
    fn releases_only_after_sustained_calm() {
        let mut g = gov();
        g.step(95.0, 2.0);
        for _ in 0..9 { assert_eq!(g.step(60.0, 1.0), Action::None); }
        assert_eq!(g.step(80.0, 1.0), Action::None); // zona morta zera a contagem
        for _ in 0..9 { assert_eq!(g.step(60.0, 1.0), Action::None); }
        assert_eq!(g.step(60.0, 1.0), Action::Release);
        assert_eq!(g.step(60.0, 20.0), Action::None);
    }
    #[test]
    fn hogs_come_heaviest_first_and_small_ones_are_left_alone() {
        let all = [u(1, "a.exe", 5.0), u(2, "b.exe", 40.0), u(3, "c.exe", 0.3)];
        let pids: Vec<_> = pick_hogs(&all, 1.0, &[], None).iter().map(|p| p.pid).collect();
        assert_eq!(pids, [2, 1]);
    }
    #[test]
    fn protected_and_foreground_apps_are_never_hogs() {
        let all = [u(1, "Explorer.EXE", 50.0), u(2, "Chrome.exe", 30.0), u(3, "node.exe", 20.0)];
        let pids: Vec<_> = pick_hogs(&all, 1.0, &["explorer.exe".into()], Some("chrome.exe")).iter().map(|p| p.pid).collect();
        assert_eq!(pids, [3]);
    }
    #[test]
    fn enough_cores_are_reserved_to_stay_below_the_limit() {
        for (cores, expected) in [(1, 0), (2, 1), (4, 1), (8, 2), (12, 2), (16, 3), (32, 5)] {
            assert_eq!(reserved_cores(cores, 90.0), expected, "{cores} núcleos");
        }
    }
    #[test]
    fn at_least_one_core_always_remains_usable() {
        assert_eq!(reserved_cores(4, 10.0), 3);
    }
    #[test]
    fn mask_frees_the_lowest_available_cores() {
        assert_eq!(limited_mask(0xFF, 2), 0xFC);
        assert_eq!(limited_mask(0b1011_0110, 2), 0b1011_0000);
    }
    #[test]
    fn release_point_sits_below_what_capped_processes_can_reach() {
        assert_eq!(effective_release(70.0, 16, 3), 70.0);
        assert_eq!(effective_release(70.0, 4, 1), 65.0);
        assert_eq!(effective_release(70.0, 2, 1), 40.0);
        assert_eq!(effective_release(70.0, 1, 0), 70.0);
    }
    #[test]
    fn days_are_counted_across_months_and_leap_years() {
        assert_eq!(day_number("1970-01-01"), Some(0));
        assert_eq!(day_number("2026-12-22 16:28:28 iniciado"), Some(20_809));
        let gap = |a, b| day_number(b).unwrap() - day_number(a).unwrap();
        assert_eq!(gap("2026-12-31", "2027-01-01"), 1);
        assert_eq!(gap("2028-02-28", "2028-03-01"), 2);
        assert_eq!(gap("2027-02-28", "2027-03-01"), 1);
        for bad in ["", "lixo", "2026-12", "2026-13-01", "2026-00-10", "ação ção ção"] {
            assert_eq!(day_number(bad), None, "{bad}");
        }
    }
    #[test]
    fn log_is_replaced_after_seven_days_or_when_it_grows_out_of_control() {
        let first = "2026-12-22 16:28:28 iniciado";
        assert!(!log_expired(first, "2026-12-22 23:00:00", 5_000_000));
        assert!(!log_expired(first, "2026-12-28 23:59:59", 5_000_000));
        assert!(log_expired(first, "2026-12-29 00:00:00", 10));
        assert!(log_expired(first, "2026-12-22 23:00:00", 20_000_001));
        assert!(!log_expired("linha sem data", "2026-12-29 00:00:00", 10));
    }
}
