//! The star: a glint of light, like a lens flare — a bright core, four long thin rays (the
//! vertical ones a little longer) and four short soft diagonals. It marks what is open,
//! selected, on and unseen, and it is the app icon.
//!
//! The glint is computed as a picture at its exact pixel size: thin rays then stay crisp
//! one-pixel lines with a soft edge instead of being smeared by scaling.

/// Horizontal and diagonal rays against the vertical ones.
const HORIZONTAL: f32 = 0.8;
const DIAGONAL: f32 = 0.46;
/// Brightness of the diagonal rays against the long ones.
const DIAGONAL_GAIN: f32 = 0.6;
/// How fast rays fade towards their tips: brightness falls as (1 − t)^power.
const LONG_FADE: f32 = 1.1;
const DIAGONAL_FADE: f32 = 1.6;
/// Brightness of the bloom around the core and of the halo around the whole glint.
const BLOOM_GAIN: f32 = 0.7;
const HALO_GAIN: f32 = 0.14;
/// Transparent pixels around the rays' tips: the soft edge of the rays needs room.
const MARGIN: f32 = 2.0;
/// Up to this ray length the glint is sampled 4 × 4 times per pixel, beyond it 2 × 2:
/// then the rays are wider than a pixel and fewer samples are enough.
const FINE_RADIUS: f32 = 32.0;

/// A glint picture whose core sits on the centre of its middle pixel.
pub struct Glint {
    /// Side of the square in pixels; odd.
    pub side: u32,
    /// Coverage 0…1 per pixel, rows top to bottom.
    pub alpha: Vec<f32>,
}

/// A glint with vertical rays `radius` pixels long; `glow` adds a faint halo.
pub fn sprite(radius: f32, glow: bool) -> Glint {
    let half = (radius.max(0.0) + MARGIN).ceil() as u32;
    let side = 2 * half + 1;
    let centre = half as f32 + 0.5;
    Glint {
        side,
        alpha: glint(side, side, (centre, centre), radius, glow),
    }
}

/// Coverage of a glint (0…1 per pixel, rows top to bottom) on a `width` × `height` pixel grid,
/// pixel (0, 0) spanning 0…1: core at `centre`, vertical rays `radius` long; `glow` adds
/// a faint halo around the core.
pub fn glint(width: u32, height: u32, centre: (f32, f32), radius: f32, glow: bool) -> Vec<f32> {
    let mut alpha = vec![0.0; (width * height) as usize];
    if radius <= 0.0 {
        return alpha;
    }
    let shape = Shape::new(radius, glow);
    let samples = if radius <= FINE_RADIUS { 4 } else { 2 };
    let step = 1.0 / samples as f32;
    for y in 0..height {
        for x in 0..width {
            let mut sum = 0.0;
            for sy in 0..samples {
                for sx in 0..samples {
                    let dx = x as f32 + (sx as f32 + 0.5) * step - centre.0;
                    let dy = y as f32 + (sy as f32 + 0.5) * step - centre.1;
                    sum += shape.at(dx, dy);
                }
            }
            alpha[(y * width + x) as usize] = sum / (samples * samples) as f32;
        }
    }
    alpha
}

/// The glint's parts in pixels for one ray length.
struct Shape {
    radius: f32,
    core: f32,
    bloom: f32,
    /// `None` — no halo.
    halo: Option<f32>,
    /// Half-width (standard deviation) of a long ray at the core.
    width: f32,
}

impl Shape {
    fn new(radius: f32, glow: bool) -> Self {
        Self {
            radius,
            // Below these sizes a part would be thinner than a pixel and vanish.
            core: (0.05 * radius).max(0.65),
            bloom: (0.13 * radius).max(1.3),
            halo: glow.then_some(0.34 * radius),
            width: (0.02 * radius).max(0.45),
        }
    }

    /// Brightness 0…1 at (`dx`, `dy`) from the core. Parts add up like light (screen):
    /// 1 − Π(1 − part), so the core saturates softly instead of clipping.
    fn at(&self, dx: f32, dy: f32) -> f32 {
        let r2 = dx * dx + dy * dy;
        let gaussian = |sigma: f32| (-0.5 * r2 / (sigma * sigma)).exp();
        let (u, v) = (
            (dx + dy) * std::f32::consts::FRAC_1_SQRT_2,
            (dx - dy) * std::f32::consts::FRAC_1_SQRT_2,
        );
        let long = |along: f32, across: f32, length: f32| {
            ray(along, across, length, self.width, LONG_FADE, 1.0)
        };
        let diagonal = |along: f32, across: f32| {
            ray(
                along,
                across,
                DIAGONAL * self.radius,
                1.3 * self.width,
                DIAGONAL_FADE,
                DIAGONAL_GAIN,
            )
        };
        let parts = [
            gaussian(self.core),
            BLOOM_GAIN * gaussian(self.bloom),
            self.halo.map_or(0.0, |sigma| HALO_GAIN * gaussian(sigma)),
            long(dy, dx, self.radius),
            long(dx, dy, HORIZONTAL * self.radius),
            diagonal(u, v),
            diagonal(v, u),
        ];
        1.0 - parts
            .iter()
            .map(|part| 1.0 - part.clamp(0.0, 1.0))
            .product::<f32>()
    }
}

/// A ray along its axis: `along` from the core, `across` from the axis. It narrows to half
/// its width and fades out towards the tip.
fn ray(along: f32, across: f32, length: f32, width: f32, fade: f32, gain: f32) -> f32 {
    let t = along.abs() / length;
    if t >= 1.0 {
        return 0.0;
    }
    let across = across / (width * (1.0 - 0.5 * t));
    if across.abs() > 4.0 {
        return 0.0;
    }
    gain * (1.0 - t).powf(fade) * (-0.5 * across * across).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(glint: &Glint, x: u32, y: u32) -> f32 {
        glint.alpha[(y * glint.side + x) as usize]
    }

    #[test]
    fn core_is_bright_and_sits_on_the_middle_pixel() {
        for radius in [6.0, 9.0, 11.25, 13.5, 40.0] {
            let glint = sprite(radius, true);
            assert_eq!(glint.side % 2, 1);
            assert_eq!(glint.alpha.len(), (glint.side * glint.side) as usize);
            let middle = glint.side / 2;
            assert!(at(&glint, middle, middle) > 0.95, "{radius}");
            assert!(glint.alpha.iter().all(|a| (0.0..=1.0).contains(a)));
        }
    }

    #[test]
    fn glint_is_symmetric() {
        let glint = sprite(9.0, true);
        let last = glint.side - 1;
        for y in 0..glint.side {
            for x in 0..glint.side {
                let a = at(&glint, x, y);
                assert!((a - at(&glint, last - x, y)).abs() < 1e-4);
                assert!((a - at(&glint, x, last - y)).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn rays_are_crisp_lines() {
        let glint = sprite(9.0, false);
        let middle = glint.side / 2;
        // Halfway up the vertical ray: its own column is lit, the next one barely.
        let (ray, beside) = (
            at(&glint, middle, middle - 4),
            at(&glint, middle + 1, middle - 4),
        );
        assert!(ray > 0.3 && ray > 4.0 * beside, "{ray} {beside}");
    }

    #[test]
    fn vertical_rays_are_the_longest_and_diagonals_the_shortest() {
        let radius = 40.0;
        let glint = sprite(radius, false);
        let middle = glint.side / 2;
        let reach = (0.9 * radius) as u32;
        assert!(
            at(&glint, middle, middle - reach) > 0.01,
            "vertical reaches 0.9"
        );
        assert!(
            at(&glint, middle - reach, middle) < 0.001,
            "horizontal stops at 0.8"
        );
        let diagonal = (0.2 * radius) as u32;
        assert!(at(&glint, middle - diagonal, middle - diagonal) > 0.05);
        let past = (0.4 * radius) as u32;
        assert!(at(&glint, middle - past, middle - past) < 0.001);
    }

    #[test]
    fn dark_between_rays_and_glow_only_adds_light() {
        let radius = 40.0;
        let (plain, glowing) = (sprite(radius, false), sprite(radius, true));
        let middle = plain.side / 2;
        let between = (middle + 24, middle + 10);
        assert!(at(&plain, between.0, between.1) < 0.02);
        assert!(at(&glowing, between.0, between.1) > at(&plain, between.0, between.1));
        for (a, b) in plain.alpha.iter().zip(&glowing.alpha) {
            assert!(b + 1e-6 >= *a);
        }
    }

    #[test]
    fn no_radius_no_glint() {
        let empty = sprite(0.0, true);
        assert!(empty.alpha.iter().all(|a| *a == 0.0));
        assert!(
            glint(3, 2, (1.5, 1.0), -1.0, true)
                .iter()
                .all(|a| *a == 0.0)
        );
    }
}
