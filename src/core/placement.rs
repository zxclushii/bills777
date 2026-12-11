//! Где стоять полоске (ТЗ, раздел 8): на сохранённом месте, если там видно хотя бы
//! 120 × 40 пунктов полоски, иначе — у верха главного монитора по центру, в 8 пунктах от верха
//! рабочей области. Всё в пикселях виртуального экрана.

/// Прямоугольник экрана: левая и верхняя стороны включены, правая и нижняя — нет.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    fn intersection(&self, other: &Self) -> Option<Self> {
        let part = Self::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        );
        (part.width() > 0 && part.height() > 0).then_some(part)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    /// Весь монитор.
    pub area: Bounds,
    /// Без панели задач.
    pub work: Bounds,
    pub primary: bool,
    /// Пикселей в пункте полоски на этом мониторе (`layout::scale_for_dpi`).
    pub scale: f32,
}

/// Сколько пунктов полоски должно быть видно на мониторе, чтобы оставить её на месте.
const MIN_VISIBLE_W: f32 = 120.0;
const MIN_VISIBLE_H: f32 = 40.0;
/// Отступ от верха рабочей области, пункты.
const TOP_GAP: f32 = 8.0;

/// Видно ли полоску с такими границами: на каком-то мониторе — не меньше 120 × 40 пунктов
/// в его масштабе.
pub fn is_visible(window: Bounds, monitors: &[Monitor]) -> bool {
    monitors.iter().any(|monitor| {
        window.intersection(&monitor.area).is_some_and(|part| {
            part.width() as f32 >= MIN_VISIBLE_W * monitor.scale
                && part.height() as f32 >= MIN_VISIBLE_H * monitor.scale
        })
    })
}

/// Верх главного монитора по центру; `width_at(scale)` — ширина полоски в пикселях при этом
/// масштабе. Мониторов нет (не бывает, пока работает рабочий стол) — `None`.
pub fn home(monitors: &[Monitor], width_at: impl Fn(f32) -> i32) -> Option<(i32, i32)> {
    let monitor = monitors
        .iter()
        .find(|monitor| monitor.primary)
        .or_else(|| monitors.first())?;
    let work = monitor.work;
    let width = width_at(monitor.scale);
    let gap = (TOP_GAP * monitor.scale).round() as i32;
    Some((work.left + (work.width() - width) / 2, work.top + gap))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(area: Bounds, work: Bounds, primary: bool, scale: f32) -> Monitor {
        Monitor {
            area,
            work,
            primary,
            scale,
        }
    }

    fn strip(x: i32, y: i32, scale: f32) -> Bounds {
        let (width, height) = (
            (686.0 * scale).round() as i32,
            (98.0 * scale).round() as i32,
        );
        Bounds::new(x, y, x + width, y + height)
    }

    /// Главный 1920 × 1080 с панелью задач снизу и второй 2560 × 1440 на 150 % слева.
    fn desk() -> Vec<Monitor> {
        vec![
            monitor(
                Bounds::new(0, 0, 1920, 1080),
                Bounds::new(0, 0, 1920, 1032),
                true,
                1.0,
            ),
            monitor(
                Bounds::new(-2560, 0, 0, 1440),
                Bounds::new(-2560, 0, 0, 1440),
                false,
                1.5,
            ),
        ]
    }

    #[test]
    fn a_strip_on_screen_stays_where_it_was() {
        assert!(is_visible(strip(625, 8, 1.0), &desk()));
        assert!(is_visible(strip(-1500, 700, 1.5), &desk()));
        // Почти ушла за правый край, но 120 пунктов ещё видно.
        assert!(is_visible(strip(1800, 500, 1.0), &desk()));
    }

    #[test]
    fn a_strip_off_screen_goes_home() {
        // Правее всех мониторов или снизу торчит меньше 40 пунктов.
        assert!(!is_visible(strip(1801, 500, 1.0), &desk()));
        assert!(!is_visible(strip(300, 1041, 1.0), &desk()));
        // Второй монитор отключили.
        let only_primary = &desk()[..1];
        assert!(!is_visible(strip(-1500, 700, 1.5), only_primary));
        // На мониторе 150 % нужно 180 × 60 пикселей.
        assert!(!is_visible(strip(-179, 700, 1.5), &desk()[1..]));
        assert!(is_visible(strip(-180, 700, 1.5), &desk()[1..]));
    }

    #[test]
    fn home_is_the_top_centre_of_the_primary_work_area() {
        let width = |scale: f32| (686.0 * scale).round() as i32;
        assert_eq!(home(&desk(), width), Some((617, 8)));
        // Панель задач сверху и масштаб 125 %.
        let monitors = [monitor(
            Bounds::new(0, 0, 2560, 1440),
            Bounds::new(0, 48, 2560, 1440),
            true,
            1.25,
        )];
        assert_eq!(home(&monitors, width), Some(((2560 - 858) / 2, 58)));
        assert_eq!(home(&[], width), None);
        // Главный не отмечен — первый.
        let mut unmarked = desk();
        unmarked[0].primary = false;
        assert_eq!(home(&unmarked, width), Some((617, 8)));
    }
}
