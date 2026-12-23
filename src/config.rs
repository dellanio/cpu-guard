//! Configuração em texto simples `chave=valor`.

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub limit: f64,
    pub release: f64,
    pub hot_secs: f64,
    pub cool_secs: f64,
    pub lock_secs: f64,
    pub min_share: f64,
    /// `None` = calculado a partir do limite.
    pub reserved: Option<u32>,
    pub observe: bool,
    pub protected: Vec<String>,
}

/// Essenciais para o Windows responder. O terminal está aqui, mas o que ele inicia não.
const ALWAYS_PROTECTED: &[&str] = &[
    "system", "registry", "memory compression", "secure system", "smss.exe", "csrss.exe",
    "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "lsaiso.exe", "svchost.exe",
    "dwm.exe", "fontdrvhost.exe", "audiodg.exe", "explorer.exe", "sihost.exe", "ctfmon.exe",
    "taskhostw.exe", "startmenuexperiencehost.exe", "shellexperiencehost.exe", "searchhost.exe",
    "textinputhost.exe", "applicationframehost.exe", "logonui.exe", "consent.exe", "taskmgr.exe",
    "windowsterminal.exe", "openconsole.exe", "conhost.exe",
];

pub const DEFAULT_TEXT: &str = "\
# cpu-guard - reinicie o sentinela depois de alterar.

# CPU total (%) a partir da qual ele age.
limite=90
# Segundos seguidos acima do limite antes de agir.
segundos_para_agir=2
# CPU total (%) abaixo da qual ele considera que o pico passou.
liberar=70
# Segundos seguidos de calma antes de devolver a prioridade dos processos pesados.
segundos_para_liberar=10
# Minutos de calma antes de devolver os nucleos reservados.
minutos_de_trava=10
# So perde prioridade quem usa pelo menos isto (% da maquina inteira).
consumo_minimo=1
# Nucleos reservados para o Windows durante a trava: auto ou um numero.
nucleos_reservados=auto
# sim = so registra o que faria, sem mexer em nada.
somente_observar=nao
# Opcional: programas que nunca devem ser limitados. Ex.: obs64.exe, vlc.exe
# Os essenciais do Windows ja estao protegidos.
protegidos=
";

fn defaults() -> Config {
    Config {
        limit: 90.0,
        release: 70.0,
        hot_secs: 2.0,
        cool_secs: 10.0,
        lock_secs: 600.0,
        min_share: 1.0,
        reserved: None,
        observe: false,
        protected: ALWAYS_PROTECTED.iter().map(|s| s.to_string()).collect(),
    }
}

/// Devolve a configuração e os avisos sobre linhas ignoradas.
pub fn parse(text: &str) -> (Config, Vec<String>) {
    let mut c = defaults();
    let mut warnings = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.split_once('=').and_then(|(k, v)| apply(&mut c, k.trim(), v.trim())).is_none() {
            warnings.push(format!("linha ignorada na configuração: {line}"));
        }
    }
    if c.release >= c.limit {
        c.release = c.limit - 20.0;
        warnings.push(format!("'liberar' precisa ser menor que 'limite'; usando {}", c.release));
    }
    (c, warnings)
}

fn apply(c: &mut Config, key: &str, value: &str) -> Option<()> {
    let number = |min: f64, max: f64| value.parse().ok().filter(|v| (min..=max).contains(v));
    match key {
        "limite" => c.limit = number(30.0, 99.0)?,
        "liberar" => c.release = number(5.0, 95.0)?,
        "segundos_para_agir" => c.hot_secs = number(1.0, 60.0)?,
        "segundos_para_liberar" => c.cool_secs = number(1.0, 600.0)?,
        "minutos_de_trava" => {
            let minutes: f64 = value.replace(',', ".").parse().ok()?;
            c.lock_secs = (0.0..=1440.0).contains(&minutes).then_some(minutes * 60.0)?;
        }
        "consumo_minimo" => c.min_share = number(0.1, 50.0)?,
        "nucleos_reservados" if value == "auto" => c.reserved = None,
        "nucleos_reservados" => c.reserved = Some(value.parse().ok()?),
        "somente_observar" => {
            c.observe = match value.to_lowercase().as_str() {
                "sim" => true,
                "nao" | "não" => false,
                _ => return None,
            }
        }
        "protegidos" => c.protected.extend(
            value.split(',').map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()),
        ),
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_file_matches_builtin_defaults() {
        let (c, w) = parse(DEFAULT_TEXT);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(c, parse("").0);
        assert_eq!((c.limit, c.release, c.observe, c.reserved), (90.0, 70.0, false, None));
        assert!(!DEFAULT_TEXT.is_empty());
    }
    #[test]
    fn values_are_read() {
        let (c, w) = parse("# nota\nlimite = 80\r\nliberar=60\nsegundos_para_agir=3\nsegundos_para_liberar=5\nconsumo_minimo=2\nnucleos_reservados=4\nsomente_observar=sim\n");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((c.limit, c.release, c.hot_secs, c.cool_secs, c.min_share, c.reserved, c.observe), (80.0, 60.0, 3.0, 5.0, 2.0, Some(4), true));
    }
    #[test]
    fn file_saved_by_notepad_with_bom_is_read() {
        let (c, w) = parse("\u{feff}limite=80");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(c.limit, 80.0);
    }
    #[test]
    fn user_protected_names_extend_the_system_ones() {
        let (c, _) = parse("protegidos=OBS64.exe, vlc.exe");
        for n in ["obs64.exe", "vlc.exe", "explorer.exe", "dwm.exe", "windowsterminal.exe"] {
            assert!(c.protected.iter().any(|p| p == n), "{n}");
        }
    }
    #[test]
    fn bad_values_keep_defaults_and_warn() {
        let (c, w) = parse("limite=abc\nlimite=500\nlimite=NaN\nxyz=1\nsem_igual\nsomente_observar=talvez");
        assert_eq!(c, parse("").0);
        assert_eq!(w.len(), 6);
    }
    #[test]
    fn release_must_stay_below_limit() {
        let (c, w) = parse("limite=60\nliberar=80");
        assert_eq!((c.limit, c.release), (60.0, 40.0));
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn lock_time_is_read_in_minutes() {
        assert_eq!(parse("").0.lock_secs, 600.0);
        assert_eq!(parse("minutos_de_trava=2,5").0.lock_secs, 150.0);
        assert_eq!(parse("minutos_de_trava=0.05").0.lock_secs, 3.0);
        assert!(DEFAULT_TEXT.contains("minutos_de_trava=10"));
    }
}
