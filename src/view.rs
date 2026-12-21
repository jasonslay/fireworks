//! Design-space view math shared by aiming and camera setup.

use bevy::prelude::*;

pub const DESIGN_WIDTH: f32 = 1280.0;
pub const DESIGN_HEIGHT: f32 = 800.0;
pub const DESIGN_CAMERA_Y: f32 = -400.0;

/// World size of the AutoMin(1280×800) view for a viewport of `viewport_size`.
pub fn design_view_size(viewport_size: Vec2) -> Vec2 {
    let width = viewport_size.x.max(1.0);
    let height = viewport_size.y.max(1.0);
    if width * DESIGN_HEIGHT > DESIGN_WIDTH * height {
        Vec2::new(width * DESIGN_HEIGHT / height, DESIGN_HEIGHT)
    } else {
        Vec2::new(DESIGN_WIDTH, height * DESIGN_WIDTH / width)
    }
}

/// Convert a screen tap (top-left origin, Y down) into design-space world
/// coordinates. The camera is bottom-anchored at `(0, DESIGN_CAMERA_Y)`, so
/// this must flip Y — using the raw viewport Y as a world height makes
/// higher taps burst lower.
pub fn viewport_to_design(viewport: Vec2, viewport_size: Vec2) -> Vec2 {
    let view = design_view_size(viewport_size);
    let nx = (viewport.x / viewport_size.x.max(1.0)).clamp(0.0, 1.0);
    let ny = 1.0 - (viewport.y / viewport_size.y.max(1.0)).clamp(0.0, 1.0);
    Vec2::new((nx - 0.5) * view.x, DESIGN_CAMERA_Y + ny * view.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn higher_taps_map_to_higher_world_y() {
        let size = Vec2::new(1280.0, 800.0);
        let high = viewport_to_design(Vec2::new(640.0, 120.0), size);
        let low = viewport_to_design(Vec2::new(640.0, 680.0), size);
        assert!(high.y > low.y);
    }

    #[test]
    fn center_tap_lands_near_design_origin() {
        let size = Vec2::new(1280.0, 800.0);
        let mid = viewport_to_design(Vec2::new(640.0, 400.0), size);
        assert!((mid.x).abs() < 0.01);
        assert!((mid.y - 0.0).abs() < 0.01);
    }

    #[test]
    fn portrait_view_keeps_design_width_and_grows_height() {
        let view = design_view_size(Vec2::new(390.0, 844.0));
        assert!((view.x - DESIGN_WIDTH).abs() < 0.01);
        assert!(view.y > DESIGN_HEIGHT);
    }
}
