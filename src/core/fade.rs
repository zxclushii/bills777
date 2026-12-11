//! Единственная анимация полоски — смена фона вердикта за 0,2 с, как `transition: background .2s`
//! в макете. Кривая — CSS по умолчанию, `ease` = `cubic-bezier(0.25, 0.1, 0.25, 1)`.

use super::geometry::Color;

/// Длительность смены фона вердикта, мс.
pub const VERDICT_FADE_MS: f64 = 200.0;

/// Кривая Безье CSS `cubic-bezier(x1, y1, x2, y2)` в точке `x`: ищется параметр, при котором
/// кривая проходит через `x`, и отдаётся её высота там.
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let curve = |a: f64, b: f64, t: f64| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    let slope = |a: f64, b: f64, t: f64| {
        let u = 1.0 - t;
        3.0 * u * u * a + 6.0 * u * t * (b - a) + 3.0 * t * t * (1.0 - b)
    };
    // Ньютон сходится за пару шагов; где касательная плоская — половинное деление.
    let mut t = x;
    for _ in 0..8 {
        let error = curve(x1, x2, t) - x;
        if error.abs() < 1e-7 {
            return curve(y1, y2, t);
        }
        let derivative = slope(x1, x2, t);
        if derivative.abs() < 1e-6 {
            break;
        }
        t = (t - error / derivative).clamp(0.0, 1.0);
    }
    let (mut low, mut high) = (0.0, 1.0);
    t = x;
    for _ in 0..60 {
        let value = curve(x1, x2, t);
        if (value - x).abs() < 1e-7 {
            break;
        }
        if value < x {
            low = t;
        } else {
            high = t;
        }
        t = (low + high) / 2.0;
    }
    curve(y1, y2, t)
}

/// CSS `ease` в доле времени `progress` (0..1).
fn ease(progress: f64) -> f64 {
    cubic_bezier(0.25, 0.1, 0.25, 1.0, progress.clamp(0.0, 1.0))
}

/// Плавная смена цвета. Новый цвет стартует с того, что видно сейчас, поэтому смена
/// посреди перехода не даёт скачка.
#[derive(Clone, Copy, Debug)]
pub struct ColorFade {
    from: Color,
    to: Color,
    start_ms: f64,
    duration_ms: f64,
    /// Доля пройденного пути по кривой (0..1).
    progress: f32,
}

impl ColorFade {
    pub const fn new(color: Color) -> Self {
        Self {
            from: color,
            to: color,
            start_ms: 0.0,
            duration_ms: 0.0,
            progress: 1.0,
        }
    }

    pub fn start(&mut self, to: Color, now_ms: f64, duration_ms: f64) {
        if to == self.to {
            return;
        }
        self.from = self.value();
        self.to = to;
        self.start_ms = now_ms;
        self.duration_ms = duration_ms;
        self.progress = if duration_ms <= 0.0 { 1.0 } else { 0.0 };
    }

    /// Пересчитывает цвет на момент `now_ms`. Возвращает true, пока переход не закончен.
    pub fn update(&mut self, now_ms: f64) -> bool {
        if self.progress >= 1.0 {
            return false;
        }
        let elapsed = ((now_ms - self.start_ms) / self.duration_ms).clamp(0.0, 1.0);
        self.progress = if elapsed >= 1.0 {
            1.0
        } else {
            ease(elapsed) as f32
        };
        self.progress < 1.0
    }

    pub fn is_running(&self) -> bool {
        self.progress < 1.0
    }

    pub fn value(&self) -> Color {
        // В конце — ровно целевой цвет: смесь дала бы его с ошибкой округления.
        if self.progress >= 1.0 {
            return self.to;
        }
        let t = self.progress;
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Color::new(
            mix(self.from.r, self.to.r),
            mix(self.from.g, self.to.g),
            mix(self.from.b, self.to.b),
            mix(self.from.a, self.to.a),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_matches_css_ease() {
        assert_eq!(ease(0.0), 0.0);
        assert!((ease(1.0) - 1.0).abs() < 1e-6);
        // Известные точки CSS `ease`: в середине времени пройдено около 80% пути.
        assert!((ease(0.5) - 0.8024).abs() < 2e-3, "{}", ease(0.5));
        assert!((ease(0.25) - 0.4085).abs() < 2e-3, "{}", ease(0.25));
        for step in 1..100 {
            let x = f64::from(step) / 100.0;
            assert!(ease(x) >= ease(x - 0.01), "монотонно, {x}");
        }
    }

    #[test]
    fn colour_moves_to_target_and_restarts_from_what_is_seen() {
        let mut fade = ColorFade::new(Color::PRIMARY);
        assert!(!fade.update(0.0), "без цели кадры не нужны");

        fade.start(Color::SECONDARY, 1000.0, VERDICT_FADE_MS);
        assert!(fade.update(1100.0));
        let middle = fade.value();
        assert!(middle.r < Color::PRIMARY.r && middle.r > Color::SECONDARY.r);

        // Новая цель посреди перехода: начинаем с того, что видно сейчас.
        fade.start(Color::PLATE_EDGE, 1100.0, VERDICT_FADE_MS);
        assert_eq!(fade.value(), middle);
        assert!(!fade.update(1300.0));
        assert_eq!(fade.value(), Color::PLATE_EDGE);

        // Тот же цвет — перехода нет.
        fade.start(Color::PLATE_EDGE, 2000.0, VERDICT_FADE_MS);
        assert!(!fade.is_running());
    }
}
