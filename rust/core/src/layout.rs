//! Onde fica a barra e o painel, em PIXELS FÍSICOS, a partir do monitor, da área de trabalho e da escala (DPI).
//! Função pura (sem janela): é onde mora a correção da barra que saía do lugar e ficava acima da barra de tarefas.
//! O app Node errava porque misturava DIP com pixel e só recalculava quando não havia posição salva.

use serde_json::{json, Value};

/// Tamanho lógico (igual ao `main.js`): a janela é exatamente a HUD.
pub const BAR_W: f64 = 316.0;
pub const BAR_H: f64 = 34.0;
pub const PANEL_W: f64 = 420.0;
pub const PANEL_H: f64 = 540.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub name: String,
    /// monitor inteiro
    pub rect: Rect,
    /// área de trabalho (monitor menos a barra de tarefas)
    pub work: Rect,
    pub scale: f64,
}

/// Posição salva em `config.barPosition`: `x`/`y` lógicos relativos ao canto do monitor `monitor`
/// (no monitor principal na origem é idêntico ao DIP que o app Node gravava).
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub x: f64,
    pub y: f64,
    pub monitor: Option<String>,
}

impl Saved {
    pub fn from_config(cfg: &Value) -> Option<Self> {
        let p = cfg.get("barPosition")?;
        Some(Self { x: p.get("x")?.as_f64()?, y: p.get("y")?.as_f64()?, monitor: p.get("monitor").and_then(Value::as_str).map(str::to_string) })
    }

    /// `bar` = onde a barra está agora (físico); vira lógico relativo ao monitor.
    pub fn from_bar(bar: Rect, mon: &MonitorInfo) -> Value {
        json!({
            "x": ((bar.x - mon.rect.x) as f64 / mon.scale).round() as i64,
            "y": ((bar.y - mon.rect.y) as f64 / mon.scale).round() as i64,
            "monitor": mon.name,
        })
    }
}

pub fn scaled(logical: f64, scale: f64) -> i32 {
    (logical * scale).round() as i32
}

pub fn bar_size(scale: f64) -> (i32, i32) {
    (scaled(BAR_W, scale), scaled(BAR_H, scale))
}

/// Lado da tela onde está a barra de tarefas, deduzido pela diferença entre monitor e área de trabalho.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taskbar {
    Bottom,
    Top,
    Left,
    Right,
    /// oculta automaticamente (ou não há): área de trabalho == monitor
    None,
}

pub fn taskbar_edge(mon: &MonitorInfo) -> Taskbar {
    let (m, w) = (mon.rect, mon.work);
    let (below, above, left, right) = (m.bottom() - w.bottom(), w.y - m.y, w.x - m.x, m.right() - w.right());
    let biggest = below.max(above).max(left).max(right);
    if biggest <= 0 {
        Taskbar::None
    } else if biggest == below {
        Taskbar::Bottom
    } else if biggest == above {
        Taskbar::Top
    } else if biggest == left {
        Taskbar::Left
    } else {
        Taskbar::Right
    }
}

/// Posição padrão: centralizada na faixa da barra de tarefas, a 8 px (lógicos) da borda esquerda.
pub fn default_bar(mon: &MonitorInfo) -> Rect {
    let (w, h) = bar_size(mon.scale);
    let (m, work) = (mon.rect, mon.work);
    let margin = scaled(8.0, mon.scale);
    let gap = scaled(4.0, mon.scale);
    let (x, y) = match taskbar_edge(mon) {
        Taskbar::Bottom => (m.x + margin, work.bottom() + ((m.bottom() - work.bottom() - h) / 2).max(0)),
        Taskbar::Top => (m.x + margin, m.y + ((work.y - m.y - h) / 2).max(0)),
        // barra lateral ou oculta: encosta no fundo da área útil
        Taskbar::Left | Taskbar::Right | Taskbar::None => (work.x + margin, work.bottom() - h - gap),
    };
    clamp(Rect::new(x, y, w, h), m)
}

/// Mantém a barra inteira dentro do monitor.
fn clamp(r: Rect, m: Rect) -> Rect {
    let x = r.x.min(m.right() - r.w).max(m.x);
    let y = r.y.min(m.bottom() - r.h).max(m.y);
    Rect::new(x, y, r.w, r.h)
}

/// Onde a barra deve estar agora. `primary` é o índice do monitor principal (o da barra de tarefas principal).
/// - Sem posição salva, ou salva em monitor que sumiu e fora de qualquer tela: padrão no principal.
/// - Salva ENCOSTADA na barra de tarefas (centro da barra dentro da faixa dela): continua ancorada na faixa ATUAL
///   (muda o DPI, a resolução, a altura ou o lado da barra de tarefas e ela acompanha, em vez de ficar acima).
/// - Salva solta (flutuando): respeita, só mantida dentro do monitor.
pub fn resolve_bar(saved: Option<&Saved>, monitors: &[MonitorInfo], primary: usize) -> Option<Rect> {
    let primary_mon = monitors.get(primary).or_else(|| monitors.first())?;
    let Some(s) = saved else { return Some(default_bar(primary_mon)) };
    let mon = s.monitor.as_deref().and_then(|n| monitors.iter().find(|m| m.name == n)).unwrap_or(primary_mon);
    let (w, h) = bar_size(mon.scale);
    let bar = Rect::new(mon.rect.x + scaled(s.x, mon.scale), mon.rect.y + scaled(s.y, mon.scale), w, h);
    // absurdo (longe de todos os monitores, ex.: coordenada de um monitor desligado): volta ao padrão
    let (cx, cy) = (bar.x + w / 2, bar.y + h / 2);
    if !monitors.iter().any(|m| m.rect.contains(cx, cy)) {
        return Some(default_bar(mon));
    }
    let snapped = match taskbar_edge(mon) {
        Taskbar::Bottom => cy >= mon.work.bottom(),
        Taskbar::Top => cy < mon.work.y,
        _ => false,
    };
    if snapped {
        let d = default_bar(mon);
        return Some(clamp(Rect::new(bar.x, d.y, w, h), mon.rect));
    }
    // flutuando sobre a área de trabalho: nunca por cima da barra de tarefas
    Some(clamp(bar, mon.work))
}

/// Painel acima da barra (ou abaixo, se não couber), sempre dentro da área de trabalho.
pub fn panel_rect(bar: Rect, work: Rect, scale: f64) -> Rect {
    let (w, h, gap) = (scaled(PANEL_W, scale), scaled(PANEL_H, scale), scaled(8.0, scale));
    let mut y = bar.y - h - gap;
    if y < work.y + gap {
        y = bar.bottom() + gap;
    }
    let x = bar.x.min(work.right() - w - gap).max(work.x + gap);
    // se nem abaixo couber (monitor pequeno), encosta no fundo
    Rect::new(x, y.min(work.bottom() - h).max(work.y), w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, rect: Rect, work: Rect, scale: f64) -> MonitorInfo {
        MonitorInfo { name: name.into(), rect, work, scale }
    }

    /// 1920x1080 a 100%, barra de tarefas de 48 px embaixo
    fn full_hd() -> MonitorInfo {
        mon("A", Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1032), 1.0)
    }

    #[test]
    fn padrao_centraliza_na_faixa_da_barra_de_tarefas() {
        let r = default_bar(&full_hd());
        assert_eq!((r.w, r.h), (316, 34));
        assert_eq!(r.y, 1032 + (48 - 34) / 2); // 1039: dentro da faixa, nunca acima dela
        assert_eq!(r.x, 8);
    }

    #[test]
    fn padrao_em_150_por_cento_nao_cresce_nem_sobe() {
        // 2880x1620 físicos (1920x1080 lógicos a 150%), barra de tarefas de 72 px físicos
        let m = mon("A", Rect::new(0, 0, 2880, 1620), Rect::new(0, 0, 2880, 1548), 1.5);
        let r = default_bar(&m);
        assert_eq!((r.w, r.h), (474, 51));
        assert!(r.y >= 1548 && r.bottom() <= 1620, "{r:?}");
        assert_eq!(r.y, 1548 + (72 - 51) / 2);
    }

    #[test]
    fn barra_de_tarefas_em_cima() {
        let m = mon("A", Rect::new(0, 0, 1920, 1080), Rect::new(0, 48, 1920, 1032), 1.0);
        assert_eq!(taskbar_edge(&m), Taskbar::Top);
        assert_eq!(default_bar(&m).y, (48 - 34) / 2);
    }

    #[test]
    fn barra_de_tarefas_oculta_ou_lateral_encosta_no_fundo() {
        let oculta = mon("A", Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1080), 1.0);
        assert_eq!(taskbar_edge(&oculta), Taskbar::None);
        assert_eq!(default_bar(&oculta).y, 1080 - 34 - 4);
        let esquerda = mon("A", Rect::new(0, 0, 1920, 1080), Rect::new(60, 0, 1860, 1080), 1.0);
        assert_eq!(taskbar_edge(&esquerda), Taskbar::Left);
        let r = default_bar(&esquerda);
        assert_eq!((r.x, r.y), (68, 1080 - 34 - 4)); // não invade a barra lateral
    }

    #[test]
    fn monitor_secundario_com_origem_negativa() {
        let m = mon("B", Rect::new(-1920, 0, 1920, 1080), Rect::new(-1920, 0, 1920, 1032), 1.0);
        let r = default_bar(&m);
        assert_eq!((r.x, r.y), (-1920 + 8, 1039));
    }

    #[test]
    fn sem_posicao_salva_usa_o_principal() {
        let b = mon("B", Rect::new(1920, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080), 1.0);
        let mons = [b, full_hd()];
        assert_eq!(resolve_bar(None, &mons, 1), Some(default_bar(&mons[1])));
        assert_eq!(resolve_bar(None, &[], 0), None);
    }

    /// O defeito do Node: posição salva na faixa de uma barra de tarefas de 40 px; depois a barra ficou de 48 px
    /// (ou o DPI mudou). A barra tem de continuar DENTRO da faixa nova, não acima dela.
    #[test]
    fn posicao_salva_encostada_reancora_quando_a_barra_de_tarefas_muda() {
        let antes = mon("A", Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1040), 1.0);
        let salvo = Saved { x: 300.0, y: Saved::from_bar(default_bar(&antes), &antes)["y"].as_f64().unwrap(), monitor: Some("A".into()) };
        assert_eq!(salvo.y, 1043.0); // 1040 + (40-34)/2
        let depois = full_hd(); // barra de tarefas cresceu para 48
        let r = resolve_bar(Some(&salvo), &[depois], 0).unwrap();
        assert_eq!(r.x, 300);
        assert_eq!(r.y, 1039);
        assert!(r.y >= 1032 && r.bottom() <= 1080);
    }

    #[test]
    fn posicao_salva_reancora_com_mudanca_de_dpi() {
        // salva a 100%, abre a 150%: x lógico preservado, y volta para dentro da faixa nova
        let salvo = Saved { x: 300.0, y: 1039.0, monitor: Some("A".into()) };
        let m150 = mon("A", Rect::new(0, 0, 2880, 1620), Rect::new(0, 0, 2880, 1548), 1.5);
        let r = resolve_bar(Some(&salvo), &[m150], 0).unwrap();
        assert_eq!((r.x, r.w, r.h), (450, 474, 51));
        assert!(r.y >= 1548 && r.bottom() <= 1620, "{r:?}");
    }

    #[test]
    fn posicao_flutuante_e_respeitada_mas_nao_vai_para_cima_da_barra_de_tarefas() {
        let m = full_hd();
        let solta = Saved { x: 500.0, y: 400.0, monitor: Some("A".into()) };
        assert_eq!(resolve_bar(Some(&solta), std::slice::from_ref(&m), 0), Some(Rect::new(500, 400, 316, 34)));
        // centro ainda acima da barra de tarefas mas a base invadindo: sobe para caber na área útil
        let quase = Saved { x: 500.0, y: 1010.0, monitor: None };
        let r = resolve_bar(Some(&quase), std::slice::from_ref(&m), 0).unwrap();
        assert_eq!(r.bottom(), 1032);
        // centro dentro da faixa da barra de tarefas = encostada: ancora no centro da faixa
        let encostada = Saved { x: 500.0, y: 1020.0, monitor: None };
        assert_eq!(resolve_bar(Some(&encostada), &[m], 0), Some(Rect::new(500, 1039, 316, 34)));
    }

    #[test]
    fn posicao_de_monitor_desligado_volta_ao_padrao() {
        let m = full_hd();
        let fantasma = Saved { x: 4000.0, y: 200.0, monitor: Some("Z".into()) };
        assert_eq!(resolve_bar(Some(&fantasma), std::slice::from_ref(&m), 0), Some(default_bar(&m)));
        // coordenada do Node para um monitor à esquerda que não existe mais
        let negativa = Saved { x: -1500.0, y: 300.0, monitor: None };
        assert_eq!(resolve_bar(Some(&negativa), std::slice::from_ref(&m), 0), Some(default_bar(&m)));
    }

    #[test]
    fn config_do_node_sem_monitor_vale_no_principal() {
        let cfg = json!({"barPosition": {"x": 12, "y": 1039}});
        let s = Saved::from_config(&cfg).unwrap();
        assert_eq!(s.monitor, None);
        assert_eq!(resolve_bar(Some(&s), &[full_hd()], 0), Some(Rect::new(12, 1039, 316, 34)));
        assert_eq!(Saved::from_config(&json!({"barPosition": null})), None);
        assert_eq!(Saved::from_config(&json!({"barPosition": {"x": "a"}})), None);
    }

    #[test]
    fn salvar_converte_para_logico_relativo_ao_monitor() {
        let m = mon("B", Rect::new(-1920, 0, 2880, 1620), Rect::new(-1920, 0, 2880, 1548), 1.5);
        let v = Saved::from_bar(Rect::new(-1920 + 450, 1560, 474, 51), &m);
        assert_eq!(v, json!({"x": 300, "y": 1040, "monitor": "B"}));
    }

    #[test]
    fn painel_sobe_da_barra_cabe_na_area_e_vira_para_baixo_se_nao_couber() {
        let m = full_hd();
        let bar = default_bar(&m);
        let p = panel_rect(bar, m.work, 1.0);
        assert_eq!((p.w, p.h), (420, 540));
        assert_eq!(p.y, bar.y - 540 - 8);
        assert_eq!(p.x, 8);
        // barra no canto direito: o painel não passa da borda
        let direita = panel_rect(Rect::new(1700, 1039, 316, 34), m.work, 1.0);
        assert_eq!(direita.right(), 1920 - 8);
        // barra no alto: não cabe acima, vai para baixo
        let alto = panel_rect(Rect::new(100, 10, 316, 34), m.work, 1.0);
        assert_eq!(alto.y, 10 + 34 + 8);
    }
}
