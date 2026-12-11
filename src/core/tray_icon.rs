//! Значок в трее рисуется на лету, как у shenlou: блик (`star`) на тёмном скруглённом
//! квадрате — виден и на тёмной, и на светлой панели задач.

use super::geometry::Pixels;
use super::star;

/// Геометрия задана для значка 64×64 и масштабируется под нужный размер.
const BASE: f32 = 64.0;
const CORNER: f32 = 13.0;
/// Вертикальные лучи блика — почти до края квадрата.
const STAR_RADIUS: f32 = 30.0;
/// Фон — `#0a0a0a`, блик — тёплый белый.
const INK: [f32; 3] = [10.0, 10.0, 10.0];
const WHITE: [f32; 3] = [225.0, 230.0, 232.0];
/// Точек на сторону пикселя при сглаживании краёв квадрата.
const SAMPLES: u32 = 4;

/// Значок `size` × `size`: BGRA, цвет предумножен на прозрачность.
pub fn app_icon(size: u32) -> Pixels {
    let scale = BASE / size as f32;
    // Ядро — на центре пикселя (у чётных размеров — на полпикселя от середины): лучи ложатся
    // на целые пиксели и остаются чёткими.
    let centre = ((size.max(1) - 1) / 2) as f32 + 0.5;
    let glint = star::glint(size, size, (centre, centre), STAR_RADIUS / scale, true);
    let mut bgra = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut square = 0u32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = (x as f32 + (sx as f32 + 0.5) / SAMPLES as f32) * scale;
                    let py = (y as f32 + (sy as f32 + 0.5) / SAMPLES as f32) * scale;
                    if rounded_rect_distance(px - BASE / 2.0, py - BASE / 2.0) <= 0.0 {
                        square += 1;
                    }
                }
            }
            let fill = square as f32 / (SAMPLES * SAMPLES) as f32;
            let light = glint[(y * size + x) as usize];
            let channel = |index: usize| {
                ((WHITE[index] * light + INK[index] * (1.0 - light)) * fill)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            bgra.extend_from_slice(&[
                channel(0),
                channel(1),
                channel(2),
                (fill * 255.0).round() as u8,
            ]);
        }
    }
    Pixels {
        width: size,
        height: size,
        bgra,
    }
}

/// Расстояние со знаком от точки до скруглённого квадрата значка с центром в начале координат:
/// отрицательное внутри, положительное снаружи.
fn rounded_rect_distance(x: f32, y: f32) -> f32 {
    let half = BASE / 2.0;
    let qx = x.abs() - (half - CORNER);
    let qy = y.abs() - (half - CORNER);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - CORNER
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(icon: &Pixels, x: u32, y: u32) -> [u8; 4] {
        let index = ((y * icon.width + x) * 4) as usize;
        [
            icon.bgra[index],
            icon.bgra[index + 1],
            icon.bgra[index + 2],
            icon.bgra[index + 3],
        ]
    }

    #[test]
    fn corners_are_transparent_and_star_is_light_on_dark() {
        let icon = app_icon(32);
        assert_eq!(icon.bgra.len(), 32 * 32 * 4);
        assert_eq!(pixel(&icon, 0, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&icon, 31, 31), [0, 0, 0, 0]);
        let [b, g, r, a] = pixel(&icon, 15, 15);
        assert_eq!(a, 255);
        assert!(r > 220 && g > 220 && b > 210, "({b}, {g}, {r})");
        let [b, g, r, a] = pixel(&icon, 6, 25);
        assert_eq!(a, 255);
        assert!(r < 24 && g < 24 && b < 24, "({b}, {g}, {r})");
    }

    #[test]
    fn premultiplied_colour_never_exceeds_alpha() {
        for size in [16, 20, 24, 32, 48] {
            for point in app_icon(size).bgra.chunks(4) {
                assert!(point[0] <= point[3] && point[1] <= point[3] && point[2] <= point[3]);
            }
        }
    }
}
