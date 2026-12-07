//! Bottom-right corner toast notification queue with hover-pause and optional Undo action.

use std::time::Duration;

use eframe::egui;

use crate::ui::{focus_ring, fonts, Palette};

const TOAST_TTL: Duration = Duration::from_millis(4500);
const MAX_TOASTS: usize = 4;
const TOAST_MAX_WIDTH: f32 = 340.0;

/// Interactive action emitted when a toast's action button is clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastAction {
    UndoDone { task_id: i64, was_done: bool },
}

/// Visual severity of a toast notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

/// Single toast entry waiting in [`ToastQueue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastItem {
    pub message: String,
    pub kind: ToastKind,
    pub remaining: Duration,
    pub action: Option<(String, ToastAction)>,
}

/// Bounded FIFO queue of corner toast notifications (max 4 visible).
#[derive(Debug, Default)]
pub struct ToastQueue {
    items: Vec<ToastItem>,
}

impl ToastQueue {
    /// Creates an empty toast queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Pushes a toast with a 4500 ms TTL, dropping the oldest entry if 4 are already queued.
    pub fn push(
        &mut self,
        message: impl Into<String>,
        kind: ToastKind,
        action: Option<(String, ToastAction)>,
    ) {
        while self.items.len() >= MAX_TOASTS {
            drop(self.items.remove(0));
        }
        self.items.push(ToastItem {
            message: message.into(),
            kind,
            remaining: TOAST_TTL,
            action,
        });
    }

    /// Advances toast lifetimes by `dt` unless the pointer hovers the toast stack.
    pub fn tick(&mut self, dt: Duration, pointer_hovered: bool) {
        if pointer_hovered || self.items.is_empty() {
            return;
        }
        for item in &mut self.items {
            item.remaining = item.remaining.saturating_sub(dt);
        }
        self.items.retain(|item| !item.remaining.is_zero());
    }

    /// Dismisses the newest toast (for example on `Esc`). Returns `true` if one was removed.
    pub fn dismiss_newest(&mut self) -> bool {
        self.items.pop().is_some()
    }

    /// Returns the number of currently active toasts.
    #[cfg(test)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when no toasts are active.
    #[cfg(test)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Renders the bottom-right toast overlay, returning any clicked action.
    pub fn show(&mut self, ctx: &egui::Context, p: &Palette) -> Option<ToastAction> {
        if self.items.is_empty() {
            return None;
        }

        let max_w = (ctx.screen_rect().width() - 32.0).clamp(180.0, TOAST_MAX_WIDTH);
        let mut clicked: Option<(usize, ToastAction)> = None;

        let area = egui::Area::new(egui::Id::new("toast-queue"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -16.0))
            .fade_in(false)
            .show(ctx, |ui| {
                ui.set_max_width(max_w);
                ui.spacing_mut().item_spacing.y = 8.0;
                for (idx, item) in self.items.iter().enumerate() {
                    if let Some(action) = render_toast(ui, p, item, max_w) {
                        clicked = Some((idx, action));
                    }
                }
            });

        let hovered = area.response.hovered()
            || ctx
                .input(|i| i.pointer.latest_pos())
                .is_some_and(|pos| area.response.rect.contains(pos));

        let emitted = if let Some((idx, action)) = clicked {
            drop(self.items.remove(idx));
            Some(action)
        } else {
            None
        };

        let dt = Duration::from_secs_f32(ctx.input(|i| i.stable_dt).clamp(0.0, 0.25));
        self.tick(dt, hovered);

        if !self.items.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        emitted
    }
}

fn render_toast(
    ui: &mut egui::Ui,
    p: &Palette,
    item: &ToastItem,
    max_w: f32,
) -> Option<ToastAction> {
    let border = match item.kind {
        ToastKind::Error => p.red,
        ToastKind::Success => p.green,
        ToastKind::Info => p.border,
    };
    let mut emitted = None;
    egui::Frame::none()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .rounding(6.0)
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.set_max_width((max_w - 24.0).max(120.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let text = egui::RichText::new(&item.message)
                    .font(fonts::sans(500, 13.0))
                    .color(p.fg);
                ui.add(egui::Label::new(text).wrap());
                if let Some((label, action)) = &item.action {
                    let resp = ui.add(
                        egui::Button::new(
                            egui::RichText::new(label)
                                .font(fonts::sans(600, 12.5))
                                .color(p.fg),
                        )
                        .fill(p.elevated)
                        .stroke(egui::Stroke::new(1.0_f32, p.border))
                        .rounding(5.0)
                        .min_size(egui::vec2(0.0, 24.0)),
                    );
                    if resp.has_focus() {
                        focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
                    }
                    if resp.clicked() {
                        emitted = Some(*action);
                    }
                }
            });
        });
    emitted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::themes::{preset, ThemeId};

    #[test]
    fn toasts_expire_after_ttl_unless_hovered_and_esc_dismisses_newest() {
        let mut q = ToastQueue::new();
        assert!(q.is_empty());

        for i in 1..=5 {
            q.push(format!("msg {i}"), ToastKind::Info, None);
        }
        assert_eq!(q.len(), 4);
        assert_eq!(q.items[0].message, "msg 2");
        assert_eq!(q.items[3].message, "msg 5");

        q.tick(Duration::from_millis(4500), true);
        assert_eq!(q.len(), 4, "hovering pauses TTL decay");

        assert!(q.dismiss_newest());
        assert_eq!(q.len(), 3);
        assert_eq!(q.items.last().map(|t| t.message.as_str()), Some("msg 4"));

        q.tick(Duration::from_millis(2000), false);
        assert_eq!(q.len(), 3);

        q.tick(Duration::from_millis(2500), false);
        assert!(q.is_empty());
        assert!(!q.dismiss_newest());
    }

    #[test]
    fn toast_overlay_renders_and_emits_undo_without_panic() {
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let p = preset(ThemeId::SignalMatte, None);

        let mut q = ToastQueue::new();
        q.push(
            "Task marked done",
            ToastKind::Success,
            Some((
                "Undo".to_owned(),
                ToastAction::UndoDone {
                    task_id: 7,
                    was_done: false,
                },
            )),
        );
        q.push("Saved", ToastKind::Info, None);
        q.push("Disk error", ToastKind::Error, None);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 440.0));
        let run_frame = |events: Vec<egui::Event>, q: &mut ToastQueue| {
            let mut action = None;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                action = q.show(ctx, &p);
            });
            (out, action)
        };

        // Frame 1 finishes the Area sizing pass; frame 2 emits visible shapes.
        drop(run_frame(vec![], &mut q));
        let (out, action) = run_frame(vec![], &mut q);
        assert!(action.is_none());
        assert!(!out.shapes.is_empty());

        let undo_rect = out
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == "Undo" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("Undo label should be rendered");
        assert!(screen.contains_rect(undo_rect));

        let pos = undo_rect.center();
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        drop(run_frame(
            vec![egui::Event::PointerMoved(pos), click(true)],
            &mut q,
        ));
        let (_, action) = run_frame(vec![click(false)], &mut q);
        assert_eq!(
            action,
            Some(ToastAction::UndoDone {
                task_id: 7,
                was_done: false,
            })
        );
        assert_eq!(q.len(), 2);
    }
}
