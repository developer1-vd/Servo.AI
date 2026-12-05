//! Servo's window: a position dial like the one on a servo — the needle (horn)
//! swings to the detent of the selected backend, hunts while working, and
//! locks green when done.

use crate::accounts;
use crate::agent::{self, Backend, Event, ALL};
use crate::config::Config;
use crate::patch::{self, Edit};
use anyhow::Result;
use eframe::egui::{self, Color32, Stroke};
use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

const BG: Color32 = Color32::from_rgb(17, 19, 23);
const PANEL: Color32 = Color32::from_rgb(27, 30, 36);
const STEEL: Color32 = Color32::from_rgb(120, 128, 142);
const ORANGE: Color32 = Color32::from_rgb(255, 140, 40);
const GREEN: Color32 = Color32::from_rgb(80, 220, 130);
const RED: Color32 = Color32::from_rgb(240, 90, 90);

/// 270° sweep from lower-left, over the top, to lower-right (screen coords, y down).
const START: f32 = 135.0 * PI / 180.0;
const SWEEP: f32 = 270.0 * PI / 180.0;

pub fn detent_angle(i: usize) -> f32 {
    START + SWEEP * i as f32 / (ALL.len() - 1) as f32
}

#[derive(Clone, PartialEq)]
enum Status {
    Idle,
    Working,
    Done,
    Error(String),
}

pub struct ServoApp {
    cfg: Config,
    project: String,
    task: String,
    backend: Backend,
    needle: f32,
    lines: Vec<String>,
    rx: Option<Receiver<Event>>,
    cancel: Arc<AtomicBool>,
    proposal: Option<Vec<Edit>>,
    status: Status,
    show_accounts: bool,
    accounts: Vec<(&'static accounts::Spec, accounts::Status)>,
    last_scan: f64,
}

impl ServoApp {
    pub fn new(cfg: Config, project: PathBuf, backend: Backend) -> Self {
        Self {
            cfg,
            project: project.display().to_string(),
            task: String::new(),
            backend,
            needle: detent_angle(ALL.iter().position(|b| *b == backend).unwrap_or(0)),
            lines: Vec::new(),
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            proposal: None,
            status: Status::Idle,
            show_accounts: false,
            accounts: accounts::detect_all(),
            last_scan: 0.0,
        }
    }

    fn running(&self) -> bool {
        self.rx.is_some()
    }

    fn start(&mut self, ctx: &egui::Context) {
        let task = self.task.trim().to_string();
        let project = PathBuf::from(self.project.trim());
        if task.is_empty() || self.running() {
            return;
        }
        if !project.is_dir() {
            self.status = Status::Error(format!("not a folder: {}", project.display()));
            return;
        }
        self.lines
            .push(format!(">> [{}] {task}", self.backend.label()));
        self.proposal = None;
        self.status = Status::Working;
        self.cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let (cfg, backend, cancel, ctx) = (
            self.cfg.clone(),
            self.backend,
            self.cancel.clone(),
            ctx.clone(),
        );
        std::thread::spawn(move || {
            // wake the UI on every event by wrapping the sender
            let (itx, irx) = channel();
            let fwd = std::thread::spawn(move || {
                for e in irx {
                    let done = matches!(e, Event::Done(_));
                    let _ = tx.send(e);
                    ctx.request_repaint();
                    if done {
                        break;
                    }
                }
            });
            agent::run(backend, &cfg, &project, &task, cancel, itx);
            let _ = fwd.join();
        });
        self.task.clear();
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        while let Ok(e) = rx.try_recv() {
            match e {
                Event::Line(l) => self.lines.push(l),
                Event::Proposal(p) => self.proposal = Some(p),
                Event::Done(r) => {
                    self.rx = None;
                    self.status = match r {
                        Ok(()) => Status::Done,
                        Err(e) if e == "stopped" => Status::Idle,
                        Err(e) => Status::Error(e),
                    };
                    if let Status::Error(e) = &self.status {
                        self.lines.push(format!("!! {e}"));
                    }
                    break;
                }
            }
        }
    }

    fn accounts_panel(&mut self, ui: &mut egui::Ui, now: f64) {
        if now - self.last_scan > 1.0 {
            self.accounts = accounts::detect_all(); // pick up a login finished in the terminal
            self.last_scan = now;
        }
        ui.label(
            egui::RichText::new(
                "Accounts stay in each vendor's own tool. Servo only detects them — it never reads or stores your tokens.",
            )
            .size(11.0)
            .color(STEEL),
        );
        ui.add_space(6.0);
        let mut notes: Vec<String> = Vec::new();
        let mut pick = None;
        for (spec, st) in self.accounts.clone() {
            ui.horizontal(|ui| {
                let (col, text) = match &st {
                    accounts::Status::SignedIn(how) => (GREEN, format!("signed in ({how})")),
                    accounts::Status::SignedOut => (STEEL, "not detected".to_string()),
                };
                let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, col);
                ui.label(
                    egui::RichText::new(spec.name)
                        .monospace()
                        .strong()
                        .color(Color32::WHITE),
                );
                ui.label(egui::RichText::new(text).monospace().size(11.0).color(col));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("Import")
                        .on_hover_text("Detect the sign-in you already have")
                        .clicked()
                    {
                        match accounts::detect_all()
                            .into_iter()
                            .find(|(s, _)| s.backend == spec.backend)
                        {
                            Some((_, accounts::Status::SignedIn(how))) => {
                                notes.push(format!("ok imported {} ({how})", spec.name));
                                pick = Some(spec.backend);
                            }
                            _ => notes.push(format!(
                                "!! no {} sign-in found — press Sign in first",
                                spec.name
                            )),
                        }
                    }
                    if ui.button("Sign in").clicked() {
                        match accounts::sign_in(spec, &self.cfg) {
                            Ok(()) => notes.push(format!(
                                ">> {}: finish signing in in the terminal that just opened",
                                spec.name
                            )),
                            Err(e) => notes.push(format!("!! {e:#}")),
                        }
                    }
                });
            });
        }
        self.lines.extend(notes);
        if let (Some(b), false) = (pick, self.running()) {
            self.backend = b;
        }
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("Anaconda needs no account: set [anaconda] in the config.")
                .size(11.0)
                .color(STEEL),
        );
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for l in self.lines.iter().rev().take(4).rev() {
                    ui.label(
                        egui::RichText::new(l)
                            .monospace()
                            .size(11.0)
                            .color(Color32::from_gray(190)),
                    );
                }
            });
    }

    #[allow(deprecated)]
    fn dial(&mut self, ui: &mut egui::Ui, t: f32, dt: f32) {
        let size = egui::vec2(ui.available_width(), 300.0);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let c = rect.center() + egui::vec2(0.0, 6.0);
        let r = 96.0;
        let p = ui.painter_at(rect);

        // housing
        p.circle_filled(c, r + 24.0, PANEL);
        p.circle_stroke(c, r + 24.0, Stroke::new(2.0, Color32::from_gray(55)));
        p.circle_stroke(c, r + 8.0, Stroke::new(1.0, Color32::from_gray(45)));

        // needle physics: ease to the detent, hunt while working, shake on error
        let target = detent_angle(ALL.iter().position(|b| *b == self.backend).unwrap_or(0));
        let wobble = match &self.status {
            Status::Working => 0.07 * (t * 19.0).sin() + 0.03 * (t * 7.0).sin(),
            Status::Error(_) => 0.10 * (t * 40.0).sin() * (-(t * 0.0)).exp(),
            _ => 0.0,
        };
        self.needle += (target + wobble - self.needle) * (1.0 - (-dt * 9.0).exp());
        let accent = match &self.status {
            Status::Done => GREEN,
            Status::Error(_) => RED,
            _ => ORANGE,
        };

        // ticks
        for k in 0..=54 {
            let a = START + SWEEP * k as f32 / 54.0;
            let major = k % (54 / (ALL.len() - 1)) == 0;
            let (r0, w) = if major {
                (r - 14.0, 2.0)
            } else {
                (r - 7.0, 1.0)
            };
            let col = if a <= self.needle + 0.001 {
                accent
            } else {
                Color32::from_gray(70)
            };
            p.line_segment([c + dir(a) * r0, c + dir(a) * r], Stroke::new(w, col));
        }

        // detent buttons + labels
        for (i, b) in ALL.iter().enumerate() {
            let a = detent_angle(i);
            let pos = c + dir(a) * (r + 44.0);
            let hit = egui::Rect::from_center_size(pos, egui::vec2(74.0, 26.0));
            let resp = ui.interact(hit, egui::Id::new(("detent", i)), egui::Sense::click());
            let on = *b == self.backend;
            if resp.clicked() && !self.running() {
                self.backend = *b;
            }
            let col = if on {
                accent
            } else if resp.hovered() {
                Color32::WHITE
            } else {
                STEEL
            };
            p.text(
                pos,
                egui::Align2::CENTER_CENTER,
                b.label().to_uppercase(),
                egui::FontId::monospace(12.0),
                col,
            );
            // account LED: filled = signed in, hollow = not detected
            if let Some((_, st)) = self.accounts.iter().find(|(s, _)| s.backend == *b) {
                let at = pos + egui::vec2(0.0, 15.0);
                if st.signed_in() {
                    p.circle_filled(at, 3.0, GREEN);
                } else {
                    p.circle_stroke(at, 3.0, Stroke::new(1.0, Color32::from_gray(90)));
                }
            }
        }

        // horn (needle) + hub
        let tip = c + dir(self.needle) * (r - 18.0);
        let tail = c - dir(self.needle) * 16.0;
        let n = dir(self.needle + PI / 2.0) * 5.0;
        p.add(egui::Shape::convex_polygon(
            vec![c + n, tip, c - n, tail],
            accent,
            Stroke::NONE,
        ));
        p.circle_filled(c, 13.0, Color32::from_gray(40));
        p.circle_stroke(c, 13.0, Stroke::new(2.0, STEEL));
        p.circle_filled(c, 4.0, accent);

        // digital position readout + status LED
        let deg = ((self.needle - START).to_degrees() / 1.5)
            .round()
            .clamp(0.0, 180.0) as i32;
        p.text(
            c + egui::vec2(0.0, 58.0),
            egui::Align2::CENTER_CENTER,
            format!("POS {deg:03}°"),
            egui::FontId::monospace(15.0),
            accent,
        );
        let (txt, led) = match &self.status {
            Status::Idle => ("READY", STEEL),
            Status::Working => ("WORKING", ORANGE),
            Status::Done => ("DONE", GREEN),
            Status::Error(_) => ("FAULT", RED),
        };
        let blink = !matches!(self.status, Status::Working) || (t * 6.0).sin() > 0.0;
        p.circle_filled(
            c + egui::vec2(-34.0, 80.0),
            4.0,
            if blink { led } else { Color32::from_gray(50) },
        );
        p.text(
            c + egui::vec2(-24.0, 80.0),
            egui::Align2::LEFT_CENTER,
            txt,
            egui::FontId::monospace(11.0),
            led,
        );
    }
}

fn dir(a: f32) -> egui::Vec2 {
    egui::vec2(a.cos(), a.sin())
}

impl eframe::App for ServoApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (t, dt) = ui.input(|i| (i.time as f32, i.stable_dt.min(0.1)));
        self.poll();
        ctx.request_repaint_after(std::time::Duration::from_millis(16));

        egui::Panel::bottom("dock")
            .frame(egui::Frame::new().fill(PANEL).inner_margin(12.0))
            .show_separator_line(false)
            .show(ui, |ui| {
                if let Some(edits) = self.proposal.clone() {
                    ui.label(
                        egui::RichText::new(format!("{} file(s) proposed", edits.len()))
                            .color(ORANGE),
                    );
                    for e in &edits {
                        ui.monospace(format!("  {}", e.path));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Apply").clicked() {
                            match patch::apply(&PathBuf::from(self.project.trim()), &edits) {
                                Ok(f) => self.lines.push(format!("ok wrote {}", f.join(", "))),
                                Err(e) => self.lines.push(format!("!! {e:#}")),
                            }
                            self.proposal = None;
                        }
                        if ui.button("Discard").clicked() {
                            self.proposal = None;
                        }
                    });
                    ui.add_space(6.0);
                }
                let busy = self.running();
                let r = ui.add_enabled(
                    !busy,
                    egui::TextEdit::multiline(&mut self.task)
                        .hint_text("Describe the change… (Ctrl+Enter to run)")
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .font(egui::FontId::monospace(13.0)),
                );
                let ctrl_enter = r.has_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
                ui.horizontal(|ui| {
                    if busy {
                        if ui.button("STOP").clicked() {
                            self.cancel.store(true, Ordering::Relaxed);
                        }
                    } else if ui.button("RUN").clicked() || ctrl_enter {
                        self.start(&ctx);
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("SERVO")
                            .monospace()
                            .strong()
                            .size(18.0)
                            .color(ORANGE),
                    );
                    if ui
                        .selectable_label(
                            self.show_accounts,
                            egui::RichText::new("ACCOUNTS").monospace().size(12.0),
                        )
                        .clicked()
                    {
                        self.show_accounts = !self.show_accounts;
                        self.accounts = accounts::detect_all();
                    }
                    ui.label(egui::RichText::new("project").monospace().color(STEEL));
                    ui.add_enabled(
                        !self.running(),
                        egui::TextEdit::singleline(&mut self.project)
                            .font(egui::FontId::monospace(12.0))
                            .desired_width(f32::INFINITY),
                    );
                });
                self.dial(ui, t, dt);
                if self.show_accounts {
                    self.accounts_panel(ui, t as f64);
                    return;
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for l in &self.lines {
                            let col = if l.starts_with("!!") {
                                RED
                            } else if l.starts_with(">>") {
                                ORANGE
                            } else if l.starts_with("ok ") {
                                GREEN
                            } else {
                                Color32::from_gray(200)
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(l).monospace().size(12.0).color(col),
                                )
                                .selectable(true),
                            );
                        }
                    });
            });
    }
}

pub fn run(cfg: Config, project: PathBuf, backend: Backend) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Servo")
            .with_inner_size([520.0, 800.0])
            .with_min_inner_size([420.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Servo",
        options,
        Box::new(move |_| Ok(Box::new(ServoApp::new(cfg, project, backend)))),
    )
    .map_err(|e| anyhow::anyhow!("GUI error: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detents_span_the_arc_with_the_middle_on_top() {
        assert!((detent_angle(0) - START).abs() < 1e-5);
        assert!((detent_angle(ALL.len() - 1) - (START + SWEEP)).abs() < 1e-5);
        // index 2 of 5 points straight up (sin = -1 in screen coordinates)
        assert!((detent_angle(2).sin() + 1.0).abs() < 1e-5);
    }
}
