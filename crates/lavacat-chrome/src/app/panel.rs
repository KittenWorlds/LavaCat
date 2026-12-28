//! F12 is local diagnostics only. No URLs, script data or credentials.
use super::*;
use lavacat_paint::{Color, Command, Rect, TextGlyph};
use lavacat_text::{TextShaper, TextStyle};

fn pid(value: Option<u32>) -> String {
    value.map_or_else(|| "off".into(), |id| id.to_string())
}
impl BrowserApp {
    pub(super) fn draw_panel(&self, scene: &mut Scene, w: f32, h: f32) {
        let m = &self.metrics;
        let mut lines = vec![];
        if let Some(error) = &self.failure {
            lines.push("Page process    /    F5 to reload".to_owned());
            lines.push(
                error
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(100)
                    .collect(),
            );
        }
        if self.panel {
            lines.extend([
                format!(
                    "Tab {}    /    {} {}    /    {:?}",
                    self.tab.id, m.engine, m.version, m.mode
                ),
                format!(
                    "PID {}    Background {}    Inactive tabs {}",
                    pid(m.pid),
                    pid(m.background_pid),
                    m.background_tabs
                ),
                if m.isolated {
                    "OS sandbox    verified".into()
                } else {
                    "OS sandbox    unverified".into()
                },
                format!(
                    "Limit exits    RSS {}    CPU {}    Monitor {}",
                    m.resident_exits, m.cpu_exits, m.monitor_exits
                ),
                format!(
                    "{} nodes    {} KiB assets    {} KiB backup",
                    m.usage.dom_nodes,
                    m.usage.asset_bytes / 1024,
                    m.checkpoint_bytes / 1024
                ),
                format!(
                    "{} frames    {} KiB last frame    {} held",
                    m.frames,
                    m.frame_bytes / 1024,
                    m.usage.retained_frames
                ),
                format!(
                    "{} turns    {:.1} ms last reply    {} host calls",
                    m.turns,
                    m.elapsed.as_secs_f64() * 1000.,
                    m.host_requests
                ),
                format!(
                    "{} probes    {} failures    {} script errors",
                    m.probes, m.errors, m.script_errors
                ),
                format!(
                    "{} switches    {} rollbacks    {} recoveries",
                    m.switches, m.rollbacks, m.recoveries
                ),
                "F6 engine    F7 profile    F8 update    F12 hide".into(),
                "Ctrl+T new    Ctrl+Tab next    Ctrl+W close".into(),
            ]);
        }
        let width = (w - 24.).clamp(0., 385.);
        let x = w - width - 12.;
        let y = BAR_HEIGHT + 12.;
        let height = (lines.len() as f32 * 23. + 24.).min((h - y - 12.).max(0.));
        let accent = if self.failure.is_some() {
            Color::opaque(255, 179, 122)
        } else {
            Color::opaque(118, 227, 207)
        };
        scene.commands.push(Command::FillRect {
            rect: Rect {
                x,
                y,
                width,
                height,
            },
            color: Color::opaque(22, 32, 47),
        });
        scene.commands.push(Command::FillRect {
            rect: Rect {
                x,
                y,
                width,
                height: 3.,
            },
            color: accent,
        });
        for (i, line) in lines.iter().enumerate() {
            let baseline = y + 28. + i as f32 * 23.;
            if baseline > y + height - 4. {
                break;
            }
            let style = TextStyle {
                families: vec!["sans-serif".into()],
                size: 14.,
            };
            if let Ok(run) = self.shaper.shape(line, &style) {
                let glyphs = run
                    .glyphs
                    .iter()
                    .take_while(|g| g.x + 35. < width)
                    .map(|g| TextGlyph {
                        id: g.id,
                        x: x + 15. + g.x,
                        y: g.y,
                        font: g.font,
                    })
                    .collect();
                scene.commands.push(Command::DrawText {
                    glyphs,
                    baseline,
                    fonts: run.fonts,
                    size: style.size,
                    color: if i == 0 {
                        accent
                    } else if self.panel && i + 2 >= lines.len() {
                        Color::opaque(165, 196, 215)
                    } else {
                        Color::opaque(241, 246, 251)
                    },
                });
            }
        }
    }
}
