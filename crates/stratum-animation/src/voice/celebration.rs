//! A four-second orbit. World Y points down and positive Z faces the starting camera.
use super::{
    Canvas, Point, CLEAR, CREAM, FOAM, FRUIT, FUR, GOLD, LIGHT, PINK, REED, RIDGE, SHADE, WATER,
};
use std::f64::consts::{PI, TAU};

fn ease(t: f64) -> f64 {
    let u = t.clamp(0., 1.);
    u * u * (3. - 2. * u)
}

struct Camera {
    yaw: f64,
    tilt: f64,
    distance: f64,
}

impl Camera {
    fn at(t: f64) -> Self {
        let pull = ease(t / 0.8) * ease((4. - t) / 0.8);
        Self {
            yaw: TAU * ease((t - 0.25) / 3.5),
            tilt: 0.12 + 0.32 * pull,
            distance: 4. + 2.4 * pull,
        }
    }

    // Projection and local magnification for a point in camera-aligned space.
    fn project(&self, x: f64, y: f64, z: f64) -> (Point, f64) {
        let (sin, cos) = self.tilt.sin_cos();
        let scale = 4. / (self.distance - z * cos + y * sin);
        ((scale * x, scale * (y * cos + z * sin)), scale)
    }

    fn polar(&self, angle: f64, r: f64, y: f64) -> (Point, f64) {
        let (sin, cos) = (angle - self.yaw).sin_cos();
        self.project(r * sin, y, r * cos)
    }
}

pub(super) fn draw(s: &mut Canvas, t: f64) {
    let cam = Camera::at(t);
    // Short compression between three ballistic hops.
    let phase = (t * 0.75).fract();
    let u = ((phase - 0.10) / 0.82).clamp(0., 1.);
    let jump = 4. * u * (1. - u);
    let height = jump * (0.13 + 0.36 * (cam.distance - 4.) / 2.4);
    landscape(s, &cam, t);
    bank(s, &cam, t, Layer::Far);
    ripples(s, &cam, phase, Layer::Far);
    animal(s, &cam, height, jump);
    ripples(s, &cam, phase, Layer::Near);
    bank(s, &cam, t, Layer::Near);
}

fn landscape(s: &mut Canvas, cam: &Camera, t: f64) {
    // Distant ridges wrap continuously around the spring.
    let sun = 0.22 - cam.yaw;
    if sun.cos() > 0. {
        s.oval(
            GOLD,
            (4. * sun.tan(), -0.65 - 0.55 * cam.tilt),
            0.14,
            0.14,
            GOLD,
        );
    }
    for band in [0., 1.] {
        let ridge: Vec<_> = (-25..=25)
            .map(|i| {
                let x = f64::from(i) * 0.15;
                let a = cam.yaw + (x / 4.).atan();
                (
                    x,
                    -0.23 - cam.tilt
                        + band * 0.22
                        + 0.14 * (a * 15. + band).sin()
                        + 0.05 * (a * 39.).cos(),
                )
            })
            .collect();
        s.path(if band > 0. { RIDGE } else { 0 }, &ridge, None);
    }
    for i in 0..65 {
        let j = f64::from(i);
        let ((x, y), k) = cam.polar(
            j * 2.4,
            0.9 + (j * 0.31).fract() * 1.5,
            0.56 + 0.014 * (j + t * PI).sin(),
        );
        s.path(
            if i % 5 == 0 { FOAM } else { WATER },
            &[(x, y), (x + k * 0.11, y)],
            None,
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Layer {
    Near,
    Far,
}

fn bank(s: &mut Canvas, cam: &Camera, t: f64, layer: Layer) {
    for i in 0..18 {
        let a = TAU * f64::from(i) / 18.;
        if ((a - cam.yaw).cos() > 0.) != (layer == Layer::Near) {
            continue;
        }
        let ((x, y), k) = cam.polar(a, 1.94 + 0.09 * (7. * a).sin(), 0.5);
        if i % 3 == 1 {
            for j in [-1., 0., 1.] {
                let tip = x + k * (0.19 * j + 0.04 * (t * 2. + a).sin());
                let top = y - k * (0.55 - 0.14 * j.abs());
                s.path(
                    REED,
                    &[(x, y), (tip, top), (x + 0.05 * k, y - 0.18 * k)],
                    Some(RIDGE),
                );
            }
        }
        if i % 4 == 2 {
            let steam: [Point; 9] = std::array::from_fn(|n| {
                let u = n as f64 / 8.;
                (x + k * 0.05 * (u * 7. - t * PI).sin(), y - k * u * 0.72)
            });
            s.path(1, &steam, None);
        }
        s.oval(
            WATER,
            (x, y),
            0.27 * k,
            k * (0.12 + 0.04 * (a * 5.).sin()),
            RIDGE,
        );
    }
}

fn ripples(s: &mut Canvas, cam: &Camera, phase: f64, layer: Layer) {
    let offset = if layer == Layer::Far {
        PI / 2.
    } else {
        -PI / 2.
    };
    for i in [0., 1., 2.] {
        let radius = 0.62 + 0.82 * (phase + i / 3.).fract();
        let path: [Point; 33] = std::array::from_fn(|n| {
            let a = cam.yaw + offset + PI * n as f64 / 32.;
            cam.polar(a, radius, 0.54 + 0.012 * (7. * a + phase * TAU).sin())
                .0
        });
        s.path(if i > 0. { WATER } else { FOAM }, &path, None);
    }
    // Droplets kick out from the waterline on landing.
    let splash = (phase + 0.08).fract() * 2.2;
    if splash < 1. {
        for i in 0..12 {
            let angle = TAU * f64::from(i) / 12.;
            if ((angle - cam.yaw).cos() > 0.) != (layer == Layer::Near) {
                continue;
            }
            let y = 0.54 - (1.1 + 0.5 * (angle * 5.).cos()) * splash * (1. - splash);
            let (p, k) = cam.polar(angle, 0.53 + 0.69 * splash, y);
            s.oval(FOAM, p, 0.018 * k, 0.036 * k, FOAM);
        }
    }
}

fn animal(s: &mut Canvas, cam: &Camera, height: f64, jump: f64) {
    // The face, limbs and ears share the same horizontal basis. Draw the
    // far limbs behind the torso as the camera crosses the profile.
    let (right, front) = (0.90 - cam.yaw).sin_cos();
    let part = |lateral: f64, y: f64, forward: f64| {
        cam.project(
            lateral * front + forward * right,
            y - height,
            forward * front - lateral * right,
        )
    };
    let paw = |s: &mut Canvas, side: f64| {
        let (base, _) = part(side * 0.29, 0.32, 0.12);
        let ((x, y), k) = part(side * 0.72, 0.03 - 0.23 * jump, 0.26);
        let dx = x - base.0;
        let dy = y - base.1;
        let width = 0.085 * k / dx.hypot(dy).max(0.01);
        let (a, b) = (-dy * width, dx * width);
        s.path(
            GOLD,
            &[
                (base.0 + a, base.1 + b),
                (x + a, y + b),
                (x + dx * 0.16, y + dy * 0.16),
                (x - a, y - b),
                (base.0 - a, base.1 - b),
            ],
            Some(FUR),
        );
        for j in [-1., 1.] {
            s.path(
                CREAM,
                &[(x + j * k * 0.034, y), (x + j * k * 0.034, y - k * 0.05)],
                None,
            );
        }
    };
    for side in [-1., 1.] {
        if side * right > 0. {
            paw(s, side);
        }
        let (p, k) = part(side * 0.24, 0.56, 0.06);
        s.oval(GOLD, p, 0.115 * k, 0.075 * k, FUR);
    }
    let (body, k) = part(0., 0.23, -0.12);
    s.oval(GOLD, body, k * 0.56, k * (0.36 + 0.06 * jump), FUR);
    let ((x, y), k) = part(0., -0.07, 0.49);
    if front < 0. {
        s.oval(GOLD, (x, y), 0.295 * k, 0.22 * k, FUR);
    }
    let (head, scale) = part(0., -0.13, 0.03);
    s.oval(GOLD, head, scale * 0.51, scale * 0.39, FUR);
    for side in [-1., 1.] {
        let (p, k) = part(side * 0.29, -0.46, -0.14);
        s.oval(GOLD, p, 0.09 * k, 0.095 * k, SHADE);
        s.oval(FUR, p, 0.05 * k, 0.052 * k, CLEAR);
    }
    if front >= 0. {
        s.oval(GOLD, (x, y), 0.295 * k, 0.22 * k, CLEAR);
        for side in [-1., 1.] {
            if front - side * right > -0.25 {
                let (p, k) = part(side * 0.10, -0.15, 0.61);
                s.oval(CREAM, p, 0.03 * k, 0.036 * k, CLEAR);
            }
        }
        let ((mx, my), k) = part(0., -0.025, 0.59);
        let w = (0.08 + front * 0.044) * k;
        s.path(
            CREAM,
            &[
                (mx - w, my - 0.045 * k),
                (mx, my - 0.027 * k),
                (mx + w, my - 0.045 * k),
                (mx + 0.6 * w, my + 0.052 * k),
                (mx, my + 0.08 * k),
                (mx - 0.6 * w, my + 0.052 * k),
            ],
            Some(CLEAR),
        );
        s.oval(PINK, (mx, my + 0.045 * k), 0.46 * w, 0.018 * k, PINK);
    }
    for side in [-1., 1.] {
        if front - side * right > 0.2 {
            let ((x, y), k) = part(side * 0.32, -0.24, 0.32);
            s.path(
                LIGHT,
                &[(x - 0.07 * k, y), (x, y - 0.052 * k), (x + 0.07 * k, y)],
                None,
            );
            s.oval(PINK, (x, y + 0.082 * k), 0.052 * k, 0.022 * k, PINK);
        }
        if side * right <= 0. {
            paw(s, side);
        }
    }
    let ((x, y), k) = part(0., -0.61 - 0.05 * jump, 0.);
    yuzu(s, (x, y), k);
}

fn yuzu(s: &mut Canvas, (x, y): Point, k: f64) {
    s.oval(FRUIT, (x, y), 0.122 * k, 0.105 * k, FRUIT);
    s.oval(
        CREAM,
        (x - 0.045 * k, y - 0.03 * k),
        0.02 * k,
        0.014 * k,
        CREAM,
    );
    s.path(
        REED,
        &[
            (x, y - 0.095 * k),
            (x + 0.12 * k, y - 0.16 * k),
            (x + 0.08 * k, y - 0.095 * k),
        ],
        Some(REED),
    );
}

#[cfg(test)]
mod tests {
    use super::Camera;
    #[test]
    fn orbit_returns_home() {
        let start = Camera::at(0.);
        let mid = Camera::at(2.);
        let end = Camera::at(4.);
        let marker = |cam: &Camera| cam.polar(1., 1., 0.).0;
        assert!(
            mid.distance > start.distance && mid.tilt > start.tilt,
            "camera rises and pulls out"
        );
        assert!(
            marker(&start).0 * marker(&mid).0 < 0.,
            "far side reverses the bank"
        );
        let (x, y) = marker(&end);
        assert!(
            (marker(&start).0 - x).hypot(marker(&start).1 - y) < 1e-10,
            "camera returns to its launch position"
        );
    }
}
