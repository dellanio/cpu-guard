//! Estado original dos processos alterados, para desfazer tudo mesmo se o sentinela cair.

use std::collections::HashSet;

pub const NORMAL: u32 = 0x20;
pub const BELOW_NORMAL: u32 = 0x4000;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub pid: u32,
    /// Hora de criação: distingue o processo de outro que reutilize o mesmo PID.
    pub created: u64,
    pub affinity: usize,
    pub priority: u32,
    /// Está com a prioridade rebaixada por nós.
    pub lowered: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Journal {
    /// Início da intervenção (FILETIME).
    pub since: u64,
    /// Núcleos permitidos aos processos limitados.
    pub mask: usize,
    pub entries: Vec<Entry>,
}

impl Journal {
    pub fn encode(&self) -> String {
        let mut out = format!("cpu-guard {} {}\n", self.since, self.mask);
        for e in &self.entries {
            out += &format!("{} {} {} {} {}\n", e.pid, e.created, e.affinity, e.priority, u8::from(e.lowered));
        }
        out
    }

    pub fn decode(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let mut header = lines.next()?.strip_prefix("cpu-guard ")?.split(' ');
        let since = header.next()?.parse().ok()?;
        let mask = header.next()?.parse().ok()?;
        let entries = lines
            .filter_map(|line| {
                let mut f = line.split(' ');
                Some(Entry {
                    pid: f.next()?.parse().ok()?,
                    created: f.next()?.parse().ok()?,
                    affinity: f.next()?.parse().ok()?,
                    priority: f.next()?.parse().ok()?,
                    // A versão anterior não gravava este campo e só registrava rebaixados.
                    lowered: f.next() != Some("0"),
                })
            })
            .collect();
        Some(Self { since, mask, entries })
    }

    /// Esquece processos que já fecharam. Os de afinidade própria ficam, porque os
    /// filhos deles ainda podem depender dela em `inherited`.
    pub fn prune(&mut self, alive: &HashSet<(u32, u64)>, system: usize) {
        self.entries.retain(|e| alive.contains(&(e.pid, e.created)) || e.affinity != system);
    }

    /// No Windows, filhos herdam afinidade e prioridade baixa. Se o processo nasceu
    /// durante a intervenção com a nossa máscara, devolve o estado que ele teria sem ela.
    pub fn inherited(
        &self,
        affinity: usize,
        priority: u32,
        created: u64,
        system: usize,
    ) -> Option<(usize, u32)> {
        if created < self.since {
            return None;
        }
        let original = if affinity == self.mask {
            system
        } else {
            self.entries
                .iter()
                .map(|e| e.affinity)
                .find(|a| *a & self.mask != *a && *a & self.mask == affinity)?
        };
        Some((original, if priority == BELOW_NORMAL { NORMAL } else { priority }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Journal {
        Journal { since: 134_000_000_000_000_000, mask: 0xFC, entries: vec![
            Entry { pid: 10, created: 133_999_999_999_999_999, affinity: 0xFF, priority: 0x20, lowered: true },
            Entry { pid: 11, created: 5, affinity: 0x0F, priority: 0x40, lowered: false },
        ] }
    }
    #[test]
    fn round_trips() { assert_eq!(Journal::decode(&sample().encode()), Some(sample())); }
    #[test]
    fn garbage_is_rejected() {
        assert_eq!(Journal::decode(""), None);
        assert_eq!(Journal::decode("lixo aqui"), None);
    }
    #[test]
    fn valid_entries_survive_a_damaged_line() {
        let text = sample().encode() + "12 quebrado\n";
        assert_eq!(Journal::decode(&text), Some(sample()));
    }

    #[test]
    fn child_born_limited_gets_its_parents_original_state() {
        let mut j = sample();
        j.since = 100;
        // máscara cheia herdada
        assert_eq!(j.inherited(0xFC, 0x4000, 150, 0xFF), Some((0xFF, 0x20)));
        // o pai já tinha afinidade própria (0x0F), limitada para 0x0C
        assert_eq!(j.inherited(0x0C, 0x20, 150, 0xFF), Some((0x0F, 0x20)));
        // prioridade diferente da que aplicamos é escolha do próprio processo
        assert_eq!(j.inherited(0xFC, 0x40, 150, 0xFF), Some((0xFF, 0x40)));
    }
    #[test]
    fn unrelated_processes_are_not_treated_as_children() {
        let mut j = sample();
        j.since = 100;
        assert_eq!(j.inherited(0xFC, 0x4000, 99, 0xFF), None); // nasceu antes
        assert_eq!(j.inherited(0xF0, 0x4000, 150, 0xFF), None); // máscara dele mesmo
    }

    #[test]
    fn state_left_by_the_previous_version_is_still_understood() {
        let j = Journal::decode("cpu-guard 100 252\n10 50 255 32\n").unwrap();
        assert_eq!(j.entries, [Entry { pid: 10, created: 50, affinity: 0xFF, priority: 0x20, lowered: true }]);
    }
    #[test]
    fn closed_processes_are_forgotten_unless_children_may_need_them() {
        let mut j = sample();
        j.prune(&HashSet::new(), 0xFF);
        assert_eq!(j.entries.iter().map(|e| e.pid).collect::<Vec<_>>(), [11]); // 0x0F: afinidade própria
        let mut j = sample();
        j.prune(&HashSet::from([(10, 133_999_999_999_999_999)]), 0xFF);
        assert_eq!(j.entries.len(), 2);
    }
}
