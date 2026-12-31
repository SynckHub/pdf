//! The part of a page that stays, as left, top, right and bottom in points of the page as shown.

use super::LEAST;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Grip {
    New,
    Move,
    /// The sides that follow the pointer.
    Sides([bool; 4]),
}

/// What a press at `at` takes hold of.
pub(super) fn grip(area: [f32; 4], at: [f32; 2], size: [f32; 2], near: f32) -> Grip {
    if area == [0., 0., size[0], size[1]] {
        return Grip::New;
    }
    let close = |side: usize| (area[side] - at[side % 2]).abs() <= near;
    let along = |axis: usize| (area[axis] - near..=area[axis + 2] + near).contains(&at[axis]);
    let mut sides = [0, 1, 2, 3].map(|side| close(side) && along(1 - side % 2));
    // In an area too small to tell, the far sides follow.
    for axis in 0..2 {
        sides[axis] &= !sides[axis + 2];
    }
    if sides.contains(&true) {
        Grip::Sides(sides)
    } else if along(0) && along(1) {
        Grip::Move
    } else {
        Grip::New
    }
}

/// The area once a drag from `from` is at `at`.
pub(super) fn dragged(
    grip: Grip,
    area: [f32; 4],
    from: [f32; 2],
    at: [f32; 2],
    size: [f32; 2],
) -> [f32; 4] {
    let mut new = area;
    for axis in 0..2 {
        let (near, far, end) = (axis, axis + 2, size[axis]);
        let least = LEAST.min(end);
        match grip {
            Grip::New => {
                let start = from[axis].clamp(0., end);
                let stop = at[axis].clamp(0., end);
                new[near] = start.min(stop).min(end - least);
                new[far] = start.max(stop).max(new[near] + least);
            }
            Grip::Move => {
                let by = (at[axis] - from[axis]).clamp(-area[near], end - area[far]);
                new[near] += by;
                new[far] += by;
            }
            Grip::Sides(sides) => {
                let by = at[axis] - from[axis];
                if sides[near] {
                    new[near] = (area[near] + by).min(area[far] - least).max(0.);
                }
                if sides[far] {
                    new[far] = (area[far] + by).max(area[near] + least).min(end);
                }
            }
        }
    }
    new
}

pub(super) fn margins_of(area: [f32; 4], size: [f32; 2]) -> [f32; 4] {
    [area[0], area[1], size[0] - area[2], size[1] - area[3]]
}

/// What the margins leave of a page, unless it is nearly nothing.
pub(super) fn area_from(margins: [Option<f32>; 4], size: [f32; 2]) -> Option<[f32; 4]> {
    let [left, top, right, bottom] = margins;
    let area = [left?, top?, size[0] - right?, size[1] - bottom?];
    (area[2] - area[0] >= LEAST * 0.9 && area[3] - area[1] >= LEAST * 0.9).then_some(area)
}

const CENTIMETER: f32 = 72. / 2.54;

/// Points in a length such as `2.5`, `2,5 cm` or `1 in`.
pub(in crate::workspace) fn length(text: &str) -> Option<f32> {
    let text = text.trim().to_lowercase().replace(',', ".");
    let digits = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let unit = match text[digits..].trim() {
        "" | "cm" => CENTIMETER,
        "mm" => CENTIMETER / 10.,
        "in" | "\"" => 72.,
        "pt" => 1.,
        _ => return None,
    };
    let value: f32 = text[..digits].parse().ok()?;
    value.is_finite().then_some(value * unit)
}

pub(in crate::workspace) fn written(points: f32) -> String {
    let value = (points / CENTIMETER * 100.).round().max(0.) / 100.;
    format!("{value} cm")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_draws_moves_and_resizes_the_area_inside_the_page() {
        let size = [200., 300.];
        let whole = [0., 0., 200., 300.];
        assert_eq!(grip(whole, [1., 1.], size, 5.), Grip::New);
        let area = dragged(Grip::New, whole, [150., 250.], [50., -20.], size);
        assert_eq!(area, [50., 0., 150., 250.]);
        assert_eq!(grip(area, [100., 100.], size, 5.), Grip::Move);
        let moved = dragged(Grip::Move, area, [100., 100.], [500., 120.], size);
        assert_eq!(moved, [100., 20., 200., 270.]);
        let corner = grip(area, [152., 248.], size, 5.);
        assert_eq!(corner, Grip::Sides([false, false, true, true]));
        let smaller = dragged(corner, area, [150., 250.], [0., 200.], size);
        assert_eq!(smaller, [50., 0., 50. + LEAST, 200.]);
        assert_eq!(grip(area, [20., 280.], size, 5.), Grip::New);
    }

    #[test]
    fn lengths_have_units() {
        assert_eq!(length("1 in"), Some(72.));
        assert_eq!(length("2,54"), length("2.54 cm"));
        assert_eq!(length("25.4mm").map(f32::round), Some(72.));
        assert_eq!(length("-1"), None);
        assert_eq!(length("two"), None);
        assert_eq!(written(72.), "2.54 cm");
    }
}
