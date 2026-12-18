use super::{
    canvas::{Canvas, Point, CLEAR},
    Pose,
};
use std::f64::consts::PI;
const RIDGE: usize = 8;
const WATER: usize = 9;
const FUR: usize = 10;
const SHADE: usize = 11;
const REED: usize = 12;
const FOAM: usize = 13;
const GOLD: usize = 14;
const FRUIT: usize = 15;
const CREAM: usize = 16;
const PINK: usize = 17;
const LIGHT: usize = 18;

fn spring(s: &mut Canvas, t: f64) {
    s.oval(GOLD, (0.88, -0.64), 0.145, 0.145, GOLD);
    for j in [0., 1.] {
        let ridge: Vec<_> = (-13..=13)
            .map(|i| {
                let x = f64::from(i) * 0.16;
                (
                    x,
                    -0.32
                        + j * 0.22
                        + 0.13 * (5. * x + j).sin()
                        + 0.046 * (f64::from(i * 2) + j).cos(),
                )
            })
            .collect();
        s.path(if j > 0. { RIDGE } else { 0 }, &ridge, None);
    }
    for side in [-1., 1.] {
        for j in [0., 1., 2., 3.] {
            let x = side * (0.97 + 0.09 * j);
            let top = 0.05 - 0.11 * (j % 3.);
            let sway = 0.04 * (t * 1.4 + j).sin();
            s.path(
                REED,
                &[
                    (x, 0.52),
                    (x + sway, top + 0.15),
                    (x + sway + 0.05 * side, top),
                ],
                None,
            );
            s.path(
                REED,
                &[
                    (x, 0.48),
                    (x - 0.05 * side, 0.26),
                    (x - 0.14 * side, 0.14 + j * 0.05),
                    (x - 0.08 * side, 0.3),
                ],
                Some(RIDGE),
            );
        }
        for j in [0., 1., 2.] {
            s.oval(
                WATER,
                (side * (0.94 + j * 0.23), 0.47),
                0.18,
                0.09 + 0.05 * (j % 2.),
                RIDGE,
            );
        }
        for j in [0., 1.] {
            let phase = (t * 0.19 + j * 0.5 + side * 0.13).rem_euclid(1.);
            let y = 0.36 - 0.78 * phase;
            let x = side * (0.77 + 0.15 * j);
            let steam: [Point; 7] = std::array::from_fn(|i| {
                let u = i as f64;
                (
                    x + 0.03 * (u * 1.2 + t * 2.).sin(),
                    y - u * 0.035 * (PI * phase).sin(),
                )
            });
            s.path(1, &steam, None);
        }
    }
    for i in 0..36 {
        let j = f64::from(i);
        let x = (j * 1.73 + t * 0.025) % 4. - 2.;
        let y = 0.56 + 0.43 * (j * 0.39).fract() + 0.012 * (t * 2. + j).sin();
        s.path(
            if i % 4 == 0 { FOAM } else { WATER },
            &[(x, y), (x + 0.08 + 0.05 * (t + j).sin(), y)],
            None,
        );
    }
}

pub(super) fn draw(s: &mut Canvas, t: f64, pose: Pose) {
    spring(s, t);
    let breath = 0.018 * (t * 2.).sin();
    let beat = (t * 5.).sin().abs();
    // Reach, shoulder lift, head pitch and ear swivel.
    let (reach, lift, pitch, ear) = match pose {
        Pose::Idle => (0., 0., breath, 0.1),
        Pose::Listening => (0.12, 0.05, -0.13, -0.35 + 0.15 * (t * 7.).sin()),
        Pose::Thinking => (-0.07, 0.02, -0.27 + breath, 0.45),
        Pose::Speaking => (0.05, 0.04 * beat, -0.05 * beat, 0.1),
        Pose::Delighted => (0., 0.11 * beat, -0.16, -0.2),
        Pose::Startled => (-0.1, 0.12, -0.09, -0.45),
        Pose::Shy => (-0.04, -0.09, 0.15, 0.85),
        Pose::Sleepy => (0.07, -0.19, 0.21 + breath * 3., 1.1),
    };
    let lift = lift + breath;
    let (x, y) = (reach - 0.1, -0.13 - lift);
    s.path(
        GOLD,
        &[
            (-0.8, 0.55),
            (-0.78, 0.19),
            (-0.56, -0.07),
            (x, y),
            (x + 0.44, 0.2 - lift),
            (0.48, 0.57),
            (-0.18, 0.63),
        ],
        Some(FUR),
    );
    for i in 0..5 {
        let d = f64::from(i) * 0.042;
        s.path(SHADE, &[(-0.74 + d, 0.34 - d), (-0.71 + d, 0.29 - d)], None);
    }
    let head = |(a, b): Point| {
        (
            x + a * pitch.cos() - b * pitch.sin(),
            y + a * pitch.sin() + b * pitch.cos(),
        )
    };
    let pinna = |s: &mut Canvas, a: f64, b: f64| {
        let center = head((a - 0.105 * ear.sin(), b - 0.105 * ear.cos()));
        s.oval(GOLD, center, 0.092, 0.101, SHADE);
        s.oval(FUR, center, 0.05, 0.056, CLEAR);
    };
    pinna(s, 0.08, -0.32);
    s.path(
        GOLD,
        &[
            (-0.47, 0.08),
            (-0.43, -0.21),
            (-0.23, -0.39),
            (0.11, -0.37),
            (0.38, -0.25),
            (0.66, -0.12),
            (0.73, 0.05),
            (0.68, 0.26),
            (0.44, 0.34),
            (0.05, 0.39),
            (-0.3, 0.32),
        ]
        .map(head),
        Some(FUR),
    );
    pinna(s, -0.34, -0.23);
    face(s, &head, pose, t, beat);
    // A yuzu balances between the ears.
    s.oval(FRUIT, head((-0.105, -0.49)), 0.126, 0.106, FRUIT);
    s.path(
        REED,
        &[
            (-0.105, -0.585),
            (-0.04, -0.655),
            (0.052, -0.655),
            (-0.02, -0.6),
        ]
        .map(head),
        Some(REED),
    );
    s.oval(CREAM, head((-0.15, -0.525)), 0.019, 0.014, CREAM);

    paws(s, &head, pose, beat, breath);
    accents(s, pose, t, y);
}

fn paws(s: &mut Canvas, head: &impl Fn(Point) -> Point, pose: Pose, beat: f64, breath: f64) {
    for side in [-1., 1.] {
        let (px, py) = match pose {
            Pose::Thinking if side > 0. => head((0.23, 0.32)),
            Pose::Shy => head((0.11 + side * 0.23, 0.18)),
            Pose::Delighted => (-0.07 + side * 0.75, 0.08 - 0.22 * beat),
            Pose::Startled => (-0.07 + side * 0.65, 0.01),
            Pose::Sleepy => continue,
            _ => (-0.12 + side * 0.3, 0.44 + breath),
        };
        let base = -0.13 + side * 0.24;
        s.path(
            GOLD,
            &[
                (base - 0.09, 0.53),
                (px - 0.09, py),
                (px, py - 0.085),
                (px + 0.09, py),
                (base + 0.09, 0.55),
            ],
            Some(FUR),
        );
        for dx in [-0.03, 0.03] {
            s.path(CREAM, &[(px + dx, py - 0.066), (px + dx, py - 0.015)], None);
        }
    }
}

fn accents(s: &mut Canvas, pose: Pose, t: f64, y: f64) {
    for j in [0., 1., 2.] {
        match pose {
            Pose::Speaking | Pose::Listening => {
                let a = 0.82 + j * 0.095;
                let h = 0.07 + 0.08 * (t * 7. - j).sin().abs();
                s.path(FOAM, &[(a, y - h), (a + 0.04, y), (a, y + h)], None);
            }
            Pose::Thinking => s.oval(
                CREAM,
                (0.39 + j * 0.105, -0.59 - 0.04 * (t * 5. - j).sin()),
                0.021,
                0.021,
                CREAM,
            ),
            Pose::Sleepy => {
                let (a, b) = (
                    0.55 + j * 0.105,
                    -0.32 - 0.11 * j + 0.025 * (t * 3. - j).sin(),
                );
                s.path(
                    CREAM,
                    &[(a, b), (a + 0.07, b), (a, b + 0.07), (a + 0.07, b + 0.07)],
                    None,
                );
            }
            Pose::Delighted | Pose::Startled => {
                let (a, b) = (-0.83 + j * 0.115, -0.35 - 0.105 * j);
                s.path(LIGHT, &[(a, b), (a - 0.06, b - 0.09)], None);
            }
            _ => {}
        }
        let radius = 0.88 + 0.11 * j + 0.035 * (t * 2. - j).sin();
        let ring: [Point; 25] = std::array::from_fn(|i| {
            let angle = i as f64 * PI / 24.;
            (
                radius * angle.cos(),
                0.53 + (0.12 + 0.085 * j) * angle.sin() + 0.01 * (t * 3. + i as f64).sin(),
            )
        });
        s.path(if j > 0. { WATER } else { FOAM }, &ring, None);
    }
}

fn face(s: &mut Canvas, head: &impl Fn(Point) -> Point, pose: Pose, t: f64, beat: f64) {
    s.path(
        SHADE,
        &[
            (0.32, -0.06),
            (0.56, -0.14),
            (0.7, -0.07),
            (0.72, 0.15),
            (0.6, 0.28),
            (0.37, 0.24),
        ]
        .map(head),
        Some(CLEAR),
    );
    for a in [0.51, 0.65] {
        s.oval(CREAM, head((a, -0.018)), 0.033, 0.045, CLEAR);
    }
    s.path(CREAM, &[(0.58, 0.045), (0.58, 0.125)].map(head), None);
    let opening = match pose {
        Pose::Speaking => 0.025 + 0.075 * beat,
        Pose::Startled => 0.072,
        Pose::Delighted => 0.063,
        _ => 0.,
    };
    if opening > 0. {
        s.oval(CREAM, head((0.55, 0.17)), 0.09, opening, CLEAR);
        s.oval(
            PINK,
            head((0.55, 0.17 + opening * 0.55)),
            0.047,
            opening * 0.32,
            PINK,
        );
    } else {
        s.path(
            CREAM,
            &[
                (0.43, 0.12),
                (0.51, 0.155),
                (0.58, 0.125),
                (0.63, 0.145),
                (0.68, 0.12),
            ]
            .map(head),
            None,
        );
    }
    for i in [0., 1., 2.] {
        s.path(
            GOLD,
            &[(0.33, 0.08 + i * 0.041), (0.21, 0.054 + i * 0.065)].map(head),
            None,
        );
        s.path(
            PINK,
            &[(-0.16 + i * 0.05, 0.04), (-0.185 + i * 0.05, 0.085)].map(head),
            None,
        );
    }
    if matches!(pose, Pose::Delighted | Pose::Sleepy | Pose::Shy) || t % 3.7 > 3.54 {
        let arc = if pose == Pose::Delighted {
            -0.052
        } else {
            0.038
        };
        s.path(
            CREAM,
            &[(-0.065, -0.075), (0.02, -0.075 + arc), (0.105, -0.075)].map(head),
            None,
        );
    } else {
        let r = match pose {
            Pose::Startled => 0.086,
            Pose::Listening => 0.069,
            _ => 0.052,
        };
        s.oval(CREAM, head((0.02, -0.086)), r, r, CLEAR);
        s.oval(LIGHT, head((0.04, -0.106)), 0.014, 0.014, LIGHT);
        let brow = if pose == Pose::Startled { -0.26 } else { -0.2 };
        s.path(
            GOLD,
            &[
                (-0.065, brow + 0.03),
                (0.005, brow),
                (0.08, brow + 0.018 * (t * 2.).sin()),
            ]
            .map(head),
            None,
        );
    }
}
