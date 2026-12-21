//! Tells the player how to move so all six markers fit in the tracker's view.

/// How many markers the pattern has.
const MARKERS: usize = 6;
/// Markers spread over this much of the image width or height or more mean the missing ones lie
/// just outside it, and stepping back brings them in.
const FILLS_VIEW: f32 = 0.8;
/// The visible markers' center this far from the image center, as a fraction of the image,
/// means the tracker points to one side of them.
const OFF_CENTER: f32 = 0.15;

/// The sentence for a frame with `spots` (fractions of the image width and height from the top
/// left), or `None` when exactly six are in view and nothing needs adjusting.
pub(super) fn guidance(spots: &[[f32; 2]]) -> Option<String> {
    let count = spots.len();
    if count == MARKERS {
        return None;
    }
    if count == 0 {
        return Some("No markers in view. Point the tracker at the screen.".into());
    }
    if count > MARKERS {
        let extra = count - MARKERS;
        let noun = if extra == 1 { "spot" } else { "spots" };
        return Some(format!(
            "{extra} extra bright {noun} in view. Aim away from lamps, windows and reflections."
        ));
    }
    let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
    for spot in spots {
        for axis in 0..2 {
            low[axis] = low[axis].min(spot[axis]);
            high[axis] = high[axis].max(spot[axis]);
        }
    }
    let lead = format!(
        "{count} of {MARKERS} markers in view. Adjust your position and angle to fit all six."
    );
    if (0..2).any(|axis| high[axis] - low[axis] >= FILLS_VIEW) {
        return Some(format!("{lead} Step back."));
    }
    let center = [0, 1].map(|axis| f32::midpoint(low[axis], high[axis]) - 0.5);
    let side = match center[0] {
        x if x < -OFF_CENTER => Some("left"),
        x if x > OFF_CENTER => Some("right"),
        _ => None,
    };
    let height = match center[1] {
        y if y < -OFF_CENTER => Some("up"),
        y if y > OFF_CENTER => Some("down"),
        _ => None,
    };
    Some(match (side, height) {
        (Some(side), Some(height)) => format!("{lead} Aim a little {side} and {height}."),
        (Some(direction), None) | (None, Some(direction)) => {
            format!("{lead} Aim a little {direction}.")
        }
        (None, None) => lead,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_markers_need_no_guidance() {
        assert_eq!(guidance(&[[0.5, 0.5]; 6]), None);
    }

    #[test]
    fn markers_hugging_the_left_edge_say_to_aim_left() {
        let text = guidance(&[
            [0.05, 0.4],
            [0.2, 0.45],
            [0.1, 0.55],
            [0.25, 0.5],
            [0.15, 0.5],
        ])
        .expect("one marker is missing");
        assert!(text.starts_with("5 of 6 markers in view."), "{text}");
        assert!(text.ends_with("Aim a little left."), "{text}");
    }

    #[test]
    fn markers_filling_the_view_say_to_step_back() {
        let text = guidance(&[
            [0.05, 0.1],
            [0.5, 0.1],
            [0.95, 0.1],
            [0.05, 0.9],
            [0.95, 0.9],
        ])
        .expect("one marker is missing");
        assert!(text.ends_with("Step back."), "{text}");
    }

    #[test]
    fn an_empty_or_crowded_view_names_what_to_do() {
        assert!(guidance(&[]).is_some_and(|text| text.starts_with("No markers in view.")));
        let text = guidance(&[[0.5, 0.5]; 8]).expect("two extra spots");
        assert!(text.starts_with("2 extra bright spots in view."), "{text}");
    }
}
