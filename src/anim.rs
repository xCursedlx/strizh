//! Анимации: короткие и с замедлением в конце. Если в Windows анимации выключены —
//! всё переходит в конечное состояние мгновенно.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use eframe::egui::{Context, Id};

static REDUCED: AtomicBool = AtomicBool::new(false);

pub fn set_reduced(v: bool) {
    REDUCED.store(v, Ordering::Relaxed);
}

pub fn reduced() -> bool {
    REDUCED.load(Ordering::Relaxed)
}

/// Кубическое замедление: быстро начинается, мягко останавливается.
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Прогресс анимации, запущенной в `start`, с задержкой и длительностью в миллисекундах (0..1).
pub fn progress(start: Instant, delay_ms: f32, dur_ms: f32) -> f32 {
    if reduced() {
        return 1.0;
    }
    let ms = start.elapsed().as_secs_f32() * 1000.0 - delay_ms;
    ease_out(ms / dur_ms)
}

pub fn value(ctx: &Context, id: Id, target: f32, secs: f32) -> f32 {
    if reduced() { target } else { ctx.animate_value_with_time(id, target, secs) }
}

pub fn flag(ctx: &Context, id: Id, on: bool, secs: f32) -> f32 {
    if reduced() { if on { 1.0 } else { 0.0 } } else { ctx.animate_bool_with_time(id, on, secs) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_bounds() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert_eq!(ease_out(5.0), 1.0);
        assert!(ease_out(0.5) > 0.5, "замедление в конце: к середине пройдено больше половины");
    }
}
